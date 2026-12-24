//! Cửa sổ hiển thị hình đã giải mã ở máy nhận.
//!
//! Con trỏ chuột dùng ĐÚNG một con trỏ của Windows ở máy nhận, nhưng HÌNH được
//! sao đúng từ máy chính: ảnh con trỏ thật máy chính gửi qua `TSC2` được dựng
//! thành `HCURSOR` với NGUYÊN màu/alpha gốc, đúng cỡ (không tô trắng, không thêm
//! viền, không phóng to), rồi `SetCursor` thay con trỏ OS. Nhờ vậy bàn tay/chữ
//! I/mũi tên ở máy phụ khớp máy chính mà chỉ có một con trỏ duy nhất. Vị trí do
//! `SetCursorPos` đặt theo toạ độ `TSC1`. Nhờ vậy DWM ghép con trỏ ở lớp riêng:
//! không nhấp nháy, không phải tải lại khung hình mỗi lần nhích chuột, và bấm
//! chuột luôn trúng đúng chỗ đang thấy.
//!
//! Thoát bằng `Esc`. Đóng kênh hình (máy chính dừng) thì cửa sổ tự đóng.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use twinscreen_platform::{D3D11Renderer, nv12_to_bgra};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, GetDC, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    ReleaseDC,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon, DispatchMessageW,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetSystemMetrics, HCURSOR, HWND_TOPMOST,
    ICONINFO, IDC_ARROW, IsWindowVisible, LoadCursorW, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetCursor, SetCursorPos, SetWindowPos, ShowWindow, TranslateMessage, WM_CLOSE, WM_DESTROY,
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
    /// Bộ đệm NV12 đã vẽ xong (hoặc bị khung mới đè) để luồng giải mã dùng lại,
    /// tránh cấp phát ~3,1 MB mỗi khung ở 60 fps (bớt ~180 MB/s bộ nhớ tạm).
    spare: std::sync::Mutex<Vec<Vec<u8>>>,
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
        // Khung cũ chưa vẽ bị khung mới đè: giữ lại bộ đệm để giải mã tái sử dụng.
        let old = g.frame.replace((nv12, w, h));
        drop(g);
        if let Some((old_buf, _, _)) = old {
            self.slot.put_spare(old_buf);
        }
        self.slot.cv.notify_one();
        true
    }

    /// Lấy một bộ đệm cũ để bộ giải mã ghi khung mới vào (không cần cấp phát mới).
    pub fn take_spare(&self) -> Option<Vec<u8>> {
        self.slot.take_spare()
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

    fn put_spare(&self, buf: Vec<u8>) {
        if let Ok(mut g) = self.spare.lock()
            && g.len() < 2
        {
            g.push(buf);
        }
    }

    fn take_spare(&self) -> Option<Vec<u8>> {
        self.spare.lock().ok().and_then(|mut g| g.pop())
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
    /// Số khung THỰC SỰ đã vẽ ra cửa sổ (Present xong), không phải số khung
    /// giải mã xong đẩy vào khe chờ. Phản hồi gửi máy chính dựa vào số này.
    pub displayed: Arc<AtomicU32>,
    pub addr_tx: std::sync::mpsc::Sender<std::net::SocketAddr>,
}

static WINDOW_CLOSED: AtomicBool = AtomicBool::new(false);
/// Hàng đợi phím/lăn chuột do cửa sổ hình nhận (từ `WM_KEYDOWN`/`WM_MOUSEWHEEL`),
/// luồng nhập riêng lấy ra gửi ngay, không chờ vòng vẽ.
static INPUT_QUEUE: std::sync::Mutex<std::collections::VecDeque<(u8, i32, i32)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
/// `HCURSOR` đang dùng ở máy nhận (dựng từ hình con trỏ thật của máy chính,
/// nguyên màu/alpha, đúng cỡ), để `WM_SETCURSOR` trả lại đúng hình (0 = ẩn).
static CURRENT_CURSOR: AtomicUsize = AtomicUsize::new(0);
/// Vùng cửa sổ hình trên màn hình: `(x, y, rộng, cao)` theo điểm ảnh vật lý.
/// Luồng con trỏ/luồng nhập chỉ điều khiển chuột khi con trỏ thật đang nằm
/// trong vùng này.
static CURSOR_VIEW: std::sync::Mutex<Option<(i32, i32, u32, u32)>> = std::sync::Mutex::new(None);
/// Địa chỉ `ip:9998` của máy chính để gửi sự kiện chuột/phím (`TSIN`).
static INPUT_TARGET: std::sync::Mutex<Option<std::net::SocketAddr>> = std::sync::Mutex::new(None);

/// Thời gian giữ quyền chuột cho người dùng máy nhận sau mỗi lần con trỏ thật
/// nhích. Đủ dài để vòng TSIN → máy chính → TSC1 về kịp (WiFi LAN thường
/// 30–120 ms, đôi lúc vọt >150 ms); hết hạn sớm khi máy chính còn đang bám theo
/// làm con trỏ bị kéo lùi về vị trí cũ. Hết hạn thì máy chính chỉ được điều
/// khiển lại sau khi đã bám tới nơi (xem `awaiting`).
const LOCAL_LEASE: Duration = Duration::from_millis(400);

/// Chờ tối đa máy chính bám tới vị trí cuối người dùng máy nhận đã gửi. Quá
/// hạn (máy chính bị kẹp mép màn hình, người dùng máy chính tự rê đi…) thì trả
/// quyền lại bình thường để chuột không bị treo vĩnh viễn.
const LOCAL_AWAIT_MAX: Duration = Duration::from_millis(250);

/// Đích máy chính đứng yên khác anchor trong thời gian này thì coi là máy
/// chính đang điều khiển thật (không phải chuỗi echo đang bám theo) và nhả
/// quyền sớm, tránh cảm giác "kẹt" nửa giây.
const REMOTE_STABLE_TAKEOVER: Duration = Duration::from_millis(80);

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
    /// Vị trí cuối người dùng máy nhận đã gửi (`TSIN`) lúc hết hạn nhường quyền:
    /// bỏ qua mọi `TSC1` cũ (máy chính còn bám theo) tới khi đích tới được đúng
    /// nơi này, không kéo con trỏ lùi theo chuỗi gói đang bay.
    /// timeout trả quyền lại nếu máy chính không bám tới (xem `LOCAL_AWAIT_MAX`).
    awaiting: Option<((i32, i32), Instant)>,
    /// Khi đang `awaiting`: đích máy chính gần nhất và thời điểm thấy đích đó
    /// lần đầu. Nếu đích đứng yên đủ lâu (không phải chuỗi echo đang đi dần về
    /// anchor) thì nhả quyền sớm cho máy chính.
    await_seen: Option<((i32, i32), Instant)>,
    /// Có nút chuột đang được gửi ở trạng thái nhấn (kéo thả phải giữ quyền).
    buttons_down: bool,
    /// Số mẫu liên tiếp con trỏ thật lệch khỏi vị trí ta đã đặt quá ngưỡng. Chỉ
    /// nhường quyền khi lệch 2 mẫu liên tiếp để một mẫu nhiễu (DPI/lag TSC1)
    /// không giật quyền chuột qua lại giữa hai máy.
    deviating: u8,
}

