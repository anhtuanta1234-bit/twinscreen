#![windows_subsystem = "windows"]
//! Tiến trình lõi của TwinScreen: tray icon, vòng đời, điều phối hai vai trò.

use std::net::UdpSocket;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use twinscreen_platform::{
    CaptureBackend, DxgiCapture, EncodeBackend, EncodedPacket, FrameMeta, FramePayload,
    H264Decoder, HwEncodeWorker, MfH264Encoder, VideoFrame, bgra_to_nv12, is_lost_error,
    read_texture_bgra, run_local_loop_baseline,
};
use twinscreen_proto::reassembly::Reassembler;
use twinscreen_proto::udp::{
    UDP_FLAG_KEYFRAME, UDP_FLAG_LAST, UDP_MAGIC, UDP_MAX_TOTAL, UDP_TYPE_VIDEO, UDP_VERSION,
    UdpPacket, VideoPacketHeader, parse_udp_packet,
};
use twinscreen_secure::{SessionCipher, derive_session_key, nonce_from_packet};

mod display;
mod driver;
mod server;
mod stubs;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, HMENU, IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXCURSOR, SM_CXVIRTUALSCREEN, SM_CYCURSOR, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SendMessageW, SetWindowTextW, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_CREATE, WM_DESTROY,
    WNDCLASSW, WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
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

/// Đã gửi được khung hình đầu tiên (máy gửi) / đã hiện được khung đầu tiên ở máy
/// nhận. Giao diện đọc hai cờ này để đổi nút sang "Kết nối thành công".
pub static SEND_CONNECTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub static DISPLAY_CONNECTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Giữ màn hình và hệ thống thức trong suốt phiên, để khi để im chuột thì
/// Windows không tắt màn hình/khoá máy làm cửa sổ hình bật khỏi desktop.
/// `SetThreadExecutionState` tính theo luồng nên mỗi luồng phiên tự giữ và thả.
struct SessionAwakeGuard;

impl SessionAwakeGuard {
    fn new() -> Self {
        use windows::Win32::System::Power::{
            ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };
        unsafe {
            let _ =
                SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        }
        Self
    }
}

impl Drop for SessionAwakeGuard {
    fn drop(&mut self) {
        use windows::Win32::System::Power::{ES_CONTINUOUS, SetThreadExecutionState};
        unsafe {
            let _ = SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// Đẩy một access unit vào hàng đợi giới hạn `max`: đầy thì bỏ khung CŨ NHẤT
/// (không xoá cả hàng đợi) để hình vẫn tiếp tục chạy. Trả `true` nếu có khung
/// bị bỏ.
fn push_bounded_au<T>(q: &mut std::collections::VecDeque<T>, item: T, max: usize) -> bool {
    let mut dropped = false;
    let max = max.max(1);
    while q.len() >= max {
        q.pop_front();
        dropped = true;
    }
    q.push_back(item);
    dropped
}

/// Giữ bản sao khung hình MỚI NHẤT đã gửi để phát lại khi màn hình đứng yên.
/// Phải cập nhật ở mọi khung thật (không phải chỉ mỗi 2 giây): trước đây
/// `last_nv12` chỉ được chụp lại khi đã quá 2 giây từ khung trước, mà lúc
/// đang gửi liên tục thì khoảng cách giữa hai khung chỉ ~16 ms, nên nó đứng
/// yên ở khung ĐẦU TIÊN của phiên (thường là khung đen lúc màn hình ảo vừa
/// bật Extend). Khi chuột rời màn hình ảo, desktop đứng yên và máy chính phát
/// lại đúng khung đen cũ đó mỗi 2 giây → máy phụ tối/đen cho tới khi chuột
/// quay lại màn hình mở rộng làm có khung mới. Tái dùng dung lượng Vec để
/// không phải cấp phát lại mỗi khung.
fn remember_last_frame(slot: &mut Option<Vec<u8>>, nv12: &[u8]) {
    match slot {
        Some(prev) => {
            prev.clear();
            prev.extend_from_slice(nv12);
        }
        None => *slot = Some(nv12.to_vec()),
    }
}

fn result_store() -> &'static Mutex<String> {
    RESULT_TEXT.get_or_init(|| Mutex::new(String::new()))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let res = if args.iter().any(|a| a == "--local-loop") {
        run_local_loop_mode()
    } else if args.iter().any(|a| a == "--loopback-low") {
        run_loopback_mode_capture_with(true).map(|s| {
            println!("{s}");
        })
    } else if args.iter().any(|a| a == "--loopback") {
        run_loopback_mode()
    } else if args.iter().any(|a| a == "--net-recv") {
        run_net_recv_mode(&args)
    } else if args.iter().any(|a| a == "--net-send") {
        run_net_send_mode(&args)
    } else if args.iter().any(|a| a == "--native-ui") {
        run_gui_mode()
    } else {
        server::serve()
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

pub(crate) const PREVIEW_HTML: &str = include_str!("../ui/index.html");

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
        let title = to_wide("TwinScreen - Màn hình mở rộng qua WiFi");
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
            // Đóng cửa sổ ứng dụng: máy chính về lại 1 màn hình nếu đã bật màn hình ảo.
            let _ = driver::restore_single_display();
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
        "TwinScreen - Biến laptop thứ hai thành màn hình mở rộng",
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
        "Kiểm tra nhanh trên một máy (không cần driver/máy thứ hai):",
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
        "Kiểm tra local-loop",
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
        "Kiểm tra loopback (mã hóa)",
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
        "TwinScreen đã sẵn sàng.\r\n\r\n- Nhập IP máy nhận rồi bấm Kết nối để bắt đầu.\r\n- Trước khi kết nối, bật driver màn hình ảo và chuyển máy gửi sang Extend.\r\n- Máy nhận di chuyển chuột lên cạnh trên hoặc nhấn Esc để thoát.\r\n\r\n[CẦN NGƯỜI TEST] Kiểm tra trên hai laptop thật qua WiFi/LAN.\r\n",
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

pub(crate) fn run_local_loop_mode_capture() -> Result<String, String> {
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

pub(crate) fn run_loopback_mode_capture() -> Result<String, String> {
    run_loopback_mode_capture_with(false)
}

/// `low_latency = true` dùng OpenH264 thay cho MFT của Windows để kiểm chứng
/// đường giải mã độ trễ thấp trong bài kiểm tra vòng lặp cục bộ.
pub(crate) fn run_loopback_mode_capture_with(low_latency: bool) -> Result<String, String> {
    let key = derive_session_key(b"twinscreen-loopback-test-secret").map_err(|e| e.to_string())?;
    let cipher = SessionCipher::new(&key);
    let mut capture = DxgiCapture::new().map_err(|e| e.to_string())?;
    let (w, h) = capture.size();
    let mut encoder = MfH264Encoder::new(w, h, 60, 8_000_000).map_err(|e| e.to_string())?;
    let mut decoder = H264Decoder::new(low_latency).map_err(|e| e.to_string())?;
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
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width: w,
                height: h,
                timestamp_100ns: 0,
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
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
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

fn set_recv_buffer(sock: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{SO_RCVBUF, SOCKET, SOL_SOCKET, setsockopt};
    // 1 MB (Windows nhân đôi ~2 MB): đủ hấp thụ cụm gói của một keyframe nhưng
    // không để hàng đợi hàng chục MB gây trễ tích lũy khi WiFi nghẽn.
    let size: i32 = 1024 * 1024;
    unsafe {
        let bytes = std::slice::from_raw_parts(
            (&size as *const i32).cast::<u8>(),
            std::mem::size_of::<i32>(),
        );
        let _ = setsockopt(
            SOCKET(sock.as_raw_socket() as usize),
            SOL_SOCKET,
            SO_RCVBUF,
            Some(bytes),
        );
    }
}

/// Đệm gửi vừa đủ một keyframe: trước đây 4 MB khiến gói xếp hàng trong driver
/// khi WiFi chậm, hình trễ dần. 1 MB (Windows ~2 MB) đủ thông, và nếu vẫn đầy thì
/// khung mới bị bỏ thay vì trễ tích lũy.
fn set_send_buffer(sock: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{SO_SNDBUF, SOCKET, SOL_SOCKET, setsockopt};
    let size: i32 = 1024 * 1024;
    unsafe {
        let bytes = std::slice::from_raw_parts(
            (&size as *const i32).cast::<u8>(),
            std::mem::size_of::<i32>(),
        );
        let _ = setsockopt(
            SOCKET(sock.as_raw_socket() as usize),
            SOL_SOCKET,
            SO_SNDBUF,
            Some(bytes),
        );
    }
}

/// Đọc gói vị trí con trỏ `TSC1`: (fx, fy, hiện/ẩn, shape_id, hệ số phóng con trỏ,
/// số thứ tự). Gói cũ (17/21 byte) không có hệ số phóng/số thứ tự thì lần lượt
/// mặc định 1.0 / `None`.
fn parse_cursor_packet(buf: &[u8]) -> Option<(f32, f32, bool, u32, f32, Option<u32>)> {
    if buf.len() < 13 || &buf[..4] != b"TSC1" {
        return None;
    }
    let fx = f32::from_bits(u32::from_le_bytes(buf[4..8].try_into().ok()?));
    let fy = f32::from_bits(u32::from_le_bytes(buf[8..12].try_into().ok()?));
    let vis = buf[12] != 0;
    let shape = if buf.len() >= 17 {
        u32::from_le_bytes(buf[13..17].try_into().ok()?)
    } else {
        0
    };
    let scale = if buf.len() >= 21 {
        f32::from_bits(u32::from_le_bytes(buf[17..21].try_into().ok()?))
    } else {
        1.0
    };
    let seq = if buf.len() >= 25 {
        Some(u32::from_le_bytes(buf[21..25].try_into().ok()?))
    } else {
        None
    };
    Some((fx, fy, vis, shape, scale, seq))
}

/// Lọc gói `TSC1` cũ. Máy chính gửi mỗi gói kèm số thứ tự tăng dần và gửi cùng
/// lúc qua hai đường (cổng con trỏ riêng + cổng hình). Gói đi cổng hình có thể
/// tới muộn sau gói mới hơn ở cổng con trỏ; nếu vẫn ghi vào trạng thái thì con
/// trỏ nhảy lùi, nhấp nháy rồi kéo chuột chạy loạn. Chỉ nhận số thứ tự MỚI HƠN.
/// Gói cũ không có số thứ tự (21 byte trở xuống) vẫn được nhận như trước.
#[derive(Default)]
struct CursorSeqGate {
    last: std::sync::Mutex<Option<u32>>,
}

impl CursorSeqGate {
    fn accept(&self, seq: Option<u32>) -> bool {
        let Some(seq) = seq else {
            return true;
        };
        let mut g = self.last.lock().unwrap_or_else(|p| p.into_inner());
        match *g {
            Some(last) if (seq.wrapping_sub(last) as i32) <= 0 => false,
            _ => {
                *g = Some(seq);
                true
            }
        }
    }
}

type ShapeFrags = std::collections::HashMap<u32, Vec<Option<Vec<u8>>>>;

/// Đổi cổng trong chuỗi `ip:port` để lấy cổng đi kèm (`port+1` cho con trỏ).
/// Chuỗi không có cổng hợp lệ thì giữ nguyên.
fn with_shifted_port(target: &str, delta: i32) -> String {
    match target.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => match port.parse::<u16>() {
            Ok(p) => {
                let np = if delta >= 0 {
                    p.saturating_add(delta as u16)
                } else {
                    p.saturating_sub(delta.unsigned_abs() as u16)
                };
                format!("{host}:{np}")
            }
            Err(_) => target.to_string(),
        },
        _ => target.to_string(),
    }
}

/// Xử lý một datagram con trỏ (`TSC2` = hình con trỏ chia mảnh, `TSC1` = vị
/// trí/hình/ẩn hiện). Trả `true` nếu datagram thuộc về đường con trỏ.
///
/// Dùng chung cho luồng nhận hình và luồng nhận con trỏ riêng (cổng `port+1`):
/// gói con trỏ đi đường riêng nên không phải xếp hàng sau hàng trăm gói hình,
/// đây là thay đổi chính giúp con trỏ bám tay thay vì "trượt".
fn consume_cursor_datagram(
    data: &[u8],
    cursor_state: &display::CursorState,
    cursor_shapes: &display::CursorShapes,
    shape_frags: &mut ShapeFrags,
    seq_gate: &CursorSeqGate,
) -> bool {
    let n = data.len();
    if n >= 20 && &data[..4] == b"TSC2" {
        // Hình con trỏ thật từ máy chính, chia mảnh:
        // id(4) w(2) h(2) hx(2) hy(2) mảnh(2) tổng(2) + dữ liệu.
        let id = u32::from_le_bytes(data[4..8].try_into().unwrap_or([0; 4]));
        let w = u16::from_le_bytes(data[8..10].try_into().unwrap_or([0; 2])) as u32;
        let h = u16::from_le_bytes(data[10..12].try_into().unwrap_or([0; 2])) as u32;
        let hx = u16::from_le_bytes(data[12..14].try_into().unwrap_or([0; 2])) as i32;
        let hy = u16::from_le_bytes(data[14..16].try_into().unwrap_or([0; 2])) as i32;
        let idx = u16::from_le_bytes(data[16..18].try_into().unwrap_or([0; 2])) as usize;
        let count = u16::from_le_bytes(data[18..20].try_into().unwrap_or([0; 2])) as usize;
        let need = (w * h * 4) as usize;
        let ok_meta = id != 0 && w > 0 && h > 0 && w <= 256 && h <= 256 && need <= 256 * 256 * 4;
        if ok_meta && count > 0 && count <= 256 && idx < count {
            let completed = {
                let entry = shape_frags.entry(id).or_insert_with(|| vec![None; count]);
                if entry.len() != count {
                    *entry = vec![None; count];
                }
                entry[idx] = Some(data[20..n].to_vec());
                if entry.iter().all(Option::is_some) {
                    let mut out = Vec::with_capacity(need);
                    for part in entry.iter().flatten() {
                        out.extend_from_slice(part);
                    }
                    out.truncate(need);
                    Some(out)
                } else {
                    None
                }
            };
            if let Some(bgra) = completed {
                if bgra.len() == need
                    && let Ok(mut m) = cursor_shapes.lock()
                {
                    if m.len() >= 64 {
                        m.clear();
                    }
                    m.insert(
                        id,
                        std::sync::Arc::new(display::CursorShape { w, h, hx, hy, bgra }),
                    );
                }
                shape_frags.remove(&id);
            }
            if shape_frags.len() > 64 {
                shape_frags.clear();
            }
        }
        return true;
    }
    if let Some((fx, fy, vis, shape, _cursor_scale, seq)) = parse_cursor_packet(data) {
        // `cursor_scale` (DPI/96 của máy chính) vẫn nằm trong gói để tương thích
        // giao thức, nhưng KHÔNG dùng để phóng con trỏ: hình con trỏ đã là điểm
        // ảnh vật lý, nhân thêm DPI là làm nó sai cỡ (xem DECISIONS D039).
        // Gói cũ/muộn (số thứ tự ≤ gói đã nhận) bị bỏ hẳn, không ghi đè trạng thái.
        if !seq_gate.accept(seq) {
            return true;
        }
        if let Ok(mut st) = cursor_state.lock() {
            *st = Some((fx, fy, vis, shape));
        }
        // Đánh thức luồng con trỏ NGAY, không chờ hết chu kỳ ngủ 1 ms: khi kéo
        // chuột qua lại, mỗi gói tới đều được áp ngay nên không cộng thêm trễ.
        display::nudge_cursor();
        return true;
    }
    false
}

/// Nhận gói con trỏ ở cổng riêng (`port+1`). Cổng này chỉ có vài gói nhỏ mỗi
/// giây nên gần như không bao giờ bị dồn, khác với cổng hình.
fn spawn_cursor_receiver(
    sock: UdpSocket,
    cursor_state: display::CursorState,
    cursor_shapes: display::CursorShapes,
    seq_gate: std::sync::Arc<CursorSeqGate>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    display_closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        boost_input_priority();
        let _timer = TimerGuard::new();
        let _ = sock.set_read_timeout(Some(Duration::from_millis(100)));
        let mut buf = [0u8; 65_536];
        let mut shape_frags: ShapeFrags = std::collections::HashMap::new();
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed)
                || display_closed.load(std::sync::atomic::Ordering::Relaxed)
            {
                break;
            }
            match sock.recv_from(&mut buf) {
                Ok((n, _)) if n > 0 => {
                    consume_cursor_datagram(
                        &buf[..n],
                        &cursor_state,
                        &cursor_shapes,
                        &mut shape_frags,
                        &seq_gate,
                    );
                }
                Ok(_) => {}
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(ref e) if matches!(e.raw_os_error(), Some(10040) | Some(10054)) => {}
                Err(_) => break,
            }
        }
    })
}

pub(crate) fn run_net_recv_capture(
    port: u16,
    seconds: u64,
    pin: &str,
    idle_seconds: u64,
    cancel: &std::sync::atomic::AtomicBool,
    low_latency: bool,
) -> Result<String, String> {
    let sock = UdpSocket::bind(("0.0.0.0", port)).map_err(|e| format!("bind UDP {port}: {e}"))?;
    run_net_recv_on_socket(sock, port, seconds, pin, idle_seconds, cancel, low_latency)
}

/// Đưa khung đã giải mã sang cửa sổ hiển thị. Không chờ: khung mới luôn ghi đè
/// khung cũ chưa vẽ (không bao giờ bỏ khung MỚI vì hàng đợi đầy).
fn push_decoded_frame(tx: &display::FramePublisher, frame: VideoFrame) {
    let (fw, fh) = (frame.meta.width, frame.meta.height);
    if let FramePayload::Cpu(nv12) = frame.payload
        && fw > 0
    {
        // Chỉ đưa vào khe chờ; số khung thực sự vẽ do chính vòng hiển thị đếm
        // (`DisplayHandle::displayed`), vì khe chờ có thể bị khung mới đè.
        let _ = tx.send(nv12, fw, fh);
    }
}

/// Hạn kết thúc phiên: `seconds == 0` nghĩa là KHÔNG giới hạn thời gian. Phiên
/// trong giao diện dùng 0 để chỉ dừng khi người dùng bấm Esc hoặc Dừng kết nối.
fn session_deadline(seconds: u64) -> Option<std::time::Instant> {
    (seconds > 0).then(|| std::time::Instant::now() + Duration::from_secs(seconds))
}

/// Chỉ tự dừng vì im lặng khi người gọi đặt `idle_seconds > 0`.
fn idle_expired(idle_seconds: u64, since_last_packet: Duration) -> bool {
    idle_seconds > 0 && since_last_packet > Duration::from_secs(idle_seconds)
}

/// Giữ độ phân giải đồng hồ hệ thống ở 1 ms trong lúc chạy (mặc định ~15,6 ms),
/// để `sleep(1–4 ms)` thật sự ngắn: con trỏ và vòng gửi phản hồi nhanh hơn.
struct TimerGuard;

impl TimerGuard {
    fn new() -> Self {
        unsafe {
            let _ = windows::Win32::Media::timeBeginPeriod(1);
        }
        Self
    }
}

impl Drop for TimerGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Media::timeEndPeriod(1);
        }
    }
}

/// Nâng ưu tiên luồng chuột/nhập lên mức cao nhất của tiến trình. Các luồng này
/// gần như luôn ngủ chờ gói/tín hiệu nên không chiếm CPU, nhưng khi CPU bận
/// (vừa mở trình duyệt, tải trang, nén khung...) chúng vẫn được lên lịch trước
/// luồng chụp/nén/vẽ — giảm độ trễ chuột và cú bấm. KHÔNG dùng cho luồng video.
pub(crate) fn boost_input_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

