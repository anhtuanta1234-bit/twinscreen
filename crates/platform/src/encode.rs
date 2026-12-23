//! Mã hoá H.264 qua Media Foundation MFT (đường đồng bộ, phần mềm).
//!
//! Lưu ý: D011 yêu cầu đường chính là MFT bất đồng bộ + ưu tiên phần cứng + input GPU.
//! Triển khai này là bước an toàn đã chứng minh (spike S2): MFT phần mềm đồng bộ,
//! input NV12 CPU. Đường async/GPU sẽ thay thế ở bước tiếp theo.

use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncVideoEncodeQP, CODECAPI_AVEncVideoForceKeyFrame,
    CODECAPI_AVEncVideoMaxNumRefFrame, CODECAPI_AVEncVideoMaxQP, ICodecAPI, IMFActivate,
    IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_LOW_LATENCY, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_ASYNCMFT,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    eAVEncCommonRateControlMode_GlobalLowDelayVBR, eAVEncH264VProfile_High,
    eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

use crate::traits::{
    BackendError, BackendResult, EncodeBackend, EncodedPacket, FrameMeta, FramePayload, VideoFrame,
};

const HNS_PER_SEC: i64 = 10_000_000;

/// Giới hạn QP tối đa theo bitrate mục tiêu cho bộ nén phần cứng (H.264
/// 0–51, càng nhỏ càng nét). Mặc định driver để 51 nên vùng chuyển động/chi
/// tiết mịn dễ bị khối vuông nhòe. Hồ sơ càng nhiều bitrate thì siết QP càng
/// thấp; khi bộ điều tiết hạ bitrate vì WiFi yếu, nới QP theo mức mới để không
/// vượt trần băng thông gây mất gói. Hàm thuần để test được.
fn max_qp_for_bitrate(bitrate_bps: u32) -> u32 {
    if bitrate_bps >= 12_000_000 {
        30
    } else if bitrate_bps >= 6_000_000 {
        34
    } else if bitrate_bps >= 3_000_000 {
        38
    } else {
        42
    }
}

/// Áp cấu hình chất lượng cho MFT phần cứng: ưu tiên chất lượng hơn tốc độ
/// (`QualityVsSpeed=70`, đo trên QuickSync: mặc định 50, đọc lại đúng 70) và
/// trần QP theo bitrate (`AVEncVideoMaxQP`, đo được driver nhận và đọc lại).
/// Thuộc tính nào driver không hỗ trợ thì bỏ qua, không làm hỏng phiên nén;
/// nếu đặt trần QP mới lỗi thì trả về mức mặc định 51 để không kẹt trần cũ.
fn apply_hw_quality(codec: &ICodecAPI, bitrate_bps: u32) {
    let q = VARIANT::from(70u32);
    let _ = unsafe { codec.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &q) };
    let max_qp = VARIANT::from(max_qp_for_bitrate(bitrate_bps));
    if unsafe { codec.SetValue(&CODECAPI_AVEncVideoMaxQP, &max_qp) }.is_err() {
        let default_qp = VARIANT::from(51u32);
        let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoMaxQP, &default_qp) };
    }
}