/// Số mẫu liên tiếp lệch > `CURSOR_JITTER_PX` mới coi là người dùng máy nhận
/// đang thật sự rê chuột (500 Hz nên 2 mẫu chỉ ~2–4 ms, không cảm nhận được).
const LOCAL_TAKEOVER_SAMPLES: u8 = 2;

impl CursorMode {
    const fn new() -> Self {
        Self {
            applied: None,
            local_until: None,
            pending: None,
            stale: None,
            awaiting: None,
            await_seen: None,
            buttons_down: false,
            deviating: 0,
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
        self.awaiting = None;
        self.await_seen = None;
        self.local_until = None;
        self.deviating = 0;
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
            // So với vị trí THẬT hiện tại (`pt`), không so với `pending` (vị trí
            // lần gửi gần nhất): `pending` có thể cũ hơn `pt` vài mili giây, so
            // nhầm sẽ nhả quyền sớm khi máy chính còn cách con trỏ thật vài chục
            // điểm ảnh rồi gói kế tiếp kéo con trỏ lùi lại.
            if !self.buttons_down && manhattan(pt.0, pt.1, target.0, target.1) <= CURSOR_JITTER_PX {
                // Máy chính đã bám tới đúng vị trí người dùng máy nhận đang giữ:
                // trả quyền, không có cú nhảy nào. Bỏ qua chính gói đích vừa
                // khớp để gói trùng kế tiếp không kéo con trỏ lùi 1 điểm ảnh.
                self.local_until = None;
                self.pending = None;
                self.awaiting = None;
                self.await_seen = None;
                self.stale = Some(target);
                self.applied = Some(pt);
            }
            return None;
        }
        // Hết thời gian nhường quyền mà còn đích chưa bám tới: giữ nguyên con trỏ
        // người dùng và chờ máy chính bám tới vị trí cuối cùng đã gửi. Mọi gói
        // đích cũ còn đang bay (đổi dần theo chuỗi TSIN) đều bị bỏ qua thay vì
        // kéo con trỏ lùi về vị trí cũ (nguồn gốc lỗi "chuột nhảy lung tung"
        // khi WiFi trễ hơn thời gian nhường).
        if self.local_until.take().is_some() || self.pending.is_some() {
            if let Some(anchor) = self.pending.take() {
                if manhattan(pt.0, pt.1, target.0, target.1) <= CURSOR_JITTER_PX {
                    self.applied = Some(pt);
                    self.stale = Some(target);
                    self.await_seen = None;
                    return None;
                }
                self.awaiting = Some((anchor, now + LOCAL_AWAIT_MAX));
                self.await_seen = None;
                self.applied = Some(pt);
                return None;
            }
            self.applied = Some(pt);
        }
        if let Some((anchor, deadline)) = self.awaiting {
            if manhattan(target.0, target.1, anchor.0, anchor.1) <= CURSOR_JITTER_PX {
                self.awaiting = None;
                self.await_seen = None;
                self.applied = Some(pt);
                self.stale = Some(target);
                return None;
            }
            let stable = match self.await_seen {
                Some((last, since)) if last == target => since,
                _ => {
                    self.await_seen = Some((target, now));
                    now
                }
            };
            let stable_long_enough =
                now.saturating_duration_since(stable) >= REMOTE_STABLE_TAKEOVER;
            if now < deadline && !stable_long_enough {
                return None;
            }
            // Máy chính đứng yên ở đích khác anchor (người dùng máy chính đang
            // điều khiển thật) hoặc đã hết hạn chờ: trả quyền cho máy chính và
            // áp đích mới nhất, không kéo lùi về anchor cũ.
            self.awaiting = None;
            self.await_seen = None;
            self.applied = Some(target);
            self.stale = Some(target);
            return Some(target);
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
                self.deviating = self.deviating.saturating_add(1);
                if self.deviating >= LOCAL_TAKEOVER_SAMPLES {
                    self.deviating = 0;
                    self.local_until = Some(now + LOCAL_LEASE);
                    self.pending = Some(pt);
                    self.stale = None;
                    self.awaiting = None;
                    self.await_seen = None;
                    return Some(pt);
                }
            } else {
                self.deviating = 0;
            }
            return None;
        }
        self.deviating = 0;
        if any_sent_button {
            // Đang giữ nút (kéo thả): luôn giữ quyền và bám vị trí mới nhất.
            self.local_until = Some(now + LOCAL_LEASE);
            self.stale = None;
            self.awaiting = None;
            self.await_seen = None;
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

/// Hệ số phóng con trỏ (1,0–3,0) vẫn được lưu để tương thích API `/api/cursor-zoom`
/// nhưng KHÔNG còn tác dụng: con trỏ ở máy nhận luôn đúng cỡ gốc của máy chính
/// (không phóng to, không tô viền — xem D065/D066).
static CURSOR_ZOOM_PCT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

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
        crate::boost_input_priority();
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
        let mut events: Vec<(u8, usize)> = Vec::with_capacity(8);
        // Nhớ lần dò `WindowFromPoint` gần nhất: con trỏ đứng yên và cửa sổ
        // không đổi thì `over` không đổi, khỏi gọi lại mỗi 2 ms.
        type HitCache = ((i32, i32, i32, i32), (i32, i32), bool, Instant);
        let mut hit_cache: Option<HitCache> = None;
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
            // Đọc vị trí + trạng thái nút TRONG CÙNG khoá với luồng con trỏ để
            // chỉ cần MỘT lần GetCursorPos/WindowFromPoint mỗi vòng (trước đây
            // hai lần, cộng thêm khoá làm chậm vòng phản hồi chuột/phím).
            let mut pt = POINT::default();
            events.clear();
            let pos_to_send;
            {
                let mut mode = CURSOR_MODE.lock().unwrap_or_else(|p| p.into_inner());
                if unsafe { GetCursorPos(&mut pt) }.is_err() {
                    drop(mode);
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
                let view_key = (ox, oy, cw as i32, ch as i32);
                let in_bounds =
                    pt.x >= ox && pt.y >= oy && pt.x < ox + cw as i32 && pt.y < oy + ch as i32;
                let over = match hit_cache {
                    Some((vk, p, o, at))
                        if vk == view_key
                            && p == (pt.x, pt.y)
                            && at.elapsed() < Duration::from_millis(50) =>
                    {
                        o
                    }
                    _ => {
                        let o = in_bounds && unsafe { WindowFromPoint(pt) } == hwnd;
                        hit_cache = Some((view_key, (pt.x, pt.y), o, now));
                        o
                    }
                };
                let mut raw_states = [(false, false); 3];
                for (i, (vk, _, _)) in buttons.iter().enumerate() {
                    let ks = unsafe { GetAsyncKeyState(*vk) } as u16;
                    raw_states[i] = ((ks & 0x8000) != 0, (ks & 0x0001) != 0);
                }
                // Đọc trạng thái cả 3 nút trước khi bắt đầu/kéo dài quyền chuột.
                for (i, &(down, pressed)) in raw_states.iter().enumerate() {
                    tracker.sample_into(i, down, pressed, over, &mut events);
                }
                let any_sent = tracker.any_sent();
                pos_to_send = mode.local_sample((pt.x, pt.y), now, over, any_sent);
            }
            if let Some(s) = sock_ref {
                if let Some(p) = pos_to_send {
                    let (sfx, sfy) = frac_bits((ox, oy), (cw, ch), p);
                    last_frac = (sfx, sfy);
                    send_tsin(s, 0, sfx, sfy);
                }
                if !events.is_empty() {
                    // Chỉ tính phân số khi thật sự gửi gói (bình thường không có
                    // sự kiện nào thì khỏi tốn phép chia mỗi 2 ms).
                    let (fx, fy) = frac_bits((ox, oy), (cw, ch), (pt.x, pt.y));
                    last_frac = (fx, fy);
                    for &(action, i) in &events {
                        let kind = if action == 1 {
                            buttons[i].1
                        } else {
                            buttons[i].2
                        };
                        // Gói nút mang kèm toạ độ hiện tại: máy chính đặt đúng chỗ
                        // rồi bấm trong cùng một gói, không chờ gói vị trí trước đó.
                        send_tsin(s, kind, fx, fy);
                    }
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

/// Điều khiển VỊ TRÍ con trỏ ở luồng riêng, thức ngay khi có gói `TSC1` mới
/// (`nudge_cursor`), không phụ thuộc việc vẽ hình. Trước đây vị trí chỉ được
/// cập nhật sau mỗi vòng vẽ (đổi NV12 sang BGRA + Present) nên con trỏ "trượt"
/// so với máy chính.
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
        crate::boost_input_priority();
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let _ = unsafe { timeBeginPeriod(1) };
        // Ngủ có tín hiệu: có gói vị trí mới (`nudge_cursor`) thì thức NGAY nên
        // độ trễ áp vị trí không phụ thuộc nhịp ngủ; khi không có gói nào thì
        // chỉ cần dậy thưa (20 ms) để tự kiểm tra lại trạng thái. Trước đây ngủ
        // tối đa 1 ms nên luồng này thức ~1000 lần/giây, gọi GetCursorPos +
        // WindowFromPoint liên tục dù chuột đứng yên, tranh CPU với luồng vẽ.
        let (wake_tx, wake_rx) = std::sync::mpsc::channel::<()>();
        if let Ok(mut g) = CURSOR_WAKE_TX.lock() {
            *g = Some(wake_tx);
        }
        // Trạng thái làm mượt: vị trí đang hiển thị (float), đích thật gần nhất
        // và thời điểm gói đích đổi. Đặt lại mỗi khi nhường quyền/rời cửa sổ.
        let mut smooth: Option<(f64, f64)> = None;
        let mut last_real: Option<(i32, i32)> = None;
        let mut last_new_real = Instant::now() - Duration::from_millis(16);
        let mut last_step = Instant::now();
        while !closed.load(Ordering::Relaxed) && !WINDOW_CLOSED.load(Ordering::Relaxed) {
            const IDLE_WAIT_MS: u64 = 20;
            let Some((ox, oy, cw, ch)) = CURSOR_VIEW.lock().ok().and_then(|g| *g) else {
                wait_cursor(&wake_rx, IDLE_WAIT_MS);
                continue;
            };
            if cw == 0 || ch == 0 {
                wait_cursor(&wake_rx, IDLE_WAIT_MS);
                continue;
            }
            let Some((fx, fy, vis, _sid)) = cursor_state.lock().ok().and_then(|g| *g) else {
                wait_cursor(&wake_rx, IDLE_WAIT_MS);
                continue;
            };
            if !vis {
                // Máy chính đang ẩn con trỏ (con trỏ bên đó đang ở màn hình
                // khác): để nguyên vị trí chuột máy nhận, không kéo đi đâu.
                // KHÔNG xoá ngay quyền nhường chuột ở đây: khi người dùng máy
                // nhận đang rê thì gói TSC1 của máy chính có thể báo ẩn vài chục
                // ms trước khi kịp chạy theo vị trí TSIN vừa gửi; cứ để hết hạn
                // tự nhiên.
                wait_cursor(&wake_rx, IDLE_WAIT_MS);
                continue;
            }
            let (tx, ty) = clamp_cursor_target(ox, oy, cw, ch, fx, fy);
            let now = Instant::now();
            let dt_ms = now.duration_since(last_step).as_secs_f64() * 1000.0;
            last_step = now;
            // Đặt con trỏ, đọc vị trí thật và cập nhật trạng thái trong CÙNG khoá
            // với luồng nhập: hai luồng không bao giờ nhìn thấy trạng thái nửa vời
            // (tránh nhận nhầm là người dùng máy nhận tự rê chuột, và tránh kéo
            // con trỏ về chỗ cũ ngay sau khi người dùng vừa nhích).
            let mut mode = CURSOR_MODE.lock().unwrap_or_else(|p| p.into_inner());
            // Chỉ làm mượt khi đang ở chế độ bình thường (không nhường quyền,
            // không chờ máy chính bám tới đích). Các nhánh nhường quyền so khớp
            // toạ độ chính xác nên phải dùng đích thật, không được nội suy.
            let normal = mode.pending.is_none()
                && mode.awaiting.is_none()
                && mode.stale.is_none()
                && !mode.buttons_down
                && !mode.local_active(now);
            let (sx, sy) = if normal {
                let mut cur = smooth.unwrap_or((f64::from(tx), f64::from(ty)));
                // Bấm chuột/TSIN hoặc chương trình khác vừa gọi SetCursorPos làm
                // con trỏ thật lệch khỏi vị trí mượt: đồng bộ lại ngay, tránh
                // kéo con trỏ giật lùi về vị trí mượt cũ.
                let mut at = POINT::default();
                if unsafe { GetCursorPos(&mut at) }.is_ok() {
                    let dx = f64::from(at.x) - cur.0;
                    let dy = f64::from(at.y) - cur.1;
                    if dx * dx + dy * dy > 16.0 {
                        cur = (f64::from(at.x), f64::from(at.y));
                    }
                }
                if last_real != Some((tx, ty)) {
                    let gap = now.duration_since(last_new_real).as_secs_f64() * 1000.0;
                    let tau = cursor_smooth_tau_ms(gap);
                    cur = cursor_follow_step(cur, (tx, ty), dt_ms, tau);
                    last_real = Some((tx, ty));
                    last_new_real = now;
                } else {
                    cur = cursor_follow_step(cur, (tx, ty), dt_ms, 4.0);
                }
                smooth = Some(cur);
                (cur.0.round() as i32, cur.1.round() as i32)
            } else {
                smooth = None;
                last_real = None;
                (tx, ty)
            };
            let settling = normal && (sx != tx || sy != ty);
            // Gói TSC1 lặp lại (keepalive mỗi 40 ms, hoặc gói trùng trên đường
            // hình) mà đích không đổi, không có phiên nhường chuột/đích cũ: khỏi
            // gọi GetCursorPos + WindowFromPoint. Luồng nhập vẫn tự phát hiện
            // người dùng máy nhận rê chuột và xoá trạng thái khi rời cửa sổ.
            let same_target = mode.applied == Some((sx, sy))
                && mode.pending.is_none()
                && mode.stale.is_none()
                && mode.awaiting.is_none()
                && !mode.local_active(now);
            let mut moved = false;
            if !same_target {
                let mut pt = POINT::default();
                if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                    let over = unsafe { WindowFromPoint(pt) } == hwnd;
                    if let Some((x, y)) = mode.remote_target((sx, sy), (pt.x, pt.y), now, vis, over)
                    {
                        let _ = unsafe { SetCursorPos(x, y) };
                        moved = true;
                    }
                }
            }
            let waiting = mode.awaiting.is_some() || mode.local_active(now);
            drop(mode);
            // Khi đang trượt mượt thì thức mỗi 1 ms để từng bước nhỏ đều đặn;
            // vừa áp đích/đang chờ nhường quyền thì 4 ms; đứng yên thì 20 ms.
            let wait_ms = if settling {
                1
            } else if moved || waiting {
                4
            } else {
                IDLE_WAIT_MS
            };
            wait_cursor(&wake_rx, wait_ms);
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

/// Hệ số làm mượt vị trí con trỏ theo khoảng cách giữa hai gói `TSC1` liên
/// tiếp (ms). Gói đều 2 ms (WiFi tốt) → hằng số 2 ms, gần như bám tức thì;
/// gói bị dồn/trễ 20 ms → 7 ms, trải cú nhảy thành chuyển động liền mạch thay
/// vì giật từng bước. Kẹp 2–10 ms để không tạo cảm giác trễ rõ.
fn cursor_smooth_tau_ms(gap_ms: f64) -> f64 {
    (gap_ms * 0.35).clamp(2.0, 10.0)
}

/// Một bước tiến con trỏ mượt về đích: lọc thông thấp theo thời gian (không
/// phụ thuộc tần số lặp), nhảy xa (>160 px) hoặc đã sát đích (≤0,35 px) thì
/// bám thẳng để không trễ khi rê nhanh/bấm chuột. Hàm thuần để test.
fn cursor_follow_step(cur: (f64, f64), target: (i32, i32), dt_ms: f64, tau_ms: f64) -> (f64, f64) {
    let tx = f64::from(target.0);
    let ty = f64::from(target.1);
    let dx = tx - cur.0;
    let dy = ty - cur.1;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist > 160.0 || dist <= 0.35 {
        return (tx, ty);
    }
    let alpha = (1.0 - (-dt_ms.max(0.0) / tau_ms.max(0.5)).exp()).clamp(0.0, 1.0);
    let nx = cur.0 + dx * alpha;
    let ny = cur.1 + dy * alpha;
    let remain = ((tx - nx).powi(2) + (ty - ny).powi(2)).sqrt();
    if remain <= 0.35 { (tx, ty) } else { (nx, ny) }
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
            // Luôn dùng đúng MỘT hình con trỏ: hình con trỏ thật của máy chính
            // (dựng nguyên màu/alpha, đúng cỡ) hoặc ẩn nếu máy chính đang ẩn.
            // Không để Windows tự đổi sang mũi tên mặc định của lớp.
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
        spare: std::sync::Mutex::new(Vec::new()),
    });
    let tx = FramePublisher {
        slot: Arc::clone(&slot),
    };
    let closed = Arc::new(AtomicBool::new(false));
    let rendered = Arc::new(AtomicBool::new(false));
    let displayed = Arc::new(AtomicU32::new(0));
    let closed_thread = Arc::clone(&closed);
    let rendered_thread = Arc::clone(&rendered);
    let displayed_thread = Arc::clone(&displayed);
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
            displayed_thread,
        );
    });

