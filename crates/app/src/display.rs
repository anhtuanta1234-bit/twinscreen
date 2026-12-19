//! Cửa sổ hiển thị hình đã giải mã ở máy nhận.
//!
//! Con trỏ chuột dùng chính con trỏ của Windows: hình con trỏ thật của máy chính
//! (gửi qua gói `TSC2`) được dựng lại thành `HCURSOR`, còn vị trí do `SetCursorPos`
//! đặt theo toạ độ máy chính gửi sang. Nhờ vậy DWM ghép con trỏ ở lớp riêng:
//! không nhấp nháy, không phải tải lại khung hình mỗi lần nhích chuột, và bấm
//! chuột luôn trúng đúng chỗ đang thấy.
//!
//! Thoát bằng `Esc`. Đóng kênh hình (máy chính dừng) thì cửa sổ tự đóng.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use twinscreen_platform::{D3D11Renderer, nv12_to_bgra};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen, CreateBitmap, CreateDIBSection,
    DIB_RGB_COLORS, DeleteObject, GetDC, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, ReleaseDC,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, HCURSOR, HWND_TOPMOST, ICONINFO,
    IsWindowVisible, LoadCursorW, MSG, PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetCursor,
    SetCursorPos, SetWindowPos, ShowWindow, TranslateMessage, WM_CLOSE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_MOUSEWHEEL, WM_QUIT, WM_SETCURSOR,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_EX_TOPMOST, WS_POPUP, WindowFromPoint,
};
use windows::core::{PCWSTR, w};

/// (fx, fy, visible, shape_id) — shape_id trỏ tới hình con trỏ thật ở `CursorShapes`.
pub type CursorState = std::sync::Arc<std::sync::Mutex<Option<(f32, f32, bool, u32)>>>;

/// Hình con trỏ thật của máy chính (BGRA kèm điểm nóng), nhận qua gói TSC2.
#[derive(Clone, Debug)]
pub struct CursorShape {
    pub w: u32,
    pub h: u32,
    pub hx: i32,
    pub hy: i32,
    pub bgra: Vec<u8>,
}

pub type CursorShapes = Arc<std::sync::Mutex<HashMap<u32, Arc<CursorShape>>>>;

pub struct DisplayHandle {
    pub tx: SyncSender<(Vec<u8>, u32, u32)>,
    pub closed: Arc<AtomicBool>,
    /// Đã vẽ được khung hình đầu tiên ra cửa sổ thật hay chưa. Giao diện chỉ báo
    /// "Kết nối thành công" khi cờ này bật, nên không còn cảnh báo thành công mà
    /// màn hình trống.
    pub rendered: Arc<AtomicBool>,
    pub addr_tx: std::sync::mpsc::Sender<std::net::SocketAddr>,
}

static WINDOW_CLOSED: AtomicBool = AtomicBool::new(false);
static INPUT_QUEUE: std::sync::Mutex<std::collections::VecDeque<(u8, i32, i32)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
/// `HCURSOR` đang dùng, để `WM_SETCURSOR` trả lại đúng hình con trỏ (0 = ẩn).
static CURRENT_CURSOR: AtomicUsize = AtomicUsize::new(0);
/// Vùng cửa sổ hình trên màn hình: `(x, y, rộng, cao)` theo điểm ảnh vật lý.
/// Luồng con trỏ chỉ điều khiển chuột khi con trỏ thật đang nằm trong vùng này.
static CURSOR_VIEW: std::sync::Mutex<Option<(i32, i32, u32, u32)>> = std::sync::Mutex::new(None);
/// Thời điểm hết quyền ưu tiên cho chuột của máy nhận (người dùng vừa tự rê).
static LOCAL_UNTIL: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

fn local_control_active() -> bool {
    LOCAL_UNTIL
        .lock()
        .map(|g| g.is_some_and(|t| Instant::now() < t))
        .unwrap_or(false)
}

fn set_local_control_for(d: Duration) {
    if let Ok(mut g) = LOCAL_UNTIL.lock() {
        *g = Some(Instant::now() + d);
    }
}

fn clear_local_control() {
    if let Ok(mut g) = LOCAL_UNTIL.lock() {
        *g = None;
    }
}

/// Kích thước con trỏ ở màn hình phụ, tính bằng phần trăm (150 = 1,5 lần).
/// Đây là thiết lập RIÊNG của máy nhận: con trỏ thật của máy chính không đổi.
/// Người dùng chỉnh bằng nút − / + ở mục Cài đặt của app.
static CURSOR_ZOOM_PCT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(150);

pub fn set_cursor_zoom(zoom: f32) {
    if zoom.is_finite() {
        let pct = ((zoom.clamp(1.0, 3.0) * 100.0).round() as u32).clamp(100, 300);
        CURSOR_ZOOM_PCT.store(pct, Ordering::Relaxed);
    }
}

pub fn cursor_zoom() -> f32 {
    CURSOR_ZOOM_PCT.load(Ordering::Relaxed) as f32 / 100.0
}

/// Kênh đánh thức luồng con trỏ ngay khi có gói vị trí mới. Nhờ nó, độ trễ áp vị
/// trí không còn phụ thuộc chu kỳ ngủ 1 ms — kéo chuột qua lại là con trỏ chạy
/// theo gần như tức thì.
static CURSOR_WAKE_TX: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

pub fn nudge_cursor() {
    let tx = CURSOR_WAKE_TX.lock().ok().and_then(|g| g.as_ref().cloned());
    if let Some(tx) = tx {
        let _ = tx.send(());
    }
}