/// Đổi bitrate mục tiêu của MFT H.264 đang chạy (dùng cho điều tiết theo
/// phản hồi máy nhận). Không dựng lại bộ nén nên không gây nháy/IDR thừa.
fn set_mft_bitrate(transform: &IMFTransform, bitrate_bps: u32) -> BackendResult<()> {
    let codec = transform
        .cast::<ICodecAPI>()
        .map_err(|e| BackendError::Message(format!("TS-ENC-140 ICodecAPI: {e}")))?;
    let var = VARIANT::from(bitrate_bps);
    unsafe { codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var) }
        .map_err(|e| BackendError::Message(format!("TS-ENC-141 MeanBitRate: {e}")))
}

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

        // Siết QP để chữ trên màn hình rõ nét thay vì mờ nhòe (đường phần mềm
        // dự phòng; đường phần cứng chỉnh trong `apply_hw_quality`).
        if let Ok(codec) = transform.cast::<ICodecAPI>() {
            let var_qp = VARIANT::from(24i32);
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

    /// Đổi bitrate mục tiêu khi phiên đang chạy.
    pub fn set_bitrate(&self, bitrate_bps: u32) -> BackendResult<()> {
        set_mft_bitrate(&self.transform, bitrate_bps)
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

/// Nhận diện NAL IDR (kiểu 5) trong dữ liệu H.264 để đặt cờ keyframe đáng tin cậy.
///
/// Trước đây `HwH264Encoder` chỉ dựa vào thuộc tính `MFSampleExtension_CleanPoint`
/// của mẫu đầu ra; một số driver (QuickSync trên Iris Xe) không gắn thuộc tính này
/// (hoặc bằng 0), nên cờ keyframe bị ghi đè thành false dù khung thực sự là IDR. Máy
/// nhận khi đang chờ IDR sẽ bỏ qua mọi khung đó và gửi `TKRQ` mãi mãi. Quét chính
/// bitstream (Annex B, dự phòng AVCC) cho kết quả không phụ thuộc driver.
pub fn h264_contains_idr(bytes: &[u8]) -> bool {
    // Annex B: start code 00 00 01 hoặc 00 00 00 01 rồi tới header NAL.
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        let nal_pos = if bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 1 {
            Some(i + 3)
        } else if i + 4 < bytes.len()
            && bytes[i] == 0
            && bytes[i + 1] == 0
            && bytes[i + 2] == 0
            && bytes[i + 3] == 1
        {
            Some(i + 4)
        } else {
            None
        };
        if let Some(p) = nal_pos {
            if p < bytes.len() && (bytes[p] & 0x1F) == 5 {
                return true;
            }
            i = p + 1;
        } else {
            i += 1;
        }
    }
    // Dự phòng AVCC: chuỗi [độ dài 4 byte big-endian][NAL]...
    let mut j = 0usize;
    while j + 4 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[j], bytes[j + 1], bytes[j + 2], bytes[j + 3]]) as usize;
        if len == 0 || j + 4 + len > bytes.len() {
            return false;
        }
        if (bytes[j + 4] & 0x1F) == 5 {
            return true;
        }
        j += 4 + len;
    }
    false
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
        let mut meta = frame.meta;
        if h264_contains_idr(&bytes) {
            meta.keyframe = true;
        }
        Ok(Some(EncodedPacket { meta, bytes }))
    }

    fn force_keyframe(&mut self) {
        if let Ok(codec) = self.transform.cast::<ICodecAPI>() {
            // CODECAPI_AVEncVideoForceKeyFrame cần VARIANT mang giá trị TRUE.
            // Trước đây truyền VARIANT rỗng (VT_EMPTY) nên SetValue trả
            // E_INVALIDARG (0x80070057) và mọi yêu cầu TKRQ của máy nhận đều bị
            // bỏ qua (đo được 1968 lần xin IDR trong một phiên: hình đứng vì chỉ
            // nhận P-frame, mạng bị bão gói TKRQ). Đo thật trên QuickSync (Iris
            // Xe, Win11): VT_BOOL=1 trả Ok nhưng KHÔNG phát IDR; chỉ VT_UI4=1
            // mới thực sự phát IDR ở khung kế tiếp. Vì vậy dùng VT_UI4 = 1.
            let var = VARIANT::from(1u32);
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
    make_output_type_profile(width, height, fps, bitrate_bps, eAVEncH264VProfile_Main)
}

fn make_output_type_profile(
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    profile: windows::Win32::Media::MediaFoundation::eAVEncH264VProfile,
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
        t.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.0 as u32)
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

// ---------------------------------------------------------------------------
// Đường mã hoá phần cứng (QuickSync/NVENC/AMF) qua MFT bất đồng bộ.
// ---------------------------------------------------------------------------

/// Bộ mã hoá H.264 phần cứng của Media Foundation.
///
/// MFT phần cứng là MFT *bất đồng bộ*: chỉ được đưa khung vào khi MFT phát
/// `METransformNeedInput` và chỉ được lấy gói ra khi MFT phát
/// `METransformHaveOutput`. Vì vậy lớp này không tự chặn theo từng khung; nó
/// được điều khiển bởi `HwEncodeWorker` ở một luồng riêng, còn luồng gửi hình
/// không bao giờ phải chờ bộ nén (nhờ đó không tăng độ trễ).
pub struct HwH264Encoder {
    transform: IMFTransform,
    generator: IMFMediaEventGenerator,
    fps: u32,
    frame_index: u32,
    provides_samples: bool,
    out_capacity: u32,
    need_input: bool,
    pending: std::collections::VecDeque<EncodedPacket>,
    sent_meta: std::collections::VecDeque<FrameMeta>,
}

impl HwH264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> BackendResult<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| BackendError::Message(format!("TS-ENC-101 COM: {e}")))?;
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-102 MFStartup: {e}")))?;

        let transform = find_hardware_encoder()?;

        // Hồ sơ High (8x8 transform + lượng tử hoá tốt hơn Main) giữ chữ và chi
        // tiết mịn nét hơn ở cùng bitrate; đã đo QuickSync trên máy phát triển
        // nhận High. Driver không nhận thì lùi về Main như cũ, không mất hình.
        let high_type =
            make_output_type_profile(width, height, fps, bitrate_bps, eAVEncH264VProfile_High)?;
        if unsafe { transform.SetOutputType(0, &high_type, 0) }.is_err() {
            let out_type = make_output_type(width, height, fps, bitrate_bps)?;
            unsafe { transform.SetOutputType(0, &out_type, 0) }
                .map_err(|e| BackendError::Message(format!("TS-ENC-110 SetOutputType: {e}")))?;
        }
        let in_type = make_input_type(width, height, fps)?;
        unsafe { transform.SetInputType(0, &in_type, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-111 SetInputType: {e}")))?;

        let info = unsafe { transform.GetOutputStreamInfo(0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-112 GetOutputStreamInfo: {e}")))?;
        let provides_samples = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let out_capacity = info.cbSize.max(1 << 20);

        // Trễ thấp cho bộ nén phần cứng: 1 khung vào -> 1 gói ra, không B-frame.
        if let Ok(codec) = transform.cast::<ICodecAPI>() {
            use windows::Win32::Media::MediaFoundation::{
                CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncVideoMaxNumRefFrame,
            };
            let ll = VARIANT::from(true);
            let bp = VARIANT::from(0i32);
            let rf = VARIANT::from(1i32);
            let rc = VARIANT::from(eAVEncCommonRateControlMode_GlobalLowDelayVBR.0);
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncCommonLowLatency, &ll) };
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &bp) };
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoMaxNumRefFrame, &rf) };
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc) };
            // Chất lượng nét hơn ở cùng bitrate (xem `apply_hw_quality`).
            apply_hw_quality(&codec, bitrate_bps);
        }
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-113 BEGIN_STREAMING: {e}")))?;
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-114 START_OF_STREAM: {e}")))?;

        let generator: IMFMediaEventGenerator = transform
            .cast()
            .map_err(|e| BackendError::Message(format!("TS-ENC-115 event generator: {e}")))?;

        Ok(Self {
            transform,
            generator,
            fps: fps.max(1),
            frame_index: 0,
            provides_samples,
            out_capacity,
            need_input: false,
            pending: std::collections::VecDeque::new(),
            sent_meta: std::collections::VecDeque::new(),
        })
    }

    /// Đổi bitrate mục tiêu của bộ nén phần cứng đang chạy (kèm trần QP mới
    /// theo bitrate để lúc WiFi yếu không bị ép nét quá mức gây tràn gói).
    pub fn set_bitrate(&self, bitrate_bps: u32) -> BackendResult<()> {
        set_mft_bitrate(&self.transform, bitrate_bps)?;
        if let Ok(codec) = self.transform.cast::<ICodecAPI>() {
            apply_hw_quality(&codec, bitrate_bps);
        }
        Ok(())
    }

    /// Đọc các sự kiện đang có. Chờ tối đa `wait_ms` nếu chưa có sự kiện nào.
    pub fn poll(&mut self, wait_ms: u64) -> BackendResult<()> {
        use windows::Win32::Media::MediaFoundation::{
            METransformHaveOutput, METransformNeedInput, MF_E_NO_EVENTS_AVAILABLE,
            MF_EVENT_FLAG_NO_WAIT,
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
        loop {
            let mut any = false;
            loop {
                match unsafe { self.generator.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(event) => {
                        any = true;
                        let ty = unsafe { event.GetType() }.map_err(|e| {
                            BackendError::Message(format!("TS-ENC-120 GetType: {e}"))
                        })?;
                        if ty == METransformNeedInput.0 as u32 {
                            self.need_input = true;
                        } else if ty == METransformHaveOutput.0 as u32 {
                            self.take_output_from_transform()?;
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(e) => {
                        return Err(BackendError::Message(format!("TS-ENC-121 GetEvent: {e}")));
                    }
                }
            }
            if any || std::time::Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    pub fn wants_input(&self) -> bool {
        self.need_input
    }

    /// Bộ nén còn khung đã nhận mà chưa trả gói ra (còn việc phải chờ).
    /// Dùng để luồng nén biết lúc nào được ngủ chờ khung mới thay vì thức
    /// liên tục mỗi mili giây khi màn hình đứng yên.
    pub fn has_pending_output(&self) -> bool {
        !self.sent_meta.is_empty() || !self.pending.is_empty()
    }

    pub fn take_output(&mut self) -> Option<EncodedPacket> {
        self.pending.pop_front()
    }

    /// Đưa một khung NV12 vào bộ nén (chỉ gọi khi `wants_input()`).
    pub fn submit(&mut self, meta: FrameMeta, nv12: &[u8]) -> BackendResult<()> {
        if meta.keyframe {
            self.force_keyframe();
        }
        let sample = make_nv12_sample(nv12, self.frame_index, self.fps)?;
        unsafe { self.transform.ProcessInput(0, &sample, 0) }
            .map_err(|e| BackendError::Message(format!("TS-ENC-122 ProcessInput: {e}")))?;
        self.need_input = false;
        self.frame_index = self.frame_index.saturating_add(1);
        self.sent_meta.push_back(meta);
        Ok(())
    }

    fn take_output_from_transform(&mut self) -> BackendResult<()> {
        use windows::Win32::Media::MediaFoundation::{
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        };
        let mut out = MFT_OUTPUT_DATA_BUFFER::default();
        if !self.provides_samples {
            let ob = unsafe { MFCreateMemoryBuffer(self.out_capacity) }
                .map_err(|e| BackendError::Message(format!("TS-ENC-130 out buf: {e}")))?;
            let os = unsafe { MFCreateSample() }
                .map_err(|e| BackendError::Message(format!("TS-ENC-131 out sample: {e}")))?;
            unsafe { os.AddBuffer(&ob) }.ok();
            out.pSample = std::mem::ManuallyDrop::new(Some(os));
        }
        let mut status = 0u32;
        let res = unsafe {
            self.transform
                .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status)
        };
        let sample = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
        match res {
            Ok(()) => {
                let mut meta = self.sent_meta.pop_front().unwrap_or_default();
                if let Some(s) = &sample {
                    let bytes = sample_to_vec(s)?;
                    if let Ok(clean) = unsafe {
                        s.GetUINT32(
                            &windows::Win32::Media::MediaFoundation::MFSampleExtension_CleanPoint,
                        )
                    } {
                        meta.keyframe = clean != 0;
                    }
                    // Không tin riêng CleanPoint (có driver không gắn thuộc tính này):
                    // thấy NAL IDR thật trong bitstream thì chắc chắn là keyframe.
                    if h264_contains_idr(&bytes) {
                        meta.keyframe = true;
                    }
                    self.pending.push_back(EncodedPacket { meta, bytes });
                }
                drop(sample);
                Ok(())
            }
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                drop(sample);
                // Bộ nén phần cứng đổi định dạng đầu ra ở gói đầu: lấy kiểu khả dụng.
                if let Ok(t) = unsafe { self.transform.GetOutputAvailableType(0, 0) } {
                    let _ = unsafe { self.transform.SetOutputType(0, &t, 0) };
                }
                Ok(())
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                drop(sample);
                Ok(())
            }
            Err(e) => {
                drop(sample);
                Err(BackendError::Message(format!(
                    "TS-ENC-132 ProcessOutput: {e}"
                )))
            }
        }
    }

    fn force_keyframe(&mut self) {
        if let Ok(codec) = self.transform.cast::<ICodecAPI>() {
            // CODECAPI_AVEncVideoForceKeyFrame cần VARIANT mang giá trị TRUE.
            // Trước đây truyền VARIANT rỗng (VT_EMPTY) nên SetValue trả
            // E_INVALIDARG (0x80070057) và mọi yêu cầu TKRQ của máy nhận đều bị
            // bỏ qua (đo được 1968 lần xin IDR trong một phiên: hình đứng vì chỉ
            // nhận P-frame, mạng bị bão gói TKRQ). Đo thật trên QuickSync (Iris
            // Xe, Win11): VT_BOOL=1 trả Ok nhưng KHÔNG phát IDR; chỉ VT_UI4=1
            // mới thực sự phát IDR ở khung kế tiếp. Vì vậy dùng VT_UI4 = 1.
            let var = VARIANT::from(1u32);
            let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var) };
        }
    }
}