/// Nâng ưu tiên luồng video (giải mã, vẽ, gửi mạng) lên trên mức thường nhưng
/// dưới luồng chuột/nhập. Máy nhận yếu/đang bận: khung giải mã và Present
/// không bị luồng nền đẩy lùi, còn chuột/phím vẫn được ưu tiên cao nhất.
pub(crate) fn boost_video_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Ghi chẩn đoán luồng giải mã (exe không có console nên lỗi bị nuốt mất).
fn log_decode(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("TwinScreen-decode.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// Nhận UDP trên socket đã bind sẵn (server mở cổng ngay trong yêu cầu HTTP để
/// báo lỗi thật nếu cổng còn bị phiên cũ giữ).
///
/// Luồng nhận chỉ tháo gói/mã hoá, KHÔNG giải mã video: việc giải mã H.264 chạy ở
/// luồng riêng. Nhờ vậy gói vị trí/hình con trỏ (TSC1/TSC2) chen giữa hai khung
/// hình không phải xếp hàng sau một lần giải mã — con trỏ bám tay hơn hẳn, đồng
/// thời máy phụ dùng thêm một lõi CPU cho việc giải mã thay vì dồn vào một luồng.
pub(crate) fn run_net_recv_on_socket(
    sock: UdpSocket,
    port: u16,
    seconds: u64,
    pin: &str,
    idle_seconds: u64,
    cancel: &std::sync::atomic::AtomicBool,
    low_latency: bool,
) -> Result<String, String> {
    use std::sync::atomic::Ordering;
    let _awake = SessionAwakeGuard::new();
    let key = derive_session_key(pin.as_bytes()).map_err(|e| e.to_string())?;
    let cipher = SessionCipher::new(&key);
    set_recv_buffer(&sock);
    sock.set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(|e| format!("set_read_timeout: {e}"))?;
    let cursor_state: display::CursorState = std::sync::Arc::new(std::sync::Mutex::new(None));
    let cursor_shapes: display::CursorShapes =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    DISPLAY_CONNECTED.store(false, Ordering::Relaxed);
    let display = display::spawn_display(cursor_state.clone(), cursor_shapes.clone());
    // Dùng chung cho cả hai đường nhận con trỏ (cổng con trỏ và cổng hình) để
    // gói cũ tới muộn không ghi đè vị trí mới hơn.
    let cursor_seq_gate = std::sync::Arc::new(CursorSeqGate::default());
    // Cổng con trỏ RIÊNG (`port+1`): gói vị trí/hình con trỏ không còn xếp hàng
    // sau hàng trăm gói hình. Không mở được thì vẫn dùng đường cũ trên cổng hình.
    let cursor_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cursor_thread = match UdpSocket::bind(("0.0.0.0", port.wrapping_add(1))) {
        Ok(cs) => {
            set_recv_buffer(&cs);
            Some(spawn_cursor_receiver(
                cs,
                cursor_state.clone(),
                cursor_shapes.clone(),
                std::sync::Arc::clone(&cursor_seq_gate),
                std::sync::Arc::clone(&cursor_cancel),
                std::sync::Arc::clone(&display.closed),
            ))
        }
        Err(e) => {
            log_decode(&format!(
                "khong mo duoc cong con tro {}: {e}",
                port.wrapping_add(1)
            ));
            None
        }
    };
    let mut addr_sent = false;
    let mut packets: u32 = 0;
    let mut reassembled: u32 = 0;

    // Hàng đợi access unit, giữ ĐÚNG thứ tự phát. Thứ tự là điều kiện sống còn:
    // H.264 lấy khung trước làm tham chiếu, chỉ cần bỏ một khung là mọi khung sau
    // hỏng. Bản thử "luôn giải mã khung mới nhất" từng làm OpenH264 trả lỗi che
    // lỗi (Native 18) ở gần như mọi khung — đo được 7/134 khung ra hình.
    // Mỗi access unit kèm mốc thời gian tới (lúc ghép đủ gói) để đo độ trễ
    // phía máy nhận (hàng đợi + giải mã) và ghi vào log chẩn đoán.
    type AuQueue = (
        std::sync::Mutex<std::collections::VecDeque<(Vec<u8>, bool, std::time::Instant)>>,
        std::sync::Condvar,
    );
    let queue: std::sync::Arc<AuQueue> = std::sync::Arc::new((
        std::sync::Mutex::new(std::collections::VecDeque::new()),
        std::sync::Condvar::new(),
    ));
    // Hàng đợi đầy (máy phụ giải mã không kịp) thì buộc phải bỏ khung; bật cờ này
    // để xin máy chính phát IDR ngay thay vì chờ hết GOP 2 giây.
    let need_keyframe = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut last_kf_request = std::time::Instant::now() - Duration::from_secs(5);
    let stop_decode = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let decoded_counter = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    // Số khung THỰC SỰ đã vẽ ra cửa sổ (Present xong), do vòng hiển thị đếm.
    let displayed_counter = std::sync::Arc::clone(&display.displayed);
    let decode_error_count = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let decoder_name = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let decode_thread = {
        let queue = std::sync::Arc::clone(&queue);
        let need_keyframe = std::sync::Arc::clone(&need_keyframe);
        let stop = std::sync::Arc::clone(&stop_decode);
        let tx = display.tx.clone();
        let decoded_counter = std::sync::Arc::clone(&decoded_counter);
        let decode_error_count = std::sync::Arc::clone(&decode_error_count);
        let decoder_name = std::sync::Arc::clone(&decoder_name);
        std::thread::spawn(move || {
            let _timer = TimerGuard::new();
            crate::boost_video_priority();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut decoder = match H264Decoder::new(low_latency) {
                    Ok(d) => {
                        let name = d.backend_name().to_string();
                        log_decode(&format!("bo giai ma: {name}"));
                        if let Ok(mut n) = decoder_name.lock() {
                            *n = name;
                        }
                        Some(d)
                    }
                    Err(e) => {
                        log_decode(&format!("khong tao duoc bo giai ma: {e}"));
                        if let Ok(mut n) = decoder_name.lock() {
                            *n = format!("khong tao duoc: {e}");
                        }
                        None
                    }
                };
                // Đang chờ IDR sau khi có khung bị bỏ: giải mã tiếp P-frame lúc này
                // chỉ tạo hình rác, nên bỏ cho tới khung khoá.
                let mut skipping = false;
                let mut consecutive_errors: u32 = 0;
                // Số gói liên tiếp bộ giải mã GPU nhận vào mà KHÔNG trả khung nào
                // (Ok(None), không báo lỗi). Trước đây chỉ đổi sang phần mềm khi
                // có lỗi; driver trả rỗng mãi thì máy phụ đứng ở "chưa giải mã
                // được khung nào (lỗi giải mã: 0)" vô hạn.
                let mut silent_no_output: u32 = 0;
                // Mốc bắt đầu chuỗi gói GPU nhận vào mà không trả khung nào. Dùng
                // thêm giới hạn thời gian để không kẹt mãi nếu bộ giải mã chỉ được
                // gọi thưa (những khung khác bị bỏ khi đang chờ IDR).
                let mut hw_silent_since: Option<std::time::Instant> = None;
                // Độ trễ phía máy nhận (từ lúc ghép đủ gói tới lúc giải mã xong),
                // ghi trung bình mỗi 120 khung để biết chặng nào đang chậm.
                let mut lat_sum_us: u64 = 0;
                let mut lat_n: u32 = 0;
                // Thời gian riêng của lời gọi giải mã (gồm tải khung GPU về CPU),
                // để log máy phụ cho biết nút thắt nằm ở giải mã hay ở vẽ.
                let mut dec_sum_us: u64 = 0;
                let mut dec_max_us: u64 = 0;
                let mut dec_n: u32 = 0;
                loop {
                    let au = {
                        let (lock, cv) = &*queue;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        loop {
                            if stop.load(Ordering::Relaxed) {
                                break None;
                            }
                            if let Some(item) = guard.pop_front() {
                                break Some(item);
                            }
                            guard = match cv.wait_timeout(guard, Duration::from_millis(100)) {
                                Ok((g, _)) => g,
                                Err(p) => p.into_inner().0,
                            };
                        }
                    };
                    let Some((bytes, keyframe, arrived)) = au else {
                        break;
                    };
                    // Trả các bộ đệm NV12 đã vẽ xong cho bộ giải mã dùng lại.
                    if let Some(dec) = decoder.as_mut() {
                        while let Some(buf) = tx.take_spare() {
                            dec.recycle_buffer(buf);
                        }
                    }
                    // Chỉ chờ IDR khi vừa đổi sang bộ giải mã phần mềm (cần bắt
                    // đầu chuỗi tham chiếu mới). Tràn hàng đợi KHÔNG bỏ cả chuỗi
                    // nữa: vẫn giải mã tiếp để hình chạy, IDR sẽ tới theo yêu cầu
                    // giới hạn 1 lần/giây.
                    if keyframe {
                        need_keyframe.store(false, Ordering::Relaxed);
                    }
                    if skipping {
                        if !keyframe {
                            continue;
                        }
                        log_decode("da nhan IDR, giai ma tiep");
                        skipping = false;
                    }
                    let dp = twinscreen_platform::EncodedPacket {
                        meta: FrameMeta {
                            cursor_x: 0,
                            cursor_y: 0,
                            cursor_visible: false,
                            output_origin_x: 0,
                            output_origin_y: 0,
                            width: 0,
                            height: 0,
                            timestamp_100ns: 0,
                            keyframe: false,
                        },
                        bytes,
                    };
                    let mut switch_to_software = false;
                    if let Some(dec) = decoder.as_mut() {
                        let is_hw = dec.is_hardware();
                        let dec_t0 = std::time::Instant::now();
                        let dec_res = dec.decode(&dp);
                        let dec_us = dec_t0.elapsed().as_micros() as u64;
                        dec_sum_us += dec_us;
                        dec_max_us = dec_max_us.max(dec_us);
                        dec_n += 1;
                        match dec_res {
                            Ok(Some(frame)) => {
                                consecutive_errors = 0;
                                silent_no_output = 0;
                                hw_silent_since = None;
                                let (dw, dh) = (frame.meta.width, frame.meta.height);
                                if decoded_counter.fetch_add(1, Ordering::Relaxed) == 0 {
                                    log_decode(&format!("da giai ma khung dau tien ({dw}x{dh})"));
                                }
                                push_decoded_frame(&tx, frame);
                                let wait_us = arrived.elapsed().as_micros() as u64;
                                lat_sum_us += wait_us;
                                lat_n += 1;
                                if lat_n >= 120 {
                                    log_decode(&format!(
                                        "do tre may nhan (ghep du goi -> giai ma xong): trung binh {:.1} ms, gan nhat {:.1} ms; giai ma trung binh {:.1} ms, cao nhat {:.1} ms",
                                        lat_sum_us as f32 / lat_n as f32 / 1000.0,
                                        wait_us as f32 / 1000.0,
                                        dec_sum_us as f32 / dec_n.max(1) as f32 / 1000.0,
                                        dec_max_us as f32 / 1000.0
                                    ));
                                    lat_sum_us = 0;
                                    lat_n = 0;
                                    dec_sum_us = 0;
                                    dec_max_us = 0;
                                    dec_n = 0;
                                }
                            }
                            Ok(None) => {
                                consecutive_errors = 0;
                                if is_hw {
                                    silent_no_output += 1;
                                    let started = *hw_silent_since
                                        .get_or_insert_with(std::time::Instant::now);
                                    let waited = started.elapsed();
                                    if silent_no_output >= 12
                                        || waited >= Duration::from_millis(1500)
                                    {
                                        log_decode(&format!(
                                            "bo giai ma GPU khong xuat khung nao sau {} goi / {:.1}s, chuyen sang phan mem",
                                            silent_no_output,
                                            waited.as_secs_f32()
                                        ));
                                        switch_to_software = true;
                                        silent_no_output = 0;
                                        hw_silent_since = None;
                                    }
                                }
                            }
                            Err(e) => {
                                // Ghi vài lỗi đầu để chẩn đoán trên máy thật (exe không có console).
                                let n = decode_error_count.fetch_add(1, Ordering::Relaxed) + 1;
                                if n <= 5 || n.is_multiple_of(120) {
                                    log_decode(&format!("loi giai ma #{n}: {e}"));
                                }
                                consecutive_errors += 1;
                                // Lỗi liên tiếp dù chỉ vài khung (mất mảnh làm chuỗi
                                // tham chiếu hỏng): xin máy chính phát IDR ngay thay vì
                                // để hình rác kéo dài tới keyframe định kỳ.
                                if consecutive_errors >= 3 {
                                    need_keyframe.store(true, Ordering::Relaxed);
                                }
                                // Lỗi kéo dài (chuỗi tham chiếu đã hỏng): tạm ngừng
                                // giải mã P-frame để khỏi hiện hình rác/nhiễu, chỉ
                                // giải mã lại từ IDR kế tiếp (đã xin gấp ở trên).
                                if consecutive_errors >= 5 && !skipping {
                                    skipping = true;
                                    log_decode(
                                        "loi giai ma lien tiep, cho IDR de hinh sach tro lai",
                                    );
                                }
                                if consecutive_errors >= 20 && is_hw {
                                    // DXVA lỗi liên tục (driver/GPU trục trặc): lùi về
                                    // bộ giải mã phần mềm và xin IDR thay vì để hình
                                    // đứng im.
                                    switch_to_software = true;
                                    consecutive_errors = 0;
                                    silent_no_output = 0;
                                    hw_silent_since = None;
                                }
                            }
                        }
                        if !switch_to_software {
                            for _ in 0..16 {
                                match dec.drain_latest() {
                                    Ok(Some(extra)) => {
                                        decoded_counter.fetch_add(1, Ordering::Relaxed);
                                        push_decoded_frame(&tx, extra);
                                    }
                                    _ => break,
                                }
                            }
                        }
                    }
                    if switch_to_software {
                        log_decode("chuyen sang bo giai ma phan mem du phong");
                        decoder = match H264Decoder::new_software(low_latency) {
                            Ok(d) => {
                                let name = d.backend_name().to_string();
                                log_decode(&format!("bo giai ma du phong: {name}"));
                                if let Ok(mut n) = decoder_name.lock() {
                                    *n = name;
                                }
                                Some(d)
                            }
                            Err(e) => {
                                log_decode(&format!("khong tao duoc bo giai ma phan mem: {e}"));
                                if let Ok(mut n) = decoder_name.lock() {
                                    *n = format!("khong tao duoc phan mem: {e}");
                                }
                                None
                            }
                        };
                        need_keyframe.store(true, Ordering::Relaxed);
                        skipping = true;
                        continue;
                    }
                }
            }));
            if outcome.is_err() {
                log_decode("PANIC trong luong giai ma");
            }
            log_decode(&format!(
                "luong giai ma ket thuc: decoded={}",
                decoded_counter.load(Ordering::Relaxed)
            ));
            // Thả bản sao kênh hiển thị để cửa sổ biết phiên đã dừng.
            drop(tx);
        })
    };

    // Giữ chẩn đoán ngắn để biết kết nối tắc ở đâu: chưa nhận gói / sai PIN /
    // đã mã hoá nhưng chưa giải mã được / đã có hình.
    log_decode(&format!(
        "bat dau nghe UDP {port} (TwinScreen v{})",
        env!("CARGO_PKG_VERSION")
    ));
    // Đệm nhận tối đa của một datagram UDP (65507 byte). Gói hình bị giới hạn
    // 1200 byte, nhưng gói hình con trỏ TSC2 có thể lớn hơn nếu một máy khác
    // gửi chưa chia mảnh; đệm nhỏ từng gây lỗi WSAEMSGSIZE (10040).
    let mut buf = vec![0u8; 65_536];
    // Ghép các mảnh TSC2 theo shape_id (mỗi mảnh ≤ 1000 byte để vừa MTU).
    let mut shape_frags: std::collections::HashMap<u32, Vec<Option<Vec<u8>>>> =
        std::collections::HashMap::new();
    // `seconds == 0` = KHÔNG giới hạn thời gian (phiên thật trong giao diện). Trước
    // đây mặc định 600 giây nên cứ khoảng 10 phút là phiên tự dừng, đúng lỗi
    // "để một lúc không thao tác là cửa sổ hình tự thoát".
    let deadline = session_deadline(seconds);
    let mut last_packet = std::time::Instant::now();
    let mut ended_reason = "hết thời gian nghe";
    let mut reasm = Reassembler::new(60);
    let mut peer: Option<std::net::SocketAddr> = None;
    let mut ack_count: u32 = 0;
    let mut last_ack = std::time::Instant::now() - Duration::from_secs(5);
    let mut raw_packets: u32 = 0;
    let mut parse_fail: u32 = 0;
    let mut decrypt_fail: u32 = 0;
    let mut first_packet_logged = false;
    let started_at = std::time::Instant::now();
    let mut last_hint = std::time::Instant::now();
    let mut last_diag = std::time::Instant::now();
    // Đo mất mảnh UDP + gửi phản hồi TSFB về máy gửi mỗi ~0,25 giây để nó tự
    // điều tiết bitrate/fps theo tình trạng thật của máy nhận. Trước đây 0,5 s:
    // WiFi nghẽn kéo dài thêm nửa giây ở mức cũ là video/chuột còn trễ thêm.
    let mut loss_window = twinscreen_netcore::PacketLossWindow::new();
    let mut last_feedback_at = std::time::Instant::now();
    let mut prev_reassembled: u32 = 0;
    let mut prev_decoded: u32 = 0;
    let mut prev_displayed: u32 = 0;
    let mut queue_drops: u32 = 0;
    let mut prev_queue_drops: u32 = 0;
    let mut feedback_video_started = false;
    let mut last_overflow_log = std::time::Instant::now() - Duration::from_secs(5);
    // Hàng đợi giải mã tối đa 2 access unit (~33 ms @60fps): đủ hấp thụ một
    // cụm khung tới dồn dập nhưng không giữ khung cũ quá lâu làm tăng độ trễ
    // hiển thị; bộ giải mã GPU 1080p chỉ ~1,5 ms/khung nên hàng đợi luôn được
    // rút cạn ngay. (3 khung trước đây cho độ trễ hàng đợi tới 50 ms.)
    const AU_QUEUE_MAX: usize = 3;
    while deadline.is_none_or(|d| std::time::Instant::now() < d) {
        if display.closed.load(Ordering::Relaxed) {
            ended_reason = "đã đóng cửa sổ hình";
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            ended_reason = "đã dừng nghe theo yêu cầu";
            break;
        }
        // `idle_seconds == 0` = không bao giờ tự dừng vì im lặng. Chỉ được dừng khi
        // người dùng bấm Esc ở cửa sổ hình hoặc bấm Dừng kết nối ở máy chính.
        if idle_expired(idle_seconds, last_packet.elapsed()) {
            ended_reason = "không thấy gói nào lâu, tự dừng nghe";
            break;
        }
        // Cập nhật lý do đang chờ cho giao diện thay vì để "Đang kết nối..." im lặng.
        if !display.rendered.load(Ordering::Relaxed) {
            if last_diag.elapsed() >= Duration::from_secs(5)
                && started_at.elapsed() >= Duration::from_secs(5)
            {
                last_diag = std::time::Instant::now();
                let backend = decoder_name.lock().map(|s| s.clone()).unwrap_or_default();
                let queue_len = queue.0.lock().map(|q| q.len()).unwrap_or(0);
                log_decode(&format!(
                    "chan doan: raw={raw_packets}; hop_le={packets}; sai_khoa={decrypt_fail}; sai_dinh_dang={parse_fail}; ghep={reassembled}; giai_ma={}; da_ve={}; hang_doi={queue_len}; loi_giai_ma={}; decoder={backend}",
                    decoded_counter.load(Ordering::Relaxed),
                    displayed_counter.load(Ordering::Relaxed),
                    decode_error_count.load(Ordering::Relaxed),
                ));
            }
            if last_hint.elapsed() >= Duration::from_millis(1000)
                && started_at.elapsed() >= Duration::from_secs(5)
            {
                last_hint = std::time::Instant::now();
                let dec = decoded_counter.load(Ordering::Relaxed);
                let disp = displayed_counter.load(Ordering::Relaxed);
                let errs = decode_error_count.load(Ordering::Relaxed);
                if raw_packets == 0 {
                    crate::server::set_listen_text(&format!(
                        "ĐANG NGHE cổng {port}... chưa nhận gói nào từ máy chính (kiểm tra IP máy phụ nhập ở máy chính, cùng Wi-Fi/LAN và tường lửa UDP {port} + {}).",
                        port.wrapping_add(1)
                    ));
                } else if decrypt_fail > 0 && reassembled == 0 {
                    crate::server::set_listen_text(&format!(
                        "ĐANG NGHE cổng {port}... có {decrypt_fail} gói tới nhưng không giải mã được: sai mã PIN. PIN đổi mỗi lần mở app — nhập lại PIN đang hiện ở ô “Mã PIN của máy này” vào máy chính."
                    ));
                } else if dec == 0 {
                    let backend = decoder_name.lock().map(|s| s.clone()).unwrap_or_default();
                    crate::server::set_listen_text(&format!(
                        "ĐANG NGHE cổng {port}... đã nhận {raw_packets} gói, ghép được {reassembled} khung nhưng chưa giải mã được khung nào (bộ giải mã: {backend}; lỗi giải mã: {errs}). Trên máy phụ xem %TEMP%\\TwinScreen-decode.log; thử đổi “Bộ giải mã ở máy nhận” sang bộ còn lại rồi kết nối lại."
                    ));
                } else {
                    crate::server::set_listen_text(&format!(
                        "ĐANG NGHE cổng {port}... đã giải mã {dec} khung nhưng chưa vẽ được ra cửa sổ hình (đã gửi {disp} khung tới cửa sổ). Trên máy phụ xem %TEMP%\\TwinScreen-display.log."
                    ));
                }
            }
        }
        // Chỉ báo "kết nối thành công" khi khung hình ĐÃ VẼ ra cửa sổ thật, rồi
        // gửi xác nhận về máy chính (TSAK) để máy chính cũng báo đúng trạng thái.
        if display.rendered.load(Ordering::Relaxed) {
            if !DISPLAY_CONNECTED.load(Ordering::Relaxed) {
                DISPLAY_CONNECTED.store(true, Ordering::Relaxed);
            }
            if let Some(p) = peer
                && ack_count < 8
                && last_ack.elapsed() >= Duration::from_millis(700)
            {
                let _ = sock.send_to(b"TSAK", p);
                last_ack = std::time::Instant::now();
                ack_count += 1;
            }
        }
        // Phản hồi cho máy gửi mỗi ~0,25 giây: mất gói, hàng đợi, khung bỏ, fps vẽ.
        // Máy gửi dựa vào đây để tự hạ/nâng bitrate và fps.
        if last_feedback_at.elapsed() >= Duration::from_millis(250) {
            let interval_ms = last_feedback_at.elapsed().as_millis().clamp(1, 60_000) as u32;
            last_feedback_at = std::time::Instant::now();
            let sample = loss_window.take();
            if feedback_video_started && let Some(p) = peer {
                let dec_now = decoded_counter.load(Ordering::Relaxed);
                let disp_now = displayed_counter.load(Ordering::Relaxed);
                let frames_ok = reassembled.saturating_sub(prev_reassembled);
                let decoded_delta = dec_now.saturating_sub(prev_decoded);
                let displayed_delta = disp_now.saturating_sub(prev_displayed);
                let drops_delta = queue_drops.saturating_sub(prev_queue_drops);
                let fps_x10 = ((u64::from(displayed_delta) * 10_000 / u64::from(interval_ms))
                    .min(u64::from(u16::MAX))) as u16;
                let qlen = queue.0.lock().map(|q| q.len()).unwrap_or(0);
                let fb = twinscreen_netcore::RecvFeedback {
                    loss_permille: sample.loss_permille,
                    queue_len: qlen.min(u16::MAX as usize) as u16,
                    queue_drops: drops_delta.min(u32::from(u16::MAX)) as u16,
                    frames_ok,
                    decoded: decoded_delta,
                    displayed: displayed_delta,
                    fps_x10,
                };
                let _ = sock.send_to(&twinscreen_netcore::encode_feedback(&fb), p);
                prev_reassembled = reassembled;
                prev_decoded = dec_now;
                prev_displayed = disp_now;
                prev_queue_drops = queue_drops;
            }
        }
        // Hàng đợi giải mã tràn: xin máy chính phát IDR, tối đa 1 lần/2 giây.
        // Không xin dồn dập (gây bão IDR làm nghẽn thêm rồi lại tràn vòng lặp).
        if need_keyframe.load(Ordering::Relaxed)
            && let Some(p) = peer
            && last_kf_request.elapsed() >= Duration::from_secs(2)
        {
            let _ = sock.send_to(b"TKRQ", p);
            last_kf_request = std::time::Instant::now();
        }
        match sock.recv_from(&mut buf) {
            Ok((n, addr)) => {
                last_packet = std::time::Instant::now();
                // Máy chính bấm "Dừng kết nối" / đóng cửa sổ / đóng ứng dụng: TSST
                // báo dừng phiên ngay để cửa sổ hình tự đóng thay vì đứng im.
                // Chỉ nhận từ đúng máy chính đã gửi hình (nếu đã biết địa chỉ).
                if n >= 4 && &buf[..4] == b"TSST" {
                    if peer.is_none_or(|p| p.ip() == addr.ip()) {
                        ended_reason = "máy chính đã dừng kết nối";
                        break;
                    }
                    continue;
                }
                raw_packets += 1;
                if !first_packet_logged {
                    first_packet_logged = true;
                    log_decode(&format!("da nhan goi dau tien tu {addr}"));
                }
                peer = Some(addr);
                if !addr_sent {
                    addr_sent = true;
                    let _ = display
                        .addr_tx
                        .send(std::net::SocketAddr::new(addr.ip(), 9998));
                }
                if consume_cursor_datagram(
                    &buf[..n],
                    &cursor_state,
                    &cursor_shapes,
                    &mut shape_frags,
                    &cursor_seq_gate,
                ) {
                    continue;
                }
                let Ok(pkt) = parse_udp_packet(&buf[..n]) else {
                    parse_fail += 1;
                    continue;
                };
                packets += 1;
                let nonce = nonce_from_packet(
                    pkt.header.session_id,
                    pkt.header.frame_id,
                    pkt.header.frag_index,
                );
                let Ok(pt) = cipher.decrypt(&nonce, &[], &pkt.payload) else {
                    decrypt_fail += 1;
                    if decrypt_fail <= 3 || decrypt_fail.is_multiple_of(240) {
                        log_decode(&format!(
                            "khong giai ma duoc goi #{decrypt_fail} (sai PIN hoac khac khoa)"
                        ));
                    }
                    continue;
                };
                let dec_pkt = UdpPacket {
                    header: pkt.header,
                    payload: pt,
                };
                feedback_video_started = true;
                loss_window.on_packet(
                    dec_pkt.header.frame_id,
                    dec_pkt.header.frag_index,
                    dec_pkt.header.frag_count,
                );
                if let Some(f) = reasm.push_packet(&dec_pkt) {
                    reassembled += 1;
                    // Tự nhận IDR từ bitstream, không chỉ tin cờ gói UDP: nếu máy gửi
                    // phiên bản cũ không đánh dấu keyframe đúng, máy nhận vẫn giải mã
                    // tiếp được thay vì kẹt xin IDR (TKRQ) mãi mà không vẽ hình.
                    let keyframe = f.keyframe || twinscreen_platform::h264_contains_idr(&f.payload);
                    let mut overflowed = false;
                    if let Ok(mut q) = queue.0.lock() {
                        // Hàng đợi đầy: chỉ bỏ khung CŨ NHẤT rồi vẫn giải mã tiếp
                        // khung mới (trước đây xoá cả hàng đợi rồi chờ IDR nên
                        // hình đứng im hàng giây). IDR được xin tối đa 1 lần/giây
                        // để chuỗi tham chiếu sớm lành lại.
                        overflowed = push_bounded_au(
                            &mut q,
                            (f.payload, keyframe, std::time::Instant::now()),
                            AU_QUEUE_MAX,
                        );
                    }
                    if overflowed {
                        queue_drops = queue_drops.saturating_add(1);
                        need_keyframe.store(true, Ordering::Relaxed);
                        if last_overflow_log.elapsed() >= Duration::from_secs(1) {
                            last_overflow_log = std::time::Instant::now();
                            log_decode(&format!(
                                "hang doi giai ma day: bo khung cu (tong {queue_drops}), xin IDR toi da 1 lan/giay"
                            ));
                        }
                    }
                    queue.1.notify_one();
                }
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            // WSAEMSGSIZE (10040): datagram lớn hơn đệm — bỏ gói và nghe tiếp,
            // không được làm sập cả phiên chỉ vì một gói lạ.
            // WSAECONNRESET (10054): UDP nhận ICMP "cổng đích không mở" (thường
            // là gói xác nhận gửi tới máy chính vừa dừng) — cũng chỉ bỏ qua.
            Err(ref e) if matches!(e.raw_os_error(), Some(10040) | Some(10054)) => continue,
            Err(e) => {
                stop_decode.store(true, Ordering::Relaxed);
                queue.1.notify_all();
                let _ = decode_thread.join();
                cursor_cancel.store(true, Ordering::Relaxed);
                if let Some(t) = cursor_thread {
                    let _ = t.join();
                }
                return Err(format!("recv UDP: {e}"));
            }
        }
    }
    stop_decode.store(true, Ordering::Relaxed);
    queue.1.notify_all();
    let _ = decode_thread.join();
    cursor_cancel.store(true, Ordering::Relaxed);
    if let Some(t) = cursor_thread {
        let _ = t.join();
    }
    // Báo máy chính dừng phiên (bấm Dừng kết nối / đóng cửa sổ hình / lỗi):
    // trước đây máy chính không hề biết, vẫn chụp-nén-gửi mãi và báo "đã kết
    // nối", nên lần kết nối sau bị chồng lên phiên cũ.
    if let Some(p) = peer {
        send_stop_notice(&sock, &p.to_string());
    }
    drop(display.tx);
    log_decode(&format!(
        "ket thuc nghe: ly_do={ended_reason}; raw={raw_packets}; hop_le={packets}; sai_khoa={decrypt_fail}; sai_dinh_dang={parse_fail}; ghep={reassembled}; giai_ma={}; da_ve={}",
        decoded_counter.load(Ordering::Relaxed),
        displayed_counter.load(Ordering::Relaxed),
    ));
    Ok(format!(
        "Nghe UDP cổng {port}: packets={packets}, reassembled={reassembled}, decoded={}, displayed={}, kết thúc: {ended_reason}",
        decoded_counter.load(Ordering::Relaxed),
        displayed_counter.load(Ordering::Relaxed),
    ))
}

