//! Điều khiển driver màn hình ảo MttVDD qua named pipe (đã spike ở S1-b).
//!
//! Gửi lệnh UTF-16 `SETDISPLAYCOUNT <n>` tới `\\.\pipe\MTTVirtualDisplayPipe`.
//! Nếu driver chưa cài, hàm trả lỗi để luồng gửi hình vẫn tiếp tục bằng màn hình thật.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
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

/// Có adapter MttVDD trong danh sách màn hình của Windows, kể cả khi nó
/// đang bị tắt khỏi desktop (chế độ chỉ màn hình PC). Dùng để biết driver
/// đã bật sẵn (count >= 1) mà không cần gửi SETDISPLAYCOUNT làm driver nạp
/// lại (MttVDD 26.12.3 hay crash khi gỡ màn hình bằng SETDISPLAYCOUNT 0).
pub fn virtual_display_present() -> bool {
    use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};
    let mut dev = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    for i in 0..32u32 {
        if !unsafe { EnumDisplayDevicesW(None, i, &mut dev, 0) }.as_bool() {
            break;
        }
        let string = String::from_utf16_lossy(&dev.DeviceString);
        let id = String::from_utf16_lossy(&dev.DeviceID);
        if is_virtual_display_name(&string) || is_virtual_display_name(&id) {
            return true;
        }
    }
    false
}

/// Đánh dấu màn hình ảo đang bật khi phát hiện nó đã có sẵn (vd. phiên
/// trước bị tắt đột ngột): để lần dừng/đóng app sau chắc chắn trả về chỉ
/// màn hình PC.
pub fn mark_virtual_display_present() {
    if virtual_display_present() {
        VIRTUAL_DISPLAY_ENABLED.store(true, Ordering::SeqCst);
    }
}

/// Đếm số nguồn hình (source) đang hoạt động theo DisplayConfig: 1 = chỉ màn
/// hình chính hoặc đang nhân bản (Clone/Duplicate), >=2 = đang mở rộng
/// (Extend). Hàm thuần để test.
/// Windows đang thật sự ở topology Extend (>= 2 nguồn hình hoạt động).
pub fn extend_topology_active() -> bool {
    matches!(active_display_source_count(), Ok(n) if n >= 2)
}

fn distinct_source_count(keys: &[(i64, i64, u32)]) -> u32 {
    let mut seen = std::collections::BTreeSet::new();
    for k in keys {
        seen.insert(*k);
    }
    seen.len() as u32
}

/// Số nguồn hình đang hoạt động thật theo Windows DisplayConfig.
fn active_display_source_count() -> Result<u32, String> {
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    const DISPLAYCONFIG_PATH_ACTIVE: u32 = 1;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let mut npaths = 0u32;
    let mut nmodes = 0u32;
    for _ in 0..4 {
        let size_code =
            unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut npaths, &mut nmodes) };
        if size_code.0 != 0 {
            return Err(format!(
                "GetDisplayConfigBufferSizes lỗi (mã {})",
                size_code.0
            ));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); npaths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nmodes as usize];
        let mut np = npaths;
        let mut nm = nmodes;
        let code = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            )
        };
        if code.0 == 0 {
            let keys: Vec<(i64, i64, u32)> = paths
                .iter()
                .take(np as usize)
                .filter(|p| p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0)
                .map(|p| {
                    (
                        p.sourceInfo.adapterId.HighPart as i64,
                        p.sourceInfo.adapterId.LowPart as i64,
                        p.sourceInfo.id,
                    )
                })
                .collect();
            return Ok(distinct_source_count(&keys));
        }
        if code.0 != ERROR_INSUFFICIENT_BUFFER {
            return Err(format!("QueryDisplayConfig lỗi (mã {})", code.0));
        }
    }
    Err("QueryDisplayConfig liên tục đổi kích thước bộ đệm".to_string())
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

