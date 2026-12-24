//! Điều khiển driver màn hình ảo MttVDD qua named pipe (đã spike ở S1-b).
//!
//! Gửi lệnh UTF-16 `SETDISPLAYCOUNT <n>` tới `\\.\pipe\MTTVirtualDisplayPipe`.
//! Nếu driver chưa cài, hàm trả lỗi để luồng gửi hình vẫn tiếp tục bằng màn hình thật.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING, WriteFile,
};
use windows::core::PCWSTR;

const PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

/// Cờ trạng thái: màn hình ảo MttVDD đã từng được bật (1) hay chưa (0).
static VIRTUAL_DISPLAY_ENABLED: AtomicBool = AtomicBool::new(false);

/// Tuần tự hoá việc khôi phục màn hình để hai đường dừng/đóng app cùng lúc
/// không gọi gỡ màn hình ảo chồng lên nhau.
static RESTORE_LOCK: Mutex<()> = Mutex::new(());

/// Cờ trạng thái sau khi đặt số màn hình ảo `n`: 1 = bật, 0 = gỡ,
/// giá trị khác thì giữ trạng thái hiện tại.
fn virtual_display_enabled_after(n: u32, current: bool) -> bool {
    match n {
        1 => true,
        0 => false,
        _ => current,
    }
}

/// Nhận diện tên/ID thiết bị màn hình ảo MttVDD (Virtual Display Driver).
/// Hàm thuần để test: tên adapter do driver MttVDD đăng ký là
/// "Virtual Display Driver" (ID có thể chứa `MttVDD`), tránh nhận nhầm các
/// adapter ảo khác của ứng dụng khác (vd MuMuPlayer).
fn is_virtual_display_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.contains("mttvdd") || l.contains("virtual display driver")
}

/// Có adapter màn hình ảo MttVDD đang GẮN vào desktop ngay lúc này không
/// (kể cả khi ứng dụng vừa khởi động lại và chưa kịp bật nó trong phiên này).
pub fn virtual_display_attached() -> bool {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    let mut dev = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    for i in 0..32u32 {
        if !unsafe { EnumDisplayDevicesW(None, i, &mut dev, 0) }.as_bool() {
            break;
        }
        if dev.StateFlags & 1 == 0 {
            continue;
        }
        let string = String::from_utf16_lossy(&dev.DeviceString);
        let id = String::from_utf16_lossy(&dev.DeviceID);
        if is_virtual_display_name(&string) || is_virtual_display_name(&id) {
            return true;
        }
    }
    false
}

/// Đánh dấu màn hình ảo đang bật khi phát hiện nó đã gắn sẵn (vd. phiên
/// trước bị tắt đột ngột): để lần dừng/đóng app sau chắc chắn gọi gỡ.
pub fn mark_virtual_display_present() {
    if virtual_display_attached() {
        VIRTUAL_DISPLAY_ENABLED.store(true, Ordering::SeqCst);
    }
}

/// Ghi lại trạng thái màn hình ảo theo lệnh SETDISPLAYCOUNT `n`.
fn note_virtual_display_count(n: u32) {
    let current = VIRTUAL_DISPLAY_ENABLED.load(Ordering::Relaxed);
    VIRTUAL_DISPLAY_ENABLED.store(virtual_display_enabled_after(n, current), Ordering::Relaxed);
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// Đặt số màn hình ảo của MttVDD (1 = bật 1 màn hình mở rộng, 0 = gỡ).
pub fn set_virtual_display_count(n: u32) -> Result<(), String> {
    let path = to_wide(PIPE_PATH);
    let handle: HANDLE = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| format!("không mở được pipe driver MttVDD (đã cài driver chưa?): {e}"))?;
    if handle.is_invalid() {
        return Err("không mở được pipe driver MttVDD (đã cài driver chưa?)".to_string());
    }

    let command = format!("SETDISPLAYCOUNT {n}");
    let wide = to_wide(&command);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * size_of::<u16>())
    };
    let mut written = 0u32;
    let result = unsafe { WriteFile(handle, Some(bytes), Some(&mut written), None) }
        .map_err(|e| format!("ghi pipe driver lỗi: {e}"));
    unsafe {
        let _ = CloseHandle(handle);
    }
    result?;
    // Ghi trạng thái: n == 1 bật màn hình ảo, n == 0 gỡ.
    note_virtual_display_count(n);
    Ok(())
}

/// Đặt topology Extend (tương đương Win+P > Extend) mà không cần người dùng bấm phím.
pub fn apply_extend_topology() -> Result<(), String> {
    use windows::Win32::Devices::Display::{SDC_APPLY, SDC_TOPOLOGY_EXTEND, SetDisplayConfig};
    let code = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("SetDisplayConfig Extend lỗi (mã {code})"))
    }
}