    DisplayHandle {
        tx,
        closed,
        rendered,
        displayed,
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
            let _ = DestroyIcon(windows::Win32::UI::WindowsAndMessaging::HICON(self.hcur.0));
            let _ = DeleteObject(self.mask);
            let _ = DeleteObject(self.color);
        }
    }
}

/// Trả bảng báo hiệu hàng có ink (bất kỳ byte nào khác 0 trong pixel).
fn cursor_row_has_ink(shape: &CursorShape) -> Vec<bool> {
    let sw = shape.w.max(1) as usize;
    let sh = shape.h.max(1) as usize;
    (0..sh)
        .map(|y| {
            (0..sw).any(|x| {
                shape
                    .bgra
                    .get(((y * sw + x) * 4)..((y * sw + x) * 4 + 4))
                    .is_some_and(|px| px.iter().any(|&b| b != 0))
            })
        })
        .collect()
}

/// Trả bảng báo hiệu cột có ink (bất kỳ byte nào khác 0 trong pixel).
fn cursor_col_has_ink(shape: &CursorShape) -> Vec<bool> {
    let sw = shape.w.max(1) as usize;
    let sh = shape.h.max(1) as usize;
    (0..sw)
        .map(|x| {
            (0..sh).any(|y| {
                shape
                    .bgra
                    .get(((y * sw + x) * 4)..((y * sw + x) * 4 + 4))
                    .is_some_and(|px| px.iter().any(|&b| b != 0))
            })
        })
        .collect()
}

