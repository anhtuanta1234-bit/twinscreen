//! Spike S3: giải nén H.264 bằng **decoder MFT của Media Foundation** rồi hiển thị lên **swap chain
//! flip-model** của D3D11, đo thời gian giải nén và thời gian đưa lên màn hình từng khung.
//!
//! Vì sao không dùng Source Reader: nó không mở được tệp `.h264` thô (không có container), mà đường
//! chạy thật nhận NAL thô qua UDP. Ở đây ta tách luồng thành **access unit** theo mốc AUD (NAL loại 9)
//! rồi đẩy từng AU vào decoder MFT — đúng cách bản thật sẽ làm.
//!
//! Giới hạn có chủ đích:
//! - Dùng decoder MFT **đồng bộ** (MFT_ENUM_FLAG_SYNCMFT) = decoder phần mềm của Windows. Đường DXVA
//!   cần D3D manager và giao diện bất đồng bộ, để giai đoạn 2.
//! - Chuyển NV12→BGRA bằng CPU để spike khép kín. Bản thật dùng Video Processor MFT (GPU).
//!
//! Cách dùng:  s3-decode [tệp .h264] [số_khung]
//! Mặc định:   ../s2-encode/out.h264, 120 khung

use std::process::ExitCode;
use std::time::Instant;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    IDXGIFactory2, IDXGISwapChain1,
};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaType, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SW_SHOW, ShowWindow, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::PCWSTR;

const HNS: i64 = 10_000_000;

