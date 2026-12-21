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

/// Khoá màn hình: đổi lấy ảnh mới nhất. Khác `sync_channel` ở chỗ khung mới
/// LUÔN ghi đè khung cũ chưa vẽ, không bao giờ bỏ khung mới vì hàng đợi đầy.
struct FrameSlot {
    state: std::sync::Mutex<SlotState>,
    cv: std::sync::Condvar,
    owners: AtomicUsize,
}

struct SlotState {
    frame: Option<(Vec<u8>, u32, u32)>,
    closed: bool,
}

/// Đầu gửi khung đã giải mã sang cửa sổ hình. Khi mọi bản sao bị drop (luồng
/// giải mã kết thúc) thì cửa sổ biết phiên đã dừng để tự đóng.
pub struct FramePublisher {
    slot: Arc<FrameSlot>,
}

impl Clone for FramePublisher {
    fn clone(&self) -> Self {
        self.slot.owners.fetch_add(1, Ordering::AcqRel);
        Self {
            slot: Arc::clone(&self.slot),
        }
    }
}

impl FramePublisher {
    /// Trả `true` nếu khung được đưa vào (cửa sổ còn mở), `false` nếu cửa sổ đã đóng.
    pub fn send(&self, nv12: Vec<u8>, w: u32, h: u32) -> bool {
        let mut g = self.slot.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.closed {
            return false;
        }
        g.frame = Some((nv12, w, h));
        self.slot.cv.notify_one();
        true
    }
}

enum FrameWait {
    Frame(Vec<u8>, u32, u32),
    Timeout,
    Closed,
}

impl FrameSlot {
    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Chờ tối đa `timeout` để lấy khung MỚI NHẤT (khung cũ chưa vẽ bị khung mới
    /// ghi đè, không bao giờ bỏ khung mới vì hàng đợi đầy).
    fn wait_frame(&self, timeout: Duration) -> FrameWait {
        let mut g = self.lock();
        if let Some((nv12, w, h)) = g.frame.take() {
            return FrameWait::Frame(nv12, w, h);
        }
        if g.closed {
            return FrameWait::Closed;
        }
        let (mut g, _) = self
            .cv
            .wait_timeout(g, timeout)
            .unwrap_or_else(|p| p.into_inner());
        if let Some((nv12, w, h)) = g.frame.take() {
            FrameWait::Frame(nv12, w, h)
        } else if g.closed {
            FrameWait::Closed
        } else {
            FrameWait::Timeout
        }
    }
}

impl Drop for FramePublisher {
    fn drop(&mut self) {
        if self.slot.owners.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut g = self.slot.state.lock().unwrap_or_else(|p| p.into_inner());
            g.closed = true;
            self.slot.cv.notify_all();
        }
    }
}

pub struct DisplayHandle {
    pub tx: FramePublisher,
    pub closed: Arc<AtomicBool>,
    /// Đã vẽ được khung hình đầu tiên ra cửa sổ thật hay chưa. Giao diện chỉ báo
    /// "Kết nối thành công" khi cờ này bật, nên không còn cảnh báo thành công mà
    /// màn hình trống.
    pub rendered: Arc<AtomicBool>,
    pub addr_tx: std::sync::mpsc::Sender<std::net::SocketAddr>,
}

static WINDOW_CLOSED: AtomicBool = AtomicBool::new(false);
/// Hàng đợi phím/lăn chuột do cửa sổ hình nhận (từ `WM_KEYDOWN`/`WM_MOUSEWHEEL`),
/// luồng nhập riêng lấy ra gửi ngay, không chờ vòng vẽ.
static INPUT_QUEUE: std::sync::Mutex<std::collections::VecDeque<(u8, i32, i32)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
/// `HCURSOR` đang dùng, để `WM_SETCURSOR` trả lại đúng hình con trỏ (0 = ẩn).
static CURRENT_CURSOR: AtomicUsize = AtomicUsize::new(0);
/// Vùng cửa sổ hình trên màn hình: `(x, y, rộng, cao)` theo điểm ảnh vật lý.
/// Luồng con trỏ/luồng nhập chỉ điều khiển chuột khi con trỏ thật đang nằm
/// trong vùng này.
static CURSOR_VIEW: std::sync::Mutex<Option<(i32, i32, u32, u32)>> = std::sync::Mutex::new(None);
/// Địa chỉ `ip:9998` của máy chính để gửi sự kiện chuột/phím (`TSIN`).
static INPUT_TARGET: std::sync::Mutex<Option<std::net::SocketAddr>> = std::sync::Mutex::new(None);

/// Thời gian giữ quyền chuột cho người dùng máy nhận sau mỗi lần con trỏ thật
/// nhích. Đủ dài để vòng TSIN → máy chính → TSC1 về kịp; hết hạn thì máy chính
/// được điều khiển lại.
const LOCAL_LEASE: Duration = Duration::from_millis(150);

/// Lệch tối đa (Manhattan, điểm ảnh) giữa vị trí ta đặt và vị trí đọc lại mà
/// KHÔNG coi là người dùng máy nhận tự rê chuột. `SetCursorPos`/DPI làm tròn
/// 1–3 điểm ảnh; trước đây so sánh khác 1 điểm ảnh là nhận nhầm, khiến máy nhận
/// liên tục giành quyền chuột, gửi TSIN về máy chính rồi máy chính lại gửi TSC1
/// trở lại — vòng phản hồi hai máy làm con trỏ chạy lung tung và đè lên thao tác
/// chuột/phím của chính máy chính.
const CURSOR_JITTER_PX: i32 = 3;