/// Chọn chỉ số nguồn cho chỉ số đầu ra `out` khi ảnh có `src_len` chỉ số
/// và đầu ra có `dst_len` chỉ số. Khoảng nguồn của đầu ra `out` là
/// `[out * src_len/dst_len, (out + 1) * src_len/dst_len)`. Chọn chỉ số nằm
/// trong khoảng có ink nếu có; nếu không, chọn chỉ số gần nhất bên trái.
fn scaled_source_index(out: u32, src_len: u32, dst_len: u32, has_ink: &[bool]) -> u32 {
    let src_len = src_len.max(1);
    let dst_len = dst_len.max(1);
    let ratio = src_len as f32 / dst_len as f32;
    let lo = out as f32 * ratio;
    let hi = (out as f32 + 1.0) * ratio;
    let first = (lo.ceil() as i64).max(0);
    let last = (hi.ceil() as i64) - 1;
    if first > last || first >= src_len as i64 || last < 0 {
        // Khoảng không chứa chỉ số nguyên: lấy chỉ số gần nhất bên trái.
        let r = (lo.floor() as i64).max(0);
        return r.min(src_len as i64 - 1) as u32;
    }
    let first = first.min(src_len as i64 - 1);
    let last = last.min(src_len as i64 - 1);
    for r in first..=last {
        if has_ink.get(r as usize).is_some_and(|&has| has) {
            return r as u32;
        }
    }
    first as u32
}

