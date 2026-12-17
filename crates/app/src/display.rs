//! Cửa sổ hiển thị hình đã giải mã ở máy nhận.
//!
//! Chạy trên luồng riêng: tạo cửa sổ Win32 + D3D11Renderer, nhận frame BGRA
//! qua kênh, vẽ frame mới nhất. Nhấp đúp chuột vào cửa sổ để bật/tắt toàn màn hình.
//! Đóng cửa sổ (nút X) sẽ đặt cờ `closed` để luồng mạng dừng nghe.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread;
use std::time::Duration;

use twinscreen_platform::{D3D11Renderer, nv12_to_bgra};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GWL_STYLE, GetClientRect, GetCursorPos, GetSystemMetrics, HCURSOR, HMENU, HTCLIENT, HWND_TOP,
    HWND_TOPMOST, IDC_ARROW, IsWindowVisible, LoadCursorW, MSG, PM_REMOVE, PeekMessageW,
    PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW,
    SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_MOUSEWHEEL,
    WM_QUIT, WM_SETCURSOR, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_CAPTION, WS_MINIMIZEBOX,
    WS_OVERLAPPED, WS_POPUP, WS_VISIBLE,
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

pub type CursorShapes =
    std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u32, Arc<CursorShape>>>>;

pub struct DisplayHandle {
    pub tx: SyncSender<(Vec<u8>, u32, u32)>,
    pub closed: Arc<AtomicBool>,
    pub addr_tx: std::sync::mpsc::Sender<std::net::SocketAddr>,
}

static WINDOW_CLOSED: AtomicBool = AtomicBool::new(false);
static INPUT_QUEUE: std::sync::Mutex<std::collections::VecDeque<(u8, i32, i32)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

fn queue_input(kind: u8, a: i32, b: i32) {
    if let Ok(mut q) = INPUT_QUEUE.lock()
        && q.len() < 512
    {
        q.push_back((kind, a, b));
    }
}

static PREV_DISPLAY_HWND: AtomicUsize = AtomicUsize::new(0);

/// Khi máy nhận đang điều khiển máy gửi, con trỏ được vẽ ngay theo chuột thật
/// của máy nhận (local echo). Lúc đó main.rs bỏ qua vị trí trong gói `TSC1`
/// đến muộn (~300 ms do bộ giải mã) để con trỏ không nhảy lùi.
pub static LOCAL_ECHO: AtomicBool = AtomicBool::new(false);

