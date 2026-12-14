//! Tiến trình lõi của TwinScreen: tray icon, vòng đời, điều phối hai vai trò.

use std::net::UdpSocket;
use std::time::Duration;

use twinscreen_platform::{
    CaptureBackend, DecodeBackend, DxgiCapture, EncodeBackend, FrameMeta, FramePayload,
    MfH264Decoder, MfH264Encoder, VideoFrame, bgra_to_nv12, read_texture_bgra,
    run_local_loop_baseline,
};
use twinscreen_proto::reassembly::Reassembler;
use twinscreen_proto::udp::{
    UDP_FLAG_KEYFRAME, UDP_FLAG_LAST, UDP_MAGIC, UDP_MAX_TOTAL, UDP_TYPE_VIDEO, UDP_VERSION,
    UdpPacket, VideoPacketHeader, parse_udp_packet,
};
use twinscreen_secure::{SessionCipher, derive_session_key, nonce_from_packet};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let res = if args.iter().any(|a| a == "--local-loop") {
        run_local_loop_mode()
    } else if args.iter().any(|a| a == "--loopback") {
        run_loopback_mode()
    } else if args.iter().any(|a| a == "--net-recv") {
        run_net_recv_mode(&args)
    } else if args.iter().any(|a| a == "--net-send") {
        run_net_send_mode(&args)
    } else {
        println!(
            "TwinScreen: --local-loop | --loopback | --net-recv --port 9999 | --net-send --target 127.0.0.1:9999"
        );
        Ok(())
    };
    if let Err(e) = res {
        eprintln!("Lỗi: {e}");
        std::process::exit(1);
    }
}