#[derive(Debug, thiserror::Error)]
enum DecodeError {
    #[error("TS-S3-001 lỗi Media Foundation: {0}")]
    Mf(#[from] windows::core::Error),
    #[error("TS-S3-002 thiếu đối tượng MF: {0}")]
    Missing(&'static str),
    #[error("TS-S3-003 tạo cửa sổ thất bại: {0}")]
    Window(windows::core::Error),
    #[error("TS-S3-004 không tìm thấy decoder H.264 đồng bộ nào")]
    NoDecoder,
    #[error("TS-S3-005 tệp .h264 không có access unit nào, hoặc đọc tệp lỗi: {0}")]
    Source(#[from] std::io::Error),
    #[error("TS-S3-006 decoder không có kiểu ra NV12")]
    NoNv12,
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Tách luồng Annex-B thành access unit theo mốc AUD (NAL loại 9).
fn split_access_units(data: &[u8]) -> Vec<Vec<u8>> {
    // Thu thập phạm vi từng NAL (kèm start code).
    let mut nals: Vec<(usize, usize, u8)> = Vec::new(); // (bắt đầu, kết thúc, loại)
    let mut i = 0usize;
    let mut current_start: Option<usize> = None;
    while i + 3 <= data.len() {
        let three = data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1;
        let four = i + 4 <= data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1;
        if three || four {
            let sc_len = if four { 4 } else { 3 };
            if let Some(start) = current_start {
                nals.push((start, i, data[start + sc_len] & 0x1F));
            }
            current_start = Some(i);
            i += sc_len;
        } else {
            i += 1;
        }
    }
    if let Some(start) = current_start {
        let sc_len = if start + 3 <= data.len()
            && data[start] == 0
            && data[start + 1] == 0
            && data[start + 2] == 0
        {
            4
        } else {
            3
        };
        if start + sc_len < data.len() {
            nals.push((start, data.len(), data[start + sc_len] & 0x1F));
        }
    }

    // Gom: mỗi AUD bắt đầu một AU mới.
    let mut units: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    for (start, end, kind) in nals {
        if kind == 9 && !current.is_empty() {
            units.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(&data[start..end]);
    }
    if !current.is_empty() {
        units.push(current);
    }
    units
}

/// Chọn decoder MFT đồng bộ (phần mềm) nhận H.264.
fn find_decoder() -> Result<IMFTransform, DecodeError> {
    let input = windows::Win32::Media::MediaFoundation::MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;
    let res = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
            Some(&input),
            None,
            &mut raw,
            &mut count,
        )
    };
    if res.is_err() || raw.is_null() || count == 0 {
        return Err(DecodeError::NoDecoder);
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
    let first = slice.iter().find_map(|item| item.clone());
    for item in slice.iter_mut() {
        *item = None;
    }
    unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
    let activate = first.ok_or(DecodeError::NoDecoder)?;
    let transform: IMFTransform = unsafe { activate.ActivateObject() }.map_err(DecodeError::Mf)?;
    Ok(transform)
}

fn make_h264_input() -> windows::core::Result<IMFMediaType> {
    let t = unsafe { MFCreateMediaType() }?;
    unsafe {
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
    }
    Ok(t)
}

/// Đặt kiểu ra NV12 cho decoder, trả về (rộng, cao).
fn set_nv12_output(transform: &IMFTransform) -> Result<(u32, u32), DecodeError> {
    let mut index = 0u32;
    loop {
        let Ok(candidate) = (unsafe { transform.GetOutputAvailableType(0, index) }) else {
            break;
        };
        index += 1;
        let subtype = unsafe { candidate.GetGUID(&MF_MT_SUBTYPE) };
        if subtype.ok() != Some(MFVideoFormat_NV12) {
            continue;
        }
        unsafe { transform.SetOutputType(0, &candidate, 0) }.map_err(DecodeError::Mf)?;
        let fs = unsafe { candidate.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
        return Ok(((fs >> 32) as u32, (fs & 0xFFFF_FFFF) as u32));
    }
    Err(DecodeError::NoNv12)
}

fn make_decoder() -> Result<(IMFTransform, u32, u32), DecodeError> {
    let transform = find_decoder()?;
    let input = make_h264_input()?;
    unsafe { transform.SetInputType(0, &input, 0) }.map_err(DecodeError::Mf)?;
    let (w, h) = set_nv12_output(&transform)?;
    unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) }
        .map_err(DecodeError::Mf)?;
    unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
        .map_err(DecodeError::Mf)?;
    Ok((transform, w, h))
}

/// Đẩy một AU vào decoder, trả về các mẫu NV12 đã giải nén.
fn decode_unit(
    transform: &IMFTransform,
    unit: &[u8],
    index: u32,
    fps: u32,
) -> Result<Vec<(Vec<u8>, usize)>, DecodeError> {
    let len = u32::try_from(unit.len()).map_err(|_| DecodeError::Missing("AU quá lớn"))?;
    let buffer = unsafe { MFCreateMemoryBuffer(len) }.map_err(DecodeError::Mf)?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut ptr, None, None) }.map_err(DecodeError::Mf)?;
    unsafe { std::ptr::copy_nonoverlapping(unit.as_ptr(), ptr, unit.len()) };
    unsafe {
        buffer.Unlock().map_err(DecodeError::Mf)?;
        buffer.SetCurrentLength(len).map_err(DecodeError::Mf)?;
    }
    let sample = unsafe { MFCreateSample() }.map_err(DecodeError::Mf)?;
    unsafe {
        sample.AddBuffer(&buffer).map_err(DecodeError::Mf)?;
        sample
            .SetSampleTime((index as i64) * (HNS / fps as i64))
            .map_err(DecodeError::Mf)?;
        sample
            .SetSampleDuration(HNS / fps as i64)
            .map_err(DecodeError::Mf)?;
    }
    unsafe { transform.ProcessInput(0, &sample, 0) }.map_err(DecodeError::Mf)?;

    let info = unsafe { transform.GetOutputStreamInfo(0) }.map_err(DecodeError::Mf)?;
    let provides = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
    let capacity = info.cbSize.max(1 << 20);

    let mut outputs: Vec<(Vec<u8>, usize)> = Vec::new();
    loop {
        let mut out = MFT_OUTPUT_DATA_BUFFER::default();
        if !provides {
            let ob = unsafe { MFCreateMemoryBuffer(capacity) }.map_err(DecodeError::Mf)?;
            let os = unsafe { MFCreateSample() }.map_err(DecodeError::Mf)?;
            unsafe { os.AddBuffer(&ob) }.map_err(DecodeError::Mf)?;
            out.pSample = std::mem::ManuallyDrop::new(Some(os));
        }
        let mut status = 0u32;
        let res =
            unsafe { transform.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };
        match res {
            Ok(()) => {
                if let Some(s) = out.pSample.as_ref()
                    && let Ok(buffer) = unsafe { s.ConvertToContiguousBuffer() }
                {
                    let mut p: *mut u8 = std::ptr::null_mut();
                    let mut blen: u32 = 0;
                    if unsafe { buffer.Lock(&mut p, None, Some(&mut blen)) }.is_ok() {
                        let slice = unsafe { std::slice::from_raw_parts(p, blen as usize) };
                        outputs.push((slice.to_vec(), blen as usize));
                        unsafe { buffer.Unlock() }.ok();
                    }
                }
                let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                drop(taken);
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                drop(taken);
                break;
            }
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                drop(taken);
                let _ = set_nv12_output(transform)?;
            }
            Err(e) => {
                let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                drop(taken);
                return Err(DecodeError::Mf(e));
            }
        }
    }
    Ok(outputs)
}

/// Chuyển NV12 (có thể có stride) sang BGRA. Chỉ dùng cho spike, bản thật để GPU làm.
fn nv12_to_bgra(nv12: &[u8], w: usize, h: usize, dst: &mut Vec<u8>) -> bool {
    if h == 0 || w == 0 {
        return false;
    }
    let pitch_y = {
        let denom = h * 3 / 2;
        if denom == 0 || nv12.len() < denom {
            return false;
        }
        nv12.len() / denom
    };
    if pitch_y < w {
        return false;
    }
    let uv_start = pitch_y * h;
    if nv12.len() < uv_start + pitch_y * (h / 2) {
        return false;
    }
    dst.resize(w * h * 4, 255);
    for row in 0..h {
        let uv_row = uv_start + (row / 2) * pitch_y;
        for col in 0..w {
            let yy = nv12[row * pitch_y + col] as i32;
            let u = nv12[uv_row + (col / 2) * 2] as i32 - 128;
            let v = nv12[uv_row + (col / 2) * 2 + 1] as i32 - 128;
            let c = (yy - 16).max(0);
            let r = ((298 * c + 409 * v + 128) >> 8).clamp(0, 255) as u8;
            let g = ((298 * c - 100 * u - 208 * v + 128) >> 8).clamp(0, 255) as u8;
            let b = ((298 * c + 516 * u + 128) >> 8).clamp(0, 255) as u8;
            let o = (row * w + col) * 4;
            dst[o] = b;
            dst[o + 1] = g;
            dst[o + 2] = r;
            dst[o + 3] = 255;
        }
    }
    true
}