thread_local! {
    static FULLSCREEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn set_fullscreen(hwnd: HWND, on: bool) {
    let style: u32 = if on {
        WS_POPUP.0
    } else {
        (WS_OVERLAPPED | WS_CAPTION | WS_MINIMIZEBOX).0
    };
    SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
    if on {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, sw, sh, SWP_FRAMECHANGED);
    } else {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            760,
            SWP_FRAMECHANGED,
        );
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
        WM_SETCURSOR => {
            // Chỉ ẩn con trỏ native khi chuột đang ở trong vùng hình (HTCLIENT):
            // con trỏ hiển thị là hình thật của máy chính vẽ trong khung hình.
            // Ra khỏi vùng hình (thanh tiêu đề, mép cửa sổ, màn hình riêng của máy
            // nhận) thì trả lại mũi tên native, tránh cảm giác "chuột bị mất".
            let hit = (lparam.0 & 0xffff) as u32;
            if hit == HTCLIENT {
                let _ = unsafe { SetCursor(HCURSOR::default()) };
            } else {
                let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
                let _ = unsafe { SetCursor(arrow) };
            }
            LRESULT(1)
        }
        WM_COMMAND => {
            if (wparam.0 >> 16) == 0 && (wparam.0 & 0xffff) == 9001 {
                let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as u16 as i16 as i32;
            queue_input(7, delta, 0);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if wparam.0 != 27 {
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
            WINDOW_CLOSED.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let is_full = FULLSCREEN.with(|c| c.get());
            unsafe {
                set_fullscreen(hwnd, !is_full);
            }
            FULLSCREEN.with(|c| c.set(!is_full));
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
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    let (tx, rx) = sync_channel::<(Vec<u8>, u32, u32)>(4);
    let closed = Arc::new(AtomicBool::new(false));
    let closed_thread = Arc::clone(&closed);
    WINDOW_CLOSED.store(false, Ordering::Relaxed);

    let (addr_tx, addr_rx) = std::sync::mpsc::channel::<std::net::SocketAddr>();
    thread::spawn(move || {
        run_display_loop(rx, addr_rx, cursor_state, cursor_shapes, closed_thread);
    });

    DisplayHandle {
        tx,
        closed,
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

fn client_size(hwnd: HWND) -> (i32, i32, i32, i32) {
    let mut rect = windows::Win32::Foundation::RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    (rect.left, rect.top, rect.right, rect.bottom)
}

fn hinstance_for_class() -> HINSTANCE {
    unsafe { GetModuleHandleW(None) }
        .map(|h| HINSTANCE(h.0))
        .unwrap_or_default()
}

/// Vẽ mũi tên con trỏ chuột chuẩn Windows (đa giác 7 đỉnh, phóng 2 lần cho rõ ở 1080p):
/// đầu mũi tên tại (ox, oy), thân xiên xuống phải, ruột trắng viền đen 2px.
fn draw_cursor_arrow(bgra: &mut [u8], width: u32, height: u32, ox: i32, oy: i32) {
    // Đa giác mũi tên Windows gốc (11x19) nhân đôi.
    let outer: [(i32, i32); 7] = [
        (0, 0),
        (0, 34),
        (9, 25),
        (14, 38),
        (18, 36),
        (13, 23),
        (22, 23),
    ];
    // Đa giác trong thu nhỏ về phía đầu mũi tên để tạo viền đen ~2px.
    let inner: [(i32, i32); 7] = [
        (2, 2),
        (2, 31),
        (9, 24),
        (13, 34),
        (16, 32),
        (12, 22),
        (19, 22),
    ];
    fn inside_poly(px: i32, py: i32, poly: &[(i32, i32); 7]) -> bool {
        let mut inside = false;
        let mut j = 6usize;
        for i in 0..7 {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            if (yi > py) != (yj > py) {
                let x_at = xi + (py - yi) * (xj - xi) / (yj - yi);
                if px < x_at {
                    inside = !inside;
                }
            }
            j = i;
        }
        inside
    }
    for dy in -2..42i32 {
        for dx in -2..26i32 {
            let x = ox + dx;
            let y = oy + dy;
            if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                continue;
            }
            if !inside_poly(dx, dy, &outer) {
                continue;
            }
            let p = ((y as u32 * width + x as u32) * 4) as usize;
            if p + 3 < bgra.len() {
                if inside_poly(dx, dy, &inner) {
                    bgra[p] = 255;
                    bgra[p + 1] = 255;
                    bgra[p + 2] = 255;
                } else {
                    bgra[p] = 0;
                    bgra[p + 1] = 0;
                    bgra[p + 2] = 0;
                }
                bgra[p + 3] = 255;
            }
        }
    }
}

/// Khôi phục một vùng chữ nhật từ khung sạch vào khung đang hiển thị (xóa con trỏ cũ).
fn restore_rect(dst: &mut [u8], src: &[u8], width: u32, x0: i32, y0: i32, rw: i32, rh: i32) {
    let w = width as i32;
    for yy in y0..y0 + rh {
        if yy < 0 {
            continue;
        }
        for xx in x0..x0 + rw {
            if xx < 0 || xx >= w {
                continue;
            }
            let p = ((yy * w + xx) * 4) as usize;
            if p + 3 < dst.len() && p + 3 < src.len() {
                dst[p] = src[p];
                dst[p + 1] = src[p + 1];
                dst[p + 2] = src[p + 2];
                dst[p + 3] = src[p + 3];
            }
        }
    }
}

/// Gộp thêm một hình chữ nhật vào vùng bẩn (hợp của các rect).
fn union_rect(dirty: &mut Option<(i32, i32, i32, i32)>, r: (i32, i32, i32, i32)) {
    *dirty = Some(match *dirty {
        None => r,
        Some((dx, dy, dw, dh)) => {
            let x0 = dx.min(r.0);
            let y0 = dy.min(r.1);
            let x1 = (dx + dw).max(r.0 + r.2);
            let y1 = (dy + dh).max(r.1 + r.3);
            (x0, y0, x1 - x0, y1 - y0)
        }
    });
}

/// Vẽ hình con trỏ thật (alpha-blend theo điểm nóng), phóng theo tỉ lệ
/// cửa sổ/hình gốc bằng lấy mẫu điểm gần nhất. Trả về rect đã vẽ (để khôi phục).
fn draw_cursor_image(
    bgra: &mut [u8],
    width: u32,
    height: u32,
    shape: &CursorShape,
    cx: i32,
    cy: i32,
    scale: f32,
) -> (i32, i32, i32, i32) {
    let dw = ((shape.w as f32 * scale).round() as i32).max(1);
    let dh = ((shape.h as f32 * scale).round() as i32).max(1);
    let hx = (shape.hx as f32 * scale).round() as i32;
    let hy = (shape.hy as f32 * scale).round() as i32;
    let x0 = cx - hx;
    let y0 = cy - hy;
    for dy in 0..dh {
        let sy = ((dy as f32 / scale.max(f32::EPSILON)) as i32).clamp(0, shape.h as i32 - 1);
        let y = y0 + dy;
        if y < 0 || y >= height as i32 {
            continue;
        }
        for dx in 0..dw {
            let sx = ((dx as f32 / scale.max(f32::EPSILON)) as i32).clamp(0, shape.w as i32 - 1);
            let x = x0 + dx;
            if x < 0 || x >= width as i32 {
                continue;
            }
            let sp = ((sy as u32 * shape.w + sx as u32) * 4) as usize;
            if sp + 3 >= shape.bgra.len() {
                continue;
            }
            let a = shape.bgra[sp + 3] as u32;
            if a == 0 {
                continue;
            }
            let dp = ((y as u32 * width + x as u32) * 4) as usize;
            if dp + 3 >= bgra.len() {
                continue;
            }
            if a == 255 {
                bgra[dp] = shape.bgra[sp];
                bgra[dp + 1] = shape.bgra[sp + 1];
                bgra[dp + 2] = shape.bgra[sp + 2];
            } else {
                for c in 0..3 {
                    let s = shape.bgra[sp + c] as u32;
                    let d = bgra[dp + c] as u32;
                    bgra[dp + c] = ((s * a + d * (255 - a)) / 255) as u8;
                }
            }
            bgra[dp + 3] = 255;
        }
    }
    (x0 - 2, y0 - 2, dw + 4, dh + 4)
}

fn lookup_shape(shapes: &CursorShapes, id: u32) -> Option<Arc<CursorShape>> {
    if id == 0 {
        return None;
    }
    shapes.lock().ok().and_then(|m| m.get(&id).cloned())
}

fn run_display_loop(
    rx: Receiver<(Vec<u8>, u32, u32)>,
    addr_rx: std::sync::mpsc::Receiver<std::net::SocketAddr>,
    cursor_state: CursorState,
    cursor_shapes: CursorShapes,
    closed: Arc<AtomicBool>,
) {
    std::panic::set_hook(Box::new(|info| {
        dlog(&format!("PANIC in display thread: {info}"));
    }));
    // Đợi frame đầu tiên để biết kích thước hình gửi tới.
    let first = match rx.recv() {
        Ok(f) => f,
        Err(_) => return,
    };
    let (frame_w, frame_h) = (first.1.max(2), first.2.max(2));
    let mut pending: Option<(Vec<u8>, u32, u32)> = Some(first);

    let hwnd = unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(_) => return,
        };
        let class_name = w!("TwinScreenDisplayWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: class_name,
            lpfnWndProc: Some(display_wndproc),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let title = to_wide("TwinScreen - Màn hình mở rộng (nhấp đúp để toàn màn hình)");
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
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
            Err(_) => return,
        }
    };
    PREV_DISPLAY_HWND.store(hwnd.0 as usize, Ordering::Relaxed);
    let _ = unsafe {
        windows::Win32::UI::Controls::InitCommonControlsEx(
            &windows::Win32::UI::Controls::INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<windows::Win32::UI::Controls::INITCOMMONCONTROLSEX>()
                    as u32,
                dwICC: windows::Win32::UI::Controls::ICC_STANDARD_CLASSES,
            },
        )
    };
    let exit_btn: HWND = unsafe {
        let scr_w_now = GetSystemMetrics(SM_CXSCREEN);
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Thoát khỏi màn hình máy chính (Esc)"),
            WS_POPUP,
            ((scr_w_now - 280) / 2).max(0),
            8,
            280,
            38,
            hwnd,
            HMENU(9001usize as *mut core::ffi::c_void),
            hinstance_for_class(),
            None,
        )
        .unwrap_or_default()
    };
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        // Tự mở toàn màn hình ngay khi có hình đầu tiên.
        set_fullscreen(hwnd, true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        FULLSCREEN.with(|c| c.set(true));
        let _ = SetForegroundWindow(hwnd);
    }
    dlog(&format!(
        "window created frame={frame_w}x{frame_h} client_after_fullscreen={:?}",
        client_size(hwnd)
    ));

    // Crate app dùng windows 0.58 còn platform dùng 0.101: HWND của hai bản
    // chỉ khác phiên bản crate, cùng bố cục một con trỏ nên đổi thẳng được.
    let (init_w, init_h) = {
        let mut rect = windows::Win32::Foundation::RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        let cw = (rect.right - rect.left).max(0) as u32;
        let ch = (rect.bottom - rect.top).max(0) as u32;
        if cw > 0 && ch > 0 {
            (cw, ch)
        } else {
            (frame_w, frame_h)
        }
    };
    let hwnd_init: twinscreen_platform::PlatformHwnd = unsafe { std::mem::transmute(hwnd) };
    let mut renderer = match D3D11Renderer::new(hwnd_init, init_w, init_h) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Lỗi tạo bộ hiển thị: {e}");
            return;
        }
    };

    let mut quit = false;
    let input_sock: Option<std::net::UdpSocket> = std::net::UdpSocket::bind("0.0.0.0:0").ok();
    let mut last_sent_cursor: (i32, i32) = (i32::MIN, i32::MIN);
    let mut last_echo_px: (i32, i32) = (i32::MIN, i32::MIN);
    let mut echo_logged = false;
    let mut input_ready = false;
    let mut prev_buttons = [false; 3];
    let mut client_w: u32 = 0;
    let mut client_h: u32 = 0;
    // Khung sạch (chưa vẽ con trỏ) và khung đang hiển thị: con trỏ được vẽ lại
    // độc lập với nhịp hình mới để chuột chạy tức thì kể cả khi hình đứng yên.
    let mut clean_frame: Option<Vec<u8>> = None;
    let mut shown_frame: Option<Vec<u8>> = None;
    let mut prev_cursor_px: Option<(i32, i32)> = None;
    let mut prev_cursor_rect: Option<(i32, i32, i32, i32)> = None;
    let mut prev_shape_id: u32 = 0;
    let mut prev_hover = false;
    // Máy này có độ phân giải đồng hồ hệ thống 15,6 ms: `sleep(2ms)` thực tế ngủ
    // ~15 ms, khiến gói chuột và lần vẽ con trỏ trễ thêm 0–15 ms. Xin đồng hồ 1 ms
    // trong lúc cửa sổ mở để chuột phản hồi như cắm dây.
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
            let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
            dlog("window was hidden, reshown");
        }
        let mut cursor_pt = windows::Win32::Foundation::POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor_pt) };
        let _ = unsafe { ScreenToClient(hwnd, &mut cursor_pt) };
        let hover_top = cursor_pt.y >= 0 && cursor_pt.y < 48 && cursor_pt.x >= 0;
        if hover_top {
            let _ = unsafe { ShowWindow(exit_btn, SW_SHOW) };
            let _ = unsafe {
                SetWindowPos(
                    exit_btn,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                )
            };
            if unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0 {
                let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
        } else if cursor_pt.y > 110 {
            let _ = unsafe { ShowWindow(exit_btn, SW_HIDE) };
        }
        if unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0 {
            let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        if let Ok(addr) = addr_rx.try_recv()
            && let Some(s) = &input_sock
        {
            let _ = s.connect(addr);
            // Đã biết máy gửi thì bật local echo: con trỏ vẽ tại máy nhận đi
            // theo chuột thật ngay, không chờ hình giải mã xong.
            input_ready = true;
        }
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
            // Gửi ngay khi chuột đổi ≥1px, không chờ nhịp 16ms: gói nhỏ, chỉ
            // chứa vị trí mới nhất nên kéo thả không bị tích lũy độ trễ.
            if cursor_pt.x >= 0
                && cursor_pt.y >= 0
                && client_w > 0
                && client_h > 0
                && (cursor_pt.x - last_sent_cursor.0).abs()
                    + (cursor_pt.y - last_sent_cursor.1).abs()
                    >= 1
            {
                let fx = cursor_pt.x as f32 / client_w as f32;
                let fy = cursor_pt.y as f32 / client_h as f32;
                let mut pkt = Vec::with_capacity(13);
                pkt.extend_from_slice(b"TSIN");
                pkt.push(0u8);
                pkt.extend_from_slice(&fx.to_bits().to_le_bytes());
                pkt.extend_from_slice(&fy.to_bits().to_le_bytes());
                let _ = s.send(&pkt);
                last_sent_cursor = (cursor_pt.x, cursor_pt.y);
            }
        }
        // Nút chuột: đọc trạng thái vật lý thay vì chỉ dựa vào WM_LBUTTONDOWN.
        // Cửa sổ toàn màn hình có thể chưa được kích hoạt nên Windows không gửi
        // thông điệp chuột tới; đọc trực tiếp vẫn bấm được, rồi kích hoạt cửa sổ
        // để nhận bàn phím và lăn chuột.
        if input_ready && client_w > 0 && client_h > 0 {
            let fx = (cursor_pt.x.max(0) as f32 / client_w as f32).clamp(0.0, 1.0);
            let fy = (cursor_pt.y.max(0) as f32 / client_h as f32).clamp(0.0, 1.0);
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
                if now && hover_top {
                    // Vùng THOÁT: đóng cửa sổ, không gửi cú bấm sang máy gửi.
                    let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                    continue;
                }
                if now {
                    let _ = unsafe { SetForegroundWindow(hwnd) };
                }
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
        // Local echo: vẽ con trỏ ngay tại chuột thật của máy nhận. Trước đây con
        // trỏ chỉ nhích khi gói `TSC1` từ máy gửi tới, mà gói đó nằm sau ~18
        // khung giải mã (~300 ms) nên kéo thả cảm giác rất trễ. Máy gửi vẫn nhận
        // cùng toạ độ qua `TSIN` nên hai bên khớp nhau.
        if input_ready
            && client_w > 0
            && client_h > 0
            && cursor_pt.x >= 0
            && cursor_pt.y >= 0
            && (cursor_pt.x, cursor_pt.y) != last_echo_px
        {
            let fx = (cursor_pt.x as f32 / client_w as f32).clamp(0.0, 1.0);
            let fy = (cursor_pt.y as f32 / client_h as f32).clamp(0.0, 1.0);
            if let Ok(mut st) = cursor_state.lock() {
                // Luôn hiện con trỏ khi người dùng đang điều khiển từ máy nhận:
                // trạng thái ẩn/hiện của máy gửi đôi khi chập chờn (Windows báo
                // CURSOR_SHOWING sai) làm con trỏ nhấp nháy hoặc biến mất.
                // Vẫn giữ hình con trỏ thật do máy gửi gửi sang.
                let sid = st.map_or(0, |(_, _, _, s)| s);
                *st = Some((fx, fy, true, sid));
            }
            LOCAL_ECHO.store(true, Ordering::Relaxed);
            last_echo_px = (cursor_pt.x, cursor_pt.y);
            if !echo_logged {
                echo_logged = true;
                dlog(&format!(
                    "local echo bat dau tai ({},{}) client={client_w}x{client_h}",
                    cursor_pt.x, cursor_pt.y
                ));
            }
        } else if cursor_pt.x < 0 || cursor_pt.y < 0 {
            // Chuột ra ngoài cửa sổ: trả quyền điều khiển con trỏ cho máy gửi.
            LOCAL_ECHO.store(false, Ordering::Relaxed);
            last_echo_px = (i32::MIN, i32::MIN);
        }
        // Lấy frame mới nhất (xả hết hàng đợi, chỉ giữ khung hình cuối cùng).
        loop {
            match rx.try_recv() {
                Ok(f) => pending = Some(f),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Giữ cửa sổ với khung hình cuối; đóng bằng nút X hoặc nhấp đúp để thu nhỏ.
                    break;
                }
            }
        }
        // Cửa sổ đổi cỡ (toàn màn hình): giãn bộ đệm theo cửa sổ để hình kín màn hình.
        let mut rect = windows::Win32::Foundation::RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        let cw = (rect.right - rect.left).max(0) as u32;
        let ch = (rect.bottom - rect.top).max(0) as u32;
        if cw > 0 && ch > 0 && (cw != client_w || ch != client_h) {
            client_w = cw;
            client_h = ch;
            clean_frame = None;
            shown_frame = None;
            prev_cursor_px = None;
            prev_cursor_rect = None;
            prev_shape_id = 0;
            // Tạo lại bộ hiển thị đúng kích thước cửa sổ mới (an toàn hơn ResizeBuffers).
            let recreated = {
                drop(renderer);
                let hwnd_new: twinscreen_platform::PlatformHwnd =
                    unsafe { std::mem::transmute(hwnd) };
                D3D11Renderer::new(hwnd_new, cw, ch)
            };
            dlog(&format!("client changed to {cw}x{ch}, recreating renderer"));
            match recreated {
                Ok(r) => renderer = r,
                Err(e) => {
                    dlog(&format!("recreate renderer loi: {e}"));
                    break;
                }
            }
        }
        let mut rendered_new = false;
        if let Some((nv12, w, h)) = pending.take()
            && w == frame_w
            && h == frame_h
            && client_w > 0
            && let Ok(bgra) = nv12_to_bgra(&nv12, w, h)
        {
            rendered_new = true;
            let bgra = if w == client_w && h == client_h {
                bgra
            } else {
                fit_bgra(bgra, w, h, client_w, client_h)
            };
            // Chỉ sao chép MỘT lần cho khung sạch; phần vẽ thêm (dải THOÁT,
            // con trỏ) nằm trên bản làm việc và trình chiếu thẳng từ đó.
            // Bộ đệm hiển thị được dùng lại để khỏi cấp phát ~8 MB mỗi khung.
            clean_frame = Some(bgra);
            let mut bgra = shown_frame.take().unwrap_or_default();
            if let Some(clean) = clean_frame.as_ref() {
                bgra.clear();
                bgra.extend_from_slice(clean);
            }
            if hover_top {
                let x0 = ((client_w / 2).saturating_sub(140)) as usize;
                let y0 = 8usize;
                let bw = 280usize;
                let bh = 38usize;
                for yy in y0..(y0 + bh).min(client_h as usize) {
                    for xx in x0..(x0 + bw).min(client_w as usize) {
                        let p = (yy * client_w as usize + xx) * 4;
                        if p + 3 < bgra.len() {
                            bgra[p] = 240;
                            bgra[p + 1] = 140;
                            bgra[p + 2] = 30;
                            bgra[p + 3] = 255;
                        }
                    }
                }
            }
            if hover_top {
                let x0 = ((client_w / 2).saturating_sub(140)) as usize;
                let y0 = 8usize;
                let bw = 280usize;
                let glyphs: [&[u8; 7]; 5] = [
                    &[
                        0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
                    ],
                    &[
                        0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001, 0b10001,
                    ],
                    &[
                        0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
                    ],
                    &[
                        0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
                    ],
                    &[
                        0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
                    ],
                ];
                let text_w = 5 * 12 - 2;
                let tx0 = x0 + (bw - text_w) / 2;
                let ty0 = y0 + 11;
                for (gi, glyph) in glyphs.iter().enumerate() {
                    for row in 0..7 {
                        for col in 0..5 {
                            if (glyph[row] >> (4 - col)) & 1 == 0 {
                                continue;
                            }
                            for dy in 0..2 {
                                for dx in 0..2 {
                                    let xx = tx0 + gi * 12 + col * 2 + dx;
                                    let yy = ty0 + row * 2 + dy;
                                    if yy < client_h as usize && xx < client_w as usize {
                                        let p = (yy * client_w as usize + xx) * 4;
                                        if p + 3 < bgra.len() {
                                            bgra[p] = 255;
                                            bgra[p + 1] = 255;
                                            bgra[p + 2] = 255;
                                            bgra[p + 3] = 255;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let (cur_px, cur_shape) = match cursor_state.lock().map(|g| *g) {
                Ok(Some((cfx, cfy, cvis, sid))) if cvis => (
                    Some((
                        (cfx * client_w as f32) as i32,
                        (cfy * client_h as f32) as i32,
                    )),
                    sid,
                ),
                _ => (None, 0),
            };
            prev_cursor_px = cur_px;
            prev_shape_id = cur_shape;
            if let Some((cpx, cpy)) = cur_px {
                prev_cursor_rect = Some(
                    if let Some(shape) = lookup_shape(&cursor_shapes, cur_shape) {
                        let scale = client_w as f32 / frame_w.max(1) as f32;
                        draw_cursor_image(&mut bgra, client_w, client_h, &shape, cpx, cpy, scale)
                    } else {
                        draw_cursor_arrow(&mut bgra, client_w, client_h, cpx, cpy);
                        (cpx - 3, cpy - 3, 30, 46)
                    },
                );
            } else {
                prev_cursor_rect = None;
            }
            shown_frame = Some(bgra);
            prev_hover = hover_top;
            let shown_slice: &[u8] = shown_frame.as_deref().unwrap_or(&[]);
            match renderer.render_bgra(shown_slice, client_w, client_h) {
                Ok(()) => {
                    static BEAT: std::sync::atomic::AtomicU32 =
                        std::sync::atomic::AtomicU32::new(0);
                    let n = BEAT.fetch_add(1, Ordering::Relaxed);
                    if n.is_multiple_of(60) {
                        dlog(&format!("alive rendered={n} client={client_w}x{client_h}"));
                    }
                }
                Err(e) => dlog(&format!(
                    "render loi: {e} frame={w}x{h} client={client_w}x{client_h}"
                )),
            }
        }
        // Không có hình mới: vẫn vẽ lại con trỏ + dải THOÁT theo vị trí hiện tại để
        // chuột máy chính chạy tức thì ở máy phụ, không chờ nhịp hình.
        if !rendered_new && let (Some(clean), Some(shown)) = (&clean_frame, &mut shown_frame) {
            let st_read = cursor_state.lock().map(|g| *g);
            let (cur_pos, cur_shape) = match st_read {
                Ok(Some((cfx, cfy, cvis, sid)))
                    if cvis && (0.0..=1.0).contains(&cfx) && (0.0..=1.0).contains(&cfy) =>
                {
                    (
                        Some((
                            (cfx * client_w as f32) as i32,
                            (cfy * client_h as f32) as i32,
                        )),
                        sid,
                    )
                }
                _ => (None, 0),
            };
            if cur_pos != prev_cursor_px || cur_shape != prev_shape_id || hover_top != prev_hover {
                // Gom vùng bẩn = con trỏ cũ + dải nút (nếu vừa ẩn/hiện) + con trỏ mới,
                // để lần trình chiếu sau chỉ tải lên GPU đúng phần thay đổi.
                let mut dirty: Option<(i32, i32, i32, i32)> = None;
                if let Some((rx, ry, rw, rh)) = prev_cursor_rect {
                    restore_rect(shown, clean, client_w, rx, ry, rw, rh);
                    union_rect(&mut dirty, (rx, ry, rw, rh));
                } else if let Some((px, py)) = prev_cursor_px {
                    restore_rect(shown, clean, client_w, px - 3, py - 3, 30, 46);
                    union_rect(&mut dirty, (px - 3, py - 3, 30, 46));
                }
                if prev_hover && !hover_top {
                    let sx0 = (client_w / 2).saturating_sub(140) as i32;
                    restore_rect(shown, clean, client_w, sx0, 6, 284, 42);
                    union_rect(&mut dirty, (sx0 - 2, 4, 288, 46));
                }
                prev_cursor_rect = None;
                if let Some((cpx, cpy)) = cur_pos {
                    prev_cursor_rect = Some(
                        if let Some(shape) = lookup_shape(&cursor_shapes, cur_shape) {
                            let scale = client_w as f32 / frame_w.max(1) as f32;
                            draw_cursor_image(shown, client_w, client_h, &shape, cpx, cpy, scale)
                        } else {
                            draw_cursor_arrow(shown, client_w, client_h, cpx, cpy);
                            (cpx - 3, cpy - 3, 30, 46)
                        },
                    );
                    if let Some(r) = prev_cursor_rect {
                        union_rect(&mut dirty, r);
                    }
                }
                prev_cursor_px = cur_pos;
                prev_shape_id = cur_shape;
                prev_hover = hover_top;
                // Trình chiếu từ bộ đệm đang hiển thị: nếu chỉ vùng nhỏ đổi thì
                // tải đúng vùng đó lên GPU; vùng quá lớn thì tải cả khung.
                let res = match dirty {
                    Some((dx, dy, dw, dh))
                        if dw > 0
                            && dh > 0
                            && (dw as i64) * (dh as i64) * 4
                                < (client_w as i64) * (client_h as i64) * 4 / 2 =>
                    {
                        renderer.render_region_bgra(shown, client_w, client_h, (dx, dy, dw, dh))
                    }
                    _ => renderer.render_bgra(shown, client_w, client_h),
                };
                if let Err(e) = res {
                    dlog(&format!("render con tro loi: {e}"));
                }
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    let _ = unsafe { timeEndPeriod(1) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_cursor_image_blends_at_hotspot() {
        // Hình 2x2: đỏ đặc, xanh bán trong suốt, 2 ô còn lại trong suốt.
        let shape = CursorShape {
            w: 2,
            h: 2,
            hx: 0,
            hy: 0,
            bgra: vec![
                0, 0, 255, 255, // B,G,R,A đỏ đặc
                255, 0, 0, 128, // xanh lam nửa trong suốt
                0, 0, 0, 0, 0, 0, 0, 0,
            ],
        };
        let (w, h) = (8u32, 8u32);
        let mut bgra = vec![64u8; (w * h * 4) as usize];
        for p in (3..bgra.len()).step_by(4) {
            bgra[p] = 255;
        }
        let rect = draw_cursor_image(&mut bgra, w, h, &shape, 3, 3, 1.0);
        assert_eq!(rect, (1, 1, 6, 6));
        let at = |x: u32, y: u32| -> [u8; 4] {
            let p = ((y * w + x) * 4) as usize;
            [bgra[p], bgra[p + 1], bgra[p + 2], bgra[p + 3]]
        };
        assert_eq!(at(3, 3), [0, 0, 255, 255], "pixel đỏ đặc tại hotspot");
        let half = at(4, 3);
        assert!(
            half[0] > 64 && half[2] < 255,
            "pixel nửa trong suốt phải pha trộn: {half:?}"
        );
        assert_eq!(
            at(3, 4),
            [64, 64, 64, 255],
            "vùng trong suốt không được đổi"
        );
    }

    #[test]
    fn diag_cursor_arrow_shape() {
        let (w, h) = (96u32, 96u32);
        let mut bgra = vec![64u8; (w * h * 4) as usize];
        for p in (3..bgra.len()).step_by(4) {
            bgra[p] = 255;
        }
        draw_cursor_arrow(&mut bgra, w, h, 10, 10);

        let (mut black, mut white) = (0u32, 0u32);
        for y in 0..h {
            for x in 0..w {
                let p = ((y * w + x) * 4) as usize;
                if bgra[p] == 0 && bgra[p + 1] == 0 && bgra[p + 2] == 0 {
                    black += 1;
                } else if bgra[p] == 255 && bgra[p + 1] == 255 && bgra[p + 2] == 255 {
                    white += 1;
                }
            }
        }

        let row = (w * 4) as usize;
        let pixels = row * h as usize;
        let mut bmp = Vec::with_capacity(54 + pixels);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&((54 + pixels) as u32).to_le_bytes());
        bmp.extend_from_slice(&[0u8; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(w as i32).to_le_bytes());
        bmp.extend_from_slice(&(-(h as i32)).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0u8; 24]);
        bmp.extend_from_slice(&bgra);
        let path = std::env::temp_dir().join("ts_arrow_diag.bmp");
        std::fs::write(&path, bmp).expect("ghi ảnh mũi tên");
        eprintln!("ARROW black={black} white={white} path={}", path.display());
        assert!(black > 80 && white > 80, "mũi tên không có viền/ruột rõ");
    }
}