/// Trạng thái điều khiển con trỏ chia sẻ giữa hai luồng:
/// - luồng con trỏ: áp vị trí `TSC1` từ máy chính (`remote_target`);
/// - luồng nhập: phát hiện người dùng máy nhận tự rê/giữ nút (`local_sample`).
///
/// Khi người dùng máy nhận rê chuột, con trỏ đã do chính chuột thật của máy đó
/// di chuyển nên luồng con trỏ KHÔNG được gọi `SetCursorPos` nữa (trước đây hai
/// bên giành nhau làm con trỏ giật/lùi). Chỉ khi máy chính báo đã bám tới đúng
/// vị trí cuối cùng đã gửi (`pending`) thì mới trả quyền lại.
struct CursorMode {
    /// Vị trí ta đã đặt con trỏ bằng `SetCursorPos` (hoặc vị trí thật lúc trả quyền).
    applied: Option<(i32, i32)>,
    /// Còn hiệu lực tới thời điểm này thì chuột thuộc người dùng máy nhận.
    local_until: Option<Instant>,
    /// Đích (toạ độ màn hình máy nhận) đã gửi sang máy chính, chờ nó bám tới.
    pending: Option<(i32, i32)>,
    /// Đích cũ của máy chính cần bỏ qua sau khi hết hạn nhường quyền (chống snap-back).
    stale: Option<(i32, i32)>,
    /// Có nút chuột đang được gửi ở trạng thái nhấn (kéo thả phải giữ quyền).
    buttons_down: bool,
}

impl CursorMode {
    const fn new() -> Self {
        Self {
            applied: None,
            local_until: None,
            pending: None,
            stale: None,
            buttons_down: false,
        }
    }

    fn local_active(&self, now: Instant) -> bool {
        self.local_until.is_some_and(|t| now < t)
    }

    /// Rời khỏi cửa sổ hình khi không giữ nút: quên hết để lần vào lại sạch trạng thái.
    fn leave(&mut self) {
        self.applied = None;
        self.pending = None;
        self.stale = None;
        self.local_until = None;
    }

    /// Luồng con trỏ gọi khi có đích mới từ máy chính. Trả toạ độ cần
    /// `SetCursorPos`, hoặc `None` nếu không được đụng vào chuột.
    fn remote_target(
        &mut self,
        target: (i32, i32),
        pt: (i32, i32),
        now: Instant,
        vis: bool,
        over: bool,
    ) -> Option<(i32, i32)> {
        if !over && !self.buttons_down {
            self.leave();
            return None;
        }
        if !vis {
            // Máy chính đang ẩn con trỏ: để nguyên chuột máy nhận, không kéo đi đâu.
            self.applied = None;
            return None;
        }
        if self.local_active(now) {
            if !self.buttons_down
                && self
                    .pending
                    .is_some_and(|p| manhattan(p.0, p.1, target.0, target.1) <= CURSOR_JITTER_PX)
                && self.applied != Some(target)
            {
                // Máy chính đã bám tới đúng vị trí người dùng máy nhận đang giữ:
                // trả quyền, không có cú nhảy nào. Bỏ qua chính gói đích vừa
                // khớp để gói trùng kế tiếp không kéo con trỏ lùi 1 điểm ảnh.
                self.local_until = None;
                self.pending = None;
                self.stale = Some(target);
                self.applied = Some(pt);
            }
            return None;
        }
        // Hết thời gian nhường quyền (hoặc vừa được trả quyền) mà còn đích chưa
        // khớp: bỏ qua đích cũ của máy chính thay vì kéo con trỏ giật lùi.
        if self.local_until.take().is_some() || self.pending.is_some() {
            self.pending = None;
            if manhattan(pt.0, pt.1, target.0, target.1) > CURSOR_JITTER_PX {
                self.stale = Some(target);
                self.applied = Some(pt);
                return None;
            }
            self.applied = Some(pt);
        }
        if let Some(old) = self.stale {
            if target == old {
                return None;
            }
            self.stale = None;
        }
        if self.applied == Some(target) {
            return None;
        }
        // Đích mới được áp ngay (không bỏ qua 1–3 điểm ảnh) để con trỏ vẫn trượt
        // mượt khi người dùng máy chính rê chậm; dung sai chỉ dùng ở chỗ nhận
        // nhầm tay người máy nhận.
        self.applied = Some(target);
        Some(target)
    }

    /// Luồng nhập gọi mỗi ~1 ms. Trả toạ độ cần gửi `TSIN` vị trí đi, nếu có.
    fn local_sample(
        &mut self,
        pt: (i32, i32),
        now: Instant,
        over: bool,
        any_sent_button: bool,
    ) -> Option<(i32, i32)> {
        self.buttons_down = any_sent_button;
        if !over && !any_sent_button {
            if !self.local_active(now) {
                self.applied = None;
            }
            return None;
        }
        if !self.local_active(now) && !any_sent_button {
            // Bắt đầu nhường quyền khi con trỏ thật lệch khỏi vị trí ta đã đặt
            // quá ngưỡng làm tròn (xem CURSOR_JITTER_PX) — đó mới là tay người
            // dùng máy nhận đang rê chuột.
            if over
                && let Some(a) = self.applied
                && manhattan(a.0, a.1, pt.0, pt.1) > CURSOR_JITTER_PX
            {
                self.local_until = Some(now + LOCAL_LEASE);
                self.pending = Some(pt);
                self.stale = None;
                return Some(pt);
            }
            return None;
        }
        if any_sent_button {
            // Đang giữ nút (kéo thả): luôn giữ quyền và bám vị trí mới nhất.
            self.local_until = Some(now + LOCAL_LEASE);
            self.stale = None;
            if self.pending != Some(pt) {
                self.pending = Some(pt);
                return Some(pt);
            }
            return None;
        }
        // Đang trong thời gian nhường quyền: chỉ gia hạn khi tay còn di chuyển.
        if self.pending != Some(pt) {
            self.pending = Some(pt);
            self.local_until = Some(now + LOCAL_LEASE);
            return Some(pt);
        }
        None
    }
}