/// Đặt topology chỉ màn hình nội bộ (PC screen only) khi màn hình ảo vẫn còn
/// sót sau khi ra lệnh gỡ. Không dùng Clone/Duplicate; Win+P vẫn mở bình thường
/// và người dùng vẫn chọn Extend được ở lần kết nối sau.
fn apply_internal_topology() -> Result<(), String> {
    use windows::Win32::Devices::Display::{SDC_APPLY, SDC_TOPOLOGY_INTERNAL, SetDisplayConfig};
    let code = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_INTERNAL) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("SetDisplayConfig Internal lỗi (mã {code})"))
    }
}

/// Khôi phục máy chính về 1 màn hình (gỡ màn hình ảo MttVDD) khi dừng kết nối
/// hoặc đóng ứng dụng. Idempotent: chỉ làm gì khi màn hình ảo từng được app bật,
/// nên gọi nhiều lần hay gọi khi máy đã có 1 màn hình đều không đổi gì.
/// Trả `Ok(true)` khi đã gỡ và còn 1 màn hình, `Ok(false)` khi không cần làm gì.
pub fn restore_single_display() -> Result<bool, String> {
    let _guard = match RESTORE_LOCK.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    // Đặt cờ về chưa bật trước để lệnh gỡ bên dưới không bị coi là còn bật;
    // nhờ vậy hai lần gọi song song chỉ một lần thực sự gỡ màn hình ảo.
    // Ngoài cờ còn dò thẳng adapter MttVDD đang gắn: trước đây nhánh "màn hình
    // ảo đã có sẵn" khi bắt đầu phiên không bật cờ, nên bấm Dừng cờ vẫn false
    // và màn hình ảo/Extend không bao giờ được gỡ.
    let flagged = VIRTUAL_DISPLAY_ENABLED.swap(false, Ordering::SeqCst);
    if !flagged && !virtual_display_attached() {
        return Ok(false);
    }
    let mut remove_err = None;
    if let Err(e) = set_virtual_display_count(0) {
        remove_err = Some(e);
    }
    // Chờ Windows gỡ màn hình ảo khỏi desktop (tối đa ~1,5 giây).
    let deadline = Instant::now() + Duration::from_millis(1500);
    while count_attached_displays() > 1 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut topo_err = None;
    // Nếu vẫn còn hơn 1 màn hình thì ép topology chỉ màn hình nội bộ.
    if count_attached_displays() > 1 {
        match apply_internal_topology() {
            Ok(()) => {}
            Err(e) => topo_err = Some(e),
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while count_attached_displays() > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if count_attached_displays() <= 1 {
        Ok(true)
    } else if let Some(e) = topo_err.or(remove_err) {
        Err(format!("chưa khôi phục được 1 màn hình: {e}"))
    } else {
        Err("chưa khôi phục được 1 màn hình: vẫn còn màn hình ảo".to_string())
    }
}

/// Bảo đảm khi phiên gửi kết thúc (mọi đường thoát, kể cả lỗi) máy chính về
/// lại 1 màn hình. Không làm gì nếu phiên không bật màn hình ảo.
pub struct VirtualDisplaySessionGuard;

impl Drop for VirtualDisplaySessionGuard {
    fn drop(&mut self) {
        let _ = restore_single_display();
    }
}

/// Đếm số màn hình đang gắn (kể cả màn hình ảo) để tránh bật lại màn hình ảo khi đã có sẵn.
pub fn count_attached_displays() -> u32 {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    let mut count = 0u32;
    let mut dev = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    for i in 0..16u32 {
        if unsafe { EnumDisplayDevicesW(None, i, &mut dev, 0) }.as_bool() {
            // Chỉ tính màn hình đang gắn thật vào desktop (STATE_ATTACHED_TO_DESKTOP = 0x1),
            // không tính thiết bị ảo đã ngắt kết nối còn sót trong danh sách.
            if dev.StateFlags & 1 != 0 {
                count += 1;
            }
        } else {
            break;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::{is_virtual_display_name, virtual_display_enabled_after};

    #[test]
    fn virtual_display_name_matches_mttvdd_not_other_virtual_adapters() {
        assert!(is_virtual_display_name("Virtual Display Driver"));
        assert!(is_virtual_display_name("Root\\MttVDD"));
        assert!(is_virtual_display_name("MTTVDD"));
        assert!(!is_virtual_display_name(
            "MuMuPlayer Virtual Display Adapter"
        ));
        assert!(!is_virtual_display_name("Intel(R) Iris(R) Xe Graphics"));
    }

    /// Lệnh SETDISPLAYCOUNT 1 bật cờ, 0 tắt cờ (để lần dừng sau biết cần gỡ),
    /// giá trị khác giữ nguyên trạng thái.
    #[test]
    fn virtual_display_flag_follows_set_count_commands() {
        assert!(virtual_display_enabled_after(1, false));
        assert!(virtual_display_enabled_after(1, true));
        assert!(!virtual_display_enabled_after(0, true));
        assert!(!virtual_display_enabled_after(0, false));
        assert!(virtual_display_enabled_after(2, true));
        assert!(!virtual_display_enabled_after(2, false));
    }
}