fn run_net_recv_mode(args: &[String]) -> Result<(), String> {
    let port: u16 = get_arg(args, "--port")
        .and_then(|s| s.parse().ok())
        .unwrap_or(9999);
    let recv_cancel = std::sync::atomic::AtomicBool::new(false);
    let summary = run_net_recv_capture(
        port,
        30,
        "twinscreen-loopback-test-secret",
        30,
        &recv_cancel,
        args.iter().any(|a| a == "--low-latency"),
    )?;
    println!("{summary}");
    Ok(())
}

fn scale_bgra(bgra: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh - 1);
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw - 1);
            let si = ((sy * sw + sx) * 4) as usize;
            let di = ((y * dw + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&bgra[si..si + 4]);
        }
    }
    out
}

fn spawn_input_listener(
    origin_state: std::sync::Arc<std::sync::Mutex<(i32, i32, f32, f32)>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    std::thread::spawn(move || {
        boost_input_priority();
        // Cổng 9998 có thể còn bị luồng của phiên trước giữ vài trăm ms: thử lại
        // thay vì bỏ luôn, nếu không phiên mới mất điều khiển chuột.
        let mut bound = None;
        for _ in 0..40 {
            match UdpSocket::bind("0.0.0.0:9998") {
                Ok(s) => {
                    bound = Some(s);
                    break;
                }
                Err(_) => {
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        let sock = match bound {
            Some(s) => s,
            None => return,
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
        let mut buf = [0u8; 64];
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let Ok((n, _)) = sock.recv_from(&mut buf) else {
                continue;
            };
            if n < 13 || &buf[..4] != b"TSIN" {
                continue;
            }
            let kind = buf[4];
            let a = i32::from_le_bytes(buf[5..9].try_into().unwrap_or([0; 4]));
            let b = i32::from_le_bytes(buf[9..13].try_into().unwrap_or([0; 4]));
            // Bỏ hẳn việc ghi file cho từng sự kiện: mỗi cú bấm phải mở/ghi/đóng
            // file ngay trên đường nóng, cộng thêm vài ms vào cú bấm.
            inject_input(kind, a, b, &origin_state);
        }
    });
}

#[allow(clippy::too_many_lines)]
fn inject_input(kind: u8, a: i32, b: i32, origin_state: &std::sync::Mutex<(i32, i32, f32, f32)>) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY, mouse_event,
    };

    let (ox, oy, ow, oh) = match origin_state.lock() {
        Ok(g) => *g,
        Err(p) => *p.into_inner(),
    };

    let mut input = INPUT::default();
    let mut events: [INPUT; 2] = [INPUT::default(), INPUT::default()];
    let mut n_events = 1usize;
    match kind {
        0..=6 => {
            let fx = f32::from_bits(a as u32);
            let fy = f32::from_bits(b as u32);
            // Điểm đến tuyệt đối trên desktop ảo của máy gửi.
            let tx = (ox as f32 + fx * ow).round() as i32;
            let ty = (oy as f32 + fy * oh).round() as i32;
            // Di chuyển bằng SetCursorPos (nhanh, chạy được ở mọi môi trường).
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(tx, ty) };
            if kind == 0 {
                return;
            }
            let flags = match kind {
                1 => MOUSEEVENTF_LEFTDOWN,
                2 => MOUSEEVENTF_LEFTUP,
                3 => MOUSEEVENTF_RIGHTDOWN,
                4 => MOUSEEVENTF_RIGHTUP,
                5 => MOUSEEVENTF_MIDDLEDOWN,
                _ => MOUSEEVENTF_MIDDLEUP,
            };
            // Kèm một sự kiện MOVE tuyệt đối ngay trước cú bấm để click chắc chắn
            // rơi đúng chỗ kể cả khi SetCursorPos bị chặn. Bắt buộc phải có cả
            // MOUSEEVENTF_MOVE, thiếu cờ này Windows bỏ qua toạ độ.
            let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
            let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
            let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
            let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
            let nx = i32::try_from((i64::from(tx - vx) * 65535) / i64::from((vw - 1).max(1)))
                .unwrap_or(0);
            let ny = i32::try_from((i64::from(ty - vy) * 65535) / i64::from((vh - 1).max(1)))
                .unwrap_or(0);
            events[0].r#type = INPUT_MOUSE;
            events[0].Anonymous.mi = MOUSEINPUT {
                dx: nx.clamp(0, 65535),
                dy: ny.clamp(0, 65535),
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                time: 0,
                dwExtraInfo: 0,
            };
            events[1].r#type = INPUT_MOUSE;
            events[1].Anonymous.mi = MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            };
            n_events = 2;
        }
        7 => {
            input.r#type = INPUT_MOUSE;
            input.Anonymous.mi = MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: a as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            };
        }
        _ => {
            let mut flags = if kind == 9 {
                KEYEVENTF_KEYUP
            } else {
                windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS(0)
            };
            if b != 0 {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki = KEYBDINPUT {
                wVk: VIRTUAL_KEY(a as u16),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            };
        }
    }
    if n_events == 1 {
        events[0] = input;
    }
    let sent = unsafe { SendInput(&events[..n_events], std::mem::size_of::<INPUT>() as i32) };
    // Chỉ ghi log khi thất bại: ghi thành công cho từng sự kiện cũng nằm trên
    // đường nóng của chuột/phím.
    if sent == 0 {
        // Dự phòng: mouse_event cũ nhưng một số môi trường chỉ chấp nhận nó.
        if (0..=7).contains(&kind) {
            let flags = match kind {
                0 => MOUSE_EVENT_FLAGS(0),
                1 => MOUSEEVENTF_LEFTDOWN,
                2 => MOUSEEVENTF_LEFTUP,
                3 => MOUSEEVENTF_RIGHTDOWN,
                4 => MOUSEEVENTF_RIGHTUP,
                5 => MOUSEEVENTF_MIDDLEDOWN,
                6 => MOUSEEVENTF_MIDDLEUP,
                _ => MOUSEEVENTF_WHEEL,
            };
            let data = if kind == 7 { a } else { 0 };
            unsafe { mouse_event(flags, 0, 0, data, 0) };
        }
        use std::io::Write;
        let err = unsafe { windows::Win32::Foundation::GetLastError() };
        let path = std::env::temp_dir().join("TwinScreen-input.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
        {
            let _ = writeln!(f, "SendInput THAT BAI kind={kind} err={err:?}");
        }
    }
}

/// Ảnh con trỏ thật của máy chính (BGRA + điểm nóng), trích bằng GDI.
struct CursorImage {
    w: u16,
    h: u16,
    hx: u16,
    hy: u16,
    bgra: Vec<u8>,
}

/// Đọc một giá trị DWORD trong `HKCU` (không ghi log/không ném lỗi).
fn reg_dword_hkcu(subkey: &str, value: &str) -> Option<u32> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    fn wide(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }
    let sk = wide(subkey);
    let va = wide(value);
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let st = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(sk.as_ptr()),
            windows::core::PCWSTR(va.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if st.0 == 0 && size == 4 {
        Some(data)
    } else {
        None
    }
}

/// Cỡ con trỏ THẬT đang hiển thị trên máy chính (pixel): Windows 11 phóng con
/// trỏ hệ thống theo `Control Panel\Cursors\CursorBaseSize` và tỉ lệ DPI, trong
/// khi bitmap gốc `GetCursorInfo` vẫn chỉ 32×32. Bỏ qua giá trị vô lý; thiếu thì
/// quay về `SM_CXCURSOR`.
fn cursor_size_from(base_reg: Option<u32>, sm_cx: u32, dpi: u32) -> u32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    match base_reg.filter(|v| (8..=512).contains(v)) {
        // CursorBaseSize là cỡ logic; Windows phóng thêm theo DPI.
        Some(base) => ((base as f64) * (dpi as f64) / 96.0)
            .round()
            .clamp(8.0, 512.0) as u32,
        // Thiếu khoá: SM_CXCURSOR đã là pixel vật lý theo DPI hiện hành, không
        // nhân DPI thêm lần nữa.
        None => sm_cx.clamp(8, 512),
    }
}

fn cursor_display_size() -> u32 {
    let base = reg_dword_hkcu("Control Panel\\Cursors", "CursorBaseSize");
    let sm_cx = unsafe { GetSystemMetrics(SM_CXCURSOR) }.max(8) as u32;
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() };
    cursor_size_from(base, sm_cx, dpi)
}

/// Vẽ `HCURSOR` lên nền đặc `(B,G,R)` ở đúng cỡ hiển thị, trả ảnh BGRA
/// top-down. Dùng GDI `DrawIconEx` để Windows tự nội suy đúng như con trỏ thật
/// (kể cả con trỏ đơn sắc/AND-XOR hay con trỏ màu 32bpp).
fn render_cursor_on_color(
    hcursor: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
    size: u32,
    bg: [u8; 3],
) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx};

    let d = size as i32;
    let hdc = unsafe { GetDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: d,
            biHeight: -d,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: size * size * 4,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bmp = match unsafe { CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) } {
        Ok(b) if !bits.is_null() => b,
        Ok(b) => {
            unsafe {
                let _ = DeleteObject(b);
                let _ = ReleaseDC(None, hdc);
            }
            return None;
        }
        Err(_) => {
            let _ = unsafe { ReleaseDC(None, hdc) };
            return None;
        }
    };
    let len = (size as usize) * (size as usize) * 4;
    let px = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), len) };
    for p in px.as_chunks_mut::<4>().0 {
        p[0] = bg[0];
        p[1] = bg[1];
        p[2] = bg[2];
        p[3] = 255;
    }
    let memdc = unsafe { CreateCompatibleDC(hdc) };
    if memdc.is_invalid() {
        unsafe {
            let _ = DeleteObject(bmp);
            let _ = ReleaseDC(None, hdc);
        }
        return None;
    }
    let old = unsafe { SelectObject(memdc, bmp) };
    let ok = unsafe { DrawIconEx(memdc, 0, 0, hcursor, d, d, 0, None, DI_NORMAL) }.is_ok();
    unsafe {
        let _ = SelectObject(memdc, old);
        let _ = DeleteDC(memdc);
    }
    let out = px.to_vec();
    unsafe {
        let _ = DeleteObject(bmp);
        let _ = ReleaseDC(None, hdc);
    }
    ok.then_some(out)
}

/// Từ hai ảnh vẽ trên nền đen và trắng suy ra BGRA thẳng (màu gốc + alpha):
/// `O_den = C * (A/255)`, `O_trang - O_den = 255 - A`.
///
/// Điểm ảnh XOR (kiểu con trỏ chữ I của Windows: trên nền đen ra trắng, trên
/// nền trắng ra đen) không thể biểu diễn bằng alpha thường — trước đây nó bị
/// đổi thành trắng đục nên chữ I thành vệt trắng, trên trang trắng mất hẳn
/// gạch ngang dưới và không có viền đen. Ở đây: lõi XOR vẽ trắng đục, tô thêm
/// viền đen 1 điểm ảnh quanh lõi (4/8 hướng) để con trỏ chữ I có viền đen rõ
/// và giữ đủ thanh ngang trên/dưới trên mọi nền.
fn derive_cursor_bgra(black: &[u8], white: &[u8], w: u32, h: u32) -> Vec<u8> {
    let total = (w as usize).saturating_mul(h as usize);
    let n = (black.len().min(white.len()) / 4).min(total);
    let mut out = vec![0u8; n * 4];
    let mut invert = vec![false; n];
    for (i, inv) in invert.iter_mut().enumerate().take(n) {
        let p = i * 4;
        let diff = ((white[p] as f32 - black[p] as f32)
            + (white[p + 1] as f32 - black[p + 1] as f32)
            + (white[p + 2] as f32 - black[p + 2] as f32))
            / 3.0;
        if diff < -48.0 {
            // XOR: đen→trắng, trắng→đen. Lõi trắng đục, viền tô ở bước sau.
            *inv = true;
            out[p] = 255;
            out[p + 1] = 255;
            out[p + 2] = 255;
            out[p + 3] = 255;
            continue;
        }
        let a = (255.0 - diff).round().clamp(0.0, 255.0) as u8;
        if a == 0 {
            continue;
        }
        let k = 255.0 / a as f32;
        for c in 0..3 {
            out[p + c] = ((black[p + c] as f32 * k).round()).clamp(0.0, 255.0) as u8;
        }
        out[p + 3] = a;
    }
    // Viền đen 1px quanh lõi XOR (kể cả chéo để góc liền mạch). Không đè lên
    // lõi; ô trong suốt hoặc đã đen thì ghi đen đục.
    if invert.iter().any(|&v| v) && w > 0 && h > 0 {
        let w_us = w as usize;
        let h_us = h as usize;
        let mut outline = vec![false; n];
        for y in 0..h_us {
            for x in 0..w_us {
                let i = y * w_us + x;
                if !invert[i] {
                    continue;
                }
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= w_us as i32 || ny >= h_us as i32 {
                            continue;
                        }
                        let ni = ny as usize * w_us + nx as usize;
                        if !invert[ni] {
                            outline[ni] = true;
                        }
                    }
                }
            }
        }
        for (i, &is_outline) in outline.iter().enumerate().take(n) {
            if !is_outline {
                continue;
            }
            let p = i * 4;
            let already_black =
                out[p + 3] == 255 && out[p] == 0 && out[p + 1] == 0 && out[p + 2] == 0;
            if out[p + 3] == 0 || already_black {
                out[p] = 0;
                out[p + 1] = 0;
                out[p + 2] = 0;
                out[p + 3] = 255;
            }
        }
    }
    out
}

// Con trỏ giữ nguyên màu gốc của Windows (mũi tên/bàn tay/chữ I: ruột trắng,
// viền đen, khử răng cưa) — KHÔNG tô lại theo màu tùy chỉnh `CursorColor` để
// con trỏ máy phụ luôn trắng viền đen như con trỏ chuẩn trên máy chính (yêu
// cầu người dùng; xem D069).

fn scale_hotspot(v: u32, from: u32, to: u32) -> u16 {
    let from = from.max(1) as u64;
    let to = to.max(1) as u64;
    (((v as u64 * to + from / 2) / from).min(to - 1)) as u16
}

/// Đọc một bitmap GDI thành điểm ảnh BGRA top-down 32bpp (giữ nguyên kênh alpha
/// nếu bitmap có). Dùng `GetDIBits` với chiều cao âm để không lật hàng.
fn read_bitmap_bgra(
    hbm: windows::Win32::Graphics::Gdi::HBITMAP,
    w: u32,
    h: u32,
) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, ReleaseDC,
    };
    if hbm.is_invalid() || w == 0 || h == 0 || w > 1024 || h > 2048 {
        return None;
    }
    let hdc = unsafe { GetDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            h,
            Some(out.as_mut_ptr().cast::<core::ffi::c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        let _ = ReleaseDC(None, hdc);
    }
    (lines == h as i32).then_some(out)
}