/// Có đang trong thời gian nhường chuột cho người dùng máy nhận không.
fn local_control_active() -> bool {
    let now = Instant::now();
    CURSOR_MODE.lock().ok().is_some_and(|m| m.local_active(now))
}

static CURSOR_MODE: std::sync::Mutex<CursorMode> = std::sync::Mutex::new(CursorMode::new());

/// Kích thước con trỏ ở màn hình phụ, tính bằng phần trăm (175 = 1,75 lần).
/// Đây là thiết lập RIÊNG của máy nhận: con trỏ thật của máy chính không đổi.
/// Người dùng chỉnh bằng nút − / + ở mục Cài đặt của app.
static CURSOR_ZOOM_PCT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(175);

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

/// Máy nhận các nút chuột: trạng thái "đã gửi nhấn" cho từng nút và việc phát
/// hiện cú bấm kể cả khi nhấn+nhả nằm gọn giữa hai lần lấy mẫu (bit thấp của
/// `GetAsyncKeyState` = "đã nhấn từ lần gọi trước").
#[derive(Default)]
struct ButtonTracker {
    sent_down: [bool; 3],
}

impl ButtonTracker {
    fn any_sent(&self) -> bool {
        self.sent_down.iter().any(|&d| d)
    }

    /// Một mẫu cho một nút. `down` = đang giữ (bit cao), `pressed_since` = đã
    /// nhấn từ lần lấy mẫu trước (bit thấp). `can_start` chỉ cho phép bắt đầu
    /// cú nhấn khi con trỏ đang trên cửa sổ hình. Khi đã gửi nhấn thì LUÔN gửi
    /// nhả dù con trỏ đã rời cửa sổ (tránh nút kẹt ở máy chính).
    /// `out` nhận `(1, nút)` = nhấn, `(2, nút)` = nhả, đúng thứ tự thời gian.
    fn sample_into(
        &mut self,
        i: usize,
        down: bool,
        pressed_since: bool,
        can_start: bool,
        out: &mut Vec<(u8, usize)>,
    ) {
        if !self.sent_down[i] {
            if can_start && (down || pressed_since) {
                self.sent_down[i] = true;
                out.push((1, i));
                if !down {
                    // Nhấn và nhả nhanh giữa hai lần lấy mẫu: phát nhả ngay để
                    // cú bấm không bị mất.
                    self.sent_down[i] = false;
                    out.push((2, i));
                }
            }
        } else if !down {
            self.sent_down[i] = false;
            out.push((2, i));
        }
    }
}

fn send_tsin(sock: &std::net::UdpSocket, kind: u8, a: i32, b: i32) {
    let mut pkt = [0u8; 13];
    pkt[..4].copy_from_slice(b"TSIN");
    pkt[4] = kind;
    pkt[5..9].copy_from_slice(&a.to_le_bytes());
    pkt[9..13].copy_from_slice(&b.to_le_bytes());
    let _ = sock.send(&pkt);
}

fn frac_bits(origin: (i32, i32), size: (u32, u32), pt: (i32, i32)) -> (i32, i32) {
    let fx = ((pt.0 - origin.0) as f32 / size.0.max(1) as f32).clamp(0.0, 1.0);
    let fy = ((pt.1 - origin.1) as f32 / size.1.max(1) as f32).clamp(0.0, 1.0);
    (fx.to_bits() as i32, fy.to_bits() as i32)
}