/// Điều khiển VỊ TRÍ con trỏ ở luồng riêng, chu kỳ ~1 ms, không phụ thuộc việc
/// vẽ hình. Trước đây vị trí chỉ được cập nhật sau mỗi vòng vẽ (đổi NV12 sang
/// BGRA + Present) nên con trỏ "trượt" so với máy chính.
///
/// Chỉ điều khiển khi con trỏ thật đang nằm trên cửa sổ hình (`WindowFromPoint`):
/// người dùng đang làm việc ở cửa sổ khác (giao diện TwinScreen, trình duyệt) thì
/// con trỏ không bị giật về màn hình chia sẻ.
fn spawn_cursor_thread(
    hwnd: HWND,
    cursor_state: CursorState,
    closed: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    // `HWND` không phải kiểu Send, nên luồng nhận con số rồi tự dựng lại handle.
    let raw = hwnd.0 as usize;
    thread::spawn(move || {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let _ = unsafe { timeBeginPeriod(1) };
        // Ngủ có tín hiệu: có gói vị trí mới thì thức ngay, hết 1 ms vẫn tự dậy
        // để còn bám con trỏ khi máy chính không gửi gì thêm.
        let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
        if let Ok(mut g) = CURSOR_WAKE_TX.lock() {
            *g = Some(wake_tx);
        }
        let mut last_applied: Option<(i32, i32)> = None;
        // Khi bắt đầu nhường chuột cho người dùng máy nhận: đích xa của máy
        // chính lúc đó, và vị trí chuột thật gần nhất.
        let mut local_anchor: Option<(i32, i32)> = None;
        let mut last_local_pt: Option<(i32, i32)> = None;
        // Đích cũ của máy chính mà ta bỏ qua sau khi hết nhường quyền (máy chính
        // chưa nhận/áp được vị trí gửi đi) — tránh cú giật "snap back".
        let mut stale_remote: Option<(i32, i32)> = None;
        while !closed.load(Ordering::Relaxed) && !WINDOW_CLOSED.load(Ordering::Relaxed) {
            let Some((ox, oy, cw, ch)) = CURSOR_VIEW.lock().ok().and_then(|g| *g) else {
                wait_cursor(&wake_rx, 2);
                continue;
            };
            let Some((fx, fy, vis, _sid)) = cursor_state.lock().ok().and_then(|g| *g) else {
                wait_cursor(&wake_rx, 1);
                continue;
            };
            if !vis {
                // Máy chính đang ẩn con trỏ (con trỏ bên đó đang ở màn hình
                // khác): để nguyên vị trí chuột máy nhận, không kéo đi đâu.
                // KHÔNG xoá ngay local control ở đây: khi người dùng máy nhận
                // đang rê thì gói TSC1 của máy chính có thể báo ẩn vài chục ms
                // trước khi kịp chạy theo vị trí TSIN vừa gửi; xoá ngay sẽ làm
                // mất quyền điều khiển giữa lúc đang kéo chuột. Cứ để hết hạn
                // 220 ms tự nhiên (và mốc neo được dựng lại khi vis trở lại).
                last_applied = None;
                local_anchor = None;
                last_local_pt = None;
                stale_remote = None;
                wait_cursor(&wake_rx, 1);
                continue;
            }
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_err() {
                wait_cursor(&wake_rx, 1);
                continue;
            }
            if unsafe { WindowFromPoint(pt) } != hwnd {
                // Con trỏ đang ở cửa sổ khác: trả quyền cho người dùng máy nhận.
                last_applied = None;
                local_anchor = None;
                last_local_pt = None;
                stale_remote = None;
                clear_local_control();
                wait_cursor(&wake_rx, 1);
                continue;
            }
            let (tx, ty) = clamp_cursor_target(ox, oy, cw, ch, fx, fy);
            // 1. Phát hiện tay người dùng máy nhận vừa rê chuột thật (vị trí thật
            // lệch khỏi đích ta đã đặt > 3 điểm ảnh — sai số làm tròn
            // SetCursorPos/DPI không vượt quá ngưỡng này). KHÔNG áp đích cũ nữa,
            // nhường quyền cho tới khi máy chính bám kịp vị trí vừa gửi.
            if !local_control_active()
                && let Some((lx, ly)) = last_applied
                && manhattan(pt.x, pt.y, lx, ly) > 3
            {
                set_local_control_for(Duration::from_millis(220));
                local_anchor = Some((tx, ty));
                last_local_pt = Some((pt.x, pt.y));
                wait_cursor(&wake_rx, 1);
                continue;
            }
            if local_control_active() {
                if local_anchor.is_none() {
                    local_anchor = Some((tx, ty));
                    last_local_pt = Some((pt.x, pt.y));
                }
                // Máy chính đã đưa con trỏ tới đúng vị trí người dùng máy nhận
                // đang giữ (vòng TSIN → SetCursorPos → TSC1): trả quyền, không
                // có cú nhảy nào.
                if manhattan(pt.x, pt.y, tx, ty) <= 3 {
                    clear_local_control();
                    local_anchor = None;
                    last_local_pt = None;
                } else {
                    // Còn di chuyển thì còn nhường (gia hạn nhẹ); dừng tay 220 ms
                    // là hết hạn. Không gọi SetCursorPos trong lúc này.
                    if last_local_pt != Some((pt.x, pt.y)) {
                        last_local_pt = Some((pt.x, pt.y));
                        set_local_control_for(Duration::from_millis(220));
                    }
                    wait_cursor(&wake_rx, 1);
                    continue;
                }
            }
            // 2. Vừa hết thời gian nhường quyền: nếu máy chính vẫn ở đích cũ (chưa
            // áp vị trí nhận được) thì giữ con trỏ tại chỗ và bỏ qua đích cũ đó,
            // chỉ bám lại khi máy chính thực sự di chuyển tới đích khác.
            if let Some(anchor) = local_anchor.take() {
                last_local_pt = None;
                if manhattan(pt.x, pt.y, tx, ty) > 3 {
                    stale_remote = Some(anchor);
                    last_applied = Some((pt.x, pt.y));
                }
            }
            if let Some(old) = stale_remote {
                if (tx, ty) == old {
                    wait_cursor(&wake_rx, 1);
                    continue;
                }
                stale_remote = None;
            }
            // 3. Chế độ bình thường: bám vị trí máy chính gửi sang.
            if last_applied != Some((tx, ty)) {
                let _ = unsafe { SetCursorPos(tx, ty) };
                last_applied = Some((tx, ty));
            }
            wait_cursor(&wake_rx, 1);
        }
        if let Ok(mut g) = CURSOR_WAKE_TX.lock() {
            *g = None;
        }
        let _ = unsafe { timeEndPeriod(1) };
    })
}

/// Chênh lệch Manhattan giữa hai điểm (điểm ảnh) — dùng cho ngưỡng phát hiện
/// người dùng máy nhận tự rê chuột.
fn manhattan(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs() + (ay - by).abs()
}

