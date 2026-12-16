//! Mã hoá H.264 qua Media Foundation MFT (đường đồng bộ, phần mềm).
//!
//! Lưu ý: D011 yêu cầu đường chính là MFT bất đồng bộ + ưu tiên phần cứng + input GPU.
//! Triển khai này là bước an toàn đã chứng minh (spike S2): MFT phần mềm đồng bộ,
//! input NV12 CPU. Đường async/GPU sẽ thay thế ở bước tiếp theo.

use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncVideoEncodeQP, CODECAPI_AVEncVideoForceKeyFrame,
    CODECAPI_AVEncVideoMaxNumRefFrame, ICodecAPI, IMFActivate, IMFMediaType, IMFSample,
    IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_LOW_LATENCY, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_VERSION, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, eAVEncCommonRateControlMode_GlobalLowDelayVBR,
    eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

use crate::traits::{
    BackendError, BackendResult, EncodeBackend, EncodedPacket, FramePayload, VideoFrame,
};

const HNS_PER_SEC: i64 = 10_000_000;

pub struct MfH264Encoder {
    transform: IMFTransform,
    fps: u32,
    frame_index: u32,
    provides_samples: bool,
    out_capacity: u32,
}

impl MfH264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> BackendResult<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| BackendError::Message(format!("TS-ENC-001 COM: {e}")))?;
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-002 MFStartup: {e}")))?;

        let transform = find_software_encoder()?;

        // Thuộc tính trễ thấp đặt trực tiếp trên transform TRƯỚC khi cấu hình
        // định dạng đầu vào/ra (thứ tự Media Foundation yêu cầu).
        let r_tattr =
            match transform.cast::<windows::Win32::Media::MediaFoundation::IMFAttributes>() {
                Ok(attrs) => unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) },
                Err(e) => Err(e),
            };
        if let Ok(codec) = transform.cast::<ICodecAPI>() {
            let var_ll = VARIANT::from(true);
            let r_ll = unsafe { codec.SetValue(&CODECAPI_AVEncCommonLowLatency, &var_ll) };
            let var_ref = VARIANT::from(1i32);
            let r_ref = unsafe { codec.SetValue(&CODECAPI_AVEncVideoMaxNumRefFrame, &var_ref) };
            use std::io::Write;
            let path = std::env::temp_dir().join("TwinScreen-enc.log");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
            {
                let _ = writeln!(
                    f,
                    "pre-type tattr={r_tattr:?} lowlatency={r_ll:?} ref={r_ref:?}"
                );
            }
        }

        let out_type = make_output_type(width, height, fps, bitrate_bps)?;
        unsafe { transform.SetOutputType(0, &out_type, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-010 SetOutputType: {e}")))?;
        let in_type = make_input_type(width, height, fps)?;
        unsafe { transform.SetInputType(0, &in_type, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-011 SetInputType: {e}")))?;

        let info = unsafe { transform.GetOutputStreamInfo(0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-012 GetOutputStreamInfo: {e}")))?;
        let provides_samples = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let out_capacity = info.cbSize.max(1 << 20);

        // Siết QP để chữ trên màn hình rõ nét thay vì mờ nhòe.
        if let Ok(codec) = transform.cast::<ICodecAPI>() {
            let var_qp = VARIANT::from(30i32);
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoEncodeQP, &var_qp) };
        }
        // Giảm độ trễ đệm của bộ nén: chỉ 1 khung tham chiếu.
        if let Ok(codec) = transform.cast::<ICodecAPI>() {
            let var = VARIANT::from(1i32);
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoMaxNumRefFrame, &var) };
        }
        // Chế độ trễ thấp toàn cục: tắt B-frame + thứ tự hiển thị ngược, GlobalLowDelayVBR
        // bám bitrate theo thời gian thực mà không tích lũy độ trễ như CBR đệm dài.
        if let Ok(codec) = transform.cast::<ICodecAPI>() {
            let var_ll = VARIANT::from(true);
            let r_ll = unsafe { codec.SetValue(&CODECAPI_AVEncCommonLowLatency, &var_ll) };
            let var_rc = VARIANT::from(eAVEncCommonRateControlMode_GlobalLowDelayVBR.0);
            let r_rc = unsafe { codec.SetValue(&CODECAPI_AVEncCommonRateControlMode, &var_rc) };
            let var_cbr = VARIANT::from(0i32);
            let r_cbr = unsafe { codec.SetValue(&CODECAPI_AVEncCommonRateControlMode, &var_cbr) };
            use std::io::Write;
            let path = std::env::temp_dir().join("TwinScreen-enc.log");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
            {
                let _ = writeln!(f, "lowlatency={r_ll:?} lowdelayvbr={r_rc:?} cbr={r_cbr:?}");
            }
        }
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-013 BEGIN_STREAMING: {e}")))?;
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-014 START_OF_STREAM: {e}")))?;

        Ok(Self {
            transform,
            fps,
            frame_index: 0,
            provides_samples,
            out_capacity,
        })
    }

    fn sample_from_nv12(&mut self, nv12: &[u8]) -> BackendResult<IMFSample> {
        let len = u32::try_from(nv12.len())
            .map_err(|_| BackendError::Message("TS-ENC-020 frame quá lớn".into()))?;
        let buffer = unsafe { MFCreateMemoryBuffer(len) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-020 buffer: {e}")))?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        unsafe { buffer.Lock(&mut ptr, None, None) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-021 lock: {e}")))?;
        unsafe { std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len()) };
        unsafe { buffer.Unlock() }
            .map_err(|e| BackendError::Message(format!("TS-ENC-022 unlock: {e}")))?;
        unsafe { buffer.SetCurrentLength(len) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-023 len: {e}")))?;
        let sample = unsafe { MFCreateSample() }
            .map_err(|e| BackendError::Message(format!("TS-ENC-024 sample: {e}")))?;
        unsafe { sample.AddBuffer(&buffer) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-025 AddBuffer: {e}")))?;
        let ts = (i64::from(self.frame_index)) * (HNS_PER_SEC / i64::from(self.fps.max(1)));
        unsafe { sample.SetSampleTime(ts) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-026 time: {e}")))?;
        unsafe { sample.SetSampleDuration(HNS_PER_SEC / i64::from(self.fps.max(1))) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-027 dur: {e}")))?;
        Ok(sample)
    }

    fn drain_output(&self) -> BackendResult<Vec<Vec<u8>>> {
        let mut out_bytes = Vec::new();
        loop {
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if !self.provides_samples {
                let ob = unsafe { MFCreateMemoryBuffer(self.out_capacity) }
                    .map_err(|e| BackendError::Message(format!("TS-ENC-030 out buf: {e}")))?;
                let os = unsafe { MFCreateSample() }
                    .map_err(|e| BackendError::Message(format!("TS-ENC-031 out sample: {e}")))?;
                unsafe { os.AddBuffer(&ob) }
                    .map_err(|e| BackendError::Message(format!("TS-ENC-032 add: {e}")))?;
                out.pSample = std::mem::ManuallyDrop::new(Some(os));
            }
            let mut status = 0u32;
            let res = unsafe {
                self.transform
                    .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status)
            };
            match res {
                Ok(()) => {
                    if let Some(s) = out.pSample.as_ref() {
                        out_bytes.push(sample_to_vec(s)?);
                    }
                    let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    drop(taken);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    drop(taken);
                    break;
                }
                Err(e) => {
                    let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    drop(taken);
                    return Err(BackendError::Message(format!(
                        "TS-ENC-033 ProcessOutput: {e}"
                    )));
                }
            }
        }
        Ok(out_bytes)
    }
}

impl EncodeBackend for MfH264Encoder {
    fn encode(&mut self, frame: &VideoFrame) -> BackendResult<Option<EncodedPacket>> {
        let FramePayload::Cpu(nv12) = &frame.payload else {
            return Err(BackendError::Message(
                "TS-ENC-040 encoder hiện chỉ nhận NV12 CPU (đường GPU async sẽ bổ sung)".into(),
            ));
        };
        if frame.meta.keyframe {
            self.force_keyframe();
        }
        let sample = self.sample_from_nv12(nv12)?;
        unsafe { self.transform.ProcessInput(0, &sample, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-041 ProcessInput: {e}")))?;
        let mut chunks = self.drain_output()?;
        self.frame_index = self.frame_index.saturating_add(1);
        if chunks.is_empty() {
            return Ok(None);
        }
        // Gộp access unit (thường 1 chunk) thành 1 packet.
        let bytes = if chunks.len() == 1 {
            chunks.pop().unwrap_or_default()
        } else {
            let mut all = Vec::new();
            for c in chunks {
                all.extend_from_slice(&c);
            }
            all
        };
        Ok(Some(EncodedPacket {
            meta: frame.meta,
            bytes,
        }))
    }

    fn force_keyframe(&mut self) {
        if let Ok(codec) = self.transform.cast::<ICodecAPI>() {
            let var = VARIANT::default();
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var) };
        }
    }
}

impl Drop for MfH264Encoder {
    fn drop(&mut self) {
        let _ = unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) };
        unsafe { MFShutdown() }.ok();
    }
}