impl Drop for HwH264Encoder {
    fn drop(&mut self) {
        let _ = unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)
        };
        let _ = unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
        unsafe { MFShutdown() }.ok();
    }
}

fn make_nv12_sample(nv12: &[u8], index: u32, fps: u32) -> BackendResult<IMFSample> {
    let len = u32::try_from(nv12.len())
        .map_err(|_| BackendError::Message("TS-ENC-140 frame quá lớn".into()))?;
    let buffer = unsafe { MFCreateMemoryBuffer(len) }
        .map_err(|e| BackendError::Message(format!("TS-ENC-140 buffer: {e}")))?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut ptr, None, None) }
        .map_err(|e| BackendError::Message(format!("TS-ENC-141 lock: {e}")))?;
    unsafe { std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len()) };
    unsafe { buffer.Unlock() }.ok();
    unsafe { buffer.SetCurrentLength(len) }.ok();
    let sample = unsafe { MFCreateSample() }
        .map_err(|e| BackendError::Message(format!("TS-ENC-142 sample: {e}")))?;
    unsafe { sample.AddBuffer(&buffer) }.ok();
    let dur = HNS_PER_SEC / i64::from(fps.max(1));
    unsafe { sample.SetSampleTime(i64::from(index) * dur) }.ok();
    unsafe { sample.SetSampleDuration(dur) }.ok();
    Ok(sample)
}