/// Ghép ảnh con trỏ ĐƠN SẮC từ bitmap mặt nạ Windows (32bpp top-down, cỡ w×2h):
/// nửa trên là mặt nạ AND (1 = trong suốt), nửa dưới là XOR (1 = trắng/đảo).
/// Phần hình (AND=0 hoặc XOR=1) tô TRẮNG đục, các điểm trong suốt sát hình (8
/// hướng) tô ĐEN đục làm viền, còn lại trong suốt — đúng kiểu "ruột trắng, viền
/// đen" để con trỏ đọc rõ trên cả nền sáng lẫn nền tối.
/// (Trước đây suy màu từ ảnh DrawIconEx nên con trỏ đơn sắc như chữ I bị toàn
/// đen hoặc chỉ còn 1 điểm trắng ở thanh dưới → mất thanh ngang dưới.)
fn compose_mono_cursor_bgra(mask: &[u8], w: u32, h: u32) -> Vec<u8> {
    let wu = w as usize;
    let hu = h as usize;
    let mut out = vec![0u8; wu * hu * 4];
    let half = wu * hu * 4;
    if wu == 0 || hu == 0 || mask.len() < half * 2 {
        return out;
    }
    let glyph = |x: usize, y: usize| -> bool {
        if x >= wu || y >= hu {
            return false;
        }
        let i = (y * wu + x) * 4;
        let and_bit = mask[i] > 127;
        let xor_bit = mask[half + i] > 127;
        !and_bit || xor_bit
    };
    for y in 0..hu {
        for x in 0..wu {
            let p = (y * wu + x) * 4;
            if glyph(x, y) {
                out[p] = 255;
                out[p + 1] = 255;
                out[p + 2] = 255;
                out[p + 3] = 255;
            } else {
                let mut edge = false;
                'nb: for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx >= 0 && ny >= 0 && glyph(nx as usize, ny as usize) {
                            edge = true;
                            break 'nb;
                        }
                    }
                }
                if edge {
                    out[p + 3] = 255;
                }
            }
        }
    }
    out
}

/// Kích thước bitmap GDI `(rộng, cao)` qua `GetObjectW`.
fn bitmap_size(hbm: windows::Win32::Graphics::Gdi::HBITMAP) -> (u32, u32) {
    use windows::Win32::Graphics::Gdi::{BITMAP, GetObjectW};
    if hbm.is_invalid() {
        return (0, 0);
    }
    let mut bm = BITMAP::default();
    let n = unsafe {
        GetObjectW(
            hbm,
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut _),
        )
    };
    if n == 0 {
        (0, 0)
    } else {
        (bm.bmWidth.unsigned_abs(), bm.bmHeight.unsigned_abs())
    }
}

/// Trích ảnh con trỏ TRỰC TIẾP từ bitmap gốc của Windows (`GetIconInfo`), không
/// suy màu qua ảnh vẽ GDI:
/// - Con trỏ màu 32bpp có alpha thật (mũi tên/bàn tay Aero): chép nguyên BGRA,
///   giữ độ sắc nét và viền khử răng cưa gốc.
/// - Con trỏ đơn sắc (chữ I, đổi kích thước...): ghép từ hai nửa mặt nạ AND/XOR
///   nên luôn có lõi trắng + viền đen đủ cả thanh ngang trên/dưới ở mọi cỡ.
/// - Trường hợp lạ: quay về đường vẽ GDI cũ.
fn extract_cursor_direct(
    info: &windows::Win32::UI::WindowsAndMessaging::ICONINFO,
    raw_w: u32,
    raw_h: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if raw_w == 0 || raw_h == 0 || raw_w > 256 || raw_h > 256 {
        return None;
    }
    if !info.hbmColor.is_invalid() {
        let (cw, ch) = bitmap_size(info.hbmColor);
        if cw == raw_w
            && ch == raw_h
            && let Some(px) = read_bitmap_bgra(info.hbmColor, cw, ch)
        {
            let has_clear = px.as_chunks::<4>().0.iter().any(|p| p[3] == 0);
            let has_solid = px.as_chunks::<4>().0.iter().any(|p| p[3] > 0);
            if has_clear && has_solid {
                return Some((px, cw, ch));
            }
        }
    }
    let (mw, mh) = bitmap_size(info.hbmMask);
    if mw == raw_w && mh == raw_h * 2 {
        // Mặt nạ đơn sắc: nửa trên AND, nửa dưới XOR.
        let mask = read_bitmap_bgra(info.hbmMask, mw, mh)?;
        let px = compose_mono_cursor_bgra(&mask, raw_w, raw_h);
        return Some((px, raw_w, raw_h));
    }
    if !info.hbmColor.is_invalid() && mw == raw_w && mh == raw_h {
        // Con trỏ màu cũ không có kênh alpha: mặt nạ AND 1 bit = trong suốt.
        // CHỈ dùng khi mặt nạ thật sự có cả bit 0 (hình) lẫn bit 1 (trong suốt);
        // con trỏ đảo kiểu IDC_IBEAM có mặt nạ toàn 1 và alpha toàn 0 — trả None
        // để đường `derive_cursor_bgra` (vẽ trên nền đen/trắng) xử lý.
        let (cw, ch) = bitmap_size(info.hbmColor);
        if cw == raw_w && ch == raw_h {
            let mut px = read_bitmap_bgra(info.hbmColor, cw, ch)?;
            let mask = read_bitmap_bgra(info.hbmMask, mw, mh)?;
            let ones = mask
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|m| m[0] > 127)
                .count();
            let total = (mw as usize) * (mh as usize);
            if ones == 0 || ones == total {
                return None;
            }
            for i in 0..(cw as usize) * (ch as usize) {
                let p = &mut px[i * 4..i * 4 + 4];
                let m = mask[i * 4];
                if m > 127 {
                    p[3] = 0;
                } else if p[3] == 0 {
                    p[3] = 255;
                }
            }
            return Some((px, cw, ch));
        }
    }
    None
}

/// Trích hình con trỏ hiện tại từ một `HCURSOR` ở ĐÚNG cỡ đang hiển thị trên
/// máy chính (kể cả phóng to theo thiết lập Windows / DPI), giữ nguyên màu gốc
/// (trắng + viền đen, kể cả khử răng cưa). Nhờ vậy máy phụ hiện con trỏ cùng
/// kích thước, cùng màu, cùng độ nét như con trỏ máy chính.
fn extract_cursor_image(
    hcursor: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
) -> Option<CursorImage> {
    use windows::Win32::Graphics::Gdi::{BITMAP, GetObjectW};
    use windows::Win32::UI::WindowsAndMessaging::{CopyIcon, DestroyIcon, GetIconInfo, ICONINFO};

    if hcursor.0.is_null() {
        return None;
    }
    let icon = unsafe { CopyIcon(hcursor) }.ok()?;
    let mut info = ICONINFO::default();
    if unsafe { GetIconInfo(icon, &mut info) }.is_err() {
        let _ = unsafe { DestroyIcon(icon) };
        return None;
    }
    let mut raw_w = 0u32;
    let mut raw_h = 0u32;
    if !info.hbmColor.is_invalid() {
        let mut bm = BITMAP::default();
        if unsafe {
            GetObjectW(
                info.hbmColor,
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            )
        } != 0
        {
            raw_w = bm.bmWidth.unsigned_abs();
            raw_h = bm.bmHeight.unsigned_abs();
        }
    }
    if raw_w == 0 && !info.hbmMask.is_invalid() {
        let mut bm = BITMAP::default();
        if unsafe {
            GetObjectW(
                info.hbmMask,
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            )
        } != 0
        {
            raw_w = bm.bmWidth.unsigned_abs();
            raw_h = bm.bmHeight.unsigned_abs() / 2;
        }
    }
    let hx = info.xHotspot;
    let hy = info.yHotspot;
    let size = cursor_display_size();
    let direct =
        extract_cursor_direct(&info, raw_w, raw_h).filter(|(_, dw, dh)| *dw > 0 && *dh > 0);
    if !info.hbmMask.is_invalid() {
        let _ = unsafe { windows::Win32::Graphics::Gdi::DeleteObject(info.hbmMask) };
    }
    if !info.hbmColor.is_invalid() {
        let _ = unsafe { windows::Win32::Graphics::Gdi::DeleteObject(info.hbmColor) };
    }
    if let Some((bgra, dw, dh)) = direct {
        // Ảnh gốc thường chỉ 32×32 bất kể Windows đang phóng con trỏ lớn
        // (CursorBaseSize/DPI). Trước đây trả thẳng ảnh gốc nên máy phụ hiện
        // con trỏ bé tí, không giống máy chính. Chỉ dùng ảnh gốc khi cỡ đã
        // đúng cỡ hiển thị; còn lại để đường DrawIconEx bên dưới vẽ đúng cỡ
        // (giữ nguyên màu/alpha, suy từ nền đen/trắng).
        if dw == size && dh == size {
            let _ = unsafe { DestroyIcon(icon) };
            return Some(CursorImage {
                w: dw as u16,
                h: dh as u16,
                hx: hx.min(dw - 1) as u16,
                hy: hy.min(dh - 1) as u16,
                bgra,
            });
        }
        raw_w = raw_w.max(dw);
        raw_h = raw_h.max(dh);
    }
    if raw_w == 0 || raw_h == 0 {
        raw_w = unsafe { GetSystemMetrics(SM_CXCURSOR) }.max(1) as u32;
        raw_h = unsafe { GetSystemMetrics(SM_CYCURSOR) }.max(1) as u32;
    }
    let black = render_cursor_on_color(hcursor, size, [0, 0, 0]);
    let white = render_cursor_on_color(hcursor, size, [255, 255, 255]);
    let _ = unsafe { DestroyIcon(icon) };
    let (Some(black), Some(white)) = (black, white) else {
        return None;
    };
    let bgra = derive_cursor_bgra(&black, &white, size, size);
    Some(CursorImage {
        w: size as u16,
        h: size as u16,
        hx: scale_hotspot(hx, raw_w, size),
        hy: scale_hotspot(hy, raw_h, size),
        bgra,
    })
}

/// Gửi ảnh con trỏ `TSC2` chia mảnh (mỗi mảnh ≤ 1000 byte để vừa MTU) tới các
/// đích. Tách khỏi vòng lấy mẫu vị trí để gói vị trí không bao giờ phải chờ
/// việc trích ảnh GDI hay gửi hàng chục mảnh.
fn send_cursor_shape(sock: &UdpSocket, targets: &[String], shape_id: u32, img: &CursorImage) {
    const CHUNK: usize = 1000;
    let count = img.bgra.len().div_ceil(CHUNK).max(1);
    for (idx, part) in img.bgra.chunks(CHUNK).enumerate() {
        let mut sp = Vec::with_capacity(20 + part.len());
        sp.extend_from_slice(b"TSC2");
        sp.extend_from_slice(&shape_id.to_le_bytes());
        sp.extend_from_slice(&img.w.to_le_bytes());
        sp.extend_from_slice(&img.h.to_le_bytes());
        sp.extend_from_slice(&img.hx.to_le_bytes());
        sp.extend_from_slice(&img.hy.to_le_bytes());
        sp.extend_from_slice(&(idx as u16).to_le_bytes());
        sp.extend_from_slice(&(count as u16).to_le_bytes());
        sp.extend_from_slice(part);
        for t in targets {
            let _ = sock.send_to(&sp, t);
        }
        // Con trỏ 80 px (hoặc lớn hơn ở DPI cao) là ~26 mảnh 1 KB: gửi dồn một
        // hơi thành cụm gói làm nghẽn WiFi/cổng con trỏ đúng lúc người dùng
        // đang kéo chuột. Giãn 1 ms mỗi mảnh (tối đa ~26–50 ms cho lần đổi hình)
        // để cụm gói không còn là cú sốc.
        if count > 8 && idx + 1 < count {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Luồng trích + gửi hình con trỏ. Trước đây việc này chạy ngay trong vòng lấy
/// mẫu vị trí: mỗi lần con trỏ đổi hình (mũi tên ↔ I-beam ↔ mũi tên kéo cửa
/// sổ) GDI mất vài ms làm vị trí đứng hình một nhịp. Giờ luồng này lo hết,
/// vòng kia chỉ gửi đúng một gói 25 byte. Gửi lại mỗi 2 giây phòng mất mảnh
/// UDP — trước đây gửi lại mỗi 250 ms, con trỏ 80×80 là ~26 mảnh × 2 cổng ×
/// 4 lần/giây (~1,6 Mbps gói 1 KB dồn cục) làm nghẽn WiFi và con trỏ giật.
fn spawn_cursor_shape_worker(
    sock: UdpSocket,
    targets: Vec<String>,
) -> std::sync::mpsc::Sender<(u32, usize)> {
    let (tx, rx) = std::sync::mpsc::channel::<(u32, usize)>();
    std::thread::spawn(move || {
        use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HCURSOR, HICON};
        let _timer = TimerGuard::new();
        let mut latest: Option<(u32, CursorImage)> = None;
        loop {
            let job = if latest.is_some() {
                match rx.recv_timeout(Duration::from_millis(2000)) {
                    Ok(j) => Some(j),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(j) => Some(j),
                    Err(_) => break,
                }
            };
            if let Some((id, raw)) = job {
                let hicon = HICON(raw as *mut core::ffi::c_void);
                // `extract_cursor_image` tự CopyIcon nên bản sao ta gửi sang
                // đây giải phóng được ngay sau khi trích xong.
                let extracted = extract_cursor_image(HCURSOR(hicon.0));
                let _ = unsafe { DestroyIcon(hicon) };
                if let Some(img) = extracted {
                    send_cursor_shape(&sock, &targets, id, &img);
                    latest = Some((id, img));
                }
            } else if let Some((id, img)) = &latest {
                send_cursor_shape(&sock, &targets, *id, img);
            }
        }
    });
    tx
}

fn spawn_cursor_sender(
    sock: UdpSocket,
    target: String,
    cursor_target: String,
    origin_state: std::sync::Arc<std::sync::Mutex<(i32, i32, f32, f32)>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    std::thread::spawn(move || {
        use windows::Win32::UI::WindowsAndMessaging::{
            CURSOR_SHOWING, CURSORINFO, CopyIcon, DestroyIcon, GetCursorInfo, HICON,
        };
        boost_input_priority();
        // Đồng hồ 1 ms: trước đây `sleep(4 ms)` thật sự ngủ ~15,6 ms nên con trỏ
        // bên máy phụ trễ thấy rõ khi rê nhanh. Lấy mẫu mỗi 2 ms (500 Hz) là quá
        // đủ cho màn hình 60–144 Hz, đồng thời giảm một nửa số lần đánh thức và
        // gói UDP so với 1 ms — máy chính đỡ bị tranh CPU khi đang thao tác.
        let _timer = TimerGuard::new();
        // Gói con trỏ đi CỔNG RIÊNG (`port+1`) để không xếp hàng sau hàng trăm
        // gói hình trong đệm UDP; vẫn gửi kèm cổng hình để bản cũ/máy chặn cổng
        // mới vẫn có con trỏ (chỉ chậm hơn).
        let targets: Vec<String> = if cursor_target == target {
            vec![target.clone()]
        } else {
            vec![cursor_target.clone(), target.clone()]
        };
        // Cổng con trỏ riêng (`port+1`) dùng SOCKET RIÊNG, không mượn chung đệm
        // gửi với hàng loạt gói video: gói vị trí 25 byte không bao giờ xếp hàng
        // sau cụm gói hình (nhất là lúc gửi keyframe). Cổng hình vẫn nhận bản dự
        // phòng qua socket cũ để tương thích bản cũ.
        let dedicated = if cursor_target != target {
            UdpSocket::bind("0.0.0.0:0").ok().inspect(set_send_buffer)
        } else {
            None
        };
        // Trích/gửi hình con trỏ ở luồng riêng để không chặn việc lấy mẫu vị trí.
        // Khi có cổng con trỏ riêng (port+1): gửi hình bằng socket riêng, chỉ tới
        // port+1 — không bắn mảnh TSC2 vào cổng hình (đè lên gói video) và không
        // gửi trùng sang cả hai cổng. Bản nhận từ v0.2.51+ đều nghe TSC2 ở port+1.
        let shape_tx = if dedicated.is_some() {
            UdpSocket::bind("0.0.0.0:0")
                .ok()
                .inspect(set_send_buffer)
                .map(|s| spawn_cursor_shape_worker(s, vec![cursor_target.clone()]))
        } else {
            sock.try_clone()
                .ok()
                .map(|s| spawn_cursor_shape_worker(s, targets.clone()))
        };
        // Hệ số phóng con trỏ của máy chính (DPI/96): gửi kèm để máy phụ vẽ con
        // trỏ to đúng như đang thấy ở máy chính, kể cả khi hai máy khác tỉ lệ DPI.
        let cursor_scale = {
            let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() };
            if dpi == 0 { 1.0f32 } else { dpi as f32 / 96.0 }
        };
        let mut last: Option<(f32, f32, bool, u32)> = None;
        // Số thứ tự gói TSC1: tăng dần, bắt đầu từ mốc thời gian thực để phiên
        // sau (khởi động lại máy chính) không bị coi là gói cũ của phiên trước.
        let mut seq: u32 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u32)
            .unwrap_or(1);
        let mut last_hcursor: usize = 0;
        let mut shape_id: u32 = 0;
        let mut last_send_at = std::time::Instant::now() - Duration::from_millis(80);
        // `GetCursorInfo` có lúc chập chờn mất cờ CURSOR_SHOWING vài ms (khi cửa
        // sổ đổi trạng thái, lúc kéo cửa sổ...). Trước đây mỗi lần chập chờn là
        // máy nhận ẩn rồi hiện lại con trỏ, vừa nháy vừa đứng hình. Chỉ báo ẩn
        // khi đã ẩn liên tục ≥ 60 ms; báo hiện lại thì ngay lập tức.
        let mut hidden_since: Option<std::time::Instant> = None;
        let mut visible_stable = false;
        let mut last_pt: Option<(i32, i32)> = None;
        let mut last_info_at = std::time::Instant::now() - Duration::from_millis(20);
        loop {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            // Đọc/lấy mẫu NGAY đầu vòng rồi mới ngủ ở cuối vòng: bỏ được 0–2 ms
            // trễ lấy mẫu so với kiểu ngủ-trước-khi-đọc. Kênh đánh thức riêng
            // báo vị trí mới chỉ cần một lần GetCursorPos + gửi UDP 25 byte.
            let mut pt = windows::Win32::Foundation::POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_err() {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            let (ox, oy, ow, oh) = match origin_state.lock() {
                Ok(g) => *g,
                Err(p) => *p.into_inner(),
            };
            if ow <= 0.0 || oh <= 0.0 {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            // `GetCursorInfo` chỉ cần gọi khi con trỏ vừa di chuyển, và khi đứng
            // yên thì dò thưa mỗi 16 ms (đủ để bắt đổi hình/ẩn hiện) — bớt một
            // lời gọi hệ thống nặng mỗi 2 ms, nhường CPU cho chụp/nén khi máy
            // chính đang bận (mở trình duyệt...). Vị trí vẫn lấy mẫu 2 ms/lần.
            let moved = last_pt != Some((pt.x, pt.y));
            if moved || last_info_at.elapsed() >= Duration::from_millis(16) {
                last_pt = Some((pt.x, pt.y));
                last_info_at = std::time::Instant::now();
                let mut ci = CURSORINFO {
                    cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                    ..Default::default()
                };
                let raw_showing = unsafe { GetCursorInfo(&mut ci) }.is_ok()
                    && (ci.flags.0 & CURSOR_SHOWING.0) != 0
                    && !ci.hCursor.0.is_null();
                if raw_showing {
                    hidden_since = None;
                    visible_stable = true;
                } else {
                    let since = *hidden_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() >= Duration::from_millis(60) {
                        visible_stable = false;
                    }
                }
                // Hình con trỏ thật của máy chính: đổi handle thì sao chép ngay (rẻ)
                // và đẩy sang luồng trích ảnh; gói vị trí TSC1 mang shape_id mới,
                // máy nhận giữ hình cũ tới khi ảnh mới tới đủ mảnh (không nháy).
                let hval = if raw_showing {
                    ci.hCursor.0 as usize
                } else {
                    0
                };
                if raw_showing
                    && hval != last_hcursor
                    && let Ok(hicon) = unsafe { CopyIcon(HICON(ci.hCursor.0)) }
                {
                    shape_id = shape_id.wrapping_add(1).max(1);
                    last_hcursor = hval;
                    let sent = shape_tx
                        .as_ref()
                        .is_some_and(|tx| tx.send((shape_id, hicon.0 as usize)).is_ok());
                    if !sent {
                        let _ = unsafe { DestroyIcon(hicon) };
                    }
                }
            }
            let fx = (pt.x - ox) as f32 / ow;
            let fy = (pt.y - oy) as f32 / oh;
            let in_bounds = (0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy);
            let vis = visible_stable && in_bounds;
            // Ngoài vùng màn hình chia sẻ (con trỏ đang ở màn hình chính): gửi
            // toạ độ 0 cố định kèm vis=false thay vì toạ độ thật đã kẹp mép, để
            // cử động chuột ở máy chính không đẻ ra hàng trăm gói TSC1 vô ích.
            let (sfx, sfy) = if in_bounds {
                (fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0))
            } else {
                (0.0, 0.0)
            };
            let cur = (sfx, sfy, vis, shape_id);
            let changed = match &last {
                Some((lx, ly, lv, ls)) => {
                    (*lx - sfx).abs() > 0.0001
                        || (*ly - sfy).abs() > 0.0001
                        || *lv != vis
                        || *ls != shape_id
                }
                None => true,
            };
            // Gửi cả khi vị trí không đổi (mỗi 40 ms): gói UDP 25 byte có thể mất
            // trên WiFi, không gửi lại thì con trỏ máy nhận đứng ở vị trí cũ
            // đến lần nhích kế tiếp. Gửi tới cả cổng con trỏ riêng lẫn cổng
            // hình để bản nhận cũ (chỉ nghe cổng hình) vẫn chạy được.
            let keepalive = last_send_at.elapsed() >= Duration::from_millis(40);
            let vis_or_shape_changed = match &last {
                Some((_, _, lv, ls)) => *lv != vis || *ls != shape_id,
                None => true,
            };
            if changed || keepalive {
                seq = seq.wrapping_add(1);
                let mut cp = [0u8; 25];
                cp[..4].copy_from_slice(b"TSC1");
                cp[4..8].copy_from_slice(&sfx.to_bits().to_le_bytes());
                cp[8..12].copy_from_slice(&sfy.to_bits().to_le_bytes());
                cp[12] = if vis { 1 } else { 0 };
                cp[13..17].copy_from_slice(&shape_id.to_le_bytes());
                cp[17..21].copy_from_slice(&cursor_scale.to_le_bytes());
                cp[21..25].copy_from_slice(&seq.to_le_bytes());
                if let Some(d) = &dedicated {
                    // Cổng con trỏ riêng: mỗi vị trí gửi đúng 1 bản (trước đây
                    // gửi 2 bản + 1 bản sang cổng hình = 1.500 gói nhỏ/giây khi
                    // rê nhanh, chiếm airtime WiFi và làm chính gói con trỏ trễ).
                    // Mất 1 bản thì bản kế tiếp tới sau 2 ms, lúc đứng yên có
                    // keepalive 40 ms bù.
                    let _ = d.send_to(&cp, &cursor_target);
                    // Bản dự phòng cho bản nhận rất cũ chỉ nghe cổng hình: chỉ gửi
                    // lúc keepalive hoặc khi ẩn/hiện/đổi hình, không gửi mỗi mẫu.
                    if keepalive || vis_or_shape_changed {
                        let _ = sock.send_to(&cp, &target);
                    }
                } else {
                    let _ = sock.send_to(&cp, &target);
                }
                last = Some(cur);
                last_send_at = std::time::Instant::now();
            }
            // Ngủ 2 ms (500 Hz) ở CUỐI vòng; có đồng hồ 1 ms nên đây là 2 ms thật.
            std::thread::sleep(Duration::from_millis(2));
        }
    });
}

/// Cắt một gói H.264 thành các mảnh UDP, mã hoá và gửi. Dùng chung cho bộ nén
/// phần mềm và phần cứng để hai đường không lệch nhau về giao thức.
#[allow(clippy::too_many_arguments)]
/// Ghi lại việc chọn bộ nén để chẩn đoán trên máy người dùng (exe không có console).
fn write_encoder_note(note: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("TwinScreen-encoder.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = writeln!(f, "{note}");
    }
}

/// Gửi tín hiệu "TSST" (TwinScreen STop) 3 lần tới máy kia khi phiên kết thúc.
/// UDP có thể mất gói nên gửi lặp; gói nhỏ 4 byte, không mã hoá giống TSAK/TKRQ.
fn send_stop_notice(sock: &UdpSocket, target: &str) {
    for _ in 0..3 {
        let _ = sock.send_to(b"TSST", target);
    }
}

/// Tự gửi "TSST" khi hàm gửi hình kết thúc (kể cả đường lỗi `?`), để máy nhận
/// đóng cửa sổ hình và về trạng thái rảnh thay vì treo kết nối cũ.
struct StopNotice {
    sock: UdpSocket,
    target: String,
}

impl Drop for StopNotice {
    fn drop(&mut self) {
        send_stop_notice(&self.sock, &self.target);
    }
}

fn send_encoded_packet(
    sock: &UdpSocket,
    target: &str,
    cipher: &SessionCipher,
    pkt: &EncodedPacket,
    max_payload: usize,
    frame_id: &mut u32,
    sent_packets: &mut u32,
) -> Result<(), String> {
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
        let nonce = nonce_from_packet(1, *frame_id, i as u16);
        let enc = cipher
            .encrypt(&nonce, &[], chunk)
            .map_err(|e| e.to_string())?;
        let header = VideoPacketHeader {
            magic: UDP_MAGIC,
            version: UDP_VERSION,
            packet_type: UDP_TYPE_VIDEO,
            flags,
            session_id: 1,
            frame_id: *frame_id,
            frag_index: i as u16,
            frag_count,
            send_ts_us: *frame_id as u64 * 16_667,
            payload_len: chunk.len() as u16,
        };
        let hdr = header.encode();
        let mut out = Vec::with_capacity(hdr.len() + enc.len());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&enc);
        sock.send_to(&out, target)
            .map_err(|e| format!("send UDP: {e}"))?;
        *sent_packets += 1;
        // Không ngủ giữa các gói nữa: trước đây cứ 16 gói ngủ 1 ms, cộng dồn
        // ~90 ms/giây và tạo jitter đúng lúc bitrate cao (keyframe). Máy nhận giờ
        // tháo gói ở một luồng riêng nên đệm 4 MB không bị dồn.
    }
    *frame_id = frame_id.wrapping_add(1);
    Ok(())
}

