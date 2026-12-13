//! Spike S1-b: điều khiển màn hình ảo MttVDD qua named pipe, kiểm chứng thiết kế watchdog.
//!
//! Đây là mã thử nghiệm, KHÔNG nằm trong workspace. Nó tồn tại để chứng minh các lời gọi Windows
//! API dưới đây biên dịch được và để người dùng chạy thử trên máy có driver thật.
//!
//! Cách dùng:
//!   s1-driver probe             đọc cấu hình qua pipe
//!   s1-driver count <n>         đặt số màn hình ảo (0 = gỡ màn hình)
//!   s1-driver reload            nạp lại driver (áp dụng vdd_settings.xml)
//!   s1-driver watch <pid>       chờ tiến trình kết thúc rồi đặt số màn hình về 0

use std::process::ExitCode;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS;
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
use windows::core::PCWSTR;

/// Quyền SYNCHRONIZE lấy từ Win32 (`winnt.h`): giá trị 0x00100000. Crate `windows` không xuất
/// hằng này vì nó là quyền truy cập chung, không nằm trong metadata API.
const SYNCHRONIZE: PROCESS_ACCESS_RIGHTS = PROCESS_ACCESS_RIGHTS(0x0010_0000);

const PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

#[derive(Debug, thiserror::Error)]
enum SpikeError {
    #[error("TS-S1-001 không mở được pipe {path}: {source}")]
    PipeOpen {
        path: String,
        #[source]
        source: windows::core::Error,
    },
    #[error("TS-S1-002 lỗi đọc/ghi pipe: {0}")]
    PipeIo(#[from] windows::core::Error),
    #[error("TS-S1-003 mở tiến trình {pid} thất bại: {source}")]
    OpenProcess {
        pid: u32,
        #[source]
        source: windows::core::Error,
    },
    #[error("TS-S1-004 đối số không hợp lệ: {0}")]
    BadArgs(String),
}

/// Bọc handle để luôn đóng, kể cả khi lỗi giữa đường.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

fn open_pipe() -> Result<Handle, SpikeError> {
    let path = to_wide(PIPE_PATH);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    match handle {
        Ok(h) if !h.is_invalid() => Ok(Handle(h)),
        Ok(_) => Err(SpikeError::PipeOpen {
            path: PIPE_PATH.into(),
            source: windows::core::Error::from_thread(),
        }),
        Err(e) => Err(SpikeError::PipeOpen {
            path: PIPE_PATH.into(),
            source: e,
        }),
    }
}

fn send(h: &Handle, command: &str) -> Result<(), SpikeError> {
    let wide = to_wide(command);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * size_of::<u16>())
    };
    let mut written = 0u32;
    unsafe { WriteFile(h.0, Some(bytes), Some(&mut written), None)? };
    Ok(())
}

/// Đọc phản hồi. Driver trả về chuỗi UTF-16 (có hoặc không có ký tự kết thúc NUL).
fn receive(h: &Handle) -> Result<String, SpikeError> {
    let mut buf = [0u8; 4096];
    let mut read = 0u32;
    unsafe { ReadFile(h.0, Some(&mut buf), Some(&mut read), None)? };
    let used = read as usize;
    if used == 0 {
        return Ok(String::new());
    }
    let body = &buf[..used - used % 2];
    let words: Vec<u16> = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|word| *word != 0)
        .collect();
    Ok(String::from_utf16_lossy(&words))
}

fn probe() -> Result<(), SpikeError> {
    let h = open_pipe()?;
    send(&h, "GETSETTINGS")?;
    println!("GETSETTINGS  -> {:?}", receive(&h)?);
    send(&h, "GETIDDCXFEATURES")?;
    println!("IDDCX        -> {:?}", receive(&h)?);
    send(&h, "GETALLGPUS")?;
    println!("GETALLGPUS   -> {:?}", receive(&h)?);
    Ok(())
}

fn set_count(n: u32) -> Result<(), SpikeError> {
    let h = open_pipe()?;
    send(&h, &format!("SETDISPLAYCOUNT {n}"))?;
    println!("Đã gửi SETDISPLAYCOUNT {n}. Driver sẽ nạp lại, màn hình ảo đổi theo.");
    Ok(())
}

fn reload() -> Result<(), SpikeError> {
    let h = open_pipe()?;
    send(&h, "RELOAD_DRIVER")?;
    println!("Đã gửi RELOAD_DRIVER.");
    Ok(())
}

/// Chờ một tiến trình kết thúc rồi đưa số màn hình ảo về 0. Đây là mô hình của watchdog F12.
fn watch(pid: u32) -> Result<(), SpikeError> {
    let process = unsafe { OpenProcess(SYNCHRONIZE, false, pid) };
    let process = match process {
        Ok(h) if !h.is_invalid() => Handle(h),
        Ok(_) => {
            return Err(SpikeError::OpenProcess {
                pid,
                source: windows::core::Error::from_thread(),
            });
        }
        Err(e) => return Err(SpikeError::OpenProcess { pid, source: e }),
    };
    println!("Đang chờ tiến trình {pid} kết thúc…");
    let wait = unsafe { WaitForSingleObject(process.0, u32::MAX) };
    println!("Chờ xong (mã {wait:?}).");
    if wait != WAIT_OBJECT_0 {
        return Err(SpikeError::BadArgs(format!(
            "WaitForSingleObject trả về {wait:?}"
        )));
    }
    set_count(0)
}

fn run() -> Result<(), SpikeError> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| "probe".to_string());
    match cmd.as_str() {
        "probe" => probe(),
        "reload" => reload(),
        "count" => {
            let n = args
                .next()
                .ok_or_else(|| SpikeError::BadArgs("thiếu số màn hình".into()))?
                .parse::<u32>()
                .map_err(|e| SpikeError::BadArgs(format!("số màn hình không hợp lệ: {e}")))?;
            set_count(n)
        }
        "watch" => {
            let pid = args
                .next()
                .ok_or_else(|| SpikeError::BadArgs("thiếu pid".into()))?
                .parse::<u32>()
                .map_err(|e| SpikeError::BadArgs(format!("pid không hợp lệ: {e}")))?;
            watch(pid)
        }
        other => Err(SpikeError::BadArgs(format!(
            "lệnh không rõ: {other} (dùng probe | count <n> | reload | watch <pid>)"
        ))),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("LỖI: {e}");
            ExitCode::FAILURE
        }
    }
}