/// Đặt topology Extend (tương đương Win+P > Extend) và KIỂM CHỨNG Windows đã
/// thật sự có >= 2 nguồn hình hoạt động. Trước đây chỉ đặt một lần rồi tin là
/// xong: nếu lúc đó màn hình ảo chưa sẵn sàng, Windows có thể giữ Clone/nhân
/// bản nên máy phụ nhận đúng hình máy chính (trùng màn hình) thay vì màn hình
/// mở rộng. Giờ thử lại tối đa ~5 giây, không đạt thì báo lỗi rõ ràng.
/// KHÔNG dùng SDC_SAVE_TO_DATABASE: Windows trả ERROR_INVALID_PARAMETER (87)
/// khi ghép cờ này với SDC_TOPOLOGY_* (đã thử thật trên máy dev), khiến app
/// tưởng không Extend được.
pub fn apply_extend_topology() -> Result<(), String> {
    use windows::Win32::Devices::Display::{SDC_APPLY, SDC_TOPOLOGY_EXTEND, SetDisplayConfig};
    let flags = SDC_APPLY | SDC_TOPOLOGY_EXTEND;
    let mut last_code = 0;
    for attempt in 0..20 {
        last_code = unsafe { SetDisplayConfig(None, None, flags) };
        if last_code == 0
            && let Ok(n) = active_display_source_count()
            && n >= 2
        {
            return Ok(());
        }
        if attempt + 1 < 20 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let active = match active_display_source_count() {
        Ok(n) => n,
        Err(e) => return Err(format!("SetDisplayConfig Extend chưa đạt ({e})")),
    };
    Err(format!(
        "SetDisplayConfig Extend chưa đạt (mã {last_code}, nguồn hình hoạt động: {active}, cần >= 2)"
    ))
}

/// Đặt topology chỉ màn hình nội bộ (PC screen only) và kiểm chứng chỉ còn 1
/// nguồn hình hoạt động. Không dùng SETDISPLAYCOUNT 0 và không dùng
/// Clone/Duplicate: MttVDD 26.12.3 crash khi gỡ màn hình bằng SETDISPLAYCOUNT 0
/// (sau nhiều lần Windows tắt hẳn thiết bị, app lại rơi về chụp màn hình chính
/// nên máy phụ thành trùng màn hình). Giữ màn hình ảo ở trạng thái gắn nhưng
/// không hoạt động; lần kết nối sau chỉ cần bật lại Extend, không nạp lại driver.
pub fn apply_internal_topology() -> Result<(), String> {
    use windows::Win32::Devices::Display::{SDC_APPLY, SDC_TOPOLOGY_INTERNAL, SetDisplayConfig};
    let flags = SDC_APPLY | SDC_TOPOLOGY_INTERNAL;
    let mut last_code = 0;
    for attempt in 0..20 {
        last_code = unsafe { SetDisplayConfig(None, None, flags) };
        if last_code == 0
            && let Ok(n) = active_display_source_count()
            && n <= 1
        {
            return Ok(());
        }
        if attempt + 1 < 20 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let active = match active_display_source_count() {
        Ok(n) => n,
        Err(e) => return Err(format!("SetDisplayConfig Internal chưa đạt ({e})")),
    };
    Err(format!(
        "SetDisplayConfig Internal chưa đạt (mã {last_code}, nguồn hình hoạt động: {active}, cần 1)"
    ))
}

/// Trả máy chính về "chỉ màn hình PC" (1 màn hình) khi dừng kết nối hoặc đóng
/// ứng dụng. Idempotent: chỉ làm khi app từng bật màn hình ảo (hoặc còn thấy
/// adapter MttVDD), và nếu đã chỉ 1 nguồn hình hoạt động thì không đổi gì.
/// KHÔNG gửi SETDISPLAYCOUNT 0 vì bản MttVDD ghim (26.12.3) crash trong lúc nạp
/// lại driver khi gỡ màn hình; Windows chỉ tự khởi động lại được 5 lần rồi tắt
/// hẳn thiết bị. Trả `Ok(true)` khi máy đang ở 1 màn hình, `Ok(false)` khi
/// không cần làm gì.
pub fn restore_single_display() -> Result<bool, String> {
    let _guard = match RESTORE_LOCK.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let flagged = VIRTUAL_DISPLAY_ENABLED.swap(false, Ordering::SeqCst);
    if !flagged && !virtual_display_present() {
        return Ok(false);
    }
    if let Ok(n) = active_display_source_count()
        && n <= 1
    {
        return Ok(true);
    }
    apply_internal_topology()?;
    match active_display_source_count() {
        Ok(n) if n <= 1 => Ok(true),
        Ok(n) => Err(format!(
            "chưa khôi phục được 1 màn hình: vẫn có {n} nguồn hình hoạt động"
        )),
        Err(e) => Err(format!("chưa kiểm chứng được 1 màn hình: {e}")),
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

#[cfg(test)]
mod tests {
    use super::{distinct_source_count, is_virtual_display_name, virtual_display_enabled_after};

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

    /// Đọc được DisplayConfig thật trên máy đang chạy: nguồn hình hoạt động >= 1
    /// và `extend_topology_active` khớp đúng ngưỡng >= 2 nguồn.
    #[test]
    fn display_config_active_sources_is_readable() {
        let n = super::active_display_source_count().expect("đọc được DisplayConfig");
        assert!(n >= 1, "phải có ít nhất 1 nguồn hình, nhận {n}");
        assert_eq!(super::extend_topology_active(), n >= 2);
    }

    /// Chẩn đoán thủ công trên máy có màn hình ảo đang bật (không chạy trong gate):
    /// đặt Internal rồi Extend và kiểm chứng cả hai chiều bằng DisplayConfig thật.
    #[test]
    #[ignore = "đổi topology màn hình thật, chỉ chạy thủ công trên máy có màn hình ảo"]
    fn topology_roundtrip_internal_extend_on_real_desktop() {
        super::apply_internal_topology().expect("Internal phải đạt");
        assert!(matches!(super::active_display_source_count(), Ok(n) if n <= 1));
        super::apply_extend_topology().expect("Extend phải đạt");
        assert!(super::extend_topology_active());
        super::apply_internal_topology().expect("Internal lần cuối phải đạt");
        assert!(matches!(super::active_display_source_count(), Ok(n) if n <= 1));
    }

    /// Mở rộng = >= 2 nguồn hình; nhân bản/chỉ màn hình PC = 1 nguồn.
    #[test]
    fn active_source_count_distinguishes_extend_from_clone_or_single() {
        assert_eq!(distinct_source_count(&[(0, 0, 0)]), 1);
        // Hai target nhân bản dùng chung một nguồn: vẫn là 1 nguồn.
        assert_eq!(distinct_source_count(&[(0, 0, 0), (0, 0, 0)]), 1);
        assert_eq!(distinct_source_count(&[(0, 0, 0), (0, 0, 1)]), 2);
        assert_eq!(distinct_source_count(&[(1, 0, 1), (1, 0, 2), (1, 0, 2)]), 2);
        assert_eq!(distinct_source_count(&[]), 0);
    }
}