fn find_software_encoder() -> BackendResult<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);
    let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            Some(&input),
            Some(&output),
            &mut raw,
            &mut count,
        )
    }
    .map_err(|e| BackendError::Message(format!("TS-ENC-003 MFTEnumEx: {e}")))?;
    if raw.is_null() || count == 0 {
        return Err(BackendError::Message(
            "TS-ENC-004 không tìm thấy MFT H.264 phần mềm".into(),
        ));
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
    let first = slice.iter().find_map(|a| a.clone());
    for item in slice.iter_mut() {
        *item = None;
    }
    unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
    let activate = first.ok_or_else(|| BackendError::Message("TS-ENC-004 activate rỗng".into()))?;
    // Đặt MF_LOW_LATENCY ngay trên activate trước khi tạo transform (đường được
    // tài liệu MF khuyến nghị cho MFT encoder phần cứng/phần mềm).
    let r_attr = unsafe { activate.SetUINT32(&MF_LOW_LATENCY, 1) };
    {
        use std::io::Write;
        let path = std::env::temp_dir().join("TwinScreen-enc.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
        {
            let _ = writeln!(f, "activate MF_LOW_LATENCY={r_attr:?}");
        }
    }
    let transform: IMFTransform = unsafe { activate.ActivateObject() }
        .map_err(|e| BackendError::Message(format!("TS-ENC-005 ActivateObject: {e}")))?;
    Ok(transform)
}

fn make_output_type(
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
) -> BackendResult<IMFMediaType> {
    let t = unsafe { MFCreateMediaType() }
        .map_err(|e| BackendError::Message(format!("TS-ENC-006 media type: {e}")))?;
    unsafe {
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 major: {e}")))?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 subtype: {e}")))?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 bitrate: {e}")))?;
        t.SetUINT32(&MF_LOW_LATENCY, 1)
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 lowlatency: {e}")))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 interlace: {e}")))?;
        t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 profile: {e}")))?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32(width, height))
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 size: {e}")))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack_u32(fps, 1))
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 fps: {e}")))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32(1, 1))
            .map_err(|e| BackendError::Message(format!("TS-ENC-006 par: {e}")))?;
    }
    Ok(t)
}