/// Đổi toạ độ chuẩn hoá (0..1) trong khung hình sang điểm ảnh của cửa sổ hình,
/// kẹp vào trong màn hình. Trước đây `fx = 1.0` cho ra `ox + cw` (nằm ngoài mép
/// phải/dưới); Windows tự kẹp lại lệch 1–2 điểm ảnh và có thể kích hoạt nhầm
/// chế độ "người dùng máy nhận đang tự rê chuột".
fn clamp_cursor_target(ox: i32, oy: i32, cw: u32, ch: u32, fx: f32, fy: f32) -> (i32, i32) {
    let max_x = ox + cw.saturating_sub(1) as i32;
    let max_y = oy + ch.saturating_sub(1) as i32;
    let tx = ox + (fx.clamp(0.0, 1.0) * cw as f32).round() as i32;
    let ty = oy + (fy.clamp(0.0, 1.0) * ch as f32).round() as i32;
    (tx.clamp(ox, max_x), ty.clamp(oy, max_y))
}

/// Chờ tối đa `ms` mili giây nhưng thức ngay khi luồng nhận gói con trỏ báo có
/// vị trí mới; sau khi thức thì xả hết tín hiệu để lần sau không bị "nợ".
fn wait_cursor(wake_rx: &std::sync::mpsc::Receiver<()>, ms: u64) {
    let _ = wake_rx.recv_timeout(Duration::from_millis(ms));
    while wake_rx.try_recv().is_ok() {}
}

fn queue_input(kind: u8, a: i32, b: i32) {
    if let Ok(mut q) = INPUT_QUEUE.lock()
        && q.len() < 512
    {
        q.push_back((kind, a, b));
    }
}

static PREV_DISPLAY_HWND: AtomicUsize = AtomicUsize::new(0);

