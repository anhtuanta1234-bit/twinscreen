//! Tiến trình lõi của TwinScreen: tray icon, vòng đời, điều phối hai vai trò.

use std::net::UdpSocket;
use std::sync::{Mutex, OnceLock};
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

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU,
    IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOW,
    SendMessageW, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WM_COMMAND, WM_CREATE, WM_DESTROY, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX,
    WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

const ID_BTN_LOCAL: isize = 1001;
const ID_BTN_LOOPBACK: isize = 1002;
const ID_BTN_SEND: isize = 1003;
const ID_BTN_RECV: isize = 1004;
const ID_EDIT_LOG: isize = 2001;
const ID_EDIT_IP: isize = 2002;
const ID_EDIT_PORT: isize = 2003;
const WM_APP_RESULT: u32 = WM_APP + 1;

static RESULT_TEXT: OnceLock<Mutex<String>> = OnceLock::new();
static LOG_HWND: OnceLock<isize> = OnceLock::new();

fn result_store() -> &'static Mutex<String> {
    RESULT_TEXT.get_or_init(|| Mutex::new(String::new()))
}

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
    } else if args.iter().any(|a| a == "--native-ui") {
        run_gui_mode()
    } else {
        open_preview_ui()
    };
    if let Err(e) = res {
        eprintln!("Lỗi: {e}");
        std::process::exit(1);
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

const PREVIEW_HTML: &str = include_str!("../ui/index.html");

fn open_preview_ui() -> Result<(), String> {
    let mut path = std::env::temp_dir();
    path.push("TwinScreen-preview-ui.html");
    std::fs::write(&path, PREVIEW_HTML)
        .map_err(|e| format!("Không ghi được file giao diện tạm: {e}"))?;
    let url = format!("file:///{}", path.to_string_lossy().replace('\\', "/"));
    let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
    let edge2 = r"C:\Program Files\Microsoft\Edge\Application\msedge.exe";
    let browser = if std::path::Path::new(edge).exists() {
        Some(edge)
    } else if std::path::Path::new(edge2).exists() {
        Some(edge2)
    } else {
        None
    };
    if let Some(b) = browser {
        std::process::Command::new(b)
            .args([format!("--app={url}"), "--window-size=1240,820".to_string()])
            .spawn()
            .map_err(|e| format!("Không mở được giao diện: {e}"))?;
    } else {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("Không mở được giao diện: {e}"))?;
    }
    Ok(())
}