fn make_input_type(width: u32, height: u32, fps: u32) -> BackendResult<IMFMediaType> {
    let t = unsafe { MFCreateMediaType() }
        .map_err(|e| BackendError::Message(format!("TS-ENC-007 media type: {e}")))?;
    unsafe {
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| BackendError::Message(format!("TS-ENC-007 major: {e}")))?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(|e| BackendError::Message(format!("TS-ENC-007 subtype: {e}")))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| BackendError::Message(format!("TS-ENC-007 interlace: {e}")))?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32(width, height))
            .map_err(|e| BackendError::Message(format!("TS-ENC-007 size: {e}")))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack_u32(fps, 1))
            .map_err(|e| BackendError::Message(format!("TS-ENC-007 fps: {e}")))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32(1, 1))
            .map_err(|e| BackendError::Message(format!("TS-ENC-007 par: {e}")))?;
        t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)
            .map_err(|e| BackendError::Message(format!("TS-ENC-007 indep: {e}")))?;
        let _ = t.SetUINT32(&MF_LOW_LATENCY, 1);
    }
    Ok(t)
}

fn sample_to_vec(sample: &IMFSample) -> BackendResult<Vec<u8>> {
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| BackendError::Message(format!("TS-ENC-050 contiguous: {e}")))?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    unsafe { buffer.Lock(&mut ptr, None, Some(&mut len)) }
        .map_err(|e| BackendError::Message(format!("TS-ENC-051 lock: {e}")))?;
    let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let out = slice.to_vec();
    unsafe { buffer.Unlock() }
        .map_err(|e| BackendError::Message(format!("TS-ENC-052 unlock: {e}")))?;
    Ok(out)
}