struct Frame {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    swapchain: IDXGISwapChain1,
}

impl Frame {
    fn create(width: u32, height: u32) -> Result<Self, DecodeError> {
        let hinstance_raw = unsafe { GetModuleHandleW(None) }?;
        let hinstance = HINSTANCE(hinstance_raw.0);
        let class_name = to_wide("TwinScreenS3");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 {
            return Err(DecodeError::Window(windows::core::Error::from_thread()));
        }

        let title = to_wide("TwinScreen — spike S3 (giải nén + vẽ)");
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1280,
                720,
                None,
                None,
                Some(hinstance),
                None,
            )
        }?;
        let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };

        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }?;
        let device = device.ok_or(DecodeError::Missing("ID3D11Device"))?;
        let context = context.ok_or(DecodeError::Missing("ID3D11DeviceContext"))?;

        let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory1() }?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: Default::default(),
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
            Flags: 0,
        };
        let swapchain =
            unsafe { factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None) }?;

        Ok(Frame {
            _device: device,
            context,
            swapchain,
        })
    }

    fn present_bgra(&self, width: u32, height: u32, data: &[u8]) -> windows::core::Result<()> {
        let backbuffer: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0) }?;
        let pitch = width * 4;
        unsafe {
            self.context
                .UpdateSubresource(&backbuffer, 0, None, data.as_ptr().cast(), pitch, 0);
        }
        let _ = (width, height);
        let _ = unsafe { self.swapchain.Present(0, Default::default()) }.ok();
        Ok(())
    }
}

fn run() -> Result<(), DecodeError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args
        .first()
        .cloned()
        .unwrap_or_else(|| "E:\\TwinScreen\\spikes\\s2-encode\\out.h264".to_string());
    let max_frames: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(120);
    let fps: u32 = 60;

    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(DecodeError::Mf)?;
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(DecodeError::Mf)?;

    let data = std::fs::read(&path)?;
    let units = split_access_units(&data);
    if units.is_empty() {
        return Err(DecodeError::Missing("access unit"));
    }
    println!("Nguồn: {path} → {} access unit", units.len());

    let (transform, width, height) = make_decoder()?;
    if width == 0 || height == 0 {
        return Err(DecodeError::Missing("kích thước khung"));
    }
    println!("Decoder NV12 {width}x{height}");

    let frame = Frame::create(width, height)?;
    let mut bgra: Vec<u8> = Vec::with_capacity((width * height * 4) as usize);

    let mut decoded = 0u32;
    let mut decode_total = 0.0f64;
    let mut decode_max = 0.0f64;
    let mut convert_total = 0.0f64;
    let mut present_total = 0.0f64;
    let mut present_max = 0.0f64;
    let started = Instant::now();

    for (index, unit) in units.iter().enumerate() {
        if decoded >= max_frames {
            break;
        }
        // Bơm thông điệp cửa sổ để không bị "Not Responding".
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }

        let t0 = Instant::now();
        let outputs = decode_unit(&transform, unit, index as u32, fps)?;
        let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
        decode_total += decode_ms;
        decode_max = decode_max.max(decode_ms);

        let Some((nv12, _len)) = outputs.into_iter().last() else {
            continue;
        };
        let t1 = Instant::now();
        if !nv12_to_bgra(&nv12, width as usize, height as usize, &mut bgra) {
            return Err(DecodeError::Missing("chuyển màu NV12"));
        }
        convert_total += t1.elapsed().as_secs_f64() * 1000.0;

        let t2 = Instant::now();
        frame.present_bgra(width, height, &bgra)?;
        let present_ms = t2.elapsed().as_secs_f64() * 1000.0;
        present_total += present_ms;
        present_max = present_max.max(present_ms);
        decoded += 1;
    }

    let elapsed = started.elapsed().as_secs_f64();
    println!("\n=== KẾT QUẢ ĐO GIẢI NÉN + VẼ (máy phát triển) ===");
    println!(
        "Khung giải nén + vẽ  : {decoded} trong {elapsed:.2} s → {:.1} khung/s",
        decoded as f64 / elapsed
    );
    if decoded > 0 {
        let n = decoded as f64;
        println!(
            "Giải nén mỗi khung   : TB {:.2} ms, cao nhất {:.2} ms",
            decode_total / n,
            decode_max
        );
        println!("Chuyển NV12→BGRA    : TB {:.2} ms", convert_total / n);
        println!(
            "Đưa lên swap chain   : TB {:.2} ms, cao nhất {:.2} ms",
            present_total / n,
            present_max
        );
    }

    unsafe { MFShutdown() }.ok();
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