/// Cửa sổ hình luôn phải phủ kín đúng màn hình chứa nó (kể cả khi đổi độ phân
/// giải/tỉ lệ hiển thị). Trước đây cửa sổ lấy kích thước màn hình chính lúc tạo
/// và không bao giờ cập nhật, nên khi màn hình đổi cỡ thì cửa sổ bị hụt/ẩn một
/// phần ở mép dưới rồi Windows tự kéo lại — đúng lỗi "bị ẩn nhẹ xuống dưới màn
/// hình sau đó lại nổi lên" khi kéo cửa sổ sang máy phụ.
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn fit_window_to_monitor(hwnd: HWND) {
    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (x, y, w, h) = if GetMonitorInfoW(mon, &mut mi).as_bool() {
        let rc = mi.rcMonitor;
        (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
    } else {
        (
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    };
    if w > 0 && h > 0 {
        // SWP_NOACTIVATE: không cướp tiêu điểm. HWND_TOPMOST: giữ trên taskbar
        // như màn hình thật, kể cả sau khi topology màn hình vừa đổi.
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        dlog(&format!("fit window {x},{y} {w}x{h}"));
    }
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn display_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_DISPLAYCHANGE => {
            fit_window_to_monitor(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // Luôn dùng hình con trỏ thật của máy chính, không để Windows tự đổi
            // sang mũi tên/thanh chữ khi con trỏ đi qua các vùng khác nhau.
            let h = CURRENT_CURSOR.load(Ordering::Relaxed);
            let _ = unsafe { SetCursor(HCURSOR(h as *mut core::ffi::c_void)) };
            LRESULT(1)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
            queue_input(7, delta, 0);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if wparam.0 == 27 {
                let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            } else {
                let ext = ((lparam.0 >> 24) & 1) as i32;
                queue_input(8, wparam.0 as i32, ext);
            }
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            if wparam.0 != 27 {
                let ext = ((lparam.0 >> 24) & 1) as i32;
                queue_input(9, wparam.0 as i32, ext);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Chỉ cửa sổ HIỆN HÀNH mới được đặt cờ đóng. Một WM_CLOSE muộn từ
            // cửa sổ của phiên trước (còn nằm trong hàng đợi) không được giết
            // phiên mới — đây chính là lỗi "kết nối lại thành công mà không có hình".
            if PREV_DISPLAY_HWND.load(Ordering::Relaxed) == hwnd.0 as usize {
                WINDOW_CLOSED.store(true, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Bật luồng cửa sổ hiển thị. Gửi frame BGRA qua `handle.tx`.
pub fn spawn_display(cursor_state: CursorState, cursor_shapes: CursorShapes) -> DisplayHandle {
    let prev = PREV_DISPLAY_HWND.swap(0, Ordering::Relaxed);
    if prev != 0 {
        let prev_hwnd = HWND(prev as *mut core::ffi::c_void);
        let _ = unsafe { PostMessageW(prev_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        thread::sleep(Duration::from_millis(120));
    }
    // Hàng đợi chỉ giữ 2 khung: đủ để không đói khi vòng vẽ bận một nhịp, nhưng
    // không cộng thêm 33–50 ms đệm như mức 4 khung trước đây.
    let (tx, rx) = sync_channel::<(Vec<u8>, u32, u32)>(2);
    let closed = Arc::new(AtomicBool::new(false));
    let rendered = Arc::new(AtomicBool::new(false));
    let closed_thread = Arc::clone(&closed);
    let rendered_thread = Arc::clone(&rendered);
    WINDOW_CLOSED.store(false, Ordering::Relaxed);

    let (addr_tx, addr_rx) = std::sync::mpsc::channel::<std::net::SocketAddr>();
    thread::spawn(move || {
        run_display_loop(
            rx,
            addr_rx,
            cursor_state,
            cursor_shapes,
            closed_thread,
            rendered_thread,
        );
    });

    DisplayHandle {
        tx,
        closed,
        rendered,
        addr_tx,
    }
}

fn fit_bgra(src: Vec<u8>, sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src;
    }
    // Trường hợp phổ biến: bộ giải mã H.264 làm tròn chiều cao lên bội số 16
    // (vd 1080 -> 1088). Khi chiều rộng bằng nhau, phần thừa chỉ là vài hàng
    // đệm ở đáy: cắt thẳng bằng cách thu nhỏ Vec, KHÔNG chạy vòng lặp điểm ảnh.
    if sw == dw && sh >= dh && (sh - dh) <= 32 {
        let mut src = src;
        src.truncate((dw as usize) * (dh as usize) * 4);
        return src;
    }
    scale_pixels(&src, sw, sh, dw, dh)
}

fn scale_pixels(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    // Bảng chỉ số nguồn theo cột, tránh nhân/chia mỗi điểm ảnh.
    let xs: Vec<usize> = (0..dw)
        .map(|x| ((u64::from(x) * u64::from(sw) / u64::from(dw)) as usize).min(sw as usize - 1))
        .collect();
    for y in 0..dh {
        let sy = ((u64::from(y) * u64::from(sh) / u64::from(dh)) as usize).min(sh as usize - 1);
        let srow = sy * sw as usize;
        let drow = y as usize * dw as usize;
        for (x, &sx) in xs.iter().enumerate() {
            let si = (srow + sx) * 4;
            let di = (drow + x) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

fn dlog(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("TwinScreen-display.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// Con trỏ Windows dựng từ hình máy chính gửi sang. Giữ luôn hai bitmap nguồn
/// để GDI không giải phóng bộ nhớ mà `HCURSOR` còn tham chiếu.
struct NativeCursor {
    hcur: HCURSOR,
    mask: windows::Win32::Graphics::Gdi::HBITMAP,
    color: windows::Win32::Graphics::Gdi::HBITMAP,
}

impl Drop for NativeCursor {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.mask);
            let _ = DeleteObject(self.color);
        }
    }
}

/// Dựng `HCURSOR` từ BGRA (alpha thật) + điểm nóng, phóng theo `scale` bằng lấy
/// mẫu điểm gần nhất. Trả None nếu Windows từ chối (khi đó dùng mũi tên mặc định).
fn build_cursor(shape: &CursorShape, scale: f32) -> Option<NativeCursor> {
    let w = ((shape.w as f32 * scale).round() as i32).clamp(1, 512);
    let h = ((shape.h as f32 * scale).round() as i32).clamp(1, 512);
    let hx = ((shape.hx as f32 * scale).round() as i32).clamp(0, w - 1) as u32;
    let hy = ((shape.hy as f32 * scale).round() as i32).clamp(0, h - 1) as u32;

    let hdc = unsafe { GetDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // Chiều cao âm: DIB kiểu top-down, đúng thứ tự hàng của BGRA.
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: (w * h * 4) as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let color = unsafe { CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) };
    let color = match color {
        Ok(b) => b,
        Err(_) => {
            let _ = unsafe { ReleaseDC(None, hdc) };
            return None;
        }
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(color);
            let _ = ReleaseDC(None, hdc);
        }
        return None;
    }
    let dst_len = (w as usize) * (h as usize) * 4;
    let dst = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), dst_len) };
    for y in 0..h {
        let sy = ((y as f32 / scale.max(f32::EPSILON)) as i32).clamp(0, shape.h as i32 - 1) as u32;
        for x in 0..w {
            let sx =
                ((x as f32 / scale.max(f32::EPSILON)) as i32).clamp(0, shape.w as i32 - 1) as u32;
            let si = ((sy * shape.w + sx) * 4) as usize;
            let di = ((y as u32 * w as u32 + x as u32) * 4) as usize;
            if si + 3 < shape.bgra.len() {
                dst[di..di + 4].copy_from_slice(&shape.bgra[si..si + 4]);
            }
        }
    }
    // Mặt nạ AND: bit 1 = trong suốt. Dựng theo alpha đã có để nếu Windows bỏ qua
    // kênh alpha (một số đường vẽ) vẫn không hiện hình chữ nhật đen bao quanh.
    let mask_stride = (w as usize).div_ceil(16) * 2;
    let mut mask_bits = vec![0u8; mask_stride * h as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let a = dst[(y * w as usize + x) * 4 + 3];
            if a == 0 {
                mask_bits[y * mask_stride + x / 8] |= 1 << (7 - (x % 8));
            }
        }
    }
    let mask = unsafe {
        CreateBitmap(
            w,
            h,
            1,
            1,
            Some(mask_bits.as_ptr().cast::<core::ffi::c_void>()),
        )
    };
    let info = ICONINFO {
        fIcon: windows::Win32::Foundation::BOOL(0),
        xHotspot: hx,
        yHotspot: hy,
        hbmMask: mask,
        hbmColor: color,
    };
    let created = unsafe { CreateIconIndirect(&info) };
    let _ = unsafe { ReleaseDC(None, hdc) };
    match created {
        Ok(hicon) => Some(NativeCursor {
            hcur: HCURSOR(hicon.0),
            mask,
            color,
        }),
        Err(_) => {
            unsafe {
                let _ = DeleteObject(mask);
                let _ = DeleteObject(color);
            }
            None
        }
    }
}

#[allow(unsafe_op_in_unsafe_fn)]
fn run_display_loop(
    rx: Receiver<(Vec<u8>, u32, u32)>,
    addr_rx: std::sync::mpsc::Receiver<std::net::SocketAddr>,
    cursor_state: CursorState,
    cursor_shapes: CursorShapes,
    closed: Arc<AtomicBool>,
    rendered: Arc<AtomicBool>,
) {
    std::panic::set_hook(Box::new(|info| {
        dlog(&format!("PANIC in display thread: {info}"));
    }));
    // Bảo đảm per-monitor DPI aware kể cả khi cửa sổ giao diện chưa từng được tạo.
    // Nhờ vậy toạ độ/cỡ cửa sổ là ĐIỂM ẢNH VẬT LÝ, khớp với khung hình chụp được —
    // điều kiện để con trỏ đúng cỡ. Gọi lại khi đã aware chỉ trả false.
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    // Đợi frame đầu tiên để biết kích thước hình gửi tới.
    let first = match rx.recv() {
        Ok(f) => f,
        Err(_) => {
            dlog("dong cua so hinh: kenh hinh da dong truoc khung dau");
            closed.store(true, Ordering::Relaxed);
            return;
        }
    };
    let (mut frame_w, mut frame_h) = (first.1.max(2), first.2.max(2));
    let mut pending: Option<(Vec<u8>, u32, u32)> = Some(first);

    let hwnd = unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                dlog(&format!("dong cua so hinh: GetModuleHandleW loi: {e}"));
                closed.store(true, Ordering::Relaxed);
                return;
            }
        };
        let class_name = w!("TwinScreenDisplayWindow");
        let wc = WNDCLASSW {
            // Không dùng CS_HREDRAW/CS_VREDRAW: chúng buộc vẽ lại toàn cửa sổ mỗi
            // lần đổi cỡ, gây nháy màn hình khi khởi động.
            style: Default::default(),
            hCursor: LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW)
                .unwrap_or_default(),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: class_name,
            lpfnWndProc: Some(display_wndproc),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let title = to_wide("TwinScreen - Màn hình mở rộng");
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        match CreateWindowExW(
            // Topmost đặt MỘT lần lúc tạo: cửa sổ luôn nằm trên taskbar như màn
            // hình thật, nhưng không gọi SetWindowPos mỗi khung (nguồn gốc nháy).
            WS_EX_TOPMOST,
            class_name,
            PCWSTR(title.as_ptr()),
            // Tạo ẩn rồi mới hiện: tắt hiệu ứng chuyển cảnh của DWM trước khi
            // hiện để cửa sổ không trượt lên từ dưới màn hình ("nổi lên") mỗi
            // lần hiện lại.
            WS_POPUP,
            0,
            0,
            scr_w,
            scr_h,
            None,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                dlog(&format!("dong cua so hinh: CreateWindowExW loi: {e}"));
                closed.store(true, Ordering::Relaxed);
                return;
            }
        }
    };
    PREV_DISPLAY_HWND.store(hwnd.0 as usize, Ordering::Relaxed);
    unsafe {
        // Tắt hiệu ứng hiện/ẩn của Windows riêng cho cửa sổ này: màn hình mở
        // rộng phải xuất hiện tức thì như cắm HDMI, không trượt từ đáy lên.
        let disabled = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            (&disabled as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
        // Đặt đúng hình chữ nhật màn hình chứa cửa sổ rồi mới hiện, không kích
        // hoạt; màn hình mở rộng phải im lặng như một màn hình thật.
        fit_window_to_monitor(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    dlog(&format!("window created frame={frame_w}x{frame_h}"));

    // Lấy kích thước client THẬT trước khi tạo bộ hiển thị, để vòng lặp không phải
    // tạo lại (mỗi lần tạo lại là một lần màn hình nháy đen).
    let mut rect = windows::Win32::Foundation::RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    let mut client_w = (rect.right - rect.left).max(0) as u32;
    let mut client_h = (rect.bottom - rect.top).max(0) as u32;
    if client_w == 0 || client_h == 0 {
        client_w = frame_w;
        client_h = frame_h;
    }
    let hwnd_init: twinscreen_platform::PlatformHwnd = unsafe { std::mem::transmute(hwnd) };
    let mut renderer = match D3D11Renderer::new(hwnd_init, client_w, client_h) {
        Ok(r) => r,
        Err(e) => {
            dlog(&format!("dong cua so hinh: tao bo hien thi loi: {e}"));
            closed.store(true, Ordering::Relaxed);
            return;
        }
    };
    // Vị trí con trỏ do luồng riêng lo, không xếp hàng sau việc vẽ hình.
    *CURSOR_VIEW.lock().unwrap_or_else(|p| p.into_inner()) = None;
    let cursor_thread = spawn_cursor_thread(
        hwnd,
        std::sync::Arc::clone(&cursor_state),
        std::sync::Arc::clone(&closed),
    );

    let mut quit = false;
    let input_sock: Option<std::net::UdpSocket> = std::net::UdpSocket::bind("0.0.0.0:0").ok();
    let mut last_sent_cursor: (i32, i32) = (i32::MIN, i32::MIN);
    let mut input_ready = false;
    let mut prev_buttons = [false; 3];
    // (shape_id, tỉ lệ) của hình con trỏ đang dùng — đổi cái nào cũng phải dựng lại.
    let mut shown_key: Option<(u32, u32)> = None;
    let mut ncur: u32 = 0;
    // HCURSOR của hình đang dùng, để khôi phục sau khi máy chính ẩn con trỏ.
    let mut shown_cursor: usize = 0;
    let mut cursor_cache: HashMap<(u32, u32), NativeCursor> = HashMap::new();
    // Chỉ báo một lần khi phải quay về đường CPU, tránh ghi log mỗi khung.
    let mut gpu_warned = false;
    let arrow = unsafe {
        LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default()
    };
    CURRENT_CURSOR.store(arrow.0 as usize, Ordering::Relaxed);
    // Máy này có độ phân giải đồng hồ hệ thống ~15,6 ms: `sleep(2ms)` thực tế ngủ
    // ~15 ms. Xin đồng hồ 1 ms trong lúc cửa sổ mở để chuột phản hồi như cắm dây.
    let _ = unsafe { timeBeginPeriod(1) };
    loop {
        // Bơm thông điệp cửa sổ.
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                quit = true;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if quit || WINDOW_CLOSED.load(Ordering::Relaxed) {
            closed.store(true, Ordering::Relaxed);
            break;
        }

        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        }
        let mut cursor_pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor_pt) };
        // Góc trên-trái của vùng vẽ trên MÀN HÌNH: cửa sổ có thể nằm ở màn hình
        // phụ (toạ độ gốc khác 0), nên mọi phép đổi toạ độ phải trừ đi gốc này.
        let mut origin = POINT::default();
        let _ = unsafe { ClientToScreen(hwnd, &mut origin) };
        if let Ok(addr) = addr_rx.try_recv()
            && let Some(s) = &input_sock
        {
            let _ = s.connect(addr);
            input_ready = true;
        }

        // Cửa sổ đổi cỡ: chỉ tạo lại bộ hiển thị khi kích thước THẬT SỰ đổi.
        let mut r = windows::Win32::Foundation::RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut r) };
        let cw = (r.right - r.left).max(0) as u32;
        let ch = (r.bottom - r.top).max(0) as u32;
        if cw > 0 && ch > 0 && (cw != client_w || ch != client_h) {
            client_w = cw;
            client_h = ch;
            shown_key = None;
            cursor_cache.clear();
            let recreated = {
                drop(renderer);
                let hwnd_new: twinscreen_platform::PlatformHwnd =
                    unsafe { std::mem::transmute(hwnd) };
                D3D11Renderer::new(hwnd_new, cw, ch)
            };
            dlog(&format!("client changed to {cw}x{ch}, recreating renderer"));
            match recreated {
                Ok(r) => {
                    renderer = r;
                    gpu_warned = false;
                }
                Err(e) => {
                    dlog(&format!("recreate renderer loi: {e}"));
                    break;
                }
            }
        }

        // Vùng do luồng con trỏ điều khiển: cập nhật khi cửa sổ đổi vị trí/cỡ.
        if client_w > 0 && client_h > 0 {
            let view = (origin.x, origin.y, client_w, client_h);
            if let Ok(mut g) = CURSOR_VIEW.lock()
                && *g != Some(view)
            {
                *g = Some(view);
            }
        }

        // Esc chỉ thoát cửa sổ hình khi cửa sổ này đang được điều khiển (đang
        // foreground hoặc con trỏ nằm trên nó). Trước đây đọc
        // GetAsyncKeyState(VK_ESCAPE) toàn cục nên bấm Esc ở ứng dụng khác
        // (đóng hộp thoại, huỷ tìm kiếm...) cũng làm cửa sổ hình tự tắt.
        if unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0 {
            let over_picture = client_w > 0
                && client_h > 0
                && cursor_pt.x >= origin.x
                && cursor_pt.y >= origin.y
                && cursor_pt.x < origin.x + client_w as i32
                && cursor_pt.y < origin.y + client_h as i32
                && unsafe { WindowFromPoint(cursor_pt) } == hwnd;
            let focused = unsafe { GetForegroundWindow() } == hwnd;
            if over_picture || focused {
                let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
        }

        // Đồng bộ HÌNH con trỏ với máy chính. Vị trí do `spawn_cursor_thread` lo.
        let remote = cursor_state.lock().map(|g| *g).unwrap_or(None);
        if let Some((_cfx, _cfy, cvis, sid)) = remote {
            // Đang nhường chuột cho người dùng máy nhận (local control) thì con
            // trỏ phải luôn hiện: gói TSC1 của máy chính có thể còn báo ẩn vài
            // chục ms (con trỏ bên đó chưa kịp chạy tới vùng màn hình ảo) làm
            // con trỏ nhấp nháy/mất ngay lúc người dùng đang rê.
            let cvis = cvis || local_control_active();
            // Cỡ con trỏ = tỉ lệ ĐIỂM ẢNH giữa cửa sổ và khung hình (không liên
            // quan tới DPI của máy nào), NHÂN thêm hệ số người dùng chỉnh ở Cài đặt
            // (1,0–3,0). Hệ số này chỉ đổi con trỏ ở màn hình phụ (D043).
            let scale = client_w as f32 / frame_w.max(1) as f32 * cursor_zoom();
            let key = (sid, (scale * 100.0).round() as u32);
            if sid != 0 && Some(key) != shown_key {
                let shape = cursor_shapes.lock().ok().and_then(|m| m.get(&sid).cloned());
                if let Some(shape) = shape {
                    if !cursor_cache.contains_key(&key)
                        && let Some(nc) = build_cursor(&shape, scale)
                    {
                        if cursor_cache.len() >= 48 {
                            cursor_cache.clear();
                        }
                        cursor_cache.insert(key, nc);
                    }
                    if let Some(nc) = cursor_cache.get(&key) {
                        CURRENT_CURSOR.store(nc.hcur.0 as usize, Ordering::Relaxed);
                        let _ = unsafe { SetCursor(nc.hcur) };
                        shown_key = Some(key);
                        shown_cursor = nc.hcur.0 as usize;
                        ncur += 1;
                        if ncur <= 4 || ncur.is_multiple_of(60) {
                            dlog(&format!(
                                "cursor shape {sid} {}x{} @{}x{} scale={scale:.2} client={client_w} frame={frame_w}",
                                shape.w, shape.h, shape.hx, shape.hy
                            ));
                        }
                    }
                }
            }
            if !cvis {
                // Máy chính đang ẩn con trỏ (gõ phím, xem video...): ẩn luôn ở đây.
                CURRENT_CURSOR.store(0, Ordering::Relaxed);
                let _ = unsafe { SetCursor(HCURSOR(std::ptr::null_mut())) };
            } else {
                // Bảo đảm Windows đang dùng đúng hình con trỏ, kể cả khi không có
                // thông điệp WM_SETCURSOR nào (con trỏ đứng yên).
                if CURRENT_CURSOR.load(Ordering::Relaxed) == 0 {
                    let restore = if shown_cursor != 0 {
                        shown_cursor
                    } else {
                        arrow.0 as usize
                    };
                    CURRENT_CURSOR.store(restore, Ordering::Relaxed);
                }
                let cur = CURRENT_CURSOR.load(Ordering::Relaxed);
                let _ = unsafe { SetCursor(HCURSOR(cur as *mut core::ffi::c_void)) };
            }
        }

        // Gửi vị trí chuột về máy chính khi người dùng đang điều khiển từ máy nhận.
        let local_mode = local_control_active() && input_ready;
        if let Some(s) = &input_sock {
            if let Ok(mut q) = INPUT_QUEUE.lock() {
                while let Some((kind, a, b)) = q.pop_front() {
                    let mut pkt = Vec::with_capacity(13);
                    pkt.extend_from_slice(b"TSIN");
                    pkt.push(kind);
                    pkt.extend_from_slice(&a.to_le_bytes());
                    pkt.extend_from_slice(&b.to_le_bytes());
                    let _ = s.send(&pkt);
                }
            }
            if local_mode
                && input_ready
                && client_w > 0
                && client_h > 0
                && (cursor_pt.x - last_sent_cursor.0).abs()
                    + (cursor_pt.y - last_sent_cursor.1).abs()
                    >= 1
            {
                let fx = ((cursor_pt.x - origin.x) as f32 / client_w as f32).clamp(0.0, 1.0);
                let fy = ((cursor_pt.y - origin.y) as f32 / client_h as f32).clamp(0.0, 1.0);
                let mut pkt = Vec::with_capacity(13);
                pkt.extend_from_slice(b"TSIN");
                pkt.push(0u8);
                pkt.extend_from_slice(&fx.to_bits().to_le_bytes());
                pkt.extend_from_slice(&fy.to_bits().to_le_bytes());
                let _ = s.send(&pkt);
                last_sent_cursor = (cursor_pt.x, cursor_pt.y);
            }
        }
        // Nút chuột: đọc trạng thái vật lý vì cửa sổ toàn màn hình có thể chưa được
        // kích hoạt nên Windows không gửi WM_LBUTTONDOWN.
        //
        // CHỈ khi con trỏ đang nằm trên cửa sổ hình. Trước đây trạng thái nút được
        // đọc toàn cục nên mỗi cú bấm ở cửa sổ khác (giao diện TwinScreen, trình
        // duyệt) vừa bị gửi sang máy chính vừa gọi `SetForegroundWindow(hwnd)`,
        // kéo cửa sổ hình lên trên và làm cửa sổ đang dùng nhảy ra sau rồi lại
        // nhảy lên — đúng lỗi "tự động nhảy màn hình".
        let over_display = client_w > 0
            && client_h > 0
            && cursor_pt.x >= origin.x
            && cursor_pt.y >= origin.y
            && cursor_pt.x < origin.x + client_w as i32
            && cursor_pt.y < origin.y + client_h as i32
            && unsafe { WindowFromPoint(cursor_pt) } == hwnd;
        if !over_display {
            // Rời khỏi cửa sổ hình: quên trạng thái nút để lần vào lại không gửi
            // một cú "nhả" giả.
            prev_buttons = [false; 3];
        }
        if input_ready && over_display {
            let fx = ((cursor_pt.x - origin.x) as f32 / client_w as f32).clamp(0.0, 1.0);
            let fy = ((cursor_pt.y - origin.y) as f32 / client_h as f32).clamp(0.0, 1.0);
            let buttons = [
                (VK_LBUTTON.0 as i32, 1u8, 2u8),
                (VK_RBUTTON.0 as i32, 3u8, 4u8),
                (VK_MBUTTON.0 as i32, 5u8, 6u8),
            ];
            for (i, (vk, down, up)) in buttons.iter().enumerate() {
                let now = unsafe { GetAsyncKeyState(*vk) } < 0;
                if now == prev_buttons[i] {
                    continue;
                }
                prev_buttons[i] = now;
                // KHÔNG gọi SetForegroundWindow: Windows đã tự kích hoạt cửa sổ
                // khi người dùng bấm vào nó (đủ để nhận bàn phím). Gọi cưỡng bức
                // mỗi cú bấm chính là thứ làm cửa sổ khác nhảy ra sau rồi lại
                // nhảy lên — lỗi "tự động nhảy màn hình".
                if let Some(s) = &input_sock {
                    let mut pkt = Vec::with_capacity(13);
                    pkt.extend_from_slice(b"TSIN");
                    pkt.push(if now { *down } else { *up });
                    pkt.extend_from_slice(&fx.to_bits().to_le_bytes());
                    pkt.extend_from_slice(&fy.to_bits().to_le_bytes());
                    let _ = s.send(&pkt);
                }
            }
        }

        // Lấy frame mới nhất (xả hết hàng đợi, chỉ giữ khung hình cuối cùng).
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(f) => pending = Some(f),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if let Some((nv12, w, h)) = pending.take()
            && client_w > 0
        {
            // Máy chính đổi độ phân giải (hoặc đổi màn hình đang chia sẻ): nhận
            // kích thước mới thay vì bỏ mọi khung như trước (hình đứng im mãi).
            if w != frame_w || h != frame_h {
                dlog(&format!("frame size {frame_w}x{frame_h} -> {w}x{h}"));
                frame_w = w;
                frame_h = h;
            }
            // Đường chính: GPU máy nhận đổi màu NV12 -> BGRA và scale thẳng sang
            // cỡ cửa sổ. Bỏ hẳn 8,3 MB cấp phát + 4,9 ms vòng lặp CPU mỗi khung.
            let mut shown = false;
            match renderer.render_nv12(&nv12, w, h) {
                Ok(true) => shown = true,
                Ok(false) => {
                    if !gpu_warned {
                        dlog("GPU NV12 khong dung duoc, quay ve duong CPU");
                        gpu_warned = true;
                    }
                }
                Err(e) => {
                    if !gpu_warned {
                        dlog(&format!("GPU NV12 loi ({e}), quay ve duong CPU"));
                        gpu_warned = true;
                    }
                }
            }
            if !shown && let Ok(bgra) = nv12_to_bgra(&nv12, w, h) {
                // Chỉ cắt/giãn khi cần; không chép lại toàn khung (8 MB) thêm lần nữa.
                let bgra = if w == client_w && h == client_h {
                    bgra
                } else {
                    fit_bgra(bgra, w, h, client_w, client_h)
                };
                match renderer.render_bgra(&bgra, client_w, client_h) {
                    Ok(()) => shown = true,
                    Err(e) => dlog(&format!(
                        "render loi: {e} frame={w}x{h} client={client_w}x{client_h}"
                    )),
                }
            }
            if shown {
                rendered.store(true, Ordering::Relaxed);
                static BEAT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = BEAT.fetch_add(1, Ordering::Relaxed);
                if n.is_multiple_of(120) {
                    dlog(&format!("alive rendered={n} client={client_w}x{client_h}"));
                }
            }
        } else if disconnected {
            // Máy chính đã dừng gửi (hoặc bấm Dừng kết nối): đóng cửa sổ hình.
            closed.store(true, Ordering::Relaxed);
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let _ = unsafe { timeEndPeriod(1) };
    closed.store(true, Ordering::Relaxed);
    if let Ok(mut g) = CURSOR_VIEW.lock() {
        *g = None;
    }
    let _ = cursor_thread.join();
    CURRENT_CURSOR.store(0, Ordering::Relaxed);
    cursor_cache.clear();
    let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    let _ = unsafe { ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Toạ độ con trỏ phải luôn nằm TRONG cửa sổ hình (kể cả khi máy chính gửi
    /// đúng mép 0.0 / 1.0), không được lọt ra ngoài mép phải/dưới.
    #[test]
    fn cursor_target_is_clamped_inside_view() {
        let (ox, oy, cw, ch) = (1920, 0, 1920, 1080);
        assert_eq!(clamp_cursor_target(ox, oy, cw, ch, 0.0, 0.0), (1920, 0));
        assert_eq!(clamp_cursor_target(ox, oy, cw, ch, 1.0, 1.0), (3839, 1079));
        let (x, y) = clamp_cursor_target(ox, oy, cw, ch, 0.5, 0.5);
        assert!((1920..3839).contains(&x) && (0..1079).contains(&y));
        assert_eq!(clamp_cursor_target(0, 0, 1, 1, 1.0, 1.0), (0, 0));
        // Ngưỡng phát hiện chuột thật: lệch 3 điểm ảnh (làm tròn DPI/SetCursorPos)
        // không được coi là người dùng cầm chuột, lệch 4 mới đúng là rê thật.
        assert!(manhattan(100, 100, 102, 101) <= 3);
        assert!(manhattan(100, 100, 103, 101) > 3);
    }

    /// Hệ số phóng con trỏ chỉ được nằm trong 1,0–3,0 và mặc định phải lớn hơn
    /// 1,0 (người dùng phản ánh con trỏ ở máy phụ còn bé).
    #[test]
    fn cursor_zoom_is_clamped_and_default_is_larger() {
        let old = cursor_zoom();
        assert!(old >= 1.0, "hệ số mặc định phải >= 1,0, đang là {old}");
        set_cursor_zoom(0.1);
        assert!((cursor_zoom() - 1.0).abs() < 0.001);
        set_cursor_zoom(9.0);
        assert!((cursor_zoom() - 3.0).abs() < 0.001);
        set_cursor_zoom(1.75);
        assert!((cursor_zoom() - 1.75).abs() < 0.001);
        set_cursor_zoom(f32::NAN);
        assert!((cursor_zoom() - 1.75).abs() < 0.001, "NaN phải bị bỏ qua");
        set_cursor_zoom(old);
    }

    #[test]
    fn build_cursor_from_shape() {
        if std::env::var_os("TWINSCREEN_SKIP_GDI").is_some() {
            return;
        }
        let shape = CursorShape {
            w: 4,
            h: 4,
            hx: 1,
            hy: 2,
            bgra: vec![255u8; 4 * 4 * 4],
        };
        // Máy không có desktop (phiên chạy dịch vụ) sẽ bỏ qua thay vì báo hỏng.
        if let Some(nc) = build_cursor(&shape, 1.0) {
            assert!(!nc.hcur.is_invalid());
            if let Some(nc2) = build_cursor(&shape, 2.0) {
                assert!(!nc2.hcur.is_invalid());
            }
        }
    }

    /// Mặt nạ AND đi kèm `HCURSOR` phải giữ được vùng trong suốt: vẽ thử lên nền
    /// trắng, góc ngoài hình phải vẫn trắng (nếu không sẽ thành ô đen bao quanh).
    #[test]
    fn cursor_icon_keeps_transparency() {
        use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC, SelectObject};
        use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx};
        if std::env::var_os("TWINSCREEN_SKIP_GDI").is_some() {
            return;
        }
        let (w, h) = (8u32, 8u32);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        // Chữ thập đen đục ở giữa, toàn bộ viền trong suốt.
        for y in 3..5u32 {
            for x in 2..6u32 {
                let p = ((y * w + x) * 4) as usize;
                bgra[p + 3] = 255;
            }
        }
        let shape = CursorShape {
            w,
            h,
            hx: 2,
            hy: 3,
            bgra,
        };
        let Some(nc) = build_cursor(&shape, 1.0) else {
            return;
        };
        let hdc = unsafe { GetDC(None) };
        if hdc.is_invalid() {
            return;
        }
        let bmi = BITMAPINFO {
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
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bmp = match unsafe { CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) } {
            Ok(b) if !bits.is_null() => b,
            Ok(b) => {
                unsafe {
                    let _ = DeleteObject(b);
                    let _ = ReleaseDC(None, hdc);
                }
                return;
            }
            Err(_) => {
                let _ = unsafe { ReleaseDC(None, hdc) };
                return;
            }
        };
        let px = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), (w * h * 4) as usize) };
        px.fill(0xff);
        let memdc = unsafe { CreateCompatibleDC(hdc) };
        let old = unsafe { SelectObject(memdc, bmp) };
        let _ = unsafe { DrawIconEx(memdc, 0, 0, nc.hcur, w as i32, h as i32, 0, None, DI_NORMAL) };
        unsafe {
            let _ = SelectObject(memdc, old);
        }
        // Đọc NGAY, trước khi giải phóng bitmap: `px` trỏ vào bộ nhớ của DIB.
        let corner = px[0];
        let centre = px[((3 * w + 2) * 4) as usize];
        unsafe {
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(memdc);
            let _ = ReleaseDC(None, hdc);
        }
        assert_eq!(
            corner, 255,
            "góc trên-trái bị tô đè (ô đen bao quanh con trỏ)"
        );
        assert!(centre <= 8, "phần đục của con trỏ không được vẽ");
    }

    /// Không cần màn hình ảo/DDA nên kiểm tra được đường dựng cửa sổ + renderer +
    /// vòng lặp vẽ mà không phụ thuộc quyền chụp màn hình.
    #[test]
    #[ignore = "mở cửa sổ toàn màn hình, chạy tay"]
    fn display_renders_synthetic_frames() {
        use std::sync::mpsc::SyncSender;
        let state: CursorState = Arc::new(std::sync::Mutex::new(Some((0.5, 0.5, true, 0))));
        let shapes: CursorShapes = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let handle = spawn_display(state, shapes);
        let closed = Arc::clone(&handle.closed);
        let rendered = Arc::clone(&handle.rendered);
        let tx: SyncSender<(Vec<u8>, u32, u32)> = handle.tx;
        let (w, h) = (64u32, 64u32);
        let mut nv12 = vec![16u8; (w * h) as usize];
        nv12.extend(std::iter::repeat_n(128u8, (w * h / 2) as usize));
        for _ in 0..60 {
            if tx.try_send((nv12.clone(), w, h)).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(16));
        }
        drop(tx);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !closed.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            closed.load(Ordering::Relaxed),
            "cửa sổ không đóng sau khi ngắt kênh hình"
        );
        assert!(
            rendered.load(Ordering::Relaxed),
            "không vẽ được khung nào (đường NV12 -> BGRA trên GPU và đường CPU đều hỏng)"
        );
    }
}
