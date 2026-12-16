//! Điều khiển driver màn hình ảo MttVDD qua named pipe (đã spike ở S1-b).
//!
//! Gửi lệnh UTF-16 `SETDISPLAYCOUNT <n>` tới `\\.\pipe\MTTVirtualDisplayPipe`.
//! Nếu driver chưa cài, hàm trả lỗi để luồng gửi hình vẫn tiếp tục bằng màn hình thật.

use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING, WriteFile,
};
use windows::core::PCWSTR;

const PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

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
