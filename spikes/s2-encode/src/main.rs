//! Spike S2-b: mã hoá H.264 bằng Media Foundation MFT và ghi **luồng cơ bản `.h264`** ra tệp.
//!
//! Vì sao dùng MFT trực tiếp thay vì SinkWriter: SinkWriter gói kết quả vào `.mp4` và chạy
//! bất đồng bộ, nên không đo được thời gian mã hoá thật của từng khung. Ứng dụng thật gửi NAL
//! qua UDP nên cần luồng `.h264` thô — đúng thứ spike này tạo ra.
//!
//! Sinh khung NV12 chuyển động (không cần chuột), đẩy qua MFT, đo thời gian mỗi khung, và liệt kê
//! xem máy có MFT H.264 phần cứng hay không. Ưu tiên phần cứng, tự lùi về phần mềm nếu cần.
//!
//! Cách dùng:  s2-encode [số_khung] [fps] [tệp_ra]
//! Mặc định:   120 khung, 60 fps, twinscreen.h264

use std::io::Write;
use std::mem::ManuallyDrop;
use std::process::ExitCode;
use std::time::Instant;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaType, IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive, eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const BITRATE: u32 = 8_000_000;
const HNS: i64 = 10_000_000; // 100 ns trong 1 giây

#[derive(Debug, thiserror::Error)]
enum EncodeError {
    #[error("TS-S2-101 lỗi Media Foundation: {0}")]
    Mf(#[from] windows::core::Error),
    #[error("TS-S2-102 không tìm thấy MFT H.264 nào (phần cứng lẫn phần mềm)")]
    NoEncoder,
    #[error("TS-S2-103 MFT H.264 từ chối kiểu dữ liệu vào/ra: {0}")]
    TypeError(String),
    #[error("TS-S2-104 ghi tệp .h264 thất bại: {0}")]
    Io(#[from] std::io::Error),
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

/// Liệt kê các MFT mã hoá H.264 nhận NV12, trả về danh sách IMFActivate.
fn enumerate(flags: MFT_ENUM_FLAG) -> Vec<IMFActivate> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;
    let res = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            Some(&input),
            Some(&output),
            &mut raw,
            &mut count,
        )
    };
    if res.is_err() || raw.is_null() || count == 0 {
        return Vec::new();
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
    let list: Vec<IMFActivate> = slice.iter().filter_map(|item| item.clone()).collect();
    for item in slice.iter_mut() {
        *item = None;
    }
    unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
    list
}

fn make_output_type(fps: u32) -> windows::core::Result<IMFMediaType> {
    let t = unsafe { MFCreateMediaType() }?;
    unsafe {
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, BITRATE)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(WIDTH, HEIGHT))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
    }
    Ok(t)
}

fn make_input_type(fps: u32) -> windows::core::Result<IMFMediaType> {
    let t = unsafe { MFCreateMediaType() }?;
    unsafe {
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(WIDTH, HEIGHT))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
    }
    Ok(t)
}

/// BT.601 limited range, đủ tốt cho spike; không phải đường màu của bản phát hành.
fn rgb_to_yuv(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (
        y.clamp(0, 255) as u8,
        u.clamp(0, 255) as u8,
        v.clamp(0, 255) as u8,
    )
}

/// Vẽ khung NV12: mặt phẳng Y đầy đủ, rồi mặt phẳng UV xen kẽ (lấy mẫu góc trên-trái mỗi ô 2x2).
fn fill_nv12(buf: &mut [u8], frame: u32) {
    let w = WIDTH as usize;
    let h = HEIGHT as usize;
    let (y_plane, uv_plane) = buf.split_at_mut(w * h);
    let shift = (frame * 8) as usize;
    for row in 0..h {
        for col in 0..w {
            let r = ((col + shift) & 0xFF) as i32;
            let g = (row & 0xFF) as i32;
            let b = (((col ^ row) + frame as usize) & 0xFF) as i32;
            let (yy, _, _) = rgb_to_yuv(r, g, b);
            y_plane[row * w + col] = yy;
        }
    }
    for row in (0..h).step_by(2) {
        for col in (0..w).step_by(2) {
            let r = ((col + shift) & 0xFF) as i32;
            let g = (row & 0xFF) as i32;
            let b = (((col ^ row) + frame as usize) & 0xFF) as i32;
            let (_, u, v) = rgb_to_yuv(r, g, b);
            let idx = (row / 2) * w + col;
            uv_plane[idx] = u;
            uv_plane[idx + 1] = v;
        }
    }
}