/// Đổi cỡ ảnh con trỏ GỐC của máy chính theo `scale` (lấy mẫu điểm gần
/// nhất, giữ nguyên màu/alpha, không tô viền, không vẽ lại). Hệ số 1,0 trả
/// lại ảnh giống từng điểm ảnh. Điểm nóng dời theo đúng tỉ lệ. Khi phóng/thu
/// nhỏ, mỗi hàng/cột đầu ra lấy từ khoảng nguồn của nó (ưu tiên hàng/cột
/// có ink) để các hàng mỏng (nền đĩa chữ I) không bị lãng. Trả
/// `(bgra, w, h, hotspot_x, hotspot_y)`.
fn render_cursor_scaled(shape: &CursorShape, scale: f32) -> (Vec<u8>, u32, u32, u32, u32) {
    let scale = scale.clamp(0.05, 8.0);
    let sw = shape.w.max(1);
    let sh = shape.h.max(1);
    let iw = ((shape.w as f32 * scale).round() as i32).clamp(1, 500) as u32;
    let ih = ((shape.h as f32 * scale).round() as i32).clamp(1, 500) as u32;
    let hx = ((shape.hx as f32 * scale).round() as i32).clamp(0, iw as i32 - 1) as u32;
    let hy = ((shape.hy as f32 * scale).round() as i32).clamp(0, ih as i32 - 1) as u32;
    let need = (sw as usize) * (sh as usize) * 4;
    if (iw, ih) == (sw, sh) && shape.bgra.len() >= need {
        return (
            shape.bgra[..need].to_vec(),
            sw,
            sh,
            shape.hx.clamp(0, sw as i32 - 1) as u32,
            shape.hy.clamp(0, sh as i32 - 1) as u32,
        );
    }
    let row_has_ink = cursor_row_has_ink(shape);
    let col_has_ink = cursor_col_has_ink(shape);
    let mut bgra = vec![0u8; (iw as usize) * (ih as usize) * 4];
    for y in 0..ih {
        // Hàng đầu ra `y` lấy hàng nguồn nằm trong khoảng nguồn của `y`;
        // ưu tiên hàng có ink để các hàng mỏng (nền đĩa chữ I) không bị lãng.
        let sy = scaled_source_index(y, sh, ih, &row_has_ink);
        for x in 0..iw {
            let sx = scaled_source_index(x, sw, iw, &col_has_ink);
            let si = ((sy * sw + sx) * 4) as usize;
            let di = ((y * iw + x) * 4) as usize;
            if let Some(px) = shape.bgra.get(si..si + 4) {
                bgra[di..di + 4].copy_from_slice(px);
            }
        }
    }
    (bgra, iw, ih, hx, hy)
}