fn get_arg(args: &[String], key: &str) -> Option<String> {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == key {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn run_local_loop_mode() -> Result<(), String> {
    let r = run_local_loop_baseline(120).map_err(|e| e.to_string())?;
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
    Ok(())
}

fn run_loopback_mode() -> Result<(), String> {
    let key = derive_session_key(b"twinscreen-loopback-test-secret").map_err(|e| e.to_string())?;
    let cipher = SessionCipher::new(&key);
    let mut capture = DxgiCapture::new().map_err(|e| e.to_string())?;
    let (w, h) = capture.size();
    let mut encoder = MfH264Encoder::new(w, h, 60, 8_000_000).map_err(|e| e.to_string())?;
    let mut decoder = MfH264Decoder::new().map_err(|e| e.to_string())?;
    let mut reasm = Reassembler::new(60);
    let mut captured: u32 = 0;
    let mut encoded: u32 = 0;
    let mut packets: u32 = 0;
    let mut reassembled: u32 = 0;
    let mut decoded: u32 = 0;
    let mut frame_id: u32 = 0;
    let max_payload = UDP_MAX_TOTAL - 27 - 16;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while captured < 120 && std::time::Instant::now() < deadline {
        let Some(frame) = capture.next_frame().map_err(|e| e.to_string())? else {
            continue;
        };
        captured += 1;
        let bgra = match &frame.payload {
            FramePayload::GpuTexture(tex) => {
                read_texture_bgra(capture.device(), capture.context(), tex)
                    .map_err(|e| e.to_string())?
                    .0
            }
            FramePayload::Cpu(b) => b.clone(),
        };
        let nv12 = bgra_to_nv12(&bgra, w, h).map_err(|e| e.to_string())?;
        let nv12_frame = VideoFrame {
            meta: FrameMeta {
                width: w,
                height: h,
                timestamp_100ns: frame.meta.timestamp_100ns,
                keyframe: encoded == 0,
            },
            payload: FramePayload::Cpu(nv12),
        };
        let Some(packet) = encoder.encode(&nv12_frame).map_err(|e| e.to_string())? else {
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
            let enc = cipher
                .encrypt(&nonce, &[], chunk)
                .map_err(|e| e.to_string())?;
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
            let pt = cipher
                .decrypt(&nonce, &[], &pkt.payload)
                .map_err(|e| e.to_string())?;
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
            if decoder
                .decode(&dec_packet)
                .map_err(|e| e.to_string())?
                .is_some()
            {
                decoded += 1;
            }
        }
    }
    println!("captured={captured}");
    println!("encoded={encoded}");
    println!("packets={packets}");
    println!("reassembled={reassembled}");
    println!("decoded={decoded}");
    println!("max_payload={max_payload}");
    Ok(())
}

fn run_net_recv_mode(args: &[String]) -> Result<(), String> {
    let port: u16 = get_arg(args, "--port")
        .and_then(|s| s.parse().ok())
        .unwrap_or(9999);
    let key = derive_session_key(b"twinscreen-loopback-test-secret").map_err(|e| e.to_string())?;
    let cipher = SessionCipher::new(&key);
    let sock = UdpSocket::bind(("0.0.0.0", port)).map_err(|e| format!("bind UDP {port}: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| format!("set_read_timeout: {e}"))?;
    println!("Đang nghe UDP 0.0.0.0:{port} (timeout 30s)...");
    let mut reasm = Reassembler::new(60);
    let mut decoder: Option<MfH264Decoder> = None;
    let mut packets: u32 = 0;
    let mut reassembled: u32 = 0;
    let mut decoded: u32 = 0;
    let mut buf = vec![0u8; UDP_MAX_TOTAL + 64];
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => {
                let Ok(pkt) = parse_udp_packet(&buf[..n]) else {
                    continue;
                };
                packets += 1;
                let nonce = nonce_from_packet(
                    pkt.header.session_id,
                    pkt.header.frame_id,
                    pkt.header.frag_index,
                );
                let Ok(pt) = cipher.decrypt(&nonce, &[], &pkt.payload) else {
                    continue;
                };
                let dec_pkt = UdpPacket {
                    header: pkt.header,
                    payload: pt,
                };
                if let Some(f) = reasm.push_packet(&dec_pkt) {
                    reassembled += 1;
                    if decoder.is_none() {
                        decoder = MfH264Decoder::new().ok();
                    }
                    if let Some(dec) = decoder.as_mut() {
                        let dp = twinscreen_platform::EncodedPacket {
                            meta: FrameMeta {
                                width: 0,
                                height: 0,
                                timestamp_100ns: 0,
                                keyframe: false,
                            },
                            bytes: f.payload,
                        };
                        if matches!(dec.decode(&dp), Ok(Some(_))) {
                            decoded += 1;
                        }
                    }
                }
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return Err(format!("recv UDP: {e}")),
        }
    }
    println!("packets={packets}");
    println!("reassembled={reassembled}");
    println!("decoded={decoded}");
    Ok(())
}

fn run_net_send_mode(args: &[String]) -> Result<(), String> {
    let target = get_arg(args, "--target").unwrap_or_else(|| "127.0.0.1:9999".to_string());
    let key = derive_session_key(b"twinscreen-loopback-test-secret").map_err(|e| e.to_string())?;
    let cipher = SessionCipher::new(&key);
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("bind UDP: {e}"))?;
    let mut capture = DxgiCapture::new().map_err(|e| e.to_string())?;
    let (w, h) = capture.size();
    let mut encoder = MfH264Encoder::new(w, h, 60, 8_000_000).map_err(|e| e.to_string())?;
    let mut sent_frames: u32 = 0;
    let mut sent_packets: u32 = 0;
    let max_payload = UDP_MAX_TOTAL - 27 - 16;
    let mut frame_id: u32 = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    println!("Gửi tới {target} ...");
    while sent_frames < 120 && std::time::Instant::now() < deadline {
        let Some(frame) = capture.next_frame().map_err(|e| e.to_string())? else {
            continue;
        };
        let bgra = match &frame.payload {
            FramePayload::GpuTexture(tex) => {
                read_texture_bgra(capture.device(), capture.context(), tex)
                    .map_err(|e| e.to_string())?
                    .0
            }
            FramePayload::Cpu(b) => b.clone(),
        };
        let nv12 = bgra_to_nv12(&bgra, w, h).map_err(|e| e.to_string())?;
        let nv12_frame = VideoFrame {
            meta: FrameMeta {
                width: w,
                height: h,
                timestamp_100ns: frame.meta.timestamp_100ns,
                keyframe: sent_frames == 0,
            },
            payload: FramePayload::Cpu(nv12),
        };
        let Some(pkt) = encoder.encode(&nv12_frame).map_err(|e| e.to_string())? else {
            continue;
        };
        let chunks: Vec<&[u8]> = pkt.bytes.chunks(max_payload).collect();
        let frag_count = chunks.len() as u16;
        for (i, chunk) in chunks.iter().enumerate() {
            let mut flags = 0u8;
            if i == 0 && pkt.meta.keyframe {
                flags |= UDP_FLAG_KEYFRAME;
            }
            if i == chunks.len() - 1 {
                flags |= UDP_FLAG_LAST;
            }
            let nonce = nonce_from_packet(1, frame_id, i as u16);
            let enc = cipher
                .encrypt(&nonce, &[], chunk)
                .map_err(|e| e.to_string())?;
            let header = VideoPacketHeader {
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
            };
            let mut buf = header.encode().to_vec();
            buf.extend_from_slice(&enc);
            sock.send_to(&buf, &target)
                .map_err(|e| format!("send UDP: {e}"))?;
            sent_packets += 1;
        }
        frame_id = frame_id.wrapping_add(1);
        sent_frames += 1;
    }
    println!("sent_frames={sent_frames}");
    println!("sent_packets={sent_packets}");
    Ok(())
}