fn make_sample(frame: u32, fps: u32) -> windows::core::Result<IMFSample> {
    let size = WIDTH * HEIGHT * 3 / 2;
    let buffer = unsafe { MFCreateMemoryBuffer(size) }?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut ptr, None, None) }?;
    let slice = unsafe { std::slice::from_raw_parts_mut(ptr, size as usize) };
    fill_nv12(slice, frame);
    unsafe {
        buffer.Unlock()?;
        buffer.SetCurrentLength(size)?;
    }
    let sample = unsafe { MFCreateSample() }?;
    unsafe {
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime((frame as i64) * (HNS / fps as i64))?;
        sample.SetSampleDuration(HNS / fps as i64)?;
    }
    Ok(sample)
}

struct Stats {
    bytes: usize,
    input_ms: f64,
    encode_total: f64,
    encode_max: f64,
    frames: u32,
}

/// Thử dựng và chạy một MFT. Trả lỗi để hàm gọi thử ứng viên kế tiếp.
fn run_encoder(
    activate: &IMFActivate,
    frames: u32,
    fps: u32,
    path: &str,
) -> Result<Stats, EncodeError> {
    let transform: IMFTransform = unsafe { activate.ActivateObject() }.map_err(EncodeError::Mf)?;

    let out_type = make_output_type(fps)?;
    if let Err(e) = unsafe { transform.SetOutputType(0, &out_type, 0) } {
        return Err(EncodeError::TypeError(format!("output H.264: {e}")));
    }
    let in_type = make_input_type(fps)?;
    if let Err(e) = unsafe { transform.SetInputType(0, &in_type, 0) } {
        return Err(EncodeError::TypeError(format!("input NV12: {e}")));
    }

    let info = unsafe { transform.GetOutputStreamInfo(0) }.map_err(EncodeError::Mf)?;
    let provides = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
    let out_capacity = info.cbSize.max(1 << 20);

    let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut bytes = 0usize;
    let mut encode_total = 0.0f64;
    let mut encode_max = 0.0f64;

    let flush_start = Instant::now();
    for frame in 0..frames {
        let sample = make_sample(frame, fps)?;
        let t0 = Instant::now();
        unsafe { transform.ProcessInput(0, &sample, 0) }.map_err(EncodeError::Mf)?;
        loop {
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if !provides {
                let ob = unsafe { MFCreateMemoryBuffer(out_capacity) }.map_err(EncodeError::Mf)?;
                let os = unsafe { MFCreateSample() }.map_err(EncodeError::Mf)?;
                unsafe { os.AddBuffer(&ob) }.map_err(EncodeError::Mf)?;
                out.pSample = ManuallyDrop::new(Some(os));
            }
            let mut status = 0u32;
            let res =
                unsafe { transform.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };
            match res {
                Ok(()) => {
                    if let Some(s) = out.pSample.as_ref() {
                        bytes += write_sample(&mut file, s)?;
                    }
                    let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
                    drop(taken);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
                    drop(taken);
                    break;
                }
                Err(e) => {
                    let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
                    drop(taken);
                    return Err(EncodeError::Mf(e));
                }
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        encode_total += ms;
        encode_max = encode_max.max(ms);
    }

    // Xả nốt các khung còn kẹt trong MFT.
    unsafe { transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }.map_err(EncodeError::Mf)?;
    loop {
        let mut out = MFT_OUTPUT_DATA_BUFFER::default();
        if !provides {
            let ob = unsafe { MFCreateMemoryBuffer(out_capacity) }.map_err(EncodeError::Mf)?;
            let os = unsafe { MFCreateSample() }.map_err(EncodeError::Mf)?;
            unsafe { os.AddBuffer(&ob) }.map_err(EncodeError::Mf)?;
            out.pSample = ManuallyDrop::new(Some(os));
        }
        let mut status = 0u32;
        let res =
            unsafe { transform.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };
        match res {
            Ok(()) => {
                if let Some(s) = out.pSample.as_ref() {
                    bytes += write_sample(&mut file, s)?;
                }
                let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
                drop(taken);
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
                drop(taken);
                break;
            }
            Err(e) => {
                let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
                drop(taken);
                return Err(EncodeError::Mf(e));
            }
        }
    }

    file.flush()?;
    Ok(Stats {
        bytes,
        input_ms: flush_start.elapsed().as_secs_f64() * 1000.0,
        encode_total,
        encode_max,
        frames,
    })
}

fn write_sample(file: &mut impl Write, sample: &IMFSample) -> Result<usize, EncodeError> {
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(EncodeError::Mf)?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    unsafe { buffer.Lock(&mut ptr, None, Some(&mut len)) }.map_err(EncodeError::Mf)?;
    let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    file.write_all(slice)?;
    unsafe { buffer.Unlock() }.map_err(EncodeError::Mf)?;
    Ok(len as usize)
}

fn run() -> Result<(), EncodeError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let frames: u32 = args.first().and_then(|s| s.parse().ok()).unwrap_or(120);
    let fps: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let out_path = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| "twinscreen.h264".to_string());

    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(EncodeError::Mf)?;
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(EncodeError::Mf)?;

    let hw = enumerate(MFT_ENUM_FLAG(
        MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
    ));
    let all = enumerate(MFT_ENUM_FLAG_SORTANDFILTER);
    println!(
        "MFT H.264 (vào NV12): phần cứng = {}, tổng = {}",
        hw.len(),
        all.len()
    );

    // Ứng viên: phần cứng trước, rồi phần mềm. Bỏ trùng theo số phần tử nếu trùng.
    let mut stats: Option<(Stats, &'static str)> = None;
    let mut last_err: Option<EncodeError> = None;
    for (tag, list) in [("phần cứng", &hw), ("phần mềm", &all)] {
        for activate in list {
            match run_encoder(activate, frames, fps, &out_path) {
                Ok(s) => {
                    stats = Some((s, tag));
                    break;
                }
                Err(e) => {
                    eprintln!("  thử MFT {tag} thất bại: {e}");
                    last_err = Some(e);
                }
            }
        }
        if stats.is_some() {
            break;
        }
    }
    let (stats, tag) = match stats {
        Some(v) => v,
        None => return Err(last_err.unwrap_or(EncodeError::NoEncoder)),
    };

    unsafe { MFShutdown() }.ok();

    println!("\n=== KẾT QUẢ ĐO MÃ HOÁ (máy phát triển, 1 màn hình vật lý) ===");
    println!("MFT dùng được         : {tag} (phần cứng có {})", hw.len());
    println!(
        "Khung đã mã hoá       : {} trong {:.2} s → {:.1} khung/s",
        stats.frames,
        stats.input_ms / 1000.0,
        stats.frames as f64 / (stats.input_ms / 1000.0)
    );
    println!(
        "Mã hoá mỗi khung      : trung bình {:.2} ms, cao nhất {:.2} ms",
        stats.encode_total / stats.frames as f64,
        stats.encode_max
    );
    println!(
        "Dung lượng .h264      : {:.1} KB ({:.2} Mbit/s)",
        stats.bytes as f64 / 1024.0,
        stats.bytes as f64 * 8.0 / (stats.frames as f64 / fps as f64) / 1_000_000.0
    );
    println!("Tệp                   : {out_path}");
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
