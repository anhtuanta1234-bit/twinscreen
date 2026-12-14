//! Tiến trình lõi của TwinScreen: tray icon, vòng đời, điều phối hai vai trò.

use twinscreen_platform::{
    CaptureBackend, DecodeBackend, DxgiCapture, EncodeBackend, FrameMeta, FramePayload,
    MfH264Decoder, MfH264Encoder, VideoFrame, bgra_to_nv12, read_texture_bgra,
    run_local_loop_baseline,
};
use twinscreen_proto::reassembly::Reassembler;
use twinscreen_proto::udp::{
    UDP_FLAG_KEYFRAME, UDP_FLAG_LAST, UDP_MAGIC, UDP_MAX_TOTAL, UDP_TYPE_VIDEO, UDP_VERSION,
    UdpPacket, VideoPacketHeader,
};
use twinscreen_secure::{SessionCipher, derive_session_key, nonce_from_packet};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--local-loop") {
        run_local_loop_mode();
        return;
    }
    if args.iter().any(|a| a == "--loopback") {
        run_loopback_mode();
        return;
    }
    println!(
        "TwinScreen đã khởi động (chưa có giao diện/khay hệ thống). Dùng --local-loop hoặc --loopback để đo baseline."
    );
}

fn run_local_loop_mode() {
    match run_local_loop_baseline(120) {
        Ok(r) => {
            println!("captured={}", r.captured);
            println!("encoded={}", r.encoded);
            println!("decoded={}", r.decoded);
            if r.captured > 0 {
                println!(
                    "capture_avg_ms={:.3}",
                    r.capture_ms_total / r.captured as f64
                );
                println!(
                    "convert_avg_ms={:.3}",
                    r.convert_ms_total / r.captured as f64
                );
            }
            if r.encoded > 0 {
                println!("encode_avg_ms={:.3}", r.encode_ms_total / r.encoded as f64);
            }
            if r.decoded > 0 {
                println!("decode_avg_ms={:.3}", r.decode_ms_total / r.decoded as f64);
            }
        }
        Err(e) => {
            eprintln!("Lỗi local-loop: {e}");
            std::process::exit(1);
        }
    }
}

fn run_loopback_mode() {
    // Phase 3 baseline: capture -> encode -> phân mảnh UDP -> mã hóa AES-GCM -> ráp mảnh -> giải mã -> decode.
    // Không socket thật, không render. [CẦN NGƯỜI TEST]
    let key = derive_session_key(b"twinscreen-loopback-test-secret").expect("key");
    let cipher = SessionCipher::new(&key);

    let mut capture = match DxgiCapture::new() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Lỗi capture: {e}");
            std::process::exit(1);
        }
    };
    let (w, h) = capture.size();
    let mut encoder = match MfH264Encoder::new(w, h, 60, 8_000_000) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Lỗi encoder: {e}");
            std::process::exit(1);
        }
    };
    let mut decoder = match MfH264Decoder::new() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Lỗi decoder: {e}");
            std::process::exit(1);
        }
    };
    let mut reasm = Reassembler::new(60);

    let mut captured: u32 = 0;
    let mut encoded: u32 = 0;
    let mut packets: u32 = 0;
    let mut reassembled: u32 = 0;
    let mut decoded: u32 = 0;
    let mut frame_id: u32 = 0;
    let max_payload = UDP_MAX_TOTAL - 27 - 16; // header + tag

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while captured < 120 && std::time::Instant::now() < deadline {
        let Some(frame) = (match capture.next_frame() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("Lỗi capture frame: {e}");
                std::process::exit(1);
            }
        }) else {
            continue;
        };
        captured += 1;

        let bgra = match &frame.payload {
            FramePayload::GpuTexture(tex) => {
                match read_texture_bgra(capture.device(), capture.context(), tex) {
                    Ok((b, _, _)) => b,
                    Err(e) => {
                        eprintln!("Lỗi readback: {e}");
                        std::process::exit(1);
                    }
                }
            }
            FramePayload::Cpu(b) => b.clone(),
        };
        let nv12 = match bgra_to_nv12(&bgra, w, h) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("Lỗi convert: {e}");
                std::process::exit(1);
            }
        };
        let nv12_frame = VideoFrame {
            meta: FrameMeta {
                width: w,
                height: h,
                timestamp_100ns: frame.meta.timestamp_100ns,
                keyframe: encoded == 0,
            },
            payload: FramePayload::Cpu(nv12),
        };
        let packet = match encoder.encode(&nv12_frame) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("Lỗi encode: {e}");
                std::process::exit(1);
            }
        };
        let Some(packet) = packet else {
            continue;
        };
        encoded += 1;

        let chunks: Vec<&[u8]> = packet.bytes.chunks(max_payload).collect();
        let frag_count = chunks.len() as u16;
        let mut completed = None;
        for (i, chunk) in chunks.iter().enumerate() {
            let mut flags = 0u8;
            if i == 0 && packet.meta.keyframe {
                flags |= UDP_FLAG_KEYFRAME;
            }
            if i == chunks.len() - 1 {
                flags |= UDP_FLAG_LAST;
            }
            let nonce = nonce_from_packet(1, frame_id, i as u16);
            let enc = match cipher.encrypt(&nonce, &[], chunk) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("Lỗi mã hóa: {e}");
                    std::process::exit(1);
                }
            };
            let pkt = UdpPacket {
                header: VideoPacketHeader {
                    magic: UDP_MAGIC,
                    version: UDP_VERSION,
                    packet_type: UDP_TYPE_VIDEO,
                    flags,
                    session_id: 1,
                    frame_id,
                    frag_index: i as u16,
                    frag_count,
                    send_ts_us: frame_id as u64 * 16_667,
                    payload_len: chunk.len() as u16,
                },
                payload: enc,
            };
            packets += 1;
            // Giải mã rồi ráp mảnh.
            let pt = match cipher.decrypt(&nonce, &[], &pkt.payload) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("Lỗi giải mã: {e}");
                    std::process::exit(1);
                }
            };
            let dec_pkt = UdpPacket {
                header: pkt.header,
                payload: pt,
            };
            if let Some(f) = reasm.push_packet(&dec_pkt) {
                completed = Some(f);
            }
        }
        frame_id = frame_id.wrapping_add(1);

        if let Some(f) = completed {
            reassembled += 1;
            let dec_packet = twinscreen_platform::EncodedPacket {
                meta: FrameMeta {
                    width: w,
                    height: h,
                    timestamp_100ns: 0,
                    keyframe: false,
                },
                bytes: f.payload,
            };
            match decoder.decode(&dec_packet) {
                Ok(Some(_)) => decoded += 1,
                Ok(None) => {}
                Err(e) => {
                    eprintln!("Lỗi decode: {e}");
                    std::process::exit(1);
                }
            }
        }
    }

    println!("captured={captured}");
    println!("encoded={encoded}");
    println!("packets={packets}");
    println!("reassembled={reassembled}");
    println!("decoded={decoded}");
    println!("max_payload={max_payload}");
}