fn run_gui_mode() -> Result<(), String> {
    unsafe {
        let hinstance = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let class_name = w!("TwinScreenMainWindow");
        let wc = WNDCLASSW {
            hCursor: LoadCursorW(None, IDC_ARROW).map_err(|e| format!("LoadCursorW: {e}"))?,
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: class_name,
            lpfnWndProc: Some(wndproc),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
            ..Default::default()
        };
        let atom = RegisterClassW(&wc);
        if atom == 0 {
            return Err("Không đăng ký được lớp cửa sổ".to_string());
        }
        let title = to_wide("TwinScreen - Màn hình mở rộng qua WiFi (bản xem trước)");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            860,
            620,
            None,
            None,
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let _ = create_controls(hwnd);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as isize;
            match id {
                ID_BTN_LOCAL => start_task(
                    "Đang chạy local-loop... vui lòng đợi.\r\n",
                    TaskKind::LocalLoop,
                ),
                ID_BTN_LOOPBACK => start_task(
                    "Đang chạy loopback (mã hóa + phân mảnh + decode)... vui lòng đợi.\r\n",
                    TaskKind::Loopback,
                ),
                ID_BTN_SEND => set_status(
                    "Chưa sẵn sàng: cần máy thứ hai/driver/mạng thật. (CLI: --net-send --target IP:PORT) [CẦN NGƯỜI TEST]",
                ),
                ID_BTN_RECV => set_status(
                    "Chưa sẵn sàng: cần máy thứ hai/driver/mạng thật. (CLI: --net-recv --port PORT) [CẦN NGƯỜI TEST]",
                ),
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_RESULT => {
            if let Ok(g) = result_store().lock() {
                set_status(&g);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[derive(Clone, Copy)]
enum TaskKind {
    LocalLoop,
    Loopback,
}

fn start_task(msg: &str, kind: TaskKind) {
    set_status(msg);
    std::thread::spawn(move || {
        let text = match kind {
            TaskKind::LocalLoop => {
                run_local_loop_mode_capture().unwrap_or_else(|e| format!("Lỗi: {e}"))
            }
            TaskKind::Loopback => {
                run_loopback_mode_capture().unwrap_or_else(|e| format!("Lỗi: {e}"))
            }
        };
        if let Ok(mut g) = result_store().lock() {
            *g = text;
        }
        if let Some(h) = LOG_HWND.get() {
            unsafe {
                let _ = PostMessageW(HWND(*h as _), WM_APP_RESULT, WPARAM(0), LPARAM(0));
            }
        }
    });
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn create_controls(hwnd: HWND) -> Result<(), String> {
    let hinstance = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
    let hinst = HINSTANCE(hinstance.0);
    let btn = w!("BUTTON");
    let stat = w!("STATIC");
    let edit = w!("EDIT");

    mk(
        hwnd,
        hinst,
        stat,
        "TwinScreen - Biến laptop thứ hai thành màn hình mở rộng (bản xem trước)",
        20,
        15,
        800,
        24,
        0,
        0,
        0,
    );
    mk(
        hwnd,
        hinst,
        stat,
        "Trạng thái: Chưa kết nối (chưa cần máy thứ hai/driver để xem giao diện).",
        20,
        42,
        800,
        22,
        0,
        0,
        0,
    );

    mk(
        hwnd,
        hinst,
        stat,
        "Máy này (Gửi màn hình):",
        20,
        78,
        300,
        22,
        0,
        0,
        0,
    );
    mk(hwnd, hinst, stat, "IP máy nhận:", 20, 106, 90, 22, 0, 0, 0);
    mk(
        hwnd,
        hinst,
        edit,
        "127.0.0.1",
        115,
        102,
        160,
        26,
        ID_EDIT_IP,
        0x00010000,
        0x00000200,
    );
    mk(hwnd, hinst, stat, "Cổng:", 290, 106, 45, 22, 0, 0, 0);
    mk(
        hwnd,
        hinst,
        edit,
        "9999",
        340,
        102,
        80,
        26,
        ID_EDIT_PORT,
        0x00010000,
        0x00000200,
    );
    mk(
        hwnd,
        hinst,
        btn,
        "Bắt đầu gửi (chưa sẵn sàng)",
        440,
        100,
        240,
        30,
        ID_BTN_SEND,
        0x00010000,
        0,
    );

    mk(
        hwnd,
        hinst,
        stat,
        "Máy khác (Nhận màn hình):",
        20,
        145,
        300,
        22,
        0,
        0,
        0,
    );
    mk(
        hwnd,
        hinst,
        btn,
        "Bắt đầu nhận (chưa sẵn sàng)",
        440,
        140,
        240,
        30,
        ID_BTN_RECV,
        0x00010000,
        0,
    );

    mk(
        hwnd,
        hinst,
        stat,
        "Chức năng chạy thử ngay (1 máy, không cần driver/máy thứ hai):",
        20,
        190,
        700,
        22,
        0,
        0,
        0,
    );
    mk(
        hwnd,
        hinst,
        btn,
        "Chạy thử local-loop",
        20,
        218,
        200,
        34,
        ID_BTN_LOCAL,
        0x00010000,
        0,
    );
    mk(
        hwnd,
        hinst,
        btn,
        "Chạy thử loopback (mã hóa)",
        240,
        218,
        240,
        34,
        ID_BTN_LOOPBACK,
        0x00010000,
        0,
    );

    mk(
        hwnd,
        hinst,
        stat,
        "Nhật ký / kết quả:",
        20,
        268,
        200,
        22,
        0,
        0,
        0,
    );
    let log = mk(
        hwnd,
        hinst,
        edit,
        "TwinScreen đã sẵn sàng (bản xem trước).\r\n\r\n- Đây là giao diện xem trước, chưa kết nối 2 máy thật.\r\n- Bấm 'Chạy thử local-loop' để đo capture/encode/decode trên máy này.\r\n- Bấm 'Chạy thử loopback' để thử phân mảnh + mã hóa AES-GCM + decode.\r\n- Các nút Gửi/Nhận sẽ dùng khi có máy thứ hai và hoàn thiện mạng/driver.\r\n\r\n[CẦN NGƯỜI TEST] Kết nối 2 máy thật, driver ảo MttVDD, ký driver/đóng gói sẽ làm sau.\r\n",
        20,
        292,
        800,
        260,
        ID_EDIT_LOG,
        0x0004u32 | 0x0040u32 | 0x0800u32 | 0x00200000u32 | 0x00010000u32,
        0x00000200,
    );

    let _ = LOG_HWND.set(log.0 as isize);
    let _ = SendMessageW(
        log,
        0x00CFu32, /* EM_SETREADONLY */
        WPARAM(1),
        LPARAM(0),
    );
    Ok(())
}

#[allow(unsafe_op_in_unsafe_fn)]
#[allow(clippy::too_many_arguments)]
unsafe fn mk(
    parent: HWND,
    hinst: HINSTANCE,
    class: PCWSTR,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: isize,
    extra_style: u32,
    ex: u32,
) -> HWND {
    let txt = to_wide(text);
    let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(extra_style);
    let exs = WINDOW_EX_STYLE(ex);
    let res = CreateWindowExW(
        exs,
        class,
        PCWSTR(txt.as_ptr()),
        style,
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as _),
        hinst,
        None,
    );
    res.unwrap_or_default()
}

fn set_status(text: &str) {
    if let Some(h) = LOG_HWND.get() {
        let w = to_wide(text);
        unsafe {
            let _ = SetWindowTextW(HWND(*h as _), PCWSTR(w.as_ptr()));
        }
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

fn run_local_loop_mode_capture() -> Result<String, String> {
    let r = run_local_loop_baseline(120).map_err(|e| e.to_string())?;
    let mut s = String::new();
    s.push_str("Kết quả local-loop (baseline, 1 máy)\r\n");
    s.push_str(&format!(
        "captured={}\r\nencoded={}\r\ndecoded={}\r\n",
        r.captured, r.encoded, r.decoded
    ));
    if r.captured > 0 {
        s.push_str(&format!(
            "capture_avg_ms={:.3}\r\nconvert_avg_ms={:.3}\r\n",
            r.capture_ms_total / r.captured as f64,
            r.convert_ms_total / r.captured as f64
        ));
    }
    if r.encoded > 0 {
        s.push_str(&format!(
            "encode_avg_ms={:.3}\r\n",
            r.encode_ms_total / r.encoded as f64
        ));
    }
    if r.decoded > 0 {
        s.push_str(&format!(
            "decode_avg_ms={:.3}\r\n",
            r.decode_ms_total / r.decoded as f64
        ));
    }
    s.push_str(
        "\r\nGhi chú: baseline CPU/sync, chưa phải đường GPU tối ưu (D014). [CẦN NGƯỜI TEST]\r\n",
    );
    Ok(s)
}

fn run_loopback_mode_capture() -> Result<String, String> {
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
    Ok(format!(
        "Kết quả loopback (mã hóa + phân mảnh UDP + ráp mảnh + decode, 1 máy)\r\ncaptured={captured}\r\nencoded={encoded}\r\npackets={packets}\r\nreassembled={reassembled}\r\ndecoded={decoded}\r\nmax_payload={max_payload}\r\n\r\nGhi chú: không socket thật/không render/không 2 máy. [CẦN NGƯỜI TEST]\r\n"
    ))
}

fn run_loopback_mode() -> Result<(), String> {
    let s = run_loopback_mode_capture()?;
    print!("{s}");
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
            let mut out = header.encode().to_vec();
            out.extend_from_slice(&enc);
            sock.send_to(&out, &target)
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