/// Luồng nhập riêng (~1 ms), hoàn toàn tách khỏi vòng vẽ/Present:
/// - phát hiện người dùng máy nhận rê/kéo chuột và gửi `TSIN` vị trí ngay;
/// - đọc trạng thái nút chuột (cả bit cao lẫn bit thấp) để cú bấm nhanh không
///   bao giờ bị bỏ lỡ, kể cả khi nhấn+nhả giữa hai lần mẫu;
/// - đẩy phím/lăn chuột trong `INPUT_QUEUE` đi ngay.
///
/// Trước đây toàn bộ việc này nằm chung vòng với `Present(1)` (chờ vblank tới
/// 16,7 ms) và giải mã nên cú bấm/kéo bị trễ và đôi khi mất.
fn spawn_input_thread(hwnd: HWND, closed: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    let raw = hwnd.0 as usize;
    thread::spawn(move || {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let _ = unsafe { timeBeginPeriod(1) };
        let mut sock: Option<(std::net::SocketAddr, std::net::UdpSocket)> = None;
        let mut tracker = ButtonTracker::default();
        // Bàn phím/lăn chuột: giữ lại thứ tự các sự kiện trong cùng một vòng.
        let mut pending_events: Vec<(u8, i32, i32)> = Vec::with_capacity(16);
        // `(mã phím ảo, loại gói nhấn, loại gói nhả)`.
        let buttons = [
            (VK_LBUTTON.0 as i32, 1u8, 2u8),
            (VK_RBUTTON.0 as i32, 3u8, 4u8),
            (VK_MBUTTON.0 as i32, 5u8, 6u8),
        ];
        let mut last_frac = (0i32, 0i32);
        while !closed.load(Ordering::Relaxed) && !WINDOW_CLOSED.load(Ordering::Relaxed) {
            let now = Instant::now();
            let target = INPUT_TARGET.lock().ok().and_then(|g| *g);
            if let Some(addr) = target
                && sock.as_ref().is_none_or(|(a, _)| *a != addr)
            {
                sock = std::net::UdpSocket::bind("0.0.0.0:0")
                    .ok()
                    .filter(|s| s.connect(addr).is_ok())
                    .map(|s| (addr, s));
            }
            let sock_ref = sock.as_ref().map(|(_, s)| s);
            // Phím/lăn chuột: gửi ngay, không phụ thuộc con trỏ ở đâu.
            if let Some(s) = sock_ref {
                if let Ok(mut q) = INPUT_QUEUE.lock() {
                    while let Some((kind, a, b)) = q.pop_front() {
                        pending_events.push((kind, a, b));
                    }
                }
                for (kind, a, b) in pending_events.drain(..) {
                    send_tsin(s, kind, a, b);
                }
            }
            let view = CURSOR_VIEW.lock().ok().and_then(|g| *g);
            let Some((ox, oy, cw, ch)) = view else {
                thread::sleep(Duration::from_millis(1));
                continue;
            };
            if cw == 0 || ch == 0 {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_err() {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            let over = pt.x >= ox
                && pt.y >= oy
                && pt.x < ox + cw as i32
                && pt.y < oy + ch as i32
                && unsafe { WindowFromPoint(pt) } == hwnd;
            // Đọc trạng thái cả 3 nút trước khi bắt đầu/kéo dài quyền chuột.
            let mut raw_states = [(false, false); 3];
            for (i, (vk, _, _)) in buttons.iter().enumerate() {
                let ks = unsafe { GetAsyncKeyState(*vk) } as u16;
                raw_states[i] = ((ks & 0x8000) != 0, (ks & 0x0001) != 0);
            }
            let mut events: Vec<(u8, usize)> = Vec::new();
            for (i, &(down, pressed)) in raw_states.iter().enumerate() {
                tracker.sample_into(i, down, pressed, over, &mut events);
            }
            let mut pt2 = (pt.x, pt.y);
            let any_sent = tracker.any_sent();
            let mut pos_to_send = None;
            let mut over_now = over;
            if let Ok(mut mode) = CURSOR_MODE.lock() {
                // Đọc lại vị trí SAU khi có khoá (luồng con trỏ có thể vừa đặt
                // con trỏ ngay trước đó).
                let mut live = POINT::default();
                if unsafe { GetCursorPos(&mut live) }.is_ok() {
                    pt2 = (live.x, live.y);
                    over_now = pt2.0 >= ox
                        && pt2.1 >= oy
                        && pt2.0 < ox + cw as i32
                        && pt2.1 < oy + ch as i32
                        && unsafe { WindowFromPoint(live) } == hwnd;
                }
                pos_to_send = mode.local_sample(pt2, now, over_now, any_sent);
            }
            let (fx, fy) = frac_bits((ox, oy), (cw, ch), pt2);
            last_frac = (fx, fy);
            if let Some(s) = sock_ref {
                if let Some(p) = pos_to_send {
                    let (sfx, sfy) = frac_bits((ox, oy), (cw, ch), p);
                    send_tsin(s, 0, sfx, sfy);
                }
                for &(action, i) in &events {
                    let kind = if action == 1 {
                        buttons[i].1
                    } else {
                        buttons[i].2
                    };
                    // Gói nút mang kèm toạ độ hiện tại: máy chính đặt đúng chỗ rồi
                    // bấm trong cùng một gói, không chờ gói vị trí trước đó.
                    send_tsin(s, kind, fx, fy);
                }
            }
            // 2 ms (500 Hz) đủ để bắt cú bấm/kéo của chuột và gần như không
            // tăng độ trễ, nhưng giảm một nửa số lần đánh thức so với 1 ms.
            thread::sleep(Duration::from_millis(2));
        }
        // Không để nút bị kẹt ở máy chính nếu cửa sổ đóng giữa lúc đang giữ nút.
        if let Some((_, s)) = &sock {
            for (i, (_, _, up)) in buttons.iter().enumerate() {
                if tracker.sent_down[i] {
                    send_tsin(s, *up, last_frac.0, last_frac.1);
                }
            }
        }
        let _ = unsafe { timeEndPeriod(1) };
    })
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
        while !closed.load(Ordering::Relaxed) && !WINDOW_CLOSED.load(Ordering::Relaxed) {
            let Some((ox, oy, cw, ch)) = CURSOR_VIEW.lock().ok().and_then(|g| *g) else {
                wait_cursor(&wake_rx, 2);
                continue;
            };
            if cw == 0 || ch == 0 {
                wait_cursor(&wake_rx, 1);
                continue;
            }
            let Some((fx, fy, vis, _sid)) = cursor_state.lock().ok().and_then(|g| *g) else {
                wait_cursor(&wake_rx, 1);
                continue;
            };
            if !vis {
                // Máy chính đang ẩn con trỏ (con trỏ bên đó đang ở màn hình
                // khác): để nguyên vị trí chuột máy nhận, không kéo đi đâu.
                // KHÔNG xoá ngay quyền nhường chuột ở đây: khi người dùng máy
                // nhận đang rê thì gói TSC1 của máy chính có thể báo ẩn vài chục
                // ms trước khi kịp chạy theo vị trí TSIN vừa gửi; cứ để hết hạn
                // tự nhiên.
                wait_cursor(&wake_rx, 1);
                continue;
            }
            let (tx, ty) = clamp_cursor_target(ox, oy, cw, ch, fx, fy);
            let now = Instant::now();
            // Đặt con trỏ, đọc vị trí thật và cập nhật trạng thái trong CÙNG khoá
            // với luồng nhập: hai luồng không bao giờ nhìn thấy trạng thái nửa vời
            // (tránh nhận nhầm là người dùng máy nhận tự rê chuột, và tránh kéo
            // con trỏ về chỗ cũ ngay sau khi người dùng vừa nhích).
            let mut mode = CURSOR_MODE.lock().unwrap_or_else(|p| p.into_inner());
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                let over = unsafe { WindowFromPoint(pt) } == hwnd;
                if let Some((x, y)) = mode.remote_target((tx, ty), (pt.x, pt.y), now, vis, over) {
                    let _ = unsafe { SetCursorPos(x, y) };
                }
            }
            drop(mode);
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

/// Bật luồng cửa sổ hiển thị. Gửi frame đã giải mã qua `handle.tx`.
pub fn spawn_display(cursor_state: CursorState, cursor_shapes: CursorShapes) -> DisplayHandle {
    let prev = PREV_DISPLAY_HWND.swap(0, Ordering::Relaxed);
    if prev != 0 {
        let prev_hwnd = HWND(prev as *mut core::ffi::c_void);
        let _ = unsafe { PostMessageW(prev_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        thread::sleep(Duration::from_millis(120));
    }
    let slot = Arc::new(FrameSlot {
        state: std::sync::Mutex::new(SlotState {
            frame: None,
            closed: false,
        }),
        cv: std::sync::Condvar::new(),
        owners: AtomicUsize::new(1),
    });
    let tx = FramePublisher {
        slot: Arc::clone(&slot),
    };
    let closed = Arc::new(AtomicBool::new(false));
    let rendered = Arc::new(AtomicBool::new(false));
    let closed_thread = Arc::clone(&closed);
    let rendered_thread = Arc::clone(&rendered);
    WINDOW_CLOSED.store(false, Ordering::Relaxed);
    *INPUT_TARGET.lock().unwrap_or_else(|p| p.into_inner()) = None;

    let (addr_tx, addr_rx) = std::sync::mpsc::channel::<std::net::SocketAddr>();
    // Chuyển địa chỉ máy chính sang luồng nhập (không để vòng vẽ phải lo).
    let addr_closed = Arc::clone(&closed);
    thread::spawn(move || {
        while !addr_closed.load(Ordering::Relaxed) && !WINDOW_CLOSED.load(Ordering::Relaxed) {
            match addr_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(addr) => {
                    *INPUT_TARGET.lock().unwrap_or_else(|p| p.into_inner()) = Some(addr);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    thread::spawn(move || {
        run_display_loop(
            slot,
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

/// Dựng ảnh con trỏ trắng ruột + viền đen bao quanh từ mặt nạ alpha máy chính
/// gửi sang. Mọi điểm ảnh có alpha>0 thành ruột trắng; vùng alpha=0 nằm sát hình
/// (bán kính ~1 điểm ảnh gốc, tức 1–2 điểm ảnh sau khi phóng) thành viền đen, kể
/// cả ở chân chữ I và mũi tên. Nhờ vậy con trỏ nổi rõ trên cả nền sáng lẫn nền
/// tối (trước đây máy chính tô trắng toàn bộ nên mất viền đen, con trỏ trắng
/// chìm vào nền trắng và chữ I trông như mất chân).
///
/// Ảnh được nới thêm `r` điểm ảnh mỗi phía cho viền; điểm nóng dời theo đúng `r`
/// để đầu con trỏ vẫn trỏ đúng chỗ cũ. Trả `(bgra, w, h, hotspot_x, hotspot_y)`.
fn render_cursor_white_outline(shape: &CursorShape, scale: f32) -> (Vec<u8>, u32, u32, u32, u32) {
    let scale = scale.max(0.01);
    let sw = shape.w.max(1);
    let sh = shape.h.max(1);
    let iw = ((shape.w as f32 * scale).round() as i32).clamp(1, 500) as u32;
    let ih = ((shape.h as f32 * scale).round() as i32).clamp(1, 500) as u32;
    let r = ((scale * 1.0).round() as i32).clamp(1, 3);
    let w = (iw as i32 + 2 * r).min(512) as u32;
    let h = (ih as i32 + 2 * r).min(512) as u32;
    let hx = (((shape.hx as f32 * scale).round() as i32) + r).clamp(0, w as i32 - 1) as u32;
    let hy = (((shape.hy as f32 * scale).round() as i32) + r).clamp(0, h as i32 - 1) as u32;

    let (wusz, husz) = (w as usize, h as usize);
    let mut fill = vec![0u8; wusz * husz];
    for y in 0..ih {
        let sy = ((y as f32 / scale) as u32).min(sh - 1);
        for x in 0..iw {
            let sx = ((x as f32 / scale) as u32).min(sw - 1);
            let si = ((sy * sw + sx) * 4 + 3) as usize;
            let px = x as i32 + r;
            let py = y as i32 + r;
            if let Some(a) = shape.bgra.get(si)
                && px >= 0
                && py >= 0
                && (px as u32) < w
                && (py as u32) < h
            {
                fill[py as usize * wusz + px as usize] = *a;
            }
        }
    }
    // Giãn nở alpha (lấy max trong ô (2r+1)²) để có vành ngoài của viền đen.
    let mut dil = vec![0u8; wusz * husz];
    for y in 0..husz {
        for x in 0..wusz {
            let mut m = 0u8;
            for dy in -r..=r {
                let yy = y as i32 + dy;
                if yy < 0 || yy >= h as i32 {
                    continue;
                }
                for dx in -r..=r {
                    let xx = x as i32 + dx;
                    if xx < 0 || xx >= w as i32 {
                        continue;
                    }
                    m = m.max(fill[yy as usize * wusz + xx as usize]);
                }
            }
            dil[y * wusz + x] = m;
        }
    }
    let mut bgra = vec![0u8; wusz * husz * 4];
    for i in 0..wusz * husz {
        let f = u32::from(fill[i]);
        let d = u32::from(dil[i]);
        if d == 0 {
            continue;
        }
        // Viền đen (d-f) nằm dưới, ruột trắng (f) phủ lên trên.
        let o = d - f;
        let a16 = f * 255 + o * (255 - f);
        if a16 == 0 {
            continue;
        }
        let alpha = ((a16 + 127) / 255).min(255) as u8;
        let color = ((65025u32 * f + a16 / 2) / a16).min(255) as u8;
        let di = i * 4;
        bgra[di] = color;
        bgra[di + 1] = color;
        bgra[di + 2] = color;
        bgra[di + 3] = alpha;
    }
    (bgra, w, h, hx, hy)
}

/// Dựng `HCURSOR` từ BGRA (alpha thật) + điểm nóng, phóng theo `scale` bằng lấy
/// mẫu điểm gần nhất, rồi thêm viền đen quanh ruột trắng. Trả None nếu Windows
/// từ chối (khi đó dùng mũi tên mặc định).
fn build_cursor(shape: &CursorShape, scale: f32) -> Option<NativeCursor> {
    let (pixels, w, h, hx, hy) = render_cursor_white_outline(shape, scale);
    let w = w as i32;
    let h = h as i32;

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
    dst.copy_from_slice(&pixels[..dst_len]);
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
    slot: Arc<FrameSlot>,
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
    let (first_nv12, mut frame_w, mut frame_h) = loop {
        match slot.wait_frame(Duration::from_millis(50)) {
            FrameWait::Frame(nv12, w, h) => break (nv12, w.max(2), h.max(2)),
            FrameWait::Timeout => continue,
            FrameWait::Closed => {
                dlog("dong cua so hinh: kenh hinh da dong truoc khung dau");
                closed.store(true, Ordering::Relaxed);
                return;
            }
        }
    };
    // Khung đầu được vẽ ngay sau khi tạo bộ hiển thị, không bỏ phí.
    let mut first_frame: Option<(Vec<u8>, u32, u32)> = Some((first_nv12, frame_w, frame_h));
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
    // Vị trí con trỏ và nhập chuột/phím do hai luồng riêng lo, không xếp hàng
    // sau việc vẽ hình.
    *CURSOR_VIEW.lock().unwrap_or_else(|p| p.into_inner()) = None;
    let cursor_thread = spawn_cursor_thread(
        hwnd,
        std::sync::Arc::clone(&cursor_state),
        std::sync::Arc::clone(&closed),
    );
    let input_thread = spawn_input_thread(hwnd, std::sync::Arc::clone(&closed));

    let mut quit = false;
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
        // Góc trên-trái của vùng vẽ trên MÀN HÌNH: cửa sổ có thể nằm ở màn hình
        // phụ (toạ độ gốc khác 0), nên mọi phép đổi toạ độ phải trừ đi gốc này.
        let mut origin = POINT::default();
        let _ = unsafe { ClientToScreen(hwnd, &mut origin) };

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

        // Vùng do luồng con trỏ/nhập điều khiển: cập nhật khi cửa sổ đổi vị trí/cỡ.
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
            let mut cursor_pt = POINT::default();
            let _ = unsafe { GetCursorPos(&mut cursor_pt) };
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

        // Lấy khung MỚI NHẤT: khung nào tới sau ghi đè khung chưa vẽ.
        let waited = match first_frame.take() {
            Some((nv12, w, h)) => FrameWait::Frame(nv12, w, h),
            None => slot.wait_frame(Duration::from_millis(2)),
        };
        match waited {
            FrameWait::Frame(nv12, w, h) => {
                if client_w > 0 {
                    // Máy chính đổi độ phân giải (hoặc đổi màn hình đang chia sẻ):
                    // nhận kích thước mới thay vì bỏ mọi khung như trước (hình
                    // đứng im mãi).
                    if w != frame_w || h != frame_h {
                        dlog(&format!("frame size {frame_w}x{frame_h} -> {w}x{h}"));
                        frame_w = w;
                        frame_h = h;
                    }
                    // Đường chính: GPU máy nhận đổi màu NV12 -> BGRA và scale thẳng
                    // sang cỡ cửa sổ. Bỏ hẳn 8,3 MB cấp phát + 4,9 ms vòng lặp CPU
                    // mỗi khung.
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
                        // Chỉ cắt/giãn khi cần; không chép lại toàn khung (8 MB)
                        // thêm lần nữa.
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
                        static BEAT: std::sync::atomic::AtomicU32 =
                            std::sync::atomic::AtomicU32::new(0);
                        let n = BEAT.fetch_add(1, Ordering::Relaxed);
                        if n.is_multiple_of(120) {
                            dlog(&format!("alive rendered={n} client={client_w}x{client_h}"));
                        }
                    }
                }
            }
            FrameWait::Timeout => {}
            FrameWait::Closed => {
                // Máy chính đã dừng gửi (hoặc bấm Dừng kết nối): đóng cửa sổ hình.
                closed.store(true, Ordering::Relaxed);
                break;
            }
        }
    }
    let _ = unsafe { timeEndPeriod(1) };
    closed.store(true, Ordering::Relaxed);
    if let Ok(mut g) = CURSOR_VIEW.lock() {
        *g = None;
    }
    let _ = cursor_thread.join();
    let _ = input_thread.join();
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

    /// Kiểm chứng trực tiếp máy trạng thái con trỏ: lệch 1–3 điểm ảnh do làm tròn
    /// KHÔNG được nhường quyền (không gửi TSIN), lệch 4 mới là người dùng máy nhận
    /// rê chuột; còn khi đã nhường thì máy chính không được kéo con trỏ về.
    #[test]
    fn cursor_mode_ignores_jitter_and_hands_control_only_on_real_move() {
        let now = Instant::now();
        let mut m = CursorMode::new();
        assert_eq!(
            m.remote_target((500, 500), (100, 100), now, true, true),
            Some((500, 500))
        );
        // Đọc lại lệch 1–3 điểm ảnh: vẫn là máy chính điều khiển.
        assert_eq!(m.local_sample((503, 500), now, true, false), None);
        assert_eq!(m.local_sample((501, 502), now, true, false), None);
        assert!(!m.local_active(now), "lệch ≤3 px không được nhường quyền");
        // Đích máy chính lệch 1–2 px vẫn phải được áp (trượt mượt); chỉ đúng
        // bằng vị trí cũ mới bỏ qua.
        assert_eq!(
            m.remote_target((502, 501), (500, 500), now, true, true),
            Some((502, 501))
        );
        assert_eq!(
            m.remote_target((502, 501), (502, 501), now, true, true),
            None
        );
        // Con trỏ thật lệch về đúng chỗ ta vừa đặt, rồi nhích tiếp 2 px nữa
        // (tổng 4 so với vị trí đã đặt) mới coi là tay người máy nhận.
        assert_eq!(m.local_sample((503, 501), now, true, false), None);
        assert_eq!(
            m.remote_target((506, 501), (502, 501), now, true, true),
            Some((506, 501))
        );
        // Lệch 4 điểm ảnh so với vị trí đã đặt: bắt đầu nhường quyền.
        let t1 = now + Duration::from_millis(1);
        assert_eq!(
            m.local_sample((510, 501), t1, true, false),
            Some((510, 501))
        );
        assert!(m.local_active(t1));
        // Trong lúc nhường, máy chính gửi đích cũ (xa pending >3 px) thì vẫn
        // không được đụng vào con trỏ.
        assert_eq!(
            m.remote_target((506, 501), (510, 501), t1, true, true),
            None
        );
        assert!(m.local_active(t1));
        // Máy chính bám tới trong dung sai: trả quyền và bỏ qua đích vừa khớp.
        assert_eq!(
            m.remote_target((512, 502), (510, 501), t1, true, true),
            None
        );
        assert!(!m.local_active(t1));
        assert_eq!(
            m.remote_target((512, 502), (510, 501), t1, true, true),
            None,
            "gói đích trùng kế tiếp không được kéo con trỏ lùi"
        );
    }

    /// Ảnh con trỏ dựng ra phải có ruột trắng, viền đen quanh hình và điểm nóng
    /// dời theo phần nới viền — đây là cái người dùng thiếu (trước đây chỉ trắng).
    #[test]
    fn cursor_render_has_white_fill_black_outline_and_shifted_hotspot() {
        let shape = CursorShape {
            w: 3,
            h: 3,
            hx: 1,
            hy: 1,
            // Chỉ điểm giữa đục; 8 điểm xung quanh trong suốt.
            bgra: vec![
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // hàng 0
                0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, // hàng 1: giữa đục
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // hàng 2
            ],
        };
        let (bgra, w, h, hx, hy) = render_cursor_white_outline(&shape, 1.0);
        assert_eq!((w, h), (5, 5), "nới 1 px mỗi phía cho viền");
        assert_eq!((hx, hy), (2, 2), "điểm nóng dời theo phần nới viền");
        let px = |x: u32, y: u32| &bgra[((y * w + x) * 4) as usize..((y * w + x) * 4) as usize + 4];
        // Giữa: ruột trắng đục.
        assert_eq!(px(2, 2), &[255, 255, 255, 255]);
        // Bốn điểm kề: viền đen đục.
        for (x, y) in [(1, 2), (3, 2), (2, 1), (2, 3)] {
            assert_eq!(px(x, y), &[0, 0, 0, 255], "viền đen tại ({x},{y})");
        }
        // Góc xa: vẫn trong suốt hoàn toàn.
        assert_eq!(px(0, 0)[3], 0);
    }

    /// Hệ số phóng con trỏ chỉ được nằm trong 1,0–3,0 và mặc định phải lớn hơn
    /// 1,0 (người dùng phản ánh con trỏ ở máy phụ còn bé).
    #[test]
    fn cursor_zoom_is_clamped_and_default_is_larger() {
        let old = cursor_zoom();
        assert!(
            old >= 1.7,
            "hệ số mặc định phải to hơn mức cũ 1,5 lần, đang là {old}"
        );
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
        // Ảnh đích 12×12 đủ chỗ cho con trỏ 8×8 + 1 px viền mỗi phía.
        let (sw, sh) = (8u32, 8u32);
        let mut bgra = vec![0u8; (sw * sh * 4) as usize];
        // Chữ thập đen đục ở giữa, toàn bộ viền trong suốt.
        for y in 3..5u32 {
            for x in 2..6u32 {
                let p = ((y * sw + x) * 4) as usize;
                bgra[p + 3] = 255;
            }
        }
        let shape = CursorShape {
            w: sw,
            h: sh,
            hx: 2,
            hy: 3,
            bgra,
        };
        let (w, h) = (12u32, 12u32);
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
        px.fill(0x80);
        let memdc = unsafe { CreateCompatibleDC(hdc) };
        let old = unsafe { SelectObject(memdc, bmp) };
        // Icon sau khi thêm 1 px viền mỗi phía là 10×10, điểm nóng (3,4).
        // Vẽ đúng cỡ 10×10 (cx=cy=0 sẽ lấy cỡ icon hệ thống 32×32) trên nền
        // xám: ruột trắng rơi vào (4..8,4..6) còn các ô xa vẫn giữ màu nền.
        let _ = unsafe { DrawIconEx(memdc, 4, 4, nc.hcur, 10, 10, 0, None, DI_NORMAL) };
        unsafe {
            let _ = SelectObject(memdc, old);
        }
        // Đọc NGAY, trước khi giải phóng bitmap: `px` trỏ vào bộ nhớ của DIB.
        let corner = px[0];
        // Trong ảnh icon, chữ thập nằm ở (3..7,4..6); vẽ tại (4,4) thì tâm rơi
        // vào (9,9), viền đen ở (8..11, 7..10), ngoài ra vẫn là nền xám.
        let centre = px[((9 * w + 9) * 4) as usize];
        let border = px[((9 * w + 6) * 4) as usize];
        let far = px[((2 * w + 2) * 4) as usize];
        unsafe {
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(memdc);
            let _ = ReleaseDC(None, hdc);
        }
        assert_eq!(
            corner, 0x80,
            "góc trên-trái bị tô đè (ô đen bao quanh con trỏ)"
        );
        assert_eq!(far, 0x80, "vùng trong suốt xa hình bị tô đè");
        assert!(
            centre >= 200,
            "phần đục (ruột trắng) của con trỏ không được vẽ: {centre}"
        );
        assert!(
            border <= 8,
            "viền đen quanh con trỏ không được vẽ: {border}"
        );
    }

    /// Mô phỏng luồng nhập: cú bấm nhanh không mất, bấm ngoài cửa sổ không gửi,
    /// đã gửi nhấn thì luôn gửi nhả dù con trỏ rời cửa sổ (không kẹt nút).
    #[test]
    fn button_tracker_never_loses_click_or_release() {
        let mut t = ButtonTracker::default();
        let mut out: Vec<(u8, usize)> = Vec::new();
        // Bấm ngoài cửa sổ hình: không gửi gì.
        t.sample_into(0, true, true, false, &mut out);
        t.sample_into(0, false, false, false, &mut out);
        assert!(out.is_empty());
        // Cú bấm cực nhanh giữa hai lần lấy mẫu: bit thấp bật, bit cao đã tắt.
        t.sample_into(0, false, true, true, &mut out);
        assert_eq!(out, vec![(1, 0), (2, 0)]);
        out.clear();
        // Giữ nút, kéo ra ngoài cửa sổ rồi nhả: vẫn phải gửi nhả.
        t.sample_into(1, true, true, true, &mut out);
        assert_eq!(out, vec![(1, 1)]);
        out.clear();
        t.sample_into(1, true, false, false, &mut out);
        assert!(out.is_empty());
        t.sample_into(1, false, false, false, &mut out);
        assert_eq!(out, vec![(2, 1)]);
        assert!(!t.any_sent());
    }

    /// Nhường chuột cho người dùng máy nhận: nhích hơn ngưỡng làm tròn (3 px)
    /// là nhận quyền, máy chính không được kéo lùi trong lúc nhường, bám kịp thì
    /// trả quyền, còn đang giữ nút (kéo thả) thì giữ quyền tới khi nhả.
    #[test]
    fn cursor_mode_yields_to_local_user_and_holds_drag() {
        let mut m = CursorMode::new();
        let t0 = Instant::now();
        assert_eq!(
            m.remote_target((100, 100), (50, 50), t0, true, true),
            Some((100, 100))
        );
        assert_eq!(
            m.remote_target((100, 100), (100, 100), t0, true, true),
            None
        );
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(
            m.local_sample((104, 100), t1, true, false),
            Some((104, 100))
        );
        assert_eq!(
            m.remote_target(
                (100, 100),
                (104, 100),
                t1 + Duration::from_millis(1),
                true,
                true
            ),
            None
        );
        assert!(m.local_active(t1 + Duration::from_millis(1)));
        assert_eq!(
            m.remote_target(
                (104, 100),
                (104, 100),
                t1 + Duration::from_millis(20),
                true,
                true
            ),
            None
        );
        assert!(!m.local_active(t1 + Duration::from_millis(21)));
        let t2 = t1 + Duration::from_millis(50);
        assert_eq!(m.local_sample((110, 100), t2, true, true), Some((110, 100)));
        assert_eq!(
            m.remote_target(
                (110, 100),
                (110, 100),
                t2 + Duration::from_millis(5),
                true,
                true
            ),
            None
        );
        assert!(m.local_active(t2 + Duration::from_millis(6)));
        // Nhả nút rồi máy chính bám tới đúng chỗ: trả quyền.
        assert_eq!(
            m.local_sample((110, 100), t2 + Duration::from_millis(40), true, false),
            None
        );
        assert_eq!(
            m.remote_target(
                (110, 100),
                (110, 100),
                t2 + Duration::from_millis(50),
                true,
                true
            ),
            None
        );
        assert!(!m.local_active(t2 + Duration::from_millis(51)));
    }

    /// Không cần màn hình ảo/DDA nên kiểm tra được đường dựng cửa sổ + renderer +
    /// vòng lặp vẽ mà không phụ thuộc quyền chụp màn hình.
    #[test]
    #[ignore = "mở cửa sổ toàn màn hình, chạy tay"]
    fn display_renders_synthetic_frames() {
        let state: CursorState = Arc::new(std::sync::Mutex::new(Some((0.5, 0.5, true, 0))));
        let shapes: CursorShapes = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let handle = spawn_display(state, shapes);
        let closed = Arc::clone(&handle.closed);
        let rendered = Arc::clone(&handle.rendered);
        let tx = handle.tx;
        let (w, h) = (64u32, 64u32);
        let mut nv12 = vec![16u8; (w * h) as usize];
        nv12.extend(std::iter::repeat_n(128u8, (w * h / 2) as usize));
        for i in 0..60 {
            tx.send(nv12.clone(), w, h);
            if i == 10 {
                // Chờ cửa sổ vẽ được khung đầu rồi mới ngừng gửi.
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline && !rendered.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(10));
                }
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
