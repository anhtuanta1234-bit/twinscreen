//! Spike S2-a: chụp màn hình bằng Desktop Duplication (D3D11), đo thời gian từng bước, lưu 1 khung
//! ra BMP để người dùng mở xem bằng mắt.
//!
//! Cách dùng:  s2-capture [số_khung] [tệp_bmp]
//! Mặc định:   60 khung, twinscreen-frame.bmp

use std::process::ExitCode;
use std::time::Instant;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice,
    IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Interface;

#[derive(Debug, thiserror::Error)]
enum CaptureError {
    #[error("TS-S2-001 khởi tạo COM thất bại: {0}")]
    Com(#[from] windows::core::Error),
    #[error("TS-S2-002 tạo thiết bị D3D11 thất bại: {0}")]
    Device(#[source] windows::core::Error),
    #[error("TS-S2-003 không có màn hình nào để chụp: {0}")]
    NoOutput(#[source] windows::core::Error),
    #[error("TS-S2-004 không tạo được Desktop Duplication: {0}")]
    Duplication(#[source] windows::core::Error),
    #[error("TS-S2-005 lỗi khi chụp khung: {0}")]
    Acquire(#[source] windows::core::Error),
    #[error("TS-S2-006 lỗi sao chép/đọc khung: {0}")]
    Readback(#[source] windows::core::Error),
    #[error("TS-S2-007 ghi tệp BMP thất bại: {0}")]
    Io(#[from] std::io::Error),
    #[error("TS-S2-008 mất quyền truy cập màn hình (đổi độ phân giải/khoá máy?): {0}")]
    AccessLost(#[source] windows::core::Error),
}

struct Duplicator {
    dup: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
}

fn create_duplicator() -> Result<Duplicator, CaptureError> {
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(CaptureError::Device)?;

    let device = device.ok_or_else(|| {
        CaptureError::Device(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "D3D11CreateDevice không trả về thiết bị",
        ))
    })?;
    let context = context.ok_or_else(|| {
        CaptureError::Device(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "D3D11CreateDevice không trả về context",
        ))
    })?;

    let dxgi: IDXGIDevice = device.cast().map_err(CaptureError::Device)?;
    let (adapter, output, output1, dup) = unsafe {
        let adapter = dxgi.GetAdapter().map_err(CaptureError::NoOutput)?;
        let output = adapter.EnumOutputs(0).map_err(CaptureError::NoOutput)?;
        let output1: IDXGIOutput1 = output.cast().map_err(CaptureError::Duplication)?;
        let dup = output1
            .DuplicateOutput(&device)
            .map_err(CaptureError::Duplication)?;
        (adapter, output, output1, dup)
    };
    // Giữ tham chiếu adapter/output để vòng đời rõ ràng; chỉ cần `dup` cho đường chụp.
    let _ = (adapter, output, output1);

    Ok(Duplicator {
        dup,
        context,
        device,
    })
}

impl Duplicator {
    /// Chụp một khung vào staging texture và trả về thời gian chờ + thời gian đọc.
    fn grab(&mut self) -> Result<Option<StagingFrame>, CaptureError> {
        let started = Instant::now();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let acquired = unsafe { self.dup.AcquireNextFrame(500, &mut info, &mut resource) };
        if let Err(e) = acquired {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(None);
            }
            if e.code() == DXGI_ERROR_ACCESS_LOST {
                return Err(CaptureError::AccessLost(e));
            }
            return Err(CaptureError::Acquire(e));
        }
        let wait_ms = started.elapsed().as_secs_f64() * 1000.0;

        let result = self.copy_to_staging(resource);
        // Luôn trả khung lại cho DXGI, kể cả khi bước sau lỗi, nếu không sẽ kẹt.
        unsafe {
            let _ = self.dup.ReleaseFrame();
        }
        let mut frame = result?;
        frame.wait_ms = wait_ms;
        Ok(Some(frame))
    }

    fn copy_to_staging(
        &mut self,
        resource: Option<IDXGIResource>,
    ) -> Result<StagingFrame, CaptureError> {
        let resource = resource.ok_or_else(|| {
            CaptureError::Acquire(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "AcquireNextFrame không trả về tài nguyên",
            ))
        })?;
        let texture: ID3D11Texture2D = resource.cast().map_err(CaptureError::Readback)?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };

        let staging = {
            let mut staging_desc = desc;
            staging_desc.Usage = D3D11_USAGE_STAGING;
            staging_desc.BindFlags = 0;
            staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            staging_desc.MiscFlags = 0;
            let mut tex: Option<ID3D11Texture2D> = None;
            unsafe {
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut tex))
            }
            .map_err(CaptureError::Readback)?;
            tex.ok_or_else(|| {
                CaptureError::Readback(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "CreateTexture2D trả về rỗng",
                ))
            })?
        };

        let copy_started = Instant::now();
        unsafe { self.context.CopyResource(&staging, &texture) };
        let mut mapped = Default::default();
        unsafe {
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(CaptureError::Readback)?;

        let width = desc.Width as usize;
        let height = desc.Height as usize;
        let pitch = mapped.RowPitch as usize;
        let pixels = unsafe {
            std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * height).to_vec()
        };
        unsafe { self.context.Unmap(&staging, 0) };

        Ok(StagingFrame {
            width,
            height,
            pitch,
            pixels,
            wait_ms: 0.0,
            copy_ms: copy_started.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

struct StagingFrame {
    width: usize,
    height: usize,
    pitch: usize,
    pixels: Vec<u8>,
    wait_ms: f64,
    copy_ms: f64,
}

/// BMP 32-bit BGRA, hàng dưới cùng trước (đúng chuẩn BMP).
fn write_bmp(path: &str, frame: &StagingFrame) -> Result<(), std::io::Error> {
    use std::io::Write;
    let row_bytes = frame.width * 4;
    let image_size = row_bytes * frame.height;
    let file_size = 14 + 40 + image_size;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(frame.width as i32).to_le_bytes());
    out.extend_from_slice(&(frame.height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..frame.height).rev() {
        let start = y * frame.pitch;
        out.extend_from_slice(&frame.pixels[start..start + row_bytes]);
    }
    std::fs::File::create(path)?.write_all(&out)
}

fn run() -> Result<(), CaptureError> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(|e| {
            // RPC_E_CHANGED_MODE vẫn dùng được, chỉ là COM đã ở chế độ khác.
            if e.code() == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
                return CaptureError::Com(e);
            }
            CaptureError::Com(e)
        })?;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let frames: u32 = args.first().and_then(|s| s.parse().ok()).unwrap_or(60);
    let out_path = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "twinscreen-frame.bmp".to_string());

    let mut duplicator = create_duplicator()?;
    println!("Đã tạo Desktop Duplication. Chụp tối đa {frames} khung…");
    println!("Hãy di chuyển chuột để màn hình có thay đổi (chụp theo sự kiện, không poll).");

    let mut captured = 0u32;
    let mut timeouts = 0u32;
    let mut wait_total = 0.0f64;
    let mut copy_total = 0.0f64;
    let mut wait_max = 0.0f64;
    let mut copy_max = 0.0f64;
    let mut saved = false;
    let session_started = Instant::now();

    while captured < frames && session_started.elapsed().as_secs() < 20 {
        match duplicator.grab()? {
            None => {
                timeouts += 1;
            }
            Some(frame) => {
                if !saved {
                    write_bmp(&out_path, &frame)?;
                    saved = true;
                    println!(
                        "Đã lưu khung {}x{} vào {out_path}",
                        frame.width, frame.height
                    );
                }
                captured += 1;
                wait_total += frame.wait_ms;
                copy_total += frame.copy_ms;
                wait_max = wait_max.max(frame.wait_ms);
                copy_max = copy_max.max(frame.copy_ms);
            }
        }
    }

    let elapsed = session_started.elapsed().as_secs_f64();
    println!("\n=== KẾT QUẢ ĐO (máy phát triển, 1 màn hình vật lý) ===");
    println!("Khung chụp được : {captured} (timeout: {timeouts})");
    println!(
        "Thời gian tổng  : {elapsed:.2} s  → {:.1} khung/s",
        captured as f64 / elapsed
    );
    if captured > 0 {
        println!(
            "Chờ khung       : trung bình {:.2} ms, cao nhất {:.2} ms",
            wait_total / captured as f64,
            wait_max
        );
        println!(
            "Chép về staging : trung bình {:.2} ms, cao nhất {:.2} ms",
            copy_total / captured as f64,
            copy_max
        );
        println!(
            "Tổng mỗi khung  : trung bình {:.2} ms",
            (wait_total + copy_total) / captured as f64
        );
    }
    Ok(())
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