/// Quyết định hạ/nâng trần nhịp gửi do máy chính quá tải, xét sau mỗi cửa sổ
/// thống kê (~2 giây). Trả `Some(trần mới)` khi cần đổi, `None` khi giữ nguyên.
///
/// Chỉ hạ khi màn hình THẬT SỰ có đủ khung mới (nhịp chụp gần bằng nhịp mục
/// tiêu) mà nhịp gửi vẫn hụt: lúc đó mới là máy chính/đường nén quá tải. Nếu
/// chính màn hình chỉ đổi ít (video 25/30/50 fps, màn hình đứng yên) thì nhịp
/// gửi thấp là bình thường — hạ trần lúc này chỉ làm giật hình đang ổn định.
fn load_cap_decision(
    load_cap: u32,
    base_fps: u32,
    target_fps: u32,
    win_captured: u32,
    sent_in_window: u32,
    elapsed_secs: f32,
) -> Option<u32> {
    if base_fps == 0 || load_cap == 0 || elapsed_secs < 0.5 || win_captured < 20 {
        return None;
    }
    let target = target_fps.max(1) as f32;
    let captured_fps = win_captured as f32 / elapsed_secs;
    let actual = sent_in_window as f32 / elapsed_secs;
    // Sàn 45 fps (với mức chọn ≥ 60) để kéo cửa sổ vẫn mượt, không rơi xuống 30.
    let floor = ((base_fps * 3) / 4).max(45).min(base_fps);
    if load_cap > floor && captured_fps >= target * 0.9 && actual < target * 0.85 {
        let next = ((load_cap as f32 * 0.85) as u32).max(floor);
        if next < load_cap {
            return Some(next);
        }
    } else if load_cap < base_fps
        && captured_fps >= target * 0.98
        && actual > target * 0.98
        && target >= load_cap as f32 * 0.98
    {
        let next = (load_cap + 5).min(base_fps);
        if next > load_cap {
            return Some(next);
        }
    }
    None
}

/// Đọc thời gian CPU cộng dồn toàn máy: (idle, kernel, user). Kernel đã gồm
/// cả thời gian rảnh nên `busy = (kernel + user - idle) / (kernel + user)`.
fn read_system_times() -> Option<(u64, u64, u64)> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetSystemTimes;
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let f = |ft: FILETIME| ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    Some((f(idle), f(kernel), f(user)))
}

/// Tỉ lệ CPU toàn máy đang bận trong khoảng giữa hai lần đọc (0..1).
fn system_busy_ratio(prev: (u64, u64, u64), cur: (u64, u64, u64)) -> Option<f32> {
    let d_idle = cur.0.saturating_sub(prev.0);
    let d_kernel = cur.1.saturating_sub(prev.1);
    let d_user = cur.2.saturating_sub(prev.2);
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(d_idle);
    Some((busy as f32 / total as f32).clamp(0.0, 1.0))
}

/// Tự hạ trần nhịp gửi khi CPU toàn máy chính bận vì việc khác (mở nhiều
/// tab, biên dịch, video...), rồi nâng lại khi rảnh — có trễ để không nhấp nhô.
///
/// Không bao giờ hạ dưới 30 fps (đủ mượt để dùng tiếp) và không đụng vào hồ sơ
/// vốn đã ≤ 30 fps ("Tiết kiệm máy chính"). Hai mẫu liên tiếp (mỗi mẫu lấy ở
/// cửa sổ thống kê ~2 giây) ≥ 75% mới hạ; ba mẫu liên tiếp ≤ 50% mới nâng.
struct CpuPressureCap {
    high: u8,
    low: u8,
    capped: bool,
}

impl CpuPressureCap {
    fn new() -> Self {
        Self {
            high: 0,
            low: 0,
            capped: false,
        }
    }