fn pack_u32(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

#[cfg(test)]
mod diag_encoders {
    use super::*;
    use windows::Win32::Media::MediaFoundation::{
        MF_TRANSFORM_ASYNC, MFT_CATEGORY_VIDEO_DECODER, MFT_FRIENDLY_NAME_Attribute,
    };

    #[test]
    #[ignore = "diagnostic enumerates MFT encoders"]
    fn diag_list_encoders() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        // Liệt kê cả decoder H.264.
        {
            let input_dec = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_H264,
            };
            let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count: u32 = 0;
            let r = unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_DECODER,
                    MFT_ENUM_FLAG(MFT_ENUM_FLAG_SORTANDFILTER.0),
                    Some(&input_dec),
                    None,
                    &mut raw,
                    &mut count,
                )
            };
            eprintln!("decoders result={r:?} count={count}");
            if !raw.is_null() && count > 0 {
                let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
                for a in slice.iter().flatten() {
                    let mut pw = windows::core::PWSTR::null();
                    let mut len: u32 = 0;
                    let name = match unsafe {
                        a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pw, &mut len)
                    } {
                        Ok(()) => unsafe {
                            let s = pw.to_string().unwrap_or_default();
                            windows::Win32::System::Com::CoTaskMemFree(Some(
                                pw.as_ptr() as *const core::ffi::c_void
                            ));
                            s
                        },
                        Err(_) => String::new(),
                    };
                    let is_async = unsafe { a.GetUINT32(&MF_TRANSFORM_ASYNC) }
                        .map(|v| v != 0)
                        .unwrap_or(false);
                    eprintln!("  decoder async={is_async} name={name}");
                }
                for item in slice.iter_mut() {
                    *item = None;
                }
                unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
            }
        }
        for sync in [true, false] {
            let mut flags_val = MFT_ENUM_FLAG_SORTANDFILTER.0;
            if sync {
                flags_val |= MFT_ENUM_FLAG_SYNCMFT.0;
            }
            let flags = MFT_ENUM_FLAG(flags_val);
            let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count: u32 = 0;
            let r = unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    Some(&input),
                    Some(&output),
                    &mut raw,
                    &mut count,
                )
            };
            eprintln!("sync={sync} result={r:?} count={count}");
            if !raw.is_null() && count > 0 {
                let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
                for a in slice.iter().flatten() {
                    let name = unsafe {
                        let mut pw = windows::core::PWSTR::null();
                        let mut len: u32 = 0;
                        match a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pw, &mut len)
                        {
                            Ok(()) => {
                                let s = pw.to_string().unwrap_or_default();
                                windows::Win32::System::Com::CoTaskMemFree(Some(
                                    pw.as_ptr() as *const core::ffi::c_void
                                ));
                                s
                            }
                            Err(_) => String::new(),
                        }
                    };
                    let is_async = unsafe { a.GetUINT32(&MF_TRANSFORM_ASYNC) }
                        .map(|v| v != 0)
                        .unwrap_or(false);
                    eprintln!("  sync={sync} async={is_async} name={name}");
                }
                for item in slice.iter_mut() {
                    *item = None;
                }
                unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
            }
        }
    }
}