fn find_hardware_encoder() -> BackendResult<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let flags = MFT_ENUM_FLAG(
        MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_ASYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
    );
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
    .map_err(|e| BackendError::Message(format!("TS-ENC-150 MFTEnumEx: {e}")))?;
    if raw.is_null() || count == 0 {
        return Err(BackendError::Message(
            "TS-ENC-151 không có bộ nén H.264 phần cứng".into(),
        ));
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
    let first = slice.iter().find_map(|a| a.clone());
    for item in slice.iter_mut() {
        *item = None;
    }
    unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
    let activate = first.ok_or_else(|| BackendError::Message("TS-ENC-151 activate rỗng".into()))?;
    // MFT phần cứng bị khoá chế độ async cho tới khi mở khoá trên activate.
    unsafe { activate.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) }
        .map_err(|e| BackendError::Message(format!("TS-ENC-152 async unlock: {e}")))?;
    let transform: IMFTransform = unsafe { activate.ActivateObject() }
        .map_err(|e| BackendError::Message(format!("TS-ENC-153 ActivateObject: {e}")))?;
    // Một số driver chỉ chấp nhận mở khoá trên chính transform.
    if let Ok(attrs) = unsafe { transform.GetAttributes() } {
        let _ = unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) };
    }
    Ok(transform)
}

/// Luồng mã hoá phần cứng: nhận khung mới nhất, trả gói đã nén.
///
/// Chỉ giữ tối đa 2 khung chờ. Nếu bộ nén chậm hơn nhịp chụp thì khung cũ bị
/// bỏ (giảm tải, giữ độ trễ thấp) thay vì dồn hàng đợi làm hình bị trễ.
pub struct HwEncodeWorker {
    tx: std::sync::mpsc::SyncSender<(FrameMeta, Vec<u8>)>,
    rx: std::sync::mpsc::Receiver<EncodedPacket>,
    recycle: std::sync::mpsc::Receiver<Vec<u8>>,
    free: Vec<Vec<u8>>,
    /// Đã có yêu cầu IDR nhưng khung mang cờ đó chưa vào được hàng đợi: giữ lại
    /// để khung kế tiếp phát IDR thay vì mất yêu cầu.
    pending_keyframe: bool,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Bitrate mục tiêu hiện tại; vòng nén phần cứng đọc và áp vào MFT.
    bitrate: std::sync::Arc<std::sync::atomic::AtomicU32>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl HwEncodeWorker {
    pub fn start(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> BackendResult<Self> {
        Self::start_inner(width, height, fps, bitrate_bps, None)
    }

    /// Như `start`, nhưng đẩy ngay từng gói đã nén vào `sink` (luồng gửi mạng)
    /// thay vì giữ trong hàng đợi nội bộ chờ vòng chụp lấy ra. Nhờ vậy gói vừa
    /// nén xong được gửi ngay, không phải đợi khung chụp kế tiếp (~16 ms).
    pub fn start_with_sink(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        sink: std::sync::mpsc::SyncSender<EncodedPacket>,
    ) -> BackendResult<Self> {
        Self::start_inner(width, height, fps, bitrate_bps, Some(sink))
    }

    fn start_inner(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        sink: Option<std::sync::mpsc::SyncSender<EncodedPacket>>,
    ) -> BackendResult<Self> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc::sync_channel;

        let (tx, frame_rx) = sync_channel::<(FrameMeta, Vec<u8>)>(2);
        let (pkt_tx, rx) = sync_channel::<EncodedPacket>(32);
        let (recycle_tx, recycle) = sync_channel::<Vec<u8>>(4);
        let (init_tx, init_rx) = sync_channel::<Result<(), String>>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let alive = Arc::new(AtomicBool::new(true));
        let alive_thread = Arc::clone(&alive);
        let bitrate = Arc::new(std::sync::atomic::AtomicU32::new(bitrate_bps));
        let bitrate_thread = Arc::clone(&bitrate);

        let handle = std::thread::Builder::new()
            .name("ts-hwenc".into())
            .spawn(move || {
                // Ưu tiên trên mức thường (dưới luồng chuột/nhập HIGHEST): khi
                // máy chính bận, vòng nén phần cứng vẫn được lên lịch đều để
                // gói ra ngay, không bị luồng chụp/vẽ đẩy lùi vài ms mỗi khung.
                unsafe {
                    use windows::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                    };
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
                struct AliveGuard(std::sync::Arc<AtomicBool>);
                impl Drop for AliveGuard {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Relaxed);
                    }
                }
                let _alive_guard = AliveGuard(alive_thread);
                let mut signed_in = false;
                let mut pending: Option<(FrameMeta, Vec<u8>)> = None;
                // Vòng ngoài: (tái) tạo bộ nén. Trước đây lỗi `poll` chỉ ngủ 5 ms
                // rồi lặp lại trên cùng đối tượng đã chết — hình đứng im lặng tới
                // khi người dùng dừng kết nối. Giờ tạo lại bộ nén và ép IDR cho
                // khung đầu tiên đi qua bộ nén mới.
                while !stop_thread.load(Ordering::Relaxed) {
                    let start_bitrate = bitrate_thread.load(Ordering::Relaxed);
                    let mut enc = match HwH264Encoder::new(width, height, fps, start_bitrate) {
                        Ok(e) => {
                            if !signed_in {
                                let _ = init_tx.send(Ok(()));
                                signed_in = true;
                            }
                            e
                        }
                        Err(e) => {
                            if !signed_in {
                                let _ = init_tx.send(Err(e.to_string()));
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(50));
                            continue;
                        }
                    };
                    let mut force_idr_next = true;
                    let mut applied_bitrate = start_bitrate;
                    let mut recreate = false;
                    while !stop_thread.load(Ordering::Relaxed) {
                        let wanted_bitrate = bitrate_thread.load(Ordering::Relaxed);
                        if wanted_bitrate != applied_bitrate {
                            let _ = enc.set_bitrate(wanted_bitrate);
                            applied_bitrate = wanted_bitrate;
                        }
                        // Gom khung mới nhất đang chờ vào `pending`, kể cả lúc bộ
                        // nén chưa sẵn sàng nhận: khung gửi đi luôn là khung mới
                        // nhất, khung cũ hơn bị thay thế và trả lại bộ đệm.
                        while let Ok((mut meta, buf)) = frame_rx.try_recv() {
                            if force_idr_next || pending.as_ref().is_some_and(|(m, _)| m.keyframe) {
                                meta.keyframe = true;
                            }
                            if let Some((_, old_buf)) = pending.replace((meta, buf)) {
                                let _ = recycle_tx.try_send(old_buf);
                            }
                        }
                        // Không còn khung chờ, bộ nén cũng không còn gói nào chưa
                        // trả: ngủ hẳn tới khi có khung mới thay vì đánh thức
                        // 1000 lần/giây lúc màn hình đứng yên (bớt tranh CPU với
                        // luồng chụp/con trỏ, đỡ giật khi kéo cửa sổ).
                        if pending.is_none() && !enc.has_pending_output() {
                            match frame_rx.recv_timeout(std::time::Duration::from_millis(20)) {
                                Ok((mut meta, buf)) => {
                                    if force_idr_next {
                                        meta.keyframe = true;
                                    }
                                    pending = Some((meta, buf));
                                }
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        // Chờ 1 ms thay vì 2 ms: bộ nén phần cứng thường xong trong 2–4 ms,
                        // nên giảm nhịp chờ là giảm thẳng độ trễ đầu ra của từng khung.
                        if enc.poll(1).is_err() {
                            recreate = true;
                            break;
                        }
                        while let Some(pkt) = enc.take_output() {
                            if let Some(out) = &sink {
                                // Chặn khi luồng gửi mạng chưa theo kịp: giữ độ trễ
                                // phẳng bằng cách để vòng nén chậm lại thay vì dồn
                                // gói vào bộ nhớ. Kênh đứt thì bỏ gói.
                                if out.send(pkt).is_err() {
                                    break;
                                }
                            } else if pkt_tx.try_send(pkt).is_err() {
                                break;
                            }
                        }
                        if enc.wants_input()
                            && let Some((meta, nv12)) = pending.take()
                        {
                            let submit_keyframe = meta.keyframe;
                            match enc.submit(meta, &nv12) {
                                Ok(()) => force_idr_next = false,
                                Err(_) => {
                                    // Đầu vào bị từ chối: khung đã bị lấy khỏi
                                    // hàng đợi nên yêu cầu IDR (TKRQ) kèm theo
                                    // phải được giữ lại cho khung kế tiếp,
                                    // nếu không máy nhận kẹt chờ IDR mãi.
                                    if submit_keyframe {
                                        force_idr_next = true;
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(2));
                                }
                            }
                            let _ = recycle_tx.try_send(nv12);
                        }
                    }
                    if !recreate {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            })
            .map_err(|e| BackendError::Message(format!("TS-ENC-160 thread: {e}")))?;

        match init_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                tx,
                rx,
                recycle,
                free: Vec::new(),
                pending_keyframe: false,
                stop,
                alive,
                bitrate,
                handle: Some(handle),
            }),
            Ok(Err(msg)) => {
                stop.store(true, Ordering::Relaxed);
                Err(BackendError::Message(msg))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                Err(BackendError::Message(
                    "TS-ENC-161 bộ nén phần cứng không khởi tạo kịp".into(),
                ))
            }
        }
    }