/// Dựng `HCURSOR` từ BGRA gốc (alpha thật) + điểm nóng, đổi cỡ theo `scale`.
/// Không tô trắng/không thêm viền: con trỏ ở máy phụ đúng là hình con trỏ của
/// máy chính (bàn tay, chữ I, mũi tên...). Trả None nếu Windows từ chối.
fn build_cursor(shape: &CursorShape, scale: f32) -> Option<NativeCursor> {
    let (pixels, w, h, hx, hy) = render_cursor_scaled(shape, scale);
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

    // Mặt nạ AND: bit 1 = trong suốt. Cũng là DIB 1bpp top-down (cùng thứ tự
    // hàng với ảnh màu, tránh bị lật ngược làm lộ hình/mất nét con trỏ).
    let mask_bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 1,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut mask_bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let mask =
        unsafe { CreateDIBSection(hdc, &mask_bmi, DIB_RGB_COLORS, &mut mask_bits_ptr, None, 0) };
    let mask = match mask {
        Ok(b) if !mask_bits_ptr.is_null() => b,
        Ok(b) => {
            unsafe {
                let _ = DeleteObject(b);
                let _ = DeleteObject(color);
                let _ = ReleaseDC(None, hdc);
            }
            return None;
        }
        Err(_) => {
            unsafe {
                let _ = DeleteObject(color);
                let _ = ReleaseDC(None, hdc);
            }
            return None;
        }
    };
    let mask_stride = (w as usize).div_ceil(32) * 4;
    let mask_buf = unsafe {
        std::slice::from_raw_parts_mut(mask_bits_ptr.cast::<u8>(), mask_stride * h as usize)
    };
    mask_buf.fill(0);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let a = dst[(y * w as usize + x) * 4 + 3];
            if a == 0 {
                mask_buf[y * mask_stride + x / 8] |= 1 << (7 - (x % 8));
            }
        }
    }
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
    displayed: Arc<AtomicU32>,
) {
    std::panic::set_hook(Box::new(|info| {
        dlog(&format!("PANIC in display thread: {info}"));
    }));
    // Vẽ/Present ở mức ưu tiên trên thường (dưới chuột/nhập HIGHEST): không bị
    // luồng nền đẩy lùi khi CPU bận, nhưng vẫn nhường chuột/phím.
    crate::boost_video_priority();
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
            // Không để Windows tự vẽ mũi tên mặc định của lớp đè lên hình con trỏ
            // thật của máy chính (tránh lộ hai con trỏ). Mọi thay đổi hình đều
            // qua WM_SETCURSOR/SetCursor với CURRENT_CURSOR.
            hCursor: HCURSOR(std::ptr::null_mut()),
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
    // Hình con trỏ đã thực sự gọi `SetCursor` gần nhất và lúc gọi: chỉ gọi lại
    // khi hình/ẩn-hiện đổi (hoặc thỉnh thoảng đồng bộ lại), không gọi mỗi khung.
    let mut applied_cursor: Option<usize> = None;
    let mut applied_cursor_at = Instant::now();
    let mut cursor_cache: HashMap<(u32, u32), NativeCursor> = HashMap::new();
    // Chỉ báo một lần khi phải quay về đường CPU, tránh ghi log mỗi khung.
    let mut gpu_warned = false;
    let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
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
            CURRENT_CURSOR.store(arrow.0 as usize, Ordering::Relaxed);
            shown_cursor = 0;
            applied_cursor = None;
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

        // Đồng bộ HÌNH và ẩn/hiện con trỏ với máy chính. Vị trí do
        // `spawn_cursor_thread` lo bằng `SetCursorPos` theo `TSC1`.
        // Hình con trỏ = ảnh con trỏ THẬT của máy chính (TSC2), nguyên màu/alpha,
        // đúng cỡ (không tô trắng/không viền/không phóng to) — chỉ một con trỏ.
        let remote = cursor_state.lock().map(|g| *g).unwrap_or(None);
        let mut want_cursor: Option<usize> = None;
        if let Some((_cfx, _cfy, cvis, sid)) = remote {
            // Đang nhường chuột cho người dùng máy nhận (local control) thì con
            // trỏ phải luôn hiện: gói TSC1 của máy chính có thể còn báo ẩn vài
            // chục ms (con trỏ bên đó chưa kịp chạy tới vùng màn hình ảo) làm
            // con trỏ nhấp nháy/mất ngay lúc người dùng đang rê.
            let cvis = cvis || local_control_active();
            // Cỡ con trỏ = tỉ lệ ĐIỂM ẢNH giữa cửa sổ và khung hình (không liên
            // quan DPI của máy nào, không phóng to thêm).
            let scale = client_w as f32 / frame_w.max(1) as f32;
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
                want_cursor = Some(0);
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
                want_cursor = Some(CURRENT_CURSOR.load(Ordering::Relaxed));
            }
        }
        // Chỉ gọi `SetCursor` khi hình/ẩn-hiện thật sự đổi, hoặc đồng bộ lại
        // mỗi 500 ms (lỡ WM_SETCURSOR của hệ thống ghi đè). Trước đây gọi mỗi
        // vòng vẽ (~60 lần/giây) dù không đổi — thừa và tranh việc với luồng vẽ.
        if let Some(cur) = want_cursor
            && (applied_cursor != Some(cur)
                || applied_cursor_at.elapsed() >= Duration::from_millis(500))
        {
            let _ = unsafe { SetCursor(HCURSOR(cur as *mut core::ffi::c_void)) };
            applied_cursor = Some(cur);
            applied_cursor_at = Instant::now();
        }

        // Lấy khung MỚI NHẤT: khung nào tới sau ghi đè khung chưa vẽ.
        let waited = match first_frame.take() {
            Some((nv12, w, h)) => FrameWait::Frame(nv12, w, h),
            None => slot.wait_frame(Duration::from_millis(2)),
        };
        let mut rendered_buf: Option<Vec<u8>> = None;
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
                        // Chỉ đếm khung đã Present xong: khung bị khung mới đè
                        // trong khe chờ (máy nhận vẽ không kịp) không được tính
                        // là "đã vẽ", nếu không phản hồi TSFB báo fps vẽ ảo cao
                        // hơn thực tế và máy chính tưởng mạng/máy nhận ổn.
                        displayed.fetch_add(1, Ordering::Relaxed);
                        static BEAT: std::sync::atomic::AtomicU32 =
                            std::sync::atomic::AtomicU32::new(0);
                        let n = BEAT.fetch_add(1, Ordering::Relaxed);
                        if n.is_multiple_of(120) {
                            dlog(&format!("alive rendered={n} client={client_w}x{client_h}"));
                        }
                    }
                    rendered_buf = Some(nv12);
                }
            }
            FrameWait::Timeout => {}
            FrameWait::Closed => {
                // Máy chính đã dừng gửi (hoặc bấm Dừng kết nối): đóng cửa sổ hình.
                closed.store(true, Ordering::Relaxed);
                break;
            }
        }
        // Trả bộ đệm NV12 vừa vẽ cho luồng giải mã dùng lại (nếu khung mới tới
        // trong lúc vẽ thì bộ đệm đó đã được `FramePublisher::send` giữ lại).
        if let Some(buf) = rendered_buf.take() {
            slot.put_spare(buf);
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

    /// Làm mượt con trỏ: bước nhỏ theo thời gian, bám dần không vọt quá đích;
    /// gói dồn 20 ms cho hằng số mượt lớn hơn gói đều 2 ms; nhảy xa (>160 px)
    /// và sát đích thì bám thẳng để không trễ.
    #[test]
    fn cursor_follow_step_smooths_bursts_and_snaps_far_jumps() {
        assert_eq!(cursor_smooth_tau_ms(2.0), 2.0);
        assert!((cursor_smooth_tau_ms(20.0) - 7.0).abs() < 1e-9);
        assert_eq!(cursor_smooth_tau_ms(500.0), 10.0);
        let a = cursor_follow_step((0.0, 0.0), (10, 0), 1.0, 2.0);
        assert!(a.0 > 0.0 && a.0 < 10.0, "phai di chuyen mot phan: {a:?}");
        assert_eq!(a.1, 0.0);
        let b = cursor_follow_step(a, (10, 0), 1.0, 2.0);
        assert!(b.0 > a.0 && b.0 < 10.0, "buoc sau gan dich hon: {b:?}");
        // Nhảy xa bám thẳng, không trượt dài.
        assert_eq!(
            cursor_follow_step((0.0, 0.0), (400, 0), 1.0, 10.0),
            (400.0, 0.0)
        );
        // Sát đích thì chốt đúng toạ độ nguyên.
        assert_eq!(
            cursor_follow_step((9.9, 0.0), (10, 0), 1.0, 10.0),
            (10.0, 0.0)
        );
        // dt = 0 không làm đổi vị trí.
        let c = cursor_follow_step((0.0, 0.0), (10, 0), 0.0, 2.0);
        assert_eq!(c, (0.0, 0.0));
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
        assert_eq!(m.local_sample((104, 100), t1, true, false), None);
        let t1 = t1 + Duration::from_millis(2);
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

    /// WiFi trễ > thời gian nhường: lease hết hạn khi máy chính còn đang bám
    /// theo chuỗi gói cũ. Không được kéo con trỏ lùi về đích cũ; chỉ điều khiển
    /// lại khi máy chính tới đúng vị trí cuối người dùng máy nhận đã gửi.
    #[test]
    fn cursor_mode_does_not_snap_back_after_lease_expiry() {
        let mut m = CursorMode::new();
        let t0 = Instant::now();
        assert_eq!(
            m.remote_target((100, 100), (100, 100), t0, true, true),
            Some((100, 100))
        );
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(m.local_sample((104, 100), t1, true, false), None);
        let t1 = t1 + Duration::from_millis(2);
        assert_eq!(
            m.local_sample((104, 100), t1, true, false),
            Some((104, 100))
        );
        // Lease đã hết hạn, máy chính vẫn gửi đích cũ đang bám dần.
        let late = t1 + Duration::from_millis(450);
        assert_eq!(
            m.remote_target((90, 100), (104, 100), late, true, true),
            None
        );
        assert_eq!(
            m.remote_target((95, 100), (104, 100), late, true, true),
            None
        );
        // Máy chính bám tới nơi: bỏ gói trùng, không kéo lùi.
        assert_eq!(
            m.remote_target((104, 100), (104, 100), late, true, true),
            None
        );
        // Sau đó điều khiển bình thường trở lại.
        assert_eq!(
            m.remote_target((120, 100), (104, 100), late, true, true),
            Some((120, 100))
        );
    }

    /// Máy chính đứng yên ở vị trí khác hẳn anchor (người dùng máy chính đang
    /// điều khiển thật): nhả quyền sớm khi đích đã ổn định, không đợi hết hạn.
    #[test]
    fn cursor_mode_releases_early_when_remote_target_is_stable() {
        let mut m = CursorMode::new();
        let t0 = Instant::now();
        assert_eq!(
            m.remote_target((100, 100), (100, 100), t0, true, true),
            Some((100, 100))
        );
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(m.local_sample((104, 100), t1, true, false), None);
        let t1 = t1 + Duration::from_millis(2);
        assert_eq!(
            m.local_sample((104, 100), t1, true, false),
            Some((104, 100))
        );
        let expired = t1 + Duration::from_millis(450);
        // Đích mới ổn định (khác anchor) nhưng chưa đủ lâu: chưa nhả.
        assert_eq!(
            m.remote_target((300, 300), (104, 100), expired, true, true),
            None
        );
        assert_eq!(
            m.remote_target(
                (300, 300),
                (104, 100),
                expired + Duration::from_millis(40),
                true,
                true
            ),
            None
        );
        // Đủ lâu đứng yên: nhả quyền và áp đích máy chính.
        assert_eq!(
            m.remote_target(
                (300, 300),
                (104, 100),
                expired + Duration::from_millis(130),
                true,
                true
            ),
            Some((300, 300))
        );
    }

    /// Máy chính không bao giờ bám tới vị trí chờ (kẹp mép màn hình, người
    /// dùng máy chính tự rê): hết hạn chờ thì trả quyền, chuột không bị kẹt.
    #[test]
    fn cursor_mode_await_has_timeout() {
        let mut m = CursorMode::new();
        let t0 = Instant::now();
        assert_eq!(
            m.remote_target((100, 100), (100, 100), t0, true, true),
            Some((100, 100))
        );
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(m.local_sample((104, 100), t1, true, false), None);
        let t1 = t1 + Duration::from_millis(2);
        assert_eq!(
            m.local_sample((104, 100), t1, true, false),
            Some((104, 100))
        );
        let expired = t1 + Duration::from_millis(450);
        assert_eq!(
            m.remote_target((300, 300), (104, 100), expired, true, true),
            None
        );
        assert_eq!(
            m.remote_target(
                (300, 300),
                (104, 100),
                expired + Duration::from_millis(650),
                true,
                true
            ),
            Some((300, 300))
        );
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

    /// Ảnh con trỏ phải giữ NGUYÊN màu/alpha gốc của máy chính (không tô trắng,
    /// không thêm viền), hệ số 1,0 giống từng điểm ảnh; khi đổi cỡ thì giữ màu,
    /// điểm nóng dời theo tỉ lệ.
    #[test]
    fn cursor_render_keeps_original_colors_and_scales_hotspot() {
        let shape = CursorShape {
            w: 3,
            h: 3,
            hx: 1,
            hy: 1,
            bgra: vec![
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // hàng 0 trong suốt
                0, 0, 0, 0, 30, 60, 230, 200, 0, 0, 0, 0, // hàng 1: giữa màu gốc
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // hàng 2 trong suốt
            ],
        };
        let (bgra, w, h, hx, hy) = render_cursor_scaled(&shape, 1.0);
        assert_eq!((w, h), (3, 3), "hệ số 1,0 phải giữ đúng cỡ gốc");
        assert_eq!((hx, hy), (1, 1), "điểm nóng giữ nguyên");
        assert_eq!(bgra, shape.bgra, "không được vẽ lại màu con trỏ");
        let (bgra2, w2, h2, hx2, hy2) = render_cursor_scaled(&shape, 2.0);
        assert_eq!((w2, h2), (6, 6));
        assert_eq!((hx2, hy2), (2, 2), "điểm nóng dời theo tỉ lệ đổi cỡ");
        let px =
            |x: u32, y: u32| &bgra2[((y * w2 + x) * 4) as usize..((y * w2 + x) * 4) as usize + 4];
        assert_eq!(px(2, 2), &[30, 60, 230, 200], "giữ nguyên màu/alpha gốc");
        assert_eq!(px(3, 3), &[30, 60, 230, 200]);
        assert_eq!(px(0, 0)[3], 0, "vùng trong suốt vẫn trong suốt");
    }

    /// `HCURSOR` dựng từ hình máy chính phải giữ vùng trong suốt và MÀU GỐC
    /// (không tô trắng, không thêm ô đen bao quanh), để bàn tay/chữ I/mũi tên
    /// ở máy phụ giống hệt máy chính.
    #[test]
    fn cursor_icon_keeps_transparency_and_original_color() {
        use windows::Win32::Graphics::Gdi::{CreateCompatibleDC, DeleteDC, SelectObject};
        use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx};
        if std::env::var_os("TWINSCREEN_SKIP_GDI").is_some() {
            return;
        }
        let (sw, sh) = (8u32, 8u32);
        let mut bgra = vec![0u8; (sw * sh * 4) as usize];
        // Chữ thập ĐỎ đục ở giữa, toàn bộ viền trong suốt.
        for y in 3..5u32 {
            for x in 2..6u32 {
                let p = ((y * sw + x) * 4) as usize;
                bgra[p] = 10;
                bgra[p + 1] = 20;
                bgra[p + 2] = 240;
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
        // Icon 8×8 (không nới viền), điểm nóng (2,3), vẽ tại (2,2) đúng cỡ 8×8.
        let _ = unsafe { DrawIconEx(memdc, 2, 2, nc.hcur, 8, 8, 0, None, DI_NORMAL) };
        unsafe {
            let _ = SelectObject(memdc, old);
        }
        let at = |x: u32, y: u32| {
            let p = ((y * w + x) * 4) as usize;
            (px[p], px[p + 1], px[p + 2])
        };
        let corner = px[0];
        let far = px[(w + 1) as usize * 4];
        // Điểm đục: shape (3,4) -> đích (2+3, 2+4) = (5,6): đỏ (B=10,G=20,R=240).
        let (b, g, r) = at(5, 6);
        // Điểm trong suốt ngay TRÊN vùng đục: shape (3,2) -> (5,4) không được lật
        // mặt nạ (nếu lật, vùng này bị vẽ màu/đen).
        let above = at(5, 4);
        let below = at(5, 8);
        unsafe {
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(memdc);
            let _ = ReleaseDC(None, hdc);
        }
        assert_eq!(corner, 0x80, "góc trên-trái bị tô đè (ô đen bao quanh)");
        assert_eq!(far, 0x80, "vùng trong suốt bị tô đè (thêm viền)");
        assert_eq!(
            above,
            (0x80, 0x80, 0x80),
            "mặt nạ AND bị lật dọc: vùng trên con trỏ phải trong suốt"
        );
        assert_eq!(
            below,
            (0x80, 0x80, 0x80),
            "mặt nạ AND bị lật dọc: vùng dưới con trỏ phải trong suốt"
        );
        assert!(
            r >= 200 && b <= 40 && g <= 40,
            "phần đục phải giữ màu đỏ gốc của con trỏ, nhận được B={b} G={g} R={r}"
        );
    }

    /// Phương án CPU khi khung nhận khác cỡ cửa sổ: `scale_pixels` phải dùng
    /// nearest-neighbor (mỗi điểm ảnh ra là điểm ảnh nguồn gần nhất), không
    /// bilinear, để hình không bị mờ khi máy chính đổi độ phân giải.
    #[test]
    fn scale_pixels_keeps_nearest_neighbor_when_frame_size_differs_from_client() {
        // Nguồn 2x2, mỗi pixel mang mã = index (B = index).
        let mut src = Vec::new();
        for y in 0..2u32 {
            for x in 0..2u32 {
                let c = (y * 2 + x) as u8;
                src.extend([c, c, c, 255]);
            }
        }
        // Đích 4x2: sx = x*2/4 = x/2 (0,0,1,1), mỗi hàng dùng đúng hàng nguồn.
        let out = scale_pixels(&src, 2, 2, 4, 2);
        assert_eq!(out.len(), 4 * 2 * 4);
        for y in 0..2usize {
            for x in 0..4usize {
                let sx = x * 2 / 4;
                let si = (y * 2 + sx) * 4;
                let di = (y * 4 + x) * 4;
                assert_eq!(&out[di..di + 4], &src[si..si + 4]);
            }
        }
    }

    /// Hình 32x32 mô phỏng chữ I của máy chính: hàng 3 và hàng 18 có chấm
    /// trắng x 7..15, cột 11 có mực y 4..17, phần còn lại trong suốt.
    fn i_beam_shape() -> CursorShape {
        let (w, h) = (32u32, 32u32);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let in_top_bar = y == 3 && (7..=15).contains(&x);
                let in_bottom_bar = y == 18 && (7..=15).contains(&x);
                let in_stem = x == 11 && (4..=17).contains(&y);
                if in_top_bar || in_bottom_bar || in_stem {
                    let p = ((y * w + x) * 4) as usize;
                    bgra[p] = 255;
                    bgra[p + 1] = 255;
                    bgra[p + 2] = 255;
                    bgra[p + 3] = 255;
                }
            }
        }
        CursorShape {
            w,
            h,
            hx: 16,
            hy: 16,
            bgra,
        }
    }

    /// Hệ số 1,0 trả lại ảnh gốc, điểm nóng giữ nguyên.
    #[test]
    fn cursor_scaled_at_unit_scale_returns_original_image() {
        let shape = i_beam_shape();
        let (bgra, w, h, hx, hy) = render_cursor_scaled(&shape, 1.0);
        assert_eq!((w, h), (32, 32), "hệ số 1,0 phải giữ đúng cỡ gốc");
        assert_eq!((hx, hy), (16, 16), "điểm nóng giữ nguyên");
        assert_eq!(bgra, shape.bgra, "hệ số 1,0 phải trả lại ảnh gốc");
    }

    /// Với mỗi hệ số cho phép, ảnh quy về cỡ mới vẫn chứa pixel trắng của
    /// hàng trên (dòng 3) và hàng dưới (dòng 18) của chữ I, và điểm nóng
    /// dời theo tỉ lệ.
    #[test]
    fn cursor_scaled_i_beam_keeps_top_and_bottom_bars() {
        for &scale in &[0.5f32, 0.625, 0.75, 0.8, 1.0, 1.25, 1.5] {
            let shape = i_beam_shape();
            let (bgra, w, h, hx, hy) = render_cursor_scaled(&shape, scale);
            assert!(w > 0 && h > 0, "scale {scale}: cỡ đầu ra phải dương");
            let row_has_ink = cursor_row_has_ink(&shape);
            let col_has_ink = cursor_col_has_ink(&shape);
            // Hàng trên (nguyên dòng 3) và hàng dưới (nguyên dòng 18) phải
            // được chọn bởi ít nhất một hàng đầu ra.
            let top_row_used = (0..h).any(|y| scaled_source_index(y, 32, h, &row_has_ink) == 3);
            let bottom_row_used = (0..h).any(|y| scaled_source_index(y, 32, h, &row_has_ink) == 18);
            assert!(
                top_row_used,
                "scale {scale}: hàng trên (dòng 3) của chữ I bị mất"
            );
            assert!(
                bottom_row_used,
                "scale {scale}: hàng dưới (dòng 18) của chữ I bị mất"
            );
            // Ít nhất một pixel đầu ra lấy màu hàng trên (dòng 3) và cột
            // trong khoảng 7..15, tương tự hàng dưới.
            let mut top_bar_pixel = false;
            let mut bottom_bar_pixel = false;
            for y in 0..h {
                for x in 0..w {
                    let sy = scaled_source_index(y, 32, h, &row_has_ink);
                    let sx = scaled_source_index(x, 32, w, &col_has_ink);
                    if (sy == 3 || sy == 18) && (7..=15).contains(&sx) {
                        let i = ((y * w + x) * 4) as usize;
                        if bgra[i] == 255
                            && bgra[i + 1] == 255
                            && bgra[i + 2] == 255
                            && bgra[i + 3] == 255
                        {
                            if sy == 3 {
                                top_bar_pixel = true;
                            } else {
                                bottom_bar_pixel = true;
                            }
                        }
                    }
                }
            }
            assert!(
                top_bar_pixel,
                "scale {scale}: không còn pixel trắng của hàng trên (top bar)"
            );
            assert!(
                bottom_bar_pixel,
                "scale {scale}: không còn pixel trắng của hàng dưới (bottom bar)"
            );
            // Điểm nóng dời theo tỉ lệ.
            let expected_hx = ((16.0 * scale).round() as i32).clamp(0, w as i32 - 1) as u32;
            let expected_hy = ((16.0 * scale).round() as i32).clamp(0, h as i32 - 1) as u32;
            assert_eq!(
                (hx, hy),
                (expected_hx, expected_hy),
                "scale {scale}: điểm nóng"
            );
        }
    }
}
