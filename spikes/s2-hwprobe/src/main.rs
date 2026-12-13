//! Spike S2-c: chứng minh mã hoá H.264 **phần cứng** chạy được bằng SinkWriter (SinkWriter tự lo
//! giao diện bất đồng bộ của MFT phần cứng, thứ mà MFT trực tiếp từ chối ở `s2-encode`).
//!
//! So hai lần chạy: bật và tắt `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`. Chênh lệch tốc độ là
//! bằng chứng phần cứng có được dùng. Ra tệp `.mp4` (SinkWriter luôn đóng gói), chỉ để đo tốc độ.
//!
//! Cách dùng:  s2-hwprobe [số_khung] [fps] [tệp_ra] [hw 0|1]
//! Mặc định:   300 khung, 60 fps, twinscreen-hw.mp4, hw=1

use std::process::ExitCode;
use std::time::Instant;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFSample, IMFSinkWriter, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_SINK_WRITER_DISABLE_THROTTLING, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Video,
    MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::PCWSTR;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const BITRATE: u32 = 8_000_000;
const HNS: i64 = 10_000_000;

#[derive(Debug, thiserror::Error)]
enum ProbeError {
    #[error("TS-S2-201 lỗi Media Foundation: {0}")]
    Mf(#[from] windows::core::Error),
    #[error("TS-S2-202 thiếu đối tượng MF: {0}")]
    Missing(&'static str),
    #[error("TS-S2-203 lỗi ghi tệp: {0}")]
    Io(#[from] std::io::Error),
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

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
            y_plane[row * w + col] = rgb_to_yuv(r, g, b).0;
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
    let buffer: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(size) }?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut ptr, None, None) }?;
    let slice = unsafe { std::slice::from_raw_parts_mut(ptr, size as usize) };
    fill_nv12(slice, frame);
    unsafe {
        buffer.Unlock()?;
        buffer.SetCurrentLength(size)?;
    }
    let sample: IMFSample = unsafe { MFCreateSample() }?;
    unsafe {
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime((frame as i64) * (HNS / fps as i64))?;
        sample.SetSampleDuration(HNS / fps as i64)?;
    }
    Ok(sample)
}

fn run(hardware: bool, frames: u32, fps: u32, path: &str) -> Result<f64, ProbeError> {
    let mut attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs, 3) }.map_err(ProbeError::Mf)?;
    let attrs = attrs.ok_or(ProbeError::Missing("IMFAttributes"))?;
    unsafe {
        attrs.SetUINT32(
            &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
            u32::from(hardware),
        )?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
    }

    let wide = to_wide(path);
    let writer: IMFSinkWriter =
        unsafe { MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, Some(&attrs)) }
            .map_err(ProbeError::Mf)?;

    let out_type = unsafe { MFCreateMediaType() }.map_err(ProbeError::Mf)?;
    unsafe {
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, BITRATE)?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(WIDTH, HEIGHT))?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
    }
    let stream = unsafe { writer.AddStream(&out_type) }.map_err(ProbeError::Mf)?;

    let in_type = unsafe { MFCreateMediaType() }.map_err(ProbeError::Mf)?;
    unsafe {
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(WIDTH, HEIGHT))?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        in_type.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
    }
    unsafe { writer.SetInputMediaType(stream, &in_type, None) }.map_err(ProbeError::Mf)?;
    unsafe { writer.BeginWriting() }.map_err(ProbeError::Mf)?;

    let started = Instant::now();
    for frame in 0..frames {
        let sample = make_sample(frame, fps).map_err(ProbeError::Mf)?;
        unsafe { writer.WriteSample(stream, &sample) }.map_err(ProbeError::Mf)?;
    }
    unsafe { writer.Finalize() }.map_err(ProbeError::Mf)?;
    let secs = started.elapsed().as_secs_f64();
    Ok(frames as f64 / secs)
}

fn run_one(hardware: bool, frames: u32, fps: u32) -> Result<(), ProbeError> {
    let path = if hardware {
        "twinscreen-hw.mp4"
    } else {
        "twinscreen-sw.mp4"
    };
    let full = format!("E:\\TwinScreen\\spikes\\s2-hwprobe\\{path}");
    let fps_measured = run(hardware, frames, fps, &full)?;
    println!(
        "hw={hardware}: {frames} khung trong {:.2} s → {:.1} khung/s ({path})",
        frames as f64 / fps_measured,
        fps_measured
    );
    Ok(())
}

fn main_impl() -> Result<(), ProbeError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let frames: u32 = args.first().and_then(|s| s.parse().ok()).unwrap_or(300);
    let fps: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let _ignored = args.get(2);

    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(ProbeError::Mf)?;
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(ProbeError::Mf)?;

    println!("=== SinkWriter H.264 NV12 {WIDTH}x{HEIGHT}@{fps}, {frames} khung ===");
    run_one(true, frames, fps)?;
    run_one(false, frames, fps)?;

    unsafe { MFShutdown() }.ok();
    Ok(())
}

fn main() -> ExitCode {
    match main_impl() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("LỖI: {e}");
            ExitCode::FAILURE
        }
    }
}