    /// Đổi bitrate mục tiêu khi bộ nén đang chạy (không dựng lại MFT).
    pub fn set_bitrate(&self, bitrate_bps: u32) {
        self.bitrate
            .store(bitrate_bps.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// Gửi khung mới nhất (chép dữ liệu vào bộ đệm của worker). Trả `false`
    /// nếu bộ nén đang bận (khung bị bỏ).
    pub fn submit(&mut self, meta: FrameMeta, nv12: &[u8]) -> bool {
        let mut buf = self.take_buffer().unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(nv12);
        self.submit_owned(meta, buf)
    }

    /// Gửi khung mới nhất bằng cách chuyển luôn quyền sở hữu bộ đệm NV12 —
    /// không chép thêm 3,1 MB mỗi khung. Bộ đệm được luồng nén trả lại qua
    /// `take_buffer`.
    pub fn submit_owned(&mut self, mut meta: FrameMeta, buf: Vec<u8>) -> bool {
        while let Ok(old) = self.recycle.try_recv() {
            self.free.push(old);
        }
        if self.pending_keyframe {
            meta.keyframe = true;
        }
        match self.tx.try_send((meta, buf)) {
            Ok(()) => {
                self.pending_keyframe = false;
                true
            }
            Err(std::sync::mpsc::TrySendError::Full((meta, buf))) => {
                self.pending_keyframe |= meta.keyframe;
                self.free.push(buf);
                false
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
        }
    }

    /// Lấy một bộ đệm NV12 đã được luồng nén dùng xong (nếu có) để tái sử dụng
    /// cho khung chụp kế tiếp.
    pub fn take_buffer(&mut self) -> Option<Vec<u8>> {
        while let Ok(buf) = self.recycle.try_recv() {
            self.free.push(buf);
        }
        self.free.pop()
    }

    pub fn try_recv(&self) -> Option<EncodedPacket> {
        self.rx.try_recv().ok()
    }

    /// Luồng nén còn sống hay không. `false` chỉ khi luồng đã thoát (panic hoặc
    /// dừng) — vòng gửi dùng để khởi tạo lại bộ nén thay vì đứng hình im lặng.
    pub fn alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for HwEncodeWorker {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod diag_encoders {
    use super::*;
    use windows::Win32::Media::MediaFoundation::{
        MF_TRANSFORM_ASYNC, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ASYNCMFT,
        MFT_ENUM_FLAG_HARDWARE, MFT_FRIENDLY_NAME_Attribute,
    };

    /// Trần QP phần cứng: bitrate càng cao càng siết nét; khi bộ điều tiết hạ
    /// bitrate xuống mức thấp thì nới QP để không vượt trần băng thông.
    #[test]
    fn max_qp_tightens_with_bitrate() {
        assert_eq!(max_qp_for_bitrate(28_000_000), 30);
        assert_eq!(max_qp_for_bitrate(12_000_000), 30);
        assert_eq!(max_qp_for_bitrate(8_000_000), 34);
        assert_eq!(max_qp_for_bitrate(6_000_000), 34);
        assert_eq!(max_qp_for_bitrate(4_000_000), 38);
        assert_eq!(max_qp_for_bitrate(2_000_000), 42);
        assert_eq!(max_qp_for_bitrate(1_500_000), 42);
    }

    /// Bộ nén phần cứng phải trả gói thật cho khung tổng hợp. Máy không có
    /// QuickSync/NVENC thì bỏ qua (đường phần mềm vẫn là mặc định dự phòng).
    #[test]
    fn hw_encode_worker_encodes_synthetic_frames() {
        let (w, h) = (1280u32, 720u32);
        let mut worker = match HwEncodeWorker::start(w, h, 60, 8_000_000) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("HWENC khong dung duoc tren may nay: {e}");
                return;
            }
        };
        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                nv12[y * w as usize + x] = (((x / 8 + y / 8) % 200) + 20) as u8;
            }
        }
        let mut packets = 0usize;
        let mut bytes = 0usize;
        let mut collected: Vec<EncodedPacket> = Vec::new();
        let mut submitted = 0u32;
        let mut rejected = 0u32;
        let t0 = std::time::Instant::now();
        let mut last_submit = t0;
        while packets < 40 && t0.elapsed() < std::time::Duration::from_secs(8) {
            while let Some(p) = worker.try_recv() {
                packets += 1;
                bytes += p.bytes.len();
                collected.push(p);
            }
            if submitted < 60 && last_submit.elapsed() >= std::time::Duration::from_millis(16) {
                let meta = crate::traits::FrameMeta {
                    width: w,
                    height: h,
                    keyframe: submitted.is_multiple_of(30),
                    ..Default::default()
                };
                if worker.submit(meta, &nv12) {
                    submitted += 1;
                } else {
                    rejected += 1;
                }
                last_submit = std::time::Instant::now();
                nv12[100] = nv12[100].wrapping_add(3);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        eprintln!(
            "HWENC submitted={submitted} rejected={rejected} packets={packets} bytes={bytes}"
        );
        assert!(packets >= 20, "bo nen phan cung khong tra goi nao");
        assert!(bytes > 1_000, "goi tra ve qua nho");
        // Máy nhận dùng bộ giải mã độ trễ thấp: dòng bit của QuickSync/NVENC phải
        // giải được ngay, tức là gói IDR đầu tiên có kèm SPS/PPS.
        let mut decoder = match crate::decode::H264Decoder::new(true) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("HWENC khong tao duoc bo giai ma: {e}");
                return;
            }
        };
        let mut decoded = 0usize;
        for p in &collected {
            match decoder.decode(p) {
                Ok(Some(_)) => decoded += 1,
                Ok(None) => {}
                Err(e) => {
                    eprintln!("HWENC giai ma loi: {e}");
                    break;
                }
            }
        }
        eprintln!("HWENC decoded={decoded}/{} goi", collected.len());
        assert!(
            decoded >= collected.len() / 2,
            "bo giai ma may nhan khong doc duoc dong bit phan cung"
        );
    }

    /// Đo thật bộ nén phần cứng ở 1080p: có theo kịp 60 khung/giây không và tốn
    /// bao nhiêu CPU của tiến trình.
    #[test]
    #[ignore = "bench: do CPU/thong luong bo nen phan cung 1080p60"]
    fn bench_hw_encode_1080p60() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        fn cpu_us() -> i64 {
            let mut c = FILETIME::default();
            let mut e = FILETIME::default();
            let mut k = FILETIME::default();
            let mut u = FILETIME::default();
            if unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) }
                .is_err()
            {
                return 0;
            }
            let v = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
            ((v(&k) + v(&u)) / 10) as i64
        }
        let (w, h, fps) = (1920u32, 1080u32, 60u32);
        let mut worker = match HwEncodeWorker::start(w, h, fps, 16_000_000) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("BENCH hw encode: khong dung duoc: {e}");
                return;
            }
        };
        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                nv12[y * w as usize + x] = (((x / 8 + y / 8) % 200) + 20) as u8;
            }
        }
        for _ in 0..3 {
            let meta = crate::traits::FrameMeta {
                width: w,
                height: h,
                ..Default::default()
            };
            worker.submit(meta, &nv12);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let cpu0 = cpu_us();
        let t0 = std::time::Instant::now();
        let mut submitted = 0u32;
        let mut rejected = 0u32;
        let mut packets = 0u32;
        let mut bytes = 0usize;
        while submitted < 180 && t0.elapsed() < std::time::Duration::from_secs(10) {
            let next =
                std::time::Duration::from_millis(u64::from(submitted) * 1000 / u64::from(fps));
            if t0.elapsed() >= next {
                // Nội dung đổi như đang cuộn trang.
                nv12[(submitted as usize * 7919) % (w as usize * h as usize)] ^= 0x3f;
                let meta = crate::traits::FrameMeta {
                    width: w,
                    height: h,
                    keyframe: submitted.is_multiple_of(300),
                    ..Default::default()
                };
                if worker.submit(meta, &nv12) {
                    submitted += 1;
                } else {
                    rejected += 1;
                }
            }
            while let Some(p) = worker.try_recv() {
                packets += 1;
                bytes += p.bytes.len();
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let wall = t0.elapsed().as_secs_f64();
        let cpu_ms = (cpu_us() - cpu0) as f64 / 1000.0;
        eprintln!(
            "BENCH hw encode 1080p: submitted={submitted} rejected={rejected} packets={packets} trong {wall:.2}s, CPU={cpu_ms:.1} ms ({:.2} ms CPU/khung), {:.0} KB/s",
            cpu_ms / f64::from(submitted.max(1)),
            bytes as f64 / 1024.0 / wall
        );
    }

    /// Đo thật chi phí bộ nén phần mềm trên máy chính: thời gian tường và thời
    /// gian CPU của tiến trình trong lúc nén 60 khung 1080p.
    #[test]
    #[ignore = "bench: do CPU/thoi gian bo nen phan mem 1080p60"]
    fn bench_software_encode_1080p60() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        fn cpu_us() -> i64 {
            let mut create = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            let ok = unsafe {
                GetProcessTimes(
                    GetCurrentProcess(),
                    &mut create,
                    &mut exit,
                    &mut kernel,
                    &mut user,
                )
            };
            if ok.is_err() {
                return 0;
            }
            let to_u64 = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
            ((to_u64(&kernel) + to_u64(&user)) / 10) as i64
        }
        let (w, h, fps) = (1920u32, 1080u32, 60u32);
        let mut enc = match MfH264Encoder::new(w, h, fps, 16_000_000) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("BENCH encode: khong tao duoc bo nen: {e}");
                return;
            }
        };
        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        let mut bytes_out = 0usize;
        let frame = |i: u32, nv12: &Vec<u8>| VideoFrame {
            meta: crate::traits::FrameMeta {
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width: w,
                height: h,
                timestamp_100ns: 0,
                keyframe: i.is_multiple_of(300),
            },
            payload: FramePayload::Cpu(nv12.clone()),
        };
        // Làm nóng.
        for i in 0..3 {
            let f = frame(i, &nv12);
            let _ = enc.encode(&f);
        }
        let cpu0 = cpu_us();
        let t0 = std::time::Instant::now();
        const N: u32 = 60;
        let mut produced = 0u32;
        for i in 0..N {
            // Nội dung đổi nhẹ mỗi khung như màn hình thật đang gõ phím/di chuột.
            let off = (i as usize * 4096) % (w as usize * h as usize);
            nv12[off] = nv12[off].wrapping_add(7);
            let f = frame(i, &nv12);
            if let Ok(Some(p)) = enc.encode(&f) {
                produced += 1;
                bytes_out += p.bytes.len();
            }
        }
        let wall = t0.elapsed().as_secs_f64() * 1000.0;
        let cpu_ms = (cpu_us() - cpu0) as f64 / 1000.0;
        eprintln!(
            "BENCH encode 1080p: {:.2} ms/khung tuong, {:.2} ms CPU moi khung, produced={produced}/{N}, {:.0} KB/s, tb={:.2} ms/khung",
            wall / f64::from(N),
            cpu_ms / f64::from(N),
            bytes_out as f64 / 1024.0 / (wall / 1000.0),
            wall / f64::from(produced.max(1))
        );
    }

    /// Spike: bộ mã hóa QuickSync là MFT ASYNC, phải điều khiển bằng sự kiện.
    /// Đo xem nó có nhận NV12 trong bộ nhớ hệ thống (không cần D3D manager) và
    /// tốn bao nhiêu ms mỗi khung so với MFT phần mềm.
    #[test]
    #[ignore = "spike: bo ma hoa phan cung QuickSync"]
    fn diag_hw_encoder_async() {
        use windows::Win32::Media::MediaFoundation::{
            IMFMediaEventGenerator, METransformHaveOutput, METransformNeedInput,
            MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
            MF_TRANSFORM_ASYNC_UNLOCK, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
            MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            MFT_OUTPUT_DATA_BUFFER,
        };
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
        let (w, h) = (1280u32, 720u32);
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
        let r = unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG(
                    MFT_ENUM_FLAG_HARDWARE.0
                        | MFT_ENUM_FLAG_ASYNCMFT.0
                        | MFT_ENUM_FLAG_SORTANDFILTER.0,
                ),
                Some(&input),
                Some(&output),
                &mut raw,
                &mut count,
            )
        };
        eprintln!("HW enum result={r:?} count={count}");
        if raw.is_null() || count == 0 {
            return;
        }
        let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
        let activate = match slice.iter().find_map(|a| a.clone()) {
            Some(a) => a,
            None => return,
        };
        for item in slice.iter_mut() {
            *item = None;
        }
        unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };

        let unlock = unsafe { activate.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) };
        eprintln!("unlock={unlock:?}");
        let transform: IMFTransform = match unsafe { activate.ActivateObject() } {
            Ok(t) => t,
            Err(e) => {
                eprintln!("ActivateObject loi: {e}");
                return;
            }
        };
        if let Ok(attrs) = unsafe { transform.GetAttributes() } {
            let r2 = unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1) };
            let async_flag = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) };
            eprintln!("unlock-on-transform={r2:?} async_attr={async_flag:?}");
        }
        let out_type = make_output_type(w, h, 60, 8_000_000).expect("out type");
        if let Err(e) = unsafe { transform.SetOutputType(0, &out_type, 0) } {
            eprintln!("SetOutputType loi: {e}");
            return;
        }
        let in_type = make_input_type(w, h, 60).expect("in type");
        if let Err(e) = unsafe { transform.SetInputType(0, &in_type, 0) } {
            eprintln!("SetInputType loi: {e}");
            return;
        }
        // Thử siết trễ thấp qua ICodecAPI trước khi bắt đầu stream.
        if let Ok(codec) = transform.cast::<windows::Win32::Media::MediaFoundation::ICodecAPI>() {
            use windows::Win32::Media::MediaFoundation::{
                CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonRateControlMode,
                CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncVideoMaxNumRefFrame,
            };
            let ll = VARIANT::from(true);
            let bp = VARIANT::from(0i32);
            let rf = VARIANT::from(1i32);
            let rc = VARIANT::from(
                windows::Win32::Media::MediaFoundation::eAVEncCommonRateControlMode_GlobalLowDelayVBR
                    .0,
            );
            eprintln!(
                "codecapi ll={:?} bframes={:?} ref={:?} rc={:?}",
                unsafe { codec.SetValue(&CODECAPI_AVEncCommonLowLatency, &ll) },
                unsafe { codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &bp) },
                unsafe { codec.SetValue(&CODECAPI_AVEncVideoMaxNumRefFrame, &rf) },
                unsafe { codec.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc) },
            );
        }
        let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) };
        let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) };
        let generator: IMFMediaEventGenerator = match transform.cast() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("cast IMFMediaEventGenerator loi: {e}");
                return;
            }
        };
        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        nv12[..(w * h) as usize].fill(40);

        let mut inputs = 0u32;
        let mut outputs = 0u32;
        let mut bytes = 0usize;
        let t0 = std::time::Instant::now();
        while inputs < 60 && t0.elapsed() < std::time::Duration::from_secs(8) {
            let event = match unsafe { generator.GetEvent(Default::default()) } {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("GetEvent loi: {e}");
                    break;
                }
            };
            let ty = unsafe { event.GetType() }.unwrap_or(0);
            if ty == METransformNeedInput.0 as u32 {
                let sample = sample_from_nv12_pub(&nv12, inputs, 60);
                match sample.and_then(|s| {
                    unsafe { transform.ProcessInput(0, &s, 0) }
                        .map_err(|e| BackendError::Message(format!("ProcessInput: {e}")))
                }) {
                    Ok(()) => {
                        inputs += 1;
                        if inputs <= 12 {
                            eprintln!(
                                "t={:.1}ms IN #{inputs}",
                                t0.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("ProcessInput loi: {e}");
                        break;
                    }
                }
            } else if ty == METransformHaveOutput.0 as u32 {
                let mut buf = MFT_OUTPUT_DATA_BUFFER::default();
                let mut status = 0u32;
                match unsafe {
                    transform.ProcessOutput(0, std::slice::from_mut(&mut buf), &mut status)
                } {
                    Ok(()) => {
                        outputs += 1;
                        if outputs <= 12 {
                            eprintln!(
                                "t={:.1}ms OUT #{outputs} sau {inputs} input",
                                t0.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                        if let Some(s) = &*buf.pSample
                            && let Ok(v) = sample_to_vec_pub(s)
                        {
                            bytes += v.len();
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        // Đổi định dạng đầu ra lần đầu: lấy kiểu khả dụng rồi đặt lại.
                        if let Ok(t) = unsafe { transform.GetOutputAvailableType(0, 0) } {
                            let _ = unsafe { transform.SetOutputType(0, &t, 0) };
                            eprintln!("stream change -> dat lai output type");
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {}
                    Err(e) => {
                        eprintln!("ProcessOutput loi: {e}");
                    }
                }
            }
        }
        let _ = unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0) };
        let ms_total = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "HW inputs={inputs} outputs={outputs} bytes={bytes} total_ms={ms_total:.1} ms/out={:.2}",
            if outputs > 0 {
                ms_total / f64::from(outputs)
            } else {
                0.0
            }
        );
    }

    fn sample_from_nv12_pub(nv12: &[u8], index: u32, fps: u32) -> BackendResult<IMFSample> {
        let len = u32::try_from(nv12.len()).unwrap_or(0);
        let buffer = unsafe { MFCreateMemoryBuffer(len) }
            .map_err(|e| BackendError::Message(format!("buf: {e}")))?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        unsafe { buffer.Lock(&mut ptr, None, None) }
            .map_err(|e| BackendError::Message(format!("lock: {e}")))?;
        unsafe { std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len()) };
        unsafe { buffer.Unlock() }.ok();
        let sample = unsafe { MFCreateSample() }
            .map_err(|e| BackendError::Message(format!("sample: {e}")))?;
        unsafe { sample.AddBuffer(&buffer) }.ok();
        let _ = unsafe { sample.SetSampleTime(i64::from(index) * (10_000_000 / i64::from(fps))) };
        let _ = unsafe { sample.SetSampleDuration(10_000_000 / i64::from(fps.max(1))) };
        Ok(sample)
    }

    fn sample_to_vec_pub(sample: &IMFSample) -> BackendResult<Vec<u8>> {
        sample_to_vec(sample)
    }

    /// Chẩn đoán: MFT phần cứng trên máy này có nhận các thuộc tính chất
    /// lượng (Quality / QualityVsSpeed / QP) và hồ sơ High không. Chạy tay:
    /// `cargo test -p twinscreen-platform diag_hw_quality_caps -- --ignored --nocapture`
    #[test]
    #[ignore = "diagnostic: thuoc tinh chat luong MFT phan cung"]
    fn diag_hw_quality_caps() {
        use windows::Win32::Media::MediaFoundation::{
            CODECAPI_AVEncCommonQuality, CODECAPI_AVEncCommonQualityVsSpeed,
            CODECAPI_AVEncVideoEncodeQP, CODECAPI_AVEncVideoMaxQP, CODECAPI_AVEncVideoMinQP,
            eAVEncH264VProfile_High, eAVEncH264VProfile_Main,
        };
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
        let transform = match find_hardware_encoder() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("khong co MFT phan cung: {e}");
                return;
            }
        };
        let codec = match transform.cast::<windows::Win32::Media::MediaFoundation::ICodecAPI>() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("khong cast duoc ICodecAPI: {e}");
                return;
            }
        };
        let attrs = [
            ("Quality", CODECAPI_AVEncCommonQuality, 80u32),
            ("QualityVsSpeed", CODECAPI_AVEncCommonQualityVsSpeed, 70u32),
            ("EncodeQP", CODECAPI_AVEncVideoEncodeQP, 22u32),
            ("MaxQP", CODECAPI_AVEncVideoMaxQP, 30u32),
            ("MinQP", CODECAPI_AVEncVideoMinQP, 10u32),
        ];
        for (name, guid, val) in attrs {
            let supported = unsafe { codec.IsSupported(&guid) };
            let show = |r: windows::core::Result<windows::Win32::System::Variant::VARIANT>| match r
            {
                Ok(v) => match i32::try_from(&v) {
                    Ok(n) => format!("Ok({n})"),
                    Err(_) => format!("Ok(u={:?})", u32::try_from(&v).ok()),
                },
                Err(e) => format!("Err({:?})", e.code()),
            };
            let current = show(unsafe { codec.GetValue(&guid) });
            let v = VARIANT::from(val);
            let set = unsafe { codec.SetValue(&guid, &v) };
            let after = show(unsafe { codec.GetValue(&guid) });
            eprintln!(
                "{name}: is_supported={supported:?} current={current} set={set:?} after={after}"
            );
        }
        for (name, profile) in [
            ("Main", eAVEncH264VProfile_Main),
            ("High", eAVEncH264VProfile_High),
        ] {
            let t = match make_output_type(1920, 1080, 60, 6_000_000) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("make_output_type: {e}");
                    continue;
                }
            };
            let _ = unsafe { t.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.0 as u32) };
            let r = unsafe { transform.SetOutputType(0, &t, 0) };
            eprintln!("SetOutputType profile={name}: {r:?}");
        }
    }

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
        for (label, extra) in [
            ("sync", MFT_ENUM_FLAG_SYNCMFT.0),
            ("any", 0),
            (
                "hardware",
                MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_ASYNCMFT.0,
            ),
        ] {
            let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_SORTANDFILTER.0 | extra);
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
            eprintln!("kind={label} result={r:?} count={count}");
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
                    eprintln!("  kind={label} async={is_async} name={name}");
                }
                for item in slice.iter_mut() {
                    *item = None;
                }
                unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
            }
        }
    }
}

#[cfg(test)]
mod idr_tests {
    use super::h264_contains_idr;

    #[test]
    fn detects_annex_b_idr_and_ignores_non_idr() {
        // SPS (7), PPS (8), IDR (5) với start code 4 byte và 3 byte.
        let stream = [
            0, 0, 0, 1, 0x67, 0x42, 0, 0, 1, 0x68, 0xCE, 0, 0, 0, 1, 0x65, 0x88, 0x84,
        ];
        assert!(h264_contains_idr(&stream));
        let p_frame = [0, 0, 0, 1, 0x41, 0x9A, 0x00, 0x01];
        assert!(!h264_contains_idr(&p_frame));
        assert!(!h264_contains_idr(&[]));
    }

    #[test]
    fn detects_avcc_idr() {
        // [len=3][SPS] + [len=2][IDR]
        let stream = [0, 0, 0, 3, 0x67, 0x42, 0x00, 0, 0, 0, 2, 0x65, 0x88];
        assert!(h264_contains_idr(&stream));
        let p_only = [0, 0, 0, 2, 0x41, 0x9A];
        assert!(!h264_contains_idr(&p_only));
    }
}