    /// Trả `Some(trần mới)` khi cần đổi, `None` khi giữ nguyên.
    fn observe(&mut self, busy: Option<f32>, base_fps: u32) -> Option<u32> {
        if base_fps <= 30 {
            self.high = 0;
            self.low = 0;
            self.capped = false;
            return None;
        }
        let b = busy?;
        if b >= 0.75 {
            self.high = self.high.saturating_add(1);
            self.low = 0;
            if !self.capped && self.high >= 2 {
                self.capped = true;
                return Some(30);
            }
        } else if b <= 0.50 {
            self.low = self.low.saturating_add(1);
            self.high = 0;
            if self.capped && self.low >= 3 {
                self.capped = false;
                return Some(base_fps);
            }
        } else {
            self.high = 0;
            self.low = 0;
        }
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_net_send_capture(
    target: &str,
    pin: &str,
    seconds: u64,
    max_frames: u32,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    max_long_edge: u32,
    bitrate_bps: u32,
    fps: u32,
) -> Result<String, String> {
    let target = target.to_string();
    // Mọi đường thoát khỏi phiên gửi (bấm Dừng kết nối, máy nhận dừng, lỗi...)
    // đều gỡ màn hình ảo để máy chính về lại 1 màn hình.
    let _display_guard = driver::VirtualDisplaySessionGuard;
    // Mốc đầu phiên: log bị ghi nối nhiều ngày nên cần dấu phân cách để biết dòng nào
    // thuộc phiên nào.
    write_encoder_note(&format!(
        "=== bat dau phien gui toi {target} (TwinScreen v{}) ===",
        env!("CARGO_PKG_VERSION")
    ));
    let key = derive_session_key(pin.as_bytes()).map_err(|e| e.to_string())?;
    let cipher = SessionCipher::new(&key);
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("bind UDP: {e}"))?;
    set_send_buffer(&sock);
    // Gửi TSST cho máy nhận khi phiên này kết thúc vì bất kỳ lý do gì.
    let _stop_notice = sock.try_clone().ok().map(|notice_sock| StopNotice {
        sock: notice_sock,
        target: target.clone(),
    });
    let _timer = TimerGuard::new();
    let _awake = SessionAwakeGuard::new();
    SEND_CONNECTED.store(false, std::sync::atomic::Ordering::Relaxed);
    // Máy nhận gửi "TSAK" khi đã VẼ được khung hình đầu tiên. Chỉ khi nhận được
    // xác nhận này máy chính mới báo "Kết nối thành công" — trước đây chỉ cần gửi
    // xong một gói là báo thành công, nên kết nối lại lỗi vẫn hiện "thành công".
    // Máy nhận cũng gửi "TKRQ" khi cần IDR gấp (hàng đợi giải mã của nó bị tràn).
    let force_keyframe = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Địa chỉ máy phụ đã gửi TKRQ (đã nhận gói + đúng PIN + xin IDR). Dùng để báo
    // đúng chỗ đang tắc thay vì luôn đổ lỗi "kiểm tra IP/cổng/PIN/tường lửa".
    let tkrq_peer: std::sync::Arc<std::sync::Mutex<Option<std::net::SocketAddr>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    // Hàng đợi phản hồi từ máy nhận: (số liệu, lúc tới, số khung đã gửi lúc tới).
    // Trước đây chỉ giữ phản hồi MỚI NHẤT nên khi vòng gửi bận, phản hồi bị ghi
    // đè làm `interval_ms` dài hơn cửa sổ 250 ms của `frames_ok` -> tưởng mất
    // cả khung oan và hạ bitrate về sàn dù mạng êm. Giờ xử lý lần lượt từng
    // phản hồi, mỗi cái đúng khoảng thời gian của chính nó.
    let feedback_inbox: std::sync::Arc<
        std::sync::Mutex<
            std::collections::VecDeque<(twinscreen_netcore::RecvFeedback, std::time::Instant, u32)>,
        >,
    > = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    // Số khung đã gửi thật (đếm ở luồng gửi mạng) — ack thread chụp lại kèm
    // phản hồi để tính đúng tốc độ gửi trong cửa sổ phản hồi.
    let sent_frames = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    // Máy nhận đã gửi "TSST" (đóng cửa sổ hình hoặc bấm Dừng): dừng phiên gửi
    // ngay thay vì tiếp tục chụp/nén/gửi vào khoảng không.
    let peer_stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let cancel_ack = std::sync::Arc::clone(cancel);
        let force_keyframe = std::sync::Arc::clone(&force_keyframe);
        let tkrq_peer = std::sync::Arc::clone(&tkrq_peer);
        let feedback_inbox = std::sync::Arc::clone(&feedback_inbox);
        let peer_stopped = std::sync::Arc::clone(&peer_stopped);
        let sent_frames = std::sync::Arc::clone(&sent_frames);
        if let Ok(ack_sock) = sock.try_clone() {
            std::thread::spawn(move || {
                let _timer = TimerGuard::new();
                let _ = ack_sock.set_read_timeout(Some(Duration::from_millis(100)));
                let mut buf = [0u8; 32];
                // TKRQ tối đa 1 lần/2 giây kể cả khi máy nhận bản cũ gửi dồn dập:
                // IDR 1080p là cụm gói lớn, xin dày gây bão gói làm nghẽn thêm.
                let mut last_tkrq: Option<std::time::Instant> = None;
                let mut last_fb_log = std::time::Instant::now() - Duration::from_secs(5);
                while !cancel_ack.load(std::sync::atomic::Ordering::Relaxed) {
                    match ack_sock.recv_from(&mut buf) {
                        Ok((n, addr)) if n >= 4 && &buf[..4] == b"TSST" => {
                            if !peer_stopped.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                write_encoder_note(&format!(
                                    "may nhan {addr} da dung ket noi (TSST) - dung phien gui"
                                ));
                            }
                            cancel_ack.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        Ok((n, addr)) if n >= 4 && &buf[..4] == b"TSAK" => {
                            if !SEND_CONNECTED.load(std::sync::atomic::Ordering::Relaxed) {
                                write_encoder_note(&format!(
                                    "may nhan {addr} da xac nhan (TSAK) - ket noi thanh cong"
                                ));
                            }
                            SEND_CONNECTED.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        Ok((n, addr)) if n >= 4 && &buf[..4] == b"TKRQ" => {
                            if let Ok(mut p) = tkrq_peer.lock() {
                                *p = Some(addr);
                            }
                            let accept =
                                last_tkrq.is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
                            if accept {
                                last_tkrq = Some(std::time::Instant::now());
                                force_keyframe.store(true, std::sync::atomic::Ordering::Relaxed);
                                write_encoder_note(&format!("may nhan {addr} xin IDR (TKRQ)"));
                            }
                        }
                        Ok((n, addr)) if n >= 4 && &buf[..4] == b"TSFB" => {
                            if let Some(fb) = twinscreen_netcore::decode_feedback(&buf[..n]) {
                                let sent_now =
                                    sent_frames.load(std::sync::atomic::Ordering::Relaxed);
                                if let Ok(mut g) = feedback_inbox.lock() {
                                    if g.len() >= 32 {
                                        g.pop_front();
                                    }
                                    g.push_back((fb, std::time::Instant::now(), sent_now));
                                }
                                if last_fb_log.elapsed() >= Duration::from_secs(2) {
                                    last_fb_log = std::time::Instant::now();
                                    write_encoder_note(&format!(
                                        "phan hoi may nhan {addr}: mat_goi={}‰ hang_doi={} bo={} ghep={} giai_ma={} ve={} fps={:.1}",
                                        fb.loss_permille,
                                        fb.queue_len,
                                        fb.queue_drops,
                                        fb.frames_ok,
                                        fb.decoded,
                                        fb.displayed,
                                        f32::from(fb.fps_x10) / 10.0
                                    ));
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(ref e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(_) => break,
                    }
                }
            });
        }
    }
    // Bật màn hình ảo ở máy gửi để Extend có màn hình mở rộng thật, rồi chụp đầu ra đó.
    // KHÔNG gửi SETDISPLAYCOUNT 0 lúc dừng nữa (xem driver.rs): MttVDD 26.12.3 crash khi
    // nạp lại driver để gỡ màn hình; sau vài lần Windows tắt hẳn thiết bị. Khi đó app
    // từng lặng lẽ rơi về chụp màn hình chính nên máy phụ thành TRÙNG màn hình. Giờ nếu
    // thiết bị đã có sẵn (kể cả đang ở chế độ chỉ màn hình PC) chỉ bật lại Extend, không
    // nạp lại driver; thiếu driver/đang lỗi thì báo lỗi rõ chứ không gửi màn hình chính.
    if driver::virtual_display_present() {
        driver::mark_virtual_display_present();
    } else {
        if let Err(e) = driver::set_virtual_display_count(1) {
            write_encoder_note(&format!("khong bat duoc man hinh ao: {e}"));
            return Err(format!(
                "Không bật được màn hình ảo MttVDD ({e}). Kiểm tra 'Virtual Display Driver' trong Device Manager đang bật (nếu đang báo lỗi: chuột phải > Enable device hoặc khởi động lại máy) rồi thử lại — đã dừng để không gửi nhầm màn hình chính (trùng màn hình)."
            ));
        }
        // Màn hình ảo mới bật cần một nhịp để Windows nhận.
        std::thread::sleep(std::time::Duration::from_millis(700));
    }
    let driver_note = match driver::apply_extend_topology() {
        Ok(()) => "màn hình ảo + đã chuyển Extend".to_string(),
        Err(e) => {
            write_encoder_note(&format!("khong chuyen duoc Extend: {e}"));
            let _ = driver::apply_internal_topology();
            return Err(format!(
                "Đã có màn hình ảo nhưng chưa chuyển được sang chế độ mở rộng (Extend): {e}. Đã dừng để không gửi nhầm màn hình chính (trùng màn hình). Thử Win+P > Extend rồi kết nối lại."
            ));
        }
    };
    write_encoder_note(&format!("man hinh ao: {driver_note}"));
    // CHỈ chụp màn hình ảo, không bao giờ lùi về màn hình chính. Topology vừa đổi cần
    // vài giây ổn định: thử mở đầu ra tối đa 40 lần × 150 ms (6 giây).
    let mut capture_opt = None;
    for attempt in 0..40 {
        if let Ok(c) = DxgiCapture::new_virtual_output() {
            capture_opt = Some(c);
            break;
        }
        // Giữa chừng Extend có thể bị mất: áp lại khi Windows không còn 2 nguồn hình.
        if attempt == 20 && !driver::extend_topology_active() {
            let _ = driver::apply_extend_topology();
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let first_capture = match capture_opt {
        Some(c) => c,
        None => {
            return Err(
                "Không thấy màn hình ảo sau khi bật driver (đã chờ 6 giây). Kiểm tra driver MttVDD và chọn Extend (Win+P) rồi thử lại — đã dừng để không gửi nhầm màn hình chính."
                    .to_string(),
            );
        }
    };
    let capturing_virtual = true;
    let (mut cap_w, mut cap_h) = first_capture.size();
    let (first_ox, first_oy) = first_capture.origin();
    write_encoder_note(&format!(
        "chup {} tai ({first_ox},{first_oy}) {cap_w}x{cap_h}",
        if capturing_virtual {
            "man hinh ao"
        } else {
            "man hinh chinh (khong co driver man hinh ao)"
        }
    ));
    let dims_for = |cw: u32, ch: u32| -> (u32, u32) {
        let scale = (max_long_edge as f32 / cw.max(ch) as f32).min(1.0);
        (
            (((cw as f32 * scale) as u32) & !1).max(2),
            (((ch as f32 * scale) as u32) & !1).max(2),
        )
    };
    let (mut w, mut h) = dims_for(cap_w, cap_h);
    // Tạo bộ nén cho kích thước đầu ra. Ưu tiên bộ nén phần cứng
    // (QuickSync/NVENC/AMF): đo trên máy phát triển, 1080p60 tốn 3,5 ms
    // CPU/khung so với 32,8 ms của bộ nén phần mềm. Bộ nén phần cứng chạy ở
    // luồng riêng nên không cộng độ trễ vào luồng gửi; không có phần cứng thì
    // quay lại bộ nén phần mềm của Windows.
    // Luồng gửi mạng riêng + kênh gói đã nén: bộ nén đẩy gói thẳng vào đây,
    // luồng này mã hoá từng mảnh và gửi ngay, KHÔNG chờ vòng chụp
    // (AcquireNextFrame có thể chờ tới ~16 ms) quay lại lấy gói. Trước đây gói
    // nằm trong hàng đợi nội bộ của HwEncodeWorker tới hết vòng chụp kế tiếp
    // mới được gửi — cộng thêm 0–16 ms độ trễ cho mọi khung.
    let (pkt_q_tx, pkt_q_rx) = std::sync::mpsc::sync_channel::<EncodedPacket>(4);
    let sent_packets = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let send_error: std::sync::Arc<std::sync::Mutex<Option<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let sender_handle = {
        let target = target.clone();
        let cipher = cipher;
        let sock = sock
            .try_clone()
            .map_err(|e| format!("clone UDP cho luong gui: {e}"))?;
        let cancel_send = std::sync::Arc::clone(cancel);
        let sent_frames = std::sync::Arc::clone(&sent_frames);
        let sent_packets = std::sync::Arc::clone(&sent_packets);
        let send_error = std::sync::Arc::clone(&send_error);
        std::thread::Builder::new()
            .name("ts-send".into())
            .spawn(move || {
                let _timer = TimerGuard::new();
                crate::boost_video_priority();
                let mut frame_id: u32 = 0;
                let mut packets: u32 = 0;
                // Dùng recv_timeout thay vì `for pkt in recv`: khi dừng phiên, cờ
                // huỷ phải làm luồng này thoát ngay cả lúc không còn gói nào tới
                // (trước đây nó chờ mãi, `join` treo và nút Dừng không bao giờ xong).
                loop {
                    let pkt = match pkt_q_rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(p) => p,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            if cancel_send.load(std::sync::atomic::Ordering::Relaxed) {
                                break;
                            }
                            continue;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    if cancel_send.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    if let Err(e) = send_encoded_packet(
                        &sock,
                        &target,
                        &cipher,
                        &pkt,
                        UDP_MAX_TOTAL - 27 - 16,
                        &mut frame_id,
                        &mut packets,
                    ) {
                        if let Ok(mut g) = send_error.lock()
                            && g.is_none()
                        {
                            *g = Some(e);
                        }
                        break;
                    }
                    sent_frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    sent_packets.store(packets, std::sync::atomic::Ordering::Relaxed);
                }
            })
            .ok()
    };
    let pkt_tx_for_hw = pkt_q_tx.clone();
    let start_encoders =
        |ew: u32, eh: u32| -> Result<(Option<HwEncodeWorker>, Option<MfH264Encoder>), String> {
            match HwEncodeWorker::start_with_sink(
                ew,
                eh,
                fps.max(1),
                bitrate_bps,
                pkt_tx_for_hw.clone(),
            ) {
                Ok(worker) => Ok((Some(worker), None)),
                Err(e) => {
                    write_encoder_note(&format!("khong dung bo nen phan cung: {e}"));
                    Ok((
                        None,
                        Some(
                            MfH264Encoder::new(ew, eh, fps.max(1), bitrate_bps)
                                .map_err(|e| e.to_string())?,
                        ),
                    ))
                }
            }
        };
    let (mut hw_encoder, mut encoder) = start_encoders(w, h)?;
    let mut capture: Option<DxgiCapture> = Some(first_capture);
    let mut capture_created_at = std::time::Instant::now();
    let mut next_capture_retry = std::time::Instant::now();
    let mut capture_backoff_ms: u64 = 50;
    let mut huge_log_at = std::time::Instant::now() - Duration::from_secs(10);
    let deadline = std::time::Instant::now() + Duration::from_secs(seconds);
    let mut org_x: i32 = first_ox;
    let mut org_y: i32 = first_oy;
    // Gốc thật của màn hình đang chụp (màn hình ảo nằm ở 1920,0 chứ không phải
    // 0,0). Trước đây khởi tạo (0,0) nên tới khi có khung đầu tiên mọi gói con
    // trỏ đều bị coi là ngoài vùng (ẩn con trỏ) và cú bấm rơi lệch.
    let origin_state = std::sync::Arc::new(std::sync::Mutex::new((
        first_ox,
        first_oy,
        cap_w as f32,
        cap_h as f32,
    )));
    spawn_input_listener(
        std::sync::Arc::clone(&origin_state),
        std::sync::Arc::clone(cancel),
    );
    if let Ok(cursor_sock) = sock.try_clone() {
        spawn_cursor_sender(
            cursor_sock,
            target.clone(),
            with_shifted_port(&target, 1),
            std::sync::Arc::clone(&origin_state),
            std::sync::Arc::clone(cancel),
        );
    }
    let mut last_nv12: Option<Vec<u8>> = None;
    // Giữ bộ đệm NV12 giữa các khung: tránh cấp phát ~3 MB mỗi khung 1080p.
    let mut nv12_buf: Vec<u8> = Vec::new();
    let mut last_sent_at = std::time::Instant::now();
    let mut idle_since = std::time::Instant::now();
    // Điều tiết bitrate/fps theo phản hồi thật của máy nhận (TSFB mỗi ~0,25 s):
    // mất gói hoặc hàng đợi tràn thì hạ, êm liên tục thì nâng lại, không vượt
    // mức người dùng chọn.
    let mut controller = twinscreen_netcore::AdaptiveController::new(
        twinscreen_netcore::AdaptiveConfig::for_quality(bitrate_bps, fps.max(1)),
    );
    let mut last_feedback_apply: Option<std::time::Instant> = None;
    // Số khung đã gửi thật tại lần phản hồi trước, để tính tốc độ gửi thực và
    // phát hiện khung mất sạch (không mảnh nào tới máy nhận).
    let mut last_feedback_sent: u32 = 0;
    // Giới hạn nhịp do máy chính quá tải (bên dưới); nhịp thật là min với điều
    // tiết theo phản hồi máy nhận.
    let mut load_fps_cap = fps.max(1);
    // Trần nhịp theo tải CPU toàn máy chính (xem `CpuPressureCap`): khi người
    // dùng mở nhiều tab/tác vụ nặng, TwinScreen tự nhường CPU bằng cách hạ 30 fps.
    let mut cpu_cap = CpuPressureCap::new();
    let mut cpu_fps_cap = fps.max(1);
    let mut sys_times_prev = read_system_times();
    // Chặn trần khung chụp theo nhịp mục tiêu: desktop ảo có thể đổi liên tục
    // khi con trỏ di chuyển (TSIN tới 500 lần/giây) nên DDA trả khung nhanh hơn
    // 60 Hz; không chặn thì máy chính gửi 90–120 fps, nghẽn WiFi và làm gói
    // chuột về muộn (con trỏ nhảy).
    let mut frame_pacer = twinscreen_netcore::FramePacer::new();
    let pacer_started_at = std::time::Instant::now();
    let mut win_start = std::time::Instant::now();
    let mut win_sent_base: u32 = 0;
    let sent_count = || sent_frames.load(std::sync::atomic::Ordering::Relaxed);
    let mut win_captured: u32 = 0;
    let mut solid_sent = false;
    let mut no_ack_logged = false;
    // IDR định kỳ mỗi 3 giây (thay vì 60 khung ~1 giây): keyframe 1080p là cụm
    // gói lớn dễ gây tràn hàng đợi/nghẽn WiFi; 3 giây vẫn đủ lành chuỗi tham
    // chiếu khi lỡ mất gói, còn TKRQ xử lý trường hợp hỏng hình ngay.
    let mut last_keyframe_at = std::time::Instant::now() - Duration::from_secs(4);
    let send_started_at = std::time::Instant::now();
    while sent_count() < max_frames
        && !cancel.load(std::sync::atomic::Ordering::Relaxed)
        && (seconds == 0 || std::time::Instant::now() < deadline)
    {
        // Luồng gửi mạng báo lỗi (hiếm): dừng ngay thay vì chụp tiếp vào khoảng không.
        if let Ok(g) = send_error.lock()
            && let Some(e) = g.as_ref()
        {
            return Err(e.clone());
        }
        // Xử lý lần lượt mọi phản hồi mới từ máy nhận (mỗi cái đúng cửa sổ
        // thời gian của nó, không bị ghi đè khi vòng gửi bận).
        let incoming: Vec<(twinscreen_netcore::RecvFeedback, std::time::Instant, u32)> =
            feedback_inbox
                .lock()
                .map(|mut g| g.drain(..).collect())
                .unwrap_or_default();
        for (fb, arrived, sent_at_arrival) in incoming {
            {
                let had_prev = last_feedback_apply.is_some();
                let interval_ms = last_feedback_apply
                    .map(|t| arrived.duration_since(t).as_millis().clamp(1, 60_000) as u32)
                    .unwrap_or(500);
                last_feedback_apply = Some(arrived);
                let sent_delta = sent_at_arrival.saturating_sub(last_feedback_sent);
                last_feedback_sent = sent_at_arrival;
                let sent_fps = had_prev.then(|| sent_delta as f32 * 1000.0 / interval_ms as f32);
                let d = controller.on_feedback_rate(&fb, interval_ms, sent_fps);
                if d.bitrate_changed {
                    if let Some(worker) = &hw_encoder {
                        worker.set_bitrate(d.bitrate_bps);
                    }
                    if let Some(enc) = &encoder {
                        let _ = enc.set_bitrate(d.bitrate_bps);
                    }
                }
                if d.bitrate_changed || d.fps_changed {
                    write_encoder_note(&format!(
                        "dieu tiet theo may nhan: mat_goi={}‰ hang_doi={} bo={} gui={:.1}fps nhan={} khung -> bitrate={} kbps fps={}",
                        fb.loss_permille,
                        fb.queue_len,
                        fb.queue_drops,
                        sent_fps.unwrap_or(0.0),
                        fb.frames_ok,
                        d.bitrate_bps / 1000,
                        d.fps
                    ));
                }
            }
        }
        let target_fps = controller.fps().min(load_fps_cap).min(cpu_fps_cap);
        // Nhịp gửi được chặn bằng `frame_pacer` sau khi chụp khung (bỏ khung
        // thừa trước khi đọc NV12/nén), KHÔNG ngủ trước AcquireNextFrame để
        // tránh cộng dồn ngủ + chờ vblank làm tụt oan xuống ~30 fps.
        // Không chờ nhịp cố định: AcquireNextFrame đã chờ tới khung kế tiếp của
        // màn hình (tối đa 16 ms), nên gửi ngay khi có khung.
        let mut frame_opt: Option<VideoFrame> = None;
        if capture.is_some() {
            let res = match capture.as_mut() {
                Some(cap) => cap.next_frame(),
                None => Ok(None),
            };
            match res {
                Ok(f) => frame_opt = f,
                Err(e) if is_lost_error(&e) => {
                    // Mất quyền chụp (driver màn hình ảo nạp lại, đổi độ phân giải,
                    // keyed mutex bị bỏ): NHẢ NGAY đối tượng cũ trước khi tạo lại —
                    // giữ nó sống trong lúc tạo cái mới có thể khiến Desktop
                    // Duplication mới cũng lỗi ACCESS_LOST. Không giới hạn số lần
                    // thử: phiên chỉ dừng khi người dùng bấm dừng hoặc Esc.
                    if huge_log_at.elapsed() >= Duration::from_secs(1) {
                        write_encoder_note(&format!("mat quyen chup - tao lai: {e}"));
                        huge_log_at = std::time::Instant::now();
                    }
                    capture = None;
                    // Nếu capture vừa tạo xong đã mất quyền ngay (topology chưa
                    // ổn định) thì lùi nhịp tăng dần thay vì tạo/huỷ thiết bị D3D
                    // liên tục gây quay CPU và giật cục.
                    if capture_created_at.elapsed() < Duration::from_secs(1) {
                        next_capture_retry =
                            std::time::Instant::now() + Duration::from_millis(capture_backoff_ms);
                        capture_backoff_ms = (capture_backoff_ms * 2).min(1000);
                    } else {
                        next_capture_retry = std::time::Instant::now();
                        capture_backoff_ms = 50;
                    }
                    frame_opt = None;
                }
                Err(e) => return Err(e.to_string()),
            }
        } else if std::time::Instant::now() >= next_capture_retry {
            // Phiên bắt đầu trên màn hình ảo thì khi mất quyền chụp phải chờ màn hình
            // ảo trở lại, KHÔNG rơi về màn hình chính (gây gửi nhầm màn hình máy chính).
            let opened = if capturing_virtual {
                DxgiCapture::new_virtual_output()
            } else {
                DxgiCapture::new()
            };
            match opened {
                Ok(c) => {
                    let (nw, nh) = c.size();
                    if nw != cap_w || nh != cap_h {
                        cap_w = nw;
                        cap_h = nh;
                        let (nw_out, nh_out) = dims_for(nw, nh);
                        if nw_out != w || nh_out != h {
                            let (new_hw, new_soft) = start_encoders(nw_out, nh_out)?;
                            hw_encoder = new_hw;
                            encoder = new_soft;
                            w = nw_out;
                            h = nh_out;
                            last_nv12 = None;
                            nv12_buf.clear();
                            solid_sent = false;
                        }
                    }
                    let (nox, noy) = c.origin();
                    org_x = nox;
                    org_y = noy;
                    if let Ok(mut st) = origin_state.lock() {
                        *st = (org_x, org_y, cap_w as f32, cap_h as f32);
                    }
                    write_encoder_note(&format!(
                        "da tao lai capture sau mat quyen tai ({nox},{noy}) ({cap_w}x{cap_h}, gui {w}x{h})"
                    ));
                    force_keyframe.store(true, std::sync::atomic::Ordering::Relaxed);
                    capture = Some(c);
                    capture_created_at = std::time::Instant::now();
                }
                Err(e) => {
                    if capturing_virtual && huge_log_at.elapsed() >= Duration::from_secs(1) {
                        write_encoder_note(&format!(
                            "man hinh ao chua san sang ({e}) - cho, khong chup man hinh chinh"
                        ));
                        huge_log_at = std::time::Instant::now();
                    }
                    next_capture_retry =
                        std::time::Instant::now() + Duration::from_millis(capture_backoff_ms);
                    capture_backoff_ms = (capture_backoff_ms * 2).min(400);
                    // Màn hình ảo có thể vừa bị ngắt khỏi desktop: thử bật Extend lại.
                    if capturing_virtual
                        && capture_backoff_ms >= 200
                        && !driver::extend_topology_active()
                    {
                        let _ = driver::apply_extend_topology();
                    }
                }
            }
        } else {
            // Đang chờ màn hình ảo ổn định lại: ngủ ngắn, không quay vòng CPU.
            std::thread::sleep(Duration::from_millis(5));
        }
        let nv12 = match frame_opt {
            Some(frame) => {
                idle_since = std::time::Instant::now();
                org_x = frame.meta.output_origin_x;
                org_y = frame.meta.output_origin_y;
                // Nguồn chụp nhanh hơn nhịp mục tiêu (vd 120 Hz khi con trỏ di
                // chuyển): bỏ khung thừa NGAY tại đây, trước khi đọc NV12/nén/gửi.
                if !frame_pacer.allow(pacer_started_at.elapsed().as_micros() as u64, target_fps) {
                    continue;
                }
                // Chỉ đếm khung thật sự được xử lý: khung bị chặn nhịp không phải
                // dấu hiệu máy chính quá tải, đếm vào sẽ khiến `load_cap_decision`
                // hạ fps oan (nguồn 120 Hz bị bỏ một nửa).
                win_captured += 1;
                let read: Result<Vec<u8>, String> = match (capture.as_mut(), &frame.payload) {
                    (Some(cap), FramePayload::GpuTexture(tex)) => {
                        // Ưu tiên GPU máy chính: đổi màu (và scale nếu bật hồ sơ
                        // 720p) ngay trên GPU, CPU chỉ đọc NV12 về. Driver không
                        // nhận thì lùi về đường CPU cũ, hình vẫn đúng.
                        match cap.read_nv12_gpu_into(tex, w, h, &mut nv12_buf) {
                            Ok(Some(_)) => Ok(std::mem::take(&mut nv12_buf)),
                            Ok(None) => {
                                if w == cap_w && h == cap_h {
                                    cap.read_nv12_into(tex, &mut nv12_buf)
                                        .map(|_| std::mem::take(&mut nv12_buf))
                                        .map_err(|e| e.to_string())
                                } else {
                                    match read_texture_bgra(cap.device(), cap.context(), tex) {
                                        Ok((bgra, _, _)) => {
                                            let bgra = scale_bgra(&bgra, cap_w, cap_h, w, h);
                                            bgra_to_nv12(&bgra, w, h).map_err(|e| e.to_string())
                                        }
                                        Err(e) => Err(e.to_string()),
                                    }
                                }
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    }
                    (_, FramePayload::Cpu(b)) => {
                        if w == cap_w && h == cap_h {
                            bgra_to_nv12(b, w, h).map_err(|e| e.to_string())
                        } else {
                            let bgra = scale_bgra(b, cap_w, cap_h, w, h);
                            bgra_to_nv12(&bgra, w, h).map_err(|e| e.to_string())
                        }
                    }
                    (None, _) => Err("TS-CAP-008 capture vừa mất".to_string()),
                };
                match read {
                    Ok(v) => {
                        // Đã có khung thật: nếu lần sau mất capture quá 8 giây
                        // thì lại được phép phát khung nền tạm.
                        solid_sent = false;
                        v
                    }
                    Err(e) => {
                        // Thiết bị D3D bị gỡ/đặt lại giữa chừng: tạo lại capture
                        // thay vì kết thúc cả phiên.
                        if capture.take().is_some() {
                            if huge_log_at.elapsed() >= Duration::from_secs(1) {
                                write_encoder_note(&format!(
                                    "doc khung loi - tao lai capture: {e}"
                                ));
                                huge_log_at = std::time::Instant::now();
                            }
                            next_capture_retry = std::time::Instant::now();
                            capture_backoff_ms = 50;
                            continue;
                        }
                        return Err(e);
                    }
                }
            }
            None => {
                if let Some(prev) = &last_nv12
                    && last_sent_at.elapsed() >= Duration::from_secs(2)
                {
                    // Màn hình đứng yên (hoặc đang tạo lại capture): phát lại khung
                    // tĩnh để giữ phiên sống ở máy nhận.
                    prev.clone()
                } else if last_nv12.is_none()
                    && capture.is_some()
                    && idle_since.elapsed() > Duration::from_secs(3)
                {
                    // Màn hình ảo chưa gửi khung khởi tạo nào: tạo lại capture.
                    idle_since = std::time::Instant::now();
                    capture = None;
                    next_capture_retry = std::time::Instant::now();
                    capture_backoff_ms = 50;
                    continue;
                } else if last_nv12.is_none()
                    && !solid_sent
                    && idle_since.elapsed() > Duration::from_secs(8)
                {
                    // Màn hình ảo không gửi frame khởi tạo: tự tạo khung nền tối để có hình ngay.
                    solid_sent = true;
                    let mut solid = vec![128u8; (w * h * 3 / 2) as usize];
                    solid[..(w * h) as usize].fill(32);
                    solid
                } else {
                    continue;
                }
            }
        };
        // Luôn giữ bản sao khung thật GẦN NHẤT (xem `remember_last_frame`):
        // khung phát lại lúc màn hình đứng yên phải đúng là khung vừa gửi,
        // không được là khung đen cũ từ đầu phiên.
        remember_last_frame(&mut last_nv12, &nv12);
        last_sent_at = std::time::Instant::now();
        let meta = FrameMeta {
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: false,
            output_origin_x: 0,
            output_origin_y: 0,
            width: w,
            height: h,
            timestamp_100ns: 0,
            // IDR định kỳ 3 giây/lần; máy nhận xin IDR gấp (TKRQ) thì phát ngay.
            keyframe: force_keyframe.swap(false, std::sync::atomic::Ordering::Relaxed)
                || last_keyframe_at.elapsed() >= Duration::from_secs(3),
        };
        if hw_encoder.as_ref().is_some_and(|worker| !worker.alive()) {
            // Luồng nén phần cứng đã thoát (panic): khởi tạo lại cả hai bộ
            // nén cho kích thước hiện tại thay vì gửi khung vào khoảng không.
            write_encoder_note("luong nen phan cung da dung - khoi tao lai");
            let (new_hw, new_soft) = start_encoders(w, h)?;
            hw_encoder = new_hw;
            encoder = new_soft;
            nv12_buf = nv12;
            continue;
        }
        if meta.keyframe {
            last_keyframe_at = std::time::Instant::now();
        }
        if let Some(worker) = &mut hw_encoder {
            // Chỉ đưa khung mới nhất vào bộ nén; khung đang chờ bị thay thế nếu
            // bộ nén chậm hơn nhịp chụp, nhờ vậy độ trễ không tăng. Chuyển luôn
            // quyền sở hữu bộ đệm NV12 (không chép thêm 3,1 MB mỗi khung).
            worker.submit_owned(meta, nv12);
            nv12_buf = worker.take_buffer().unwrap_or_default();
        } else {
            let nv12_frame = VideoFrame {
                meta,
                payload: FramePayload::Cpu(nv12),
            };
            let encoded = encoder
                .as_mut()
                .ok_or_else(|| "TS-SEND-001 thiếu bộ nén".to_string())?
                .encode(&nv12_frame)
                .map_err(|e| e.to_string());
            // Trả lại bộ đệm NV12 cho khung sau (xem `nv12_buf` ở trên).
            if let FramePayload::Cpu(buf) = nv12_frame.payload {
                nv12_buf = buf;
            }
            if let Some(pkt) = encoded?
                && pkt_q_tx.send(pkt).is_err()
            {
                return Err("TS-SEND-002 luồng gửi mạng đã dừng".to_string());
            }
        }
        // Gói phần cứng đã được luồng nén đẩy thẳng vào luồng gửi mạng, không
        // còn phải chờ vòng chụp này lấy ra.
        if let Ok(mut st) = origin_state.lock() {
            *st = (org_x, org_y, cap_w as f32, cap_h as f32);
        }
        // Thống kê 2 giây/lần. Nếu màn hình VẪN đang đổi (win_captured cao) mà
        // gửi không nổi ~85% nhịp mục tiêu thì máy chính đang quá tải: hạ nhịp để
        // không dồn việc, giữ độ trễ phẳng. Khi theo kịp trở lại thì nâng dần.
        if win_start.elapsed() >= Duration::from_secs(2) {
            let sent_now = sent_count();
            let sent_in_window = sent_now.saturating_sub(win_sent_base);
            if let Some(next_cap) = load_cap_decision(
                load_fps_cap,
                fps,
                target_fps,
                win_captured,
                sent_in_window,
                win_start.elapsed().as_secs_f32(),
            ) {
                if next_cap < load_fps_cap {
                    write_encoder_note(&format!(
                        "may chinh qua tai: gui {:.1} fps, ha nhip {}",
                        sent_in_window as f32 / win_start.elapsed().as_secs_f32(),
                        controller.fps().min(next_cap)
                    ));
                }
                load_fps_cap = next_cap;
            }
            // Đo CPU toàn máy (tác vụ khác như tab Chrome/Edge) mỗi cửa sổ ~2 giây:
            // bận kéo dài thì hạ trần về 30 fps, rảnh lại thì nâng về hồ sơ gốc.
            let sys_now = read_system_times();
            let busy = match (sys_times_prev, sys_now) {
                (Some(p), Some(c)) => system_busy_ratio(p, c),
                _ => None,
            };
            sys_times_prev = sys_now;
            if let Some(new_cap) = cpu_cap.observe(busy, fps) {
                if new_cap < cpu_fps_cap {
                    write_encoder_note(&format!(
                        "may chinh ban (CPU {:.0}%): ha tran gui {} -> {} fps",
                        busy.unwrap_or(0.0) * 100.0,
                        cpu_fps_cap,
                        new_cap
                    ));
                } else {
                    write_encoder_note(&format!(
                        "may chinh ranh (CPU {:.0}%): nang tran gui {} -> {} fps",
                        busy.unwrap_or(0.0) * 100.0,
                        cpu_fps_cap,
                        new_cap
                    ));
                }
                cpu_fps_cap = new_cap;
            }
            if !SEND_CONNECTED.load(std::sync::atomic::Ordering::Relaxed) {
                let peer = tkrq_peer.lock().ok().and_then(|p| *p);
                if let Some(addr) = peer {
                    // Có TKRQ = máy phụ đã nhận gói, đúng PIN và ghép được khung,
                    // nhưng chưa xác nhận vẽ được hình. Đừng báo kiểm tra IP/PIN nữa.
                    crate::server::set_send_text(&format!(
                        "ĐANG GỬI tới {target}... máy phụ {addr} đã nhận gói và xin IDR nhưng chưa xác nhận vẽ được hình. Kiểm tra cửa sổ hình/bộ giải mã trên máy phụ (hai máy nên dùng cùng phiên bản) và xem %TEMP%\\TwinScreen-display.log, TwinScreen-decode.log trên máy phụ."
                    ));
                    if send_started_at.elapsed() >= Duration::from_secs(8) && !no_ack_logged {
                        no_ack_logged = true;
                        write_encoder_note(&format!(
                            "may nhan {addr} da gui TKRQ nhung chua co TSAK sau 8s - kiem tra cua so hinh/bo giai ma tren may phu"
                        ));
                    }
                } else {
                    crate::server::set_send_text(&format!(
                        "ĐANG GỬI tới {target}... chưa nhận xác nhận từ máy phụ (kiểm tra IP, cổng, mã PIN của máy phụ và tường lửa UDP)."
                    ));
                    if send_started_at.elapsed() >= Duration::from_secs(8) && !no_ack_logged {
                        no_ack_logged = true;
                        write_encoder_note(
                            "chua nhan xac nhan TSAK sau 8s - kiem tra IP/cong/PIN/tuong lua",
                        );
                    }
                }
            }
            win_start = std::time::Instant::now();
            win_captured = 0;
            win_sent_base = sent_now;
        }
    }
    // Dừng hẳn mọi luồng con trước khi chờ luồng gửi mạng. Trước đây kênh gói
    // vẫn còn bản sao `pkt_tx_for_hw` nên luồng gửi chờ `recv` mãi không thoát,
    // `join` treo vĩnh viễn: bấm Dừng kết nối không bao giờ xong và phiên sau bị
    // chồng lên phiên cũ ("Phiên gửi trước chưa dừng xong").
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    drop(pkt_tx_for_hw);
    drop(pkt_q_tx);
    drop(hw_encoder);
    drop(encoder);
    if let Some(h) = sender_handle {
        let _ = h.join();
    }
    write_encoder_note(&format!(
        "=== ket thuc phien gui toi {target}: sent_frames={}, sent_packets={} ===",
        sent_frames.load(std::sync::atomic::Ordering::Relaxed),
        sent_packets.load(std::sync::atomic::Ordering::Relaxed),
    ));
    if let Ok(g) = send_error.lock()
        && let Some(e) = g.as_ref()
    {
        return Err(e.clone());
    }
    if peer_stopped.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(format!(
            "Máy nhận đã dừng kết nối (đóng cửa sổ hình hoặc bấm Dừng kết nối). Đã gửi {} khung / {} gói trước khi dừng.",
            sent_frames.load(std::sync::atomic::Ordering::Relaxed),
            sent_packets.load(std::sync::atomic::Ordering::Relaxed),
        ));
    }
    Ok(format!(
        "Đã gửi hình tới {target}: sent_frames={}, sent_packets={}, driver ảo: {driver_note}",
        sent_frames.load(std::sync::atomic::Ordering::Relaxed),
        sent_packets.load(std::sync::atomic::Ordering::Relaxed),
    ))
}

fn run_net_send_mode(args: &[String]) -> Result<(), String> {
    let target = get_arg(args, "--target").unwrap_or_else(|| "127.0.0.1:9999".to_string());
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let summary = run_net_send_capture(
        &target,
        "twinscreen-loopback-test-secret",
        10,
        120,
        &cancel,
        1920,
        8_000_000,
        60,
    )?;
    println!("{summary}");
    Ok(())
}

#[cfg(test)]
mod input_diag_tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    fn cursor_pos() -> (i32, i32) {
        let mut pt = windows::Win32::Foundation::POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        (pt.x, pt.y)
    }

    #[test]
    #[ignore = "diagnostic moves the real mouse cursor on the dev machine"]
    fn diag_set_cursor_pos_moves_pointer() {
        let ox = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let oy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let ow = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        let oh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
        assert!(ow > 0 && oh > 0, "không đọc được kích thước màn hình ảo");
        let original = cursor_pos();
        let (tx, ty) = (ox + ow / 3, oy + oh / 2);
        let fx = (tx - ox) as f32 / ow as f32;
        let fy = (ty - oy) as f32 / oh as f32;
        let state = Mutex::new((ox, oy, ow as f32, oh as f32));
        inject_input(0, fx.to_bits() as i32, fy.to_bits() as i32, &state);
        let actual = cursor_pos();
        eprintln!("CURSOR_MOVE expected=({tx},{ty}) actual={actual:?}");
        let moved = (actual.0 - tx).abs() <= 2 && (actual.1 - ty).abs() <= 2;
        let _ = unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetCursorPos(original.0, original.1)
        };
        assert!(moved, "SetCursorPos không đưa chuột tới vị trí mong đợi");
    }

    #[test]
    #[ignore = "diagnostic extracts the real system cursor image via GDI"]
    fn diag_extract_cursor_image() {
        use windows::Win32::UI::WindowsAndMessaging::{IDC_ARROW, LoadCursorW};
        // Tiến trình test có thể không có con trỏ đang hiển thị (handle null):
        // trích từ con trỏ hệ thống vẫn kiểm chứng toàn bộ đường GDI.
        let h_arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.expect("LoadCursorW IDC_ARROW");
        let img = extract_cursor_image(h_arrow).expect("trich xuat con tro that bai");
        let visible = img
            .bgra
            .iter()
            .skip(3)
            .step_by(4)
            .filter(|&&a| a > 0)
            .count();
        eprintln!(
            "CURSOR_IMG w={} h={} hx={} hy={} opaque_px={} bytes={}",
            img.w,
            img.h,
            img.hx,
            img.hy,
            visible,
            img.bgra.len()
        );
        assert!(img.w > 0 && img.h > 0);
        assert_eq!(img.bgra.len(), img.w as usize * img.h as usize * 4);
        assert!(
            visible > 0,
            "con tro trich duoc nhung khong co diem nao hien thi"
        );
        assert!(img.hx < img.w && img.hy < img.h, "hotspot ngoai hinh");
    }

    /// Chạy trong gate: con trỏ I-beam của ô nhập chữ phải có điểm hiển thị.
    /// Trước đây ảnh này có alpha toàn 0 nên Windows vẽ cả khung chữ nhật đen.
    #[test]
    fn ibeam_cursor_has_visible_glyph() {
        use windows::Win32::UI::WindowsAndMessaging::{IDC_IBEAM, LoadCursorW};
        let Ok(h) = (unsafe { LoadCursorW(None, IDC_IBEAM) }) else {
            return;
        };
        let Some(img) = extract_cursor_image(h) else {
            return;
        };
        let opaque = img
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .count();
        eprintln!("IBEAM_CHECK {}x{} opaque={opaque}", img.w, img.h);
        assert!(
            opaque >= 8,
            "I-beam khong co diem hien thi (se thanh o den)"
        );
        assert!(
            opaque < img.w as usize * img.h as usize,
            "I-beam bi duc toan khung (o den)"
        );
        // Phải có cả ruột trắng lẫn viền đen (trước đây XOR biến thành trắng
        // trơn: trên trang trắng mất gạch ngang dưới, không có viền đen).
        let c = img.w as usize;
        let mut black_opaque = 0usize;
        let mut white_opaque = 0usize;
        let mut bottom_row = 0usize;
        let mut last_y = 0usize;
        for (i, p) in img.bgra.as_chunks::<4>().0.iter().enumerate() {
            if p[3] == 0 {
                continue;
            }
            let y = i / c;
            if y > last_y {
                last_y = y;
                bottom_row = 1;
            } else if y == last_y {
                bottom_row += 1;
            }
            if p[0] < 40 && p[1] < 40 && p[2] < 40 {
                black_opaque += 1;
            } else if p[0] > 215 && p[1] > 215 && p[2] > 215 {
                white_opaque += 1;
            }
        }
        assert!(
            black_opaque >= 4,
            "I-beam thieu vien den (black={black_opaque})"
        );
        assert!(
            white_opaque >= 4,
            "I-beam thieu ruot trang (white={white_opaque})"
        );
        assert!(
            bottom_row >= 3,
            "I-beam mat thanh ngang duoi (day={bottom_row} diem)"
        );
    }

    /// Đo thật: hình con trỏ hệ thống (mũi tên, I-beam, bàn tay, mũi tên ngang)
    /// có kênh alpha đúng không. Nếu alpha toàn 255 thì khi dựng `HCURSOR` ở máy
    /// nhận sẽ thành một ô đen bao quanh hình (lỗi "khung ô đen" khi vào ô nhập chữ).
    #[test]
    #[ignore = "diagnostic extracts system cursors via GDI"]
    fn diag_cursor_alpha_stats() {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDC_ARROW, IDC_HAND, IDC_IBEAM, IDC_SIZEWE, LoadCursorW,
        };
        for (label, id) in [
            ("ARROW", IDC_ARROW),
            ("IBEAM", IDC_IBEAM),
            ("HAND", IDC_HAND),
            ("SIZEWE", IDC_SIZEWE),
        ] {
            let h = match unsafe { LoadCursorW(None, id) } {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("{label}: LoadCursorW loi {e}");
                    continue;
                }
            };
            let Some(img) = extract_cursor_image(h) else {
                eprintln!("{label}: khong trich duoc");
                continue;
            };
            let mut zero = 0usize;
            let mut full = 0usize;
            let mut mid = 0usize;
            let mut black_opaque = 0usize;
            let mut min_x = u32::MAX;
            let mut min_y = u32::MAX;
            let mut max_x = 0u32;
            let mut max_y = 0u32;
            for y in 0..img.h as u32 {
                for x in 0..img.w as u32 {
                    let p = ((y * img.w as u32 + x) * 4) as usize;
                    let a = img.bgra[p + 3];
                    match a {
                        0 => zero += 1,
                        255 => full += 1,
                        _ => mid += 1,
                    }
                    if a > 0 {
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                        if img.bgra[p] < 8 && img.bgra[p + 1] < 8 && img.bgra[p + 2] < 8 {
                            black_opaque += 1;
                        }
                    }
                }
            }
            let nonzero_rgb = img
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
                .count();
            eprintln!(
                "{label}: {}x{} hotspot=({},{}) alpha0={zero} alpha255={full} alpha_mid={mid} opaque_black={black_opaque} nonzero_rgb={nonzero_rgb} bbox=({min_x},{min_y})-({max_x},{max_y})",
                img.w, img.h, img.hx, img.hy
            );
            // Chi tiết bitmap nguồn: độ sâu màu của hbmColor/hbmMask.
            {
                use windows::Win32::Graphics::Gdi::{BITMAP, GetObjectW};
                use windows::Win32::UI::WindowsAndMessaging::{CopyIcon, DestroyIcon, GetIconInfo};
                if let Ok(icon) = unsafe { CopyIcon(h) } {
                    let mut ii = windows::Win32::UI::WindowsAndMessaging::ICONINFO::default();
                    if unsafe { GetIconInfo(icon, &mut ii) }.is_ok() {
                        let info = |hb: windows::Win32::Graphics::Gdi::HBITMAP| {
                            let mut bm = BITMAP::default();
                            let n = unsafe {
                                GetObjectW(
                                    hb,
                                    std::mem::size_of::<BITMAP>() as i32,
                                    Some(&mut bm as *mut _ as *mut _),
                                )
                            };
                            (n, bm.bmBitsPixel, bm.bmWidth, bm.bmHeight)
                        };
                        let (cn, cbpp, cw, chh) = info(ii.hbmColor);
                        let (mn, mbpp, mw, mh) = info(ii.hbmMask);
                        eprintln!(
                            "  {label} bitmaps: color(n={cn} bpp={cbpp} {cw}x{chh}) mask(n={mn} bpp={mbpp} {mw}x{mh})"
                        );
                        let _ = unsafe { windows::Win32::Graphics::Gdi::DeleteObject(ii.hbmColor) };
                        let _ = unsafe { windows::Win32::Graphics::Gdi::DeleteObject(ii.hbmMask) };
                    }
                    let _ = unsafe { DestroyIcon(icon) };
                }
            }
        }
    }

    #[test]
    #[ignore = "diagnostic sends real wheel/key events and prints SendInput log"]
    fn diag_sendinput_log() {
        let state = Mutex::new((0, 0, 1920.0, 1080.0));
        inject_input(7, 120, 0, &state);
        inject_input(8, 0x7c, 0, &state);
        inject_input(9, 0x7c, 0, &state);
        let path = std::env::temp_dir().join("TwinScreen-input.log");
        let log = std::fs::read_to_string(path).unwrap_or_default();
        let tail: Vec<&str> = log.lines().rev().take(8).collect();
        eprintln!("INPUTLOG_XE={}", tail.len());
        for line in tail.iter().rev() {
            eprintln!("INPUTLOG {line}");
        }
    }

    /// Kiểm tra vòng lặp đầy đủ (chụp DXGI -> H.264 -> UDP -> ráp mảnh -> giải mã)
    /// với bộ giải mã Media Foundation. Cần máy có màn hình đang hoạt động.
    #[test]
    #[ignore = "can DXGI + man hinh that"]
    fn loopback_mf() {
        let s = super::run_loopback_mode_capture_with(false).expect("loopback MF");
        println!("{s}");
    }

    /// Như trên nhưng dùng bộ giải mã độ trễ thấp OpenH264.
    #[test]
    #[ignore = "can DXGI + man hinh that"]
    fn loopback_low_latency() {
        let s = super::run_loopback_mode_capture_with(true).expect("loopback OpenH264");
        println!("{s}");
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    fn cursor_packet(fx: f32, fy: f32, vis: bool, shape: u32, scale: Option<f32>) -> Vec<u8> {
        cursor_packet_seq(fx, fy, vis, shape, scale, None)
    }

    fn cursor_packet_seq(
        fx: f32,
        fy: f32,
        vis: bool,
        shape: u32,
        scale: Option<f32>,
        seq: Option<u32>,
    ) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(b"TSC1");
        p.extend_from_slice(&fx.to_bits().to_le_bytes());
        p.extend_from_slice(&fy.to_bits().to_le_bytes());
        p.push(u8::from(vis));
        p.extend_from_slice(&shape.to_le_bytes());
        if let Some(s) = scale {
            p.extend_from_slice(&s.to_le_bytes());
        }
        if let Some(q) = seq {
            if scale.is_none() {
                p.extend_from_slice(&1.0f32.to_le_bytes());
            }
            p.extend_from_slice(&q.to_le_bytes());
        }
        p
    }

    /// Gói TSC1 mới phải mang đúng hệ số phóng con trỏ của máy chính.
    #[test]
    fn cursor_packet_carries_remote_scale() {
        let p = cursor_packet(0.25, 0.75, true, 7, Some(1.25));
        let parsed = parse_cursor_packet(&p).expect("đọc được gói TSC1");
        assert!((parsed.0 - 0.25).abs() < 1e-5);
        assert!((parsed.1 - 0.75).abs() < 1e-5);
        assert!(parsed.2);
        assert_eq!(parsed.3, 7);
        assert!((parsed.4 - 1.25).abs() < 1e-5);
        assert!(parsed.5.is_none());
    }

    /// Gói cũ 17 byte (chưa có hệ số phóng) vẫn phải đọc được, mặc định 1.0.
    #[test]
    fn cursor_packet_without_scale_defaults_to_one() {
        let p = cursor_packet(0.5, 0.5, false, 3, None);
        assert_eq!(p.len(), 17);
        let parsed = parse_cursor_packet(&p).expect("đọc được gói TSC1 cũ");
        assert!((parsed.4 - 1.0).abs() < 1e-6);
        assert_eq!(parsed.3, 3);
        assert!(parsed.5.is_none());
    }

    /// Gói 25 byte mang số thứ tự; bộ lọc chỉ nhận gói mới hơn (kể cả khi số
    /// thứ tự quay vòng 32-bit) và luôn nhận gói cũ không có số thứ tự.
    #[test]
    fn cursor_packet_seq_is_parsed_and_stale_packets_are_dropped() {
        let p = cursor_packet_seq(0.4, 0.6, true, 5, Some(1.25), Some(100));
        assert_eq!(p.len(), 25);
        let parsed = parse_cursor_packet(&p).expect("đọc được gói TSC1 có số thứ tự");
        assert_eq!(parsed.5, Some(100));
        let gate = CursorSeqGate::default();
        assert!(gate.accept(Some(100)));
        assert!(!gate.accept(Some(100)), "bản trùng phải bị bỏ");
        assert!(!gate.accept(Some(99)), "gói cũ tới muộn phải bị bỏ");
        assert!(gate.accept(Some(101)));
        let state: display::CursorState = std::sync::Arc::new(std::sync::Mutex::new(None));
        let shapes: display::CursorShapes =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut frags = ShapeFrags::new();
        let newer = cursor_packet_seq(0.9, 0.1, true, 6, Some(1.0), Some(102));
        let older = cursor_packet_seq(0.1, 0.1, true, 5, Some(1.0), Some(101));
        assert!(consume_cursor_datagram(
            &newer, &state, &shapes, &mut frags, &gate
        ));
        assert!(consume_cursor_datagram(
            &older, &state, &shapes, &mut frags, &gate
        ));
        let got = state.lock().expect("khoá").expect("có trạng thái");
        assert!((got.0 - 0.9).abs() < 1e-5, "gói cũ không được ghi đè");
        assert_eq!(got.3, 6);
        // Gói không có số thứ tự (bản cũ) vẫn được nhận.
        assert!(gate.accept(None));
        // Quay vòng u32: 0xFFFF_FFFF -> 0 là mới hơn.
        let wrap_gate = CursorSeqGate::default();
        assert!(wrap_gate.accept(Some(u32::MAX)));
        assert!(wrap_gate.accept(Some(0)));
        assert!(!wrap_gate.accept(Some(u32::MAX)));
    }

    #[test]
    fn cursor_packet_rejects_other_datagrams() {
        assert!(parse_cursor_packet(b"TSC2").is_none());
        assert!(parse_cursor_packet(b"TSC1\x00\x00").is_none());
    }

    /// Cổng con trỏ là cổng hình + 1; chuỗi không có cổng hợp lệ thì giữ nguyên.
    #[test]
    fn cursor_port_is_one_above_video_port() {
        assert_eq!(
            with_shifted_port("192.168.1.5:9999", 1),
            "192.168.1.5:10000"
        );
        assert_eq!(with_shifted_port("10.0.0.2:10000", 1), "10.0.0.2:10001");
        assert_eq!(with_shifted_port("192.168.1.5", 1), "192.168.1.5");
        assert_eq!(with_shifted_port("192.168.1.5:abc", 1), "192.168.1.5:abc");
        // Không tràn cổng thành 0.
        assert_eq!(
            with_shifted_port("192.168.1.5:65535", 1),
            "192.168.1.5:65535"
        );
    }

    /// Datagram con trỏ đi qua đường riêng vẫn cập nhật đúng trạng thái, và gói
    /// không phải con trỏ thì trả `false` để nhường cho bộ ráp mảnh hình.
    #[test]
    fn cursor_datagram_updates_state_only_for_cursor_packets() {
        let state: display::CursorState = std::sync::Arc::new(std::sync::Mutex::new(None));
        let shapes: display::CursorShapes =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let gate = CursorSeqGate::default();
        let mut frags = ShapeFrags::new();
        let p = cursor_packet(0.125, 0.25, true, 9, Some(1.5));
        assert!(consume_cursor_datagram(
            &p, &state, &shapes, &mut frags, &gate
        ));
        let got = state
            .lock()
            .expect("khoá trạng thái con trỏ")
            .expect("đã có trạng thái con trỏ");
        assert!((got.0 - 0.125).abs() < 1e-5);
        assert!((got.1 - 0.25).abs() < 1e-5);
        assert!(got.2);
        assert_eq!(got.3, 9);
        assert!(!consume_cursor_datagram(
            b"TSAK", &state, &shapes, &mut frags, &gate
        ));
    }

    /// Cổng con trỏ riêng phải nhận gói TSC1 thật và cập nhật trạng thái; đây là
    /// đường chính giữ con trỏ mượt (không xếp hàng sau gói hình).
    #[test]
    fn dedicated_cursor_port_delivers_to_state() {
        let recv = UdpSocket::bind(("127.0.0.1", 0)).expect("bind cổng con trỏ");
        let port = recv.local_addr().expect("địa chỉ cổng con trỏ").port();
        let state: display::CursorState = std::sync::Arc::new(std::sync::Mutex::new(None));
        let shapes: display::CursorShapes =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = spawn_cursor_receiver(
            recv,
            std::sync::Arc::clone(&state),
            shapes,
            std::sync::Arc::new(CursorSeqGate::default()),
            std::sync::Arc::clone(&cancel),
            closed,
        );
        let sender = UdpSocket::bind(("127.0.0.1", 0)).expect("bind cổng gửi thử");
        let pkt = cursor_packet(0.5, 0.25, true, 42, Some(1.0));
        sender
            .send_to(&pkt, ("127.0.0.1", port))
            .expect("gửi TSC1 thử");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline
            && state.lock().map(|g| g.is_none()).unwrap_or(true)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        let got = state
            .lock()
            .expect("khoá trạng thái")
            .expect("cổng con trỏ phải nhận được TSC1");
        assert_eq!(got.3, 42);
        assert!(got.2);
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = thread.join();
    }

    /// Hình con trỏ 80 px (26 mảnh 1 KB) gửi qua cổng con trỏ phải ráp đủ và
    /// giữ nguyên từng byte BGRA/điểm nóng — đây là hình gửi mỗi lần đổi kiểu
    /// con trỏ, không được làm rơi mảnh hay đổi cỡ.
    #[test]
    fn cursor_shape_80px_reassembles_from_port_one_datagrams() {
        let recv = UdpSocket::bind(("127.0.0.1", 0)).expect("bind cổng nhận thử");
        recv.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("đặt hạn nhận");
        let port = recv.local_addr().expect("địa chỉ nhận").port();
        let sender = UdpSocket::bind(("127.0.0.1", 0)).expect("bind cổng gửi thử");
        let img = CursorImage {
            w: 80,
            h: 80,
            hx: 4,
            hy: 5,
            bgra: (0..80u32 * 80 * 4).map(|i| (i % 251) as u8).collect(),
        };
        send_cursor_shape(&sender, &[format!("127.0.0.1:{port}")], 77, &img);
        let state: display::CursorState = std::sync::Arc::new(std::sync::Mutex::new(None));
        let shapes: display::CursorShapes =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let gate = CursorSeqGate::default();
        let mut frags = ShapeFrags::new();
        let mut buf = [0u8; 2048];
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline
            && shapes.lock().map(|m| !m.contains_key(&77)).unwrap_or(true)
        {
            match recv.recv(&mut buf) {
                Ok(n) => {
                    assert!(consume_cursor_datagram(
                        &buf[..n],
                        &state,
                        &shapes,
                        &mut frags,
                        &gate
                    ));
                }
                Err(_) => break,
            }
        }
        let got = shapes
            .lock()
            .expect("khoá bảng hình")
            .get(&77)
            .cloned()
            .expect("phải ráp đủ hình con trỏ 80x80");
        assert_eq!((got.w, got.h, got.hx, got.hy), (80, 80, 4, 5));
        assert_eq!(got.bgra.as_slice(), img.bgra.as_slice());
    }

    /// Mở/đóng phiên nghe hai lần liên tiếp: lần sau phải bind được cổng và thoát
    /// gọn, không treo luồng giải mã/cửa sổ của lần trước (lỗi kết nối lại).
    #[test]
    fn recv_session_can_restart_and_ends_by_idle() {
        for round in 0..2 {
            let sock = UdpSocket::bind(("127.0.0.1", 0)).expect("bind socket thử");
            let port = sock.local_addr().expect("local_addr").port();
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let started = std::time::Instant::now();
            let res = run_net_recv_on_socket(sock, port, 5, "pin-thu", 1, &cancel, true);
            assert!(res.is_ok(), "vòng {round}: {res:?}");
            assert!(
                started.elapsed() < Duration::from_secs(4),
                "vòng {round} thoát quá chậm"
            );
        }
    }

    #[test]
    fn remember_last_frame_replaces_stale_frame_every_time() {
        // Khung đầu tiên (đen) rồi khung sáng tới ngay sau đó (chưa tới 2 giây):
        // bản lưu phải là khung sáng mới nhất, không kẹt ở khung đen đầu phiên.
        let mut slot = None;
        remember_last_frame(&mut slot, &[0u8; 16]);
        assert_eq!(slot.as_deref(), Some(&[0u8; 16][..]));
        remember_last_frame(&mut slot, &[200u8; 16]);
        assert_eq!(slot.as_deref(), Some(&[200u8; 16][..]));
        // Giữ bản sao độc lập với bộ đệm nguồn bị ghi đè sau đó.
        let mut src = vec![7u8; 16];
        remember_last_frame(&mut slot, &src);
        src.fill(1);
        assert_eq!(slot.as_deref(), Some(&[7u8; 16][..]));
        // Cùng dung lượng thì tái dùng bộ đệm cũ.
        let cap_before = slot.as_ref().map(Vec::capacity).unwrap_or(0);
        remember_last_frame(&mut slot, &[9u8; 16]);
        assert_eq!(slot.as_deref(), Some(&[9u8; 16][..]));
        assert_eq!(slot.as_ref().map(Vec::capacity), Some(cap_before));
    }

    #[test]
    fn bounded_au_queue_drops_oldest_and_never_clears_all() {
        let mut q = std::collections::VecDeque::new();
        assert!(!push_bounded_au(&mut q, 1, 2));
        assert!(!push_bounded_au(&mut q, 2, 2));
        assert!(push_bounded_au(&mut q, 3, 2));
        assert_eq!(q.into_iter().collect::<Vec<_>>(), vec![2, 3]);
        let mut q = std::collections::VecDeque::new();
        assert!(!push_bounded_au(&mut q, 8, 1));
        assert!(push_bounded_au(&mut q, 9, 1));
        assert_eq!(q.into_iter().collect::<Vec<_>>(), vec![9]);
    }

    /// Phiên trong giao diện phải KHÔNG có hạn giờ và KHÔNG tự dừng vì im lặng:
    /// người dùng chỉ được dừng bằng Esc hoặc nút Dừng kết nối (D042).
    #[test]
    fn gui_session_has_no_timeout_and_no_idle_stop() {
        assert!(session_deadline(0).is_none(), "0 phải là không giới hạn");
        assert!(session_deadline(600).is_some(), "có hạn thì vẫn có hạn");
        assert!(!idle_expired(0, Duration::from_secs(86_400)));
        assert!(!idle_expired(30, Duration::from_secs(29)));
        assert!(idle_expired(30, Duration::from_secs(31)));
    }

    /// Hạ trần nhịp chỉ khi màn hình thật sự có đủ khung mới mà gửi không nổi;
    /// màn hình đổi ít (video 50 fps, màn hình đứng yên) không được bị hạ oan.
    #[test]
    fn load_cap_only_lowers_when_source_is_busy_but_send_lags() {
        // Nguồn 120 fps nhưng chỉ gửi 40 fps trong 2 s -> quá tải thật: hạ 15%.
        assert_eq!(load_cap_decision(120, 120, 120, 240, 80, 2.0), Some(102));
        // Nguồn video 50 fps: gửi 50 fps là bình thường, giữ nguyên trần.
        assert_eq!(load_cap_decision(60, 60, 60, 100, 100, 2.0), None);
        // Màn hình đứng yên: quá ít khung chụp, không kết luận quá tải.
        assert_eq!(load_cap_decision(60, 60, 60, 10, 10, 2.0), None);
        // Bộ điều tiết mạng đang tự hạ fps: trần quá tải không hạ theo oan.
        assert_eq!(load_cap_decision(60, 60, 45, 120, 85, 2.0), None);
    }

    #[test]
    fn load_cap_raises_to_base_and_never_below_floor() {
        // Đã hạ còn 51, gửi/nhận đủ 60 fps -> nâng +5.
        assert_eq!(load_cap_decision(51, 60, 51, 120, 120, 2.0), Some(56));
        // Đã ở trần gốc thì không nâng quá.
        assert_eq!(load_cap_decision(60, 60, 60, 120, 120, 2.0), None);
        // Nguồn chỉ 40 fps không kéo trần lên được.
        assert_eq!(load_cap_decision(45, 60, 45, 80, 90, 2.0), None);
        // Sàn 45 khi fps chọn 60: hạ liên tục cũng không xuống dưới 45.
        assert_eq!(load_cap_decision(45, 60, 45, 120, 40, 2.0), None);
    }

    #[test]
    fn system_busy_ratio_uses_kernel_plus_user_minus_idle() {
        // 8 nhân, 1 giây: kernel+user tăng 800, idle tăng 600 -> bận 25%.
        let prev = (1_000, 1_000, 1_000);
        let cur = (1_600, 1_500, 1_300);
        let r = system_busy_ratio(prev, cur).expect("ratio");
        assert!((r - 0.25).abs() < 1e-4, "r={r}");
        // Không có thời gian trôi qua -> không kết luận.
        assert_eq!(system_busy_ratio(prev, prev), None);
    }

    #[test]
    fn cpu_pressure_cap_lowers_after_two_busy_samples_and_restores_with_hysteresis() {
        let mut cap = CpuPressureCap::new();
        // Một mẫu bận chưa đủ, mẫu thứ hai mới hạ về 30.
        assert_eq!(cap.observe(Some(0.9), 60), None);
        assert_eq!(cap.observe(Some(0.85), 60), Some(30));
        // Đang hạ: mẫu lưng chừng xoá chuỗi đếm; cần 3 mẫu rảnh liên tiếp mới nâng.
        assert_eq!(cap.observe(Some(0.65), 60), None);
        assert_eq!(cap.observe(Some(0.4), 60), None);
        assert_eq!(cap.observe(Some(0.3), 60), None);
        assert_eq!(cap.observe(Some(0.7), 60), None);
        assert_eq!(cap.observe(Some(0.4), 60), None);
        assert_eq!(cap.observe(Some(0.3), 60), None);
        assert_eq!(cap.observe(Some(0.2), 60), Some(60));
        // Hồ sơ vốn đã 30 fps ("Tiết kiệm máy chính") thì không can thiệp.
        let mut eco = CpuPressureCap::new();
        for _ in 0..5 {
            assert_eq!(eco.observe(Some(0.99), 30), None);
        }
        // Mất mẫu (None) thì không được coi là bận: vẫn cần 2 mẫu bận thật.
        let mut miss = CpuPressureCap::new();
        assert_eq!(miss.observe(None, 60), None);
        assert_eq!(miss.observe(Some(0.95), 60), None);
        assert_eq!(miss.observe(None, 60), None);
        assert_eq!(miss.observe(Some(0.95), 60), Some(30));
    }
}

#[cfg(test)]
mod cursor_color_tests {
    use super::{derive_cursor_bgra, scale_hotspot};

    /// Hai nền đen/trắng phải suy lại đúng màu thẳng + alpha của con trỏ:
    /// trắng đục trên nền đen ra trắng/đen, trắng mờ alpha 128 ra xám 128,
    /// và alpha 0 giữ trong suốt.
    #[test]
    fn derive_cursor_bgra_recovers_color_and_alpha() {
        let black = [255u8, 255, 255, 0, 128, 128, 128, 0, 0, 0, 0, 0];
        let white = [255u8, 255, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0];
        let out = derive_cursor_bgra(&black, &white, 3, 1);
        assert_eq!(&out[0..4], &[255, 255, 255, 255]);
        // trắng alpha ~128: màu gần 255, alpha 128
        assert!(out[4] >= 250 && out[5] >= 250 && out[6] >= 250);
        assert!((126..=128).contains(&out[7]));
        assert_eq!(&out[8..12], &[0, 0, 0, 0]);
    }

    /// Con trỏ chuẩn phải ra ruột TRẮNG, viền ĐEN, ngoài viền trong suốt — đúng
    /// yêu cầu "trắng viền đen", không bị tô màu tùy chỉnh của Windows.
    #[test]
    fn derive_cursor_bgra_keeps_white_fill_and_black_outline() {
        // Ba điểm ảnh: ngoài viền (trong suốt), viền đen, ruột trắng.
        let black = [
            0u8, 0, 0, 0, // nền đen đục
            0, 0, 0, 0, // viền đen
            255, 255, 255, 0, // ruột trắng
        ];
        let white = [
            255u8, 255, 255, 0, // nền trắng
            0, 0, 0, 0, // viền vẫn đen
            255, 255, 255, 0, // ruột vẫn trắng
        ];
        let out = derive_cursor_bgra(&black, &white, 3, 1);
        assert_eq!(&out[0..4], &[0, 0, 0, 0]);
        assert_eq!(&out[4..8], &[0, 0, 0, 255]);
        assert_eq!(&out[8..12], &[255, 255, 255, 255]);
    }

    /// Con trỏ chữ I (XOR): lõi trắng đục giữ đủ thanh ngang, viền đen 1px
    /// quanh lõi để không chìm trên trang trắng và không mất nét.
    #[test]
    fn derive_cursor_bgra_ibeam_xor_gets_black_outline() {
        // 5x3: hàng giữa có thanh ngang 3 điểm XOR (trắng trên nền đen,
        // đen trên nền trắng); còn lại trong suốt.
        let mut black = vec![0u8; 5 * 3 * 4];
        let mut white = vec![255u8; 5 * 3 * 4];
        for x in 1..4 {
            let p = (5 + x) * 4;
            black[p] = 255;
            black[p + 1] = 255;
            black[p + 2] = 255;
            white[p] = 0;
            white[p + 1] = 0;
            white[p + 2] = 0;
        }
        let out = derive_cursor_bgra(&black, &white, 5, 3);
        let px = |x: usize, y: usize| {
            let p = (y * 5 + x) * 4;
            [out[p], out[p + 1], out[p + 2], out[p + 3]]
        };
        // Lõi XOR trắng đục, đủ 3 thanh ngang.
        for x in 1..4 {
            assert_eq!(px(x, 1), [255, 255, 255, 255]);
        }
        // Viền đen phía trên/dưới và hai đầu.
        assert_eq!(px(1, 0), [0, 0, 0, 255]);
        assert_eq!(px(2, 0), [0, 0, 0, 255]);
        assert_eq!(px(2, 2), [0, 0, 0, 255]);
        assert_eq!(px(0, 1), [0, 0, 0, 255]);
        assert_eq!(px(4, 1), [0, 0, 0, 255]);
        // Góc chéo kề đầu thanh cũng được tô đen cho viền liền mạch.
        assert_eq!(px(0, 0), [0, 0, 0, 255]);
        assert_eq!(px(0, 2), [0, 0, 0, 255]);
    }

    #[test]
    fn compose_mono_cursor_from_and_xor_mask_keeps_white_core_and_black_rim() {
        use super::compose_mono_cursor_bgra;
        // Mặt nạ 7×7 (lưu w×2h): nửa trên AND = 1 (trong suốt) trừ hình chữ thập;
        // nửa dưới XOR = 1 tại ruột hai thanh ngang.
        let (w, h) = (7usize, 7usize);
        let half = w * h * 4;
        let mut mask = vec![0u8; half * 2];
        // AND=255 mặc định (trong suốt)
        for p in mask[..half].as_chunks_mut::<4>().0.iter_mut() {
            p[0] = 255;
            p[1] = 255;
            p[2] = 255;
        }
        let mut clear = |x: usize, y: usize| {
            let p = (y * w + x) * 4;
            mask[p] = 0;
            mask[p + 1] = 0;
            mask[p + 2] = 0;
        };
        for x in 2..5 {
            clear(x, 2);
            clear(x, 4);
        }
        clear(3, 3);
        for y in [2usize, 4] {
            let p = half + (y * w + 3) * 4;
            mask[p] = 255;
            mask[p + 1] = 255;
            mask[p + 2] = 255;
        }
        let out = compose_mono_cursor_bgra(&mask, w as u32, h as u32);
        let px = |x: usize, y: usize| {
            let p = (y * w + x) * 4;
            [out[p], out[p + 1], out[p + 2], out[p + 3]]
        };
        // Ngoài viền 1 điểm ảnh: trong suốt.
        assert_eq!(px(0, 0), [0, 0, 0, 0]);
        assert_eq!(px(6, 6), [0, 0, 0, 0]);
        // Mọi điểm thuộc hình (AND=0 hoặc XOR=1): ruột trắng đục — đủ cả thanh
        // ngang trên, thanh ngang dưới và thân giữa.
        assert_eq!(px(3, 2), [255, 255, 255, 255]);
        assert_eq!(px(3, 4), [255, 255, 255, 255]);
        assert_eq!(px(2, 2), [255, 255, 255, 255]);
        assert_eq!(px(3, 3), [255, 255, 255, 255]);
        // Viền đen 1 điểm ảnh quanh hình (8 hướng) trên các ô trong suốt.
        assert_eq!(px(1, 2), [0, 0, 0, 255]);
        assert_eq!(px(2, 1), [0, 0, 0, 255]);
        assert_eq!(px(5, 4), [0, 0, 0, 255]);
        assert_eq!(px(4, 5), [0, 0, 0, 255]);
        assert_eq!(px(2, 3), [0, 0, 0, 255]);
    }

    /// Con trỏ chữ I thật của Windows (file theme đơn sắc 1bpp, tải đúng cỡ
    /// hiển thị như Windows vẽ) phải ra đủ lõi trắng ở CẢ thanh ngang trên lẫn
    /// thanh ngang dưới + viền đen — trước đây thanh dưới chỉ còn 1 điểm trắng.
    #[test]
    fn system_ibeam_theme_cursor_has_both_white_crossbars() {
        use super::extract_cursor_image;
        use windows::Win32::UI::WindowsAndMessaging::{
            DestroyIcon, HCURSOR, HICON, IMAGE_CURSOR, LR_LOADFROMFILE, LoadImageW,
        };
        let path = r"C:\Windows\Cursors\beam_r.cur";
        if !std::path::Path::new(path).exists() {
            return;
        }
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let Ok(h) = (unsafe {
            LoadImageW(
                None,
                windows::core::PCWSTR(wide.as_ptr()),
                IMAGE_CURSOR,
                80,
                80,
                LR_LOADFROMFILE,
            )
        }) else {
            return;
        };
        let img = extract_cursor_image(HCURSOR(h.0)).expect("trich con tro chu I that bai");
        let w = img.w as usize;
        let hgt = img.h as usize;
        let mut top = 0usize;
        let mut bottom = 0usize;
        let mut black = 0usize;
        let mut min_y = usize::MAX;
        let mut max_y = 0usize;
        for (i, p) in img.bgra.as_chunks::<4>().0.iter().enumerate() {
            if p[3] != 0 {
                let y = i / w;
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
        for (i, p) in img.bgra.as_chunks::<4>().0.iter().enumerate() {
            if p[3] == 0 {
                continue;
            }
            let y = i / w;
            if p[0] > 215 && p[1] > 215 && p[2] > 215 {
                if y * 3 < min_y * 3 + (max_y - min_y) {
                    top += 1;
                }
                if y * 3 > min_y * 3 + 2 * (max_y - min_y) {
                    bottom += 1;
                }
            } else if p[0] < 40 && p[1] < 40 && p[2] < 40 {
                black += 1;
            }
        }
        eprintln!(
            "IBEAM_THEME {}x{} white_top={top} white_bottom={bottom} black={black} y={min_y}..{max_y}",
            img.w, img.h
        );
        assert!(top >= 2, "thanh ngang TREN thieu ruot trang ({top})");
        assert!(bottom >= 2, "thanh ngang DUOI thieu ruot trang ({bottom})");
        assert!(black >= 8, "thieu vien den ({black})");
        assert!(max_y < hgt && w > 0);
        let _ = unsafe { DestroyIcon(HICON(h.0)) };
    }

    #[test]
    fn scale_hotspot_scales_and_clamps() {
        assert_eq!(scale_hotspot(0, 32, 80), 0);
        assert_eq!(scale_hotspot(16, 32, 80), 40);
        assert_eq!(scale_hotspot(31, 32, 80), 78);
        assert_eq!(scale_hotspot(999, 32, 80), 79);
    }

    #[test]
    fn cursor_size_matches_main_display_size_settings() {
        use super::cursor_size_from;
        // Windows 11 CursorBaseSize=80 (cữ lớn) ở 100% DPI -> đúng 80 px, không
        // phải ảnh gốc 32 px.
        assert_eq!(cursor_size_from(Some(80), 32, 96), 80);
        // Cùng cỡ nhưng màn hình 150% -> 120 px.
        assert_eq!(cursor_size_from(Some(80), 32, 144), 120);
        // Cỡ mặc định 32 ở 125% -> 40 px.
        assert_eq!(cursor_size_from(Some(32), 32, 120), 40);
        // Thiếu khoá registry: SM_CXCURSOR đã là pixel vật lý, không nhân DPI nữa.
        assert_eq!(cursor_size_from(None, 48, 144), 48);
        // Giá trị rác bị bỏ qua, quay về SM_CXCURSOR.
        assert_eq!(cursor_size_from(Some(0), 32, 144), 32);
        assert_eq!(cursor_size_from(Some(9999), 40, 144), 40);
    }
}
