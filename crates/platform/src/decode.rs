//! Giải mã H.264 qua Media Foundation MFT (đồng bộ, phần mềm) -> NV12 CPU.
//!
//! D012: đường thật sẽ dùng DXVA + bất đồng bộ + output GPU. Đây là baseline đã chứng minh
//! (spike S3): decoder đồng bộ, input access unit H.264, output NV12.

use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaType, IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
    MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::core::Interface;

use crate::traits::{
    BackendError, BackendResult, DecodeBackend, EncodedPacket, FrameMeta, FramePayload, VideoFrame,
};

pub struct MfH264Decoder {
    transform: IMFTransform,
    width: u32,
    height: u32,
    frame_index: u32,
    pending: std::collections::VecDeque<Vec<u8>>,
}

/// Đặt `CODECAPI_AVLowLatencyMode = TRUE` qua `ICodecAPI` nếu MFT hỗ trợ.
///
/// Bộ giải mã H.264 phần mềm của Windows dùng cờ này để bỏ đệm tái thứ tự
/// nhiều khung; nếu MFT không hỗ trợ thì bỏ qua (không phải lỗi chí mạng).
fn set_decoder_low_latency(transform: &IMFTransform) {
    use windows::Win32::Media::MediaFoundation::{CODECAPI_AVLowLatencyMode, ICodecAPI};
    use windows::Win32::System::Variant::{VARIANT, VT_BOOL};

    let Ok(codec) = transform.cast::<ICodecAPI>() else {
        return;
    };
    let mut value = VARIANT::default();
    unsafe {
        let inner = &mut *value.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = windows::Win32::Foundation::VARIANT_BOOL(-1);
    }
    let _ = unsafe { codec.SetValue(&CODECAPI_AVLowLatencyMode, &value) };
}

impl MfH264Decoder {
    pub fn new() -> BackendResult<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| BackendError::Message(format!("TS-DEC-001 COM: {e}")))?;
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-002 MFStartup: {e}")))?;

        let transform = find_decoder()?;
        // Cờ trễ thấp trên transform trước khi cấu hình định dạng (như phía nén):
        // giảm đệm tái thứ tự khung của bộ giải mã.
        if let Ok(attrs) = transform.cast::<windows::Win32::Media::MediaFoundation::IMFAttributes>()
        {
            let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };
        }
        // Bộ giải mã H.264 của Windows đọc cờ trễ thấp qua ICodecAPI
        // (CODECAPI_AVLowLatencyMode) chứ không chỉ qua IMFAttributes: đặt cả hai
        // trước SetInputType để giảm số khung đệm chờ tái thứ tự.
        set_decoder_low_latency(&transform);
        let in_type = make_h264_input()?;
        unsafe { transform.SetInputType(0, &in_type, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-010 SetInputType: {e}")))?;
        let (width, height) = set_nv12_output(&transform)?;
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-011 BEGIN_STREAMING: {e}")))?;
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-012 START_OF_STREAM: {e}")))?;

        Ok(Self {
            transform,
            width,
            height,
            frame_index: 0,
            pending: std::collections::VecDeque::new(),
        })
    }

    fn collect_output(&mut self) -> BackendResult<Vec<Vec<u8>>> {
        let info = unsafe { self.transform.GetOutputStreamInfo(0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-021 GetOutputStreamInfo: {e}")))?;
        let provides = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let capacity = info
            .cbSize
            .max((self.width * self.height * 3 / 2).max(1 << 20));

        let mut frames: Vec<Vec<u8>> = Vec::new();
        loop {
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if !provides {
                let ob = unsafe { MFCreateMemoryBuffer(capacity) }
                    .map_err(|e| BackendError::Message(format!("TS-DEC-022 out buf: {e}")))?;
                let os = unsafe { MFCreateSample() }
                    .map_err(|e| BackendError::Message(format!("TS-DEC-023 out sample: {e}")))?;
                unsafe { os.AddBuffer(&ob) }
                    .map_err(|e| BackendError::Message(format!("TS-DEC-024 add: {e}")))?;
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
                        frames.push(sample_to_vec(s)?);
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
                    let (w, h) = set_nv12_output(&self.transform)?;
                    self.width = w;
                    self.height = h;
                }
                Err(e) => {
                    let taken = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    drop(taken);
                    return Err(BackendError::Message(format!(
                        "TS-DEC-025 ProcessOutput: {e}"
                    )));
                }
            }
        }
        Ok(frames)
    }

    /// Xả các frame còn lại trong bộ đệm giải mã mà không cần thêm đầu vào.
    pub fn drain_latest(&mut self) -> BackendResult<Option<VideoFrame>> {
        if let Some(nv12) = self.pending.pop_back() {
            return Ok(Some(VideoFrame {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: self.width,
                    height: self.height,
                    timestamp_100ns: 0,
                    keyframe: false,
                },
                payload: FramePayload::Cpu(nv12),
            }));
        }
        let mut frames = self.collect_output()?;
        if frames.is_empty() && self.pending.is_empty() {
            return Ok(None);
        }
        // Chỉ giữ frame mới nhất: frame cũ xếp hàng chỉ làm tăng độ trễ hiển thị.
        self.pending.clear();
        let first = frames.pop().unwrap_or_default();
        Ok(Some(VideoFrame {
            meta: FrameMeta {
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width: self.width,
                height: self.height,
                timestamp_100ns: 0,
                keyframe: false,
            },
            payload: FramePayload::Cpu(first),
        }))
    }

    pub fn output_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

impl DecodeBackend for MfH264Decoder {
    fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>> {
        // Luôn đưa gói vào bộ giải mã trước (giữ liền mạch tham chiếu P-frame),
        // rồi trả frame cũ nhất trong hàng đợi nếu có.
        let sample = make_input_sample(packet.bytes.as_slice(), self.frame_index)?;
        unsafe { self.transform.ProcessInput(0, &sample, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-020 ProcessInput: {e}")))?;
        let frames = self.collect_output()?;
        self.frame_index = self.frame_index.saturating_add(1);
        // Chỉ trả frame mới nhất; bỏ frame cũ trong hàng đợi để hình luôn là mới nhất.
        self.pending.clear();
        self.pending.extend(frames);
        match self.pending.pop_back() {
            Some(nv12) => Ok(Some(VideoFrame {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: self.width,
                    height: self.height,
                    timestamp_100ns: packet.meta.timestamp_100ns,
                    keyframe: packet.meta.keyframe,
                },
                payload: FramePayload::Cpu(nv12),
            })),
            None => Ok(None),
        }
    }
}
impl Drop for MfH264Decoder {
    fn drop(&mut self) {
        unsafe { MFShutdown() }.ok();
    }
}

fn find_decoder() -> BackendResult<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);
    let mut raw: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input),
            None,
            &mut raw,
            &mut count,
        )
    }
    .map_err(|e| BackendError::Message(format!("TS-DEC-003 MFTEnumEx: {e}")))?;
    if raw.is_null() || count == 0 {
        return Err(BackendError::Message(
            "TS-DEC-004 không tìm thấy decoder H.264".into(),
        ));
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
    let first = slice.iter().find_map(|a| a.clone());
    for item in slice.iter_mut() {
        *item = None;
    }
    unsafe { CoTaskMemFree(Some(raw as *const core::ffi::c_void)) };
    let activate = first.ok_or_else(|| BackendError::Message("TS-DEC-004 activate rỗng".into()))?;
    // Đặt cờ trễ thấp trên activate TRƯỚC khi tạo MFT: một số decoder chỉ đọc
    // thuộc tính này ở thời điểm activate, giống như encoder bên phát.
    let _ = unsafe { activate.SetUINT32(&MF_LOW_LATENCY, 1) };
    let transform: IMFTransform = unsafe { activate.ActivateObject() }
        .map_err(|e| BackendError::Message(format!("TS-DEC-005 ActivateObject: {e}")))?;
    Ok(transform)
}

fn make_h264_input() -> BackendResult<IMFMediaType> {
    let t = unsafe { MFCreateMediaType() }
        .map_err(|e| BackendError::Message(format!("TS-DEC-006 media type: {e}")))?;
    unsafe {
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| BackendError::Message(format!("TS-DEC-006 major: {e}")))?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|e| BackendError::Message(format!("TS-DEC-006 subtype: {e}")))?;
        let _ = t.SetUINT32(&MF_LOW_LATENCY, 1);
        let _ = t.SetUINT64(&MF_MT_FRAME_RATE, ((60u64) << 32) | 1u64);
    }
    Ok(t)
}

fn set_nv12_output(transform: &IMFTransform) -> BackendResult<(u32, u32)> {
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
        let _ = unsafe { candidate.SetUINT32(&MF_LOW_LATENCY, 1) };
        unsafe { transform.SetOutputType(0, &candidate, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-007 SetOutputType: {e}")))?;
        let fs = unsafe { candidate.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
        let w = (fs >> 32) as u32;
        let h = (fs & 0xFFFF_FFFF) as u32;
        return Ok((w, h));
    }
    Err(BackendError::Message(
        "TS-DEC-008 decoder không có output NV12".into(),
    ))
}

fn make_input_sample(bytes: &[u8], frame_index: u32) -> BackendResult<IMFSample> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| BackendError::Message("TS-DEC-030 AU quá lớn".into()))?;
    let buffer = unsafe { MFCreateMemoryBuffer(len) }
        .map_err(|e| BackendError::Message(format!("TS-DEC-030 buffer: {e}")))?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    unsafe { buffer.Lock(&mut ptr, None, None) }
        .map_err(|e| BackendError::Message(format!("TS-DEC-031 lock: {e}")))?;
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    unsafe { buffer.Unlock() }
        .map_err(|e| BackendError::Message(format!("TS-DEC-032 unlock: {e}")))?;
    unsafe { buffer.SetCurrentLength(len) }
        .map_err(|e| BackendError::Message(format!("TS-DEC-033 len: {e}")))?;
    let sample = unsafe { MFCreateSample() }
        .map_err(|e| BackendError::Message(format!("TS-DEC-034 sample: {e}")))?;
    unsafe { sample.AddBuffer(&buffer) }
        .map_err(|e| BackendError::Message(format!("TS-DEC-035 add: {e}")))?;
    // Timestamp tăng dần theo nhịp 60fps: trước đây mọi sample đều có time=0,
    // khiến decoder MF đệm chờ như thể các mốc thời gian trùng nhau.
    let ts = i64::from(frame_index) * 166_666;
    unsafe { sample.SetSampleTime(ts) }
        .map_err(|e| BackendError::Message(format!("TS-DEC-036 time: {e}")))?;
    unsafe { sample.SetSampleDuration(166_666) }
        .map_err(|e| BackendError::Message(format!("TS-DEC-039 duration: {e}")))?;
    Ok(sample)
}

/// Bộ giải mã H.264 phần mềm độ trễ thấp (OpenH264, widevine của Cisco).
///
/// Khác với MFT của Windows, OpenH264 giải mã đồng bộ: mỗi access unit vào là một
/// ảnh ra ngay, không đệm 17 khung chờ tái thứ tự. Đo trên máy phát triển
/// (i5-1135G7): khung đầu ra ở gói 0 (MFT: gói 17), giải mã trung bình 3,2 ms
/// (MFT: 4,6 ms) ở 1280x720. `DECISIONS.md` D028.
pub struct OpenH264Decoder {
    decoder: openh264::decoder::Decoder,
    width: u32,
    height: u32,
    /// Bộ đệm NV12 dùng lại giữa các khung, tránh cấp phát 3 MB mỗi khung.
    nv12: Vec<u8>,
}

impl OpenH264Decoder {
    pub fn new() -> BackendResult<Self> {
        let decoder = openh264::decoder::Decoder::new()
            .map_err(|e| BackendError::Message(format!("TS-DEC-060 openh264: {e}")))?;
        Ok(Self {
            decoder,
            width: 0,
            height: 0,
            nv12: Vec::new(),
        })
    }

    pub fn output_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Chép mặt phẳng YUV420P (3 mặt phẳng, có stride) sang NV12 (Y + UV xen kẽ)
/// đúng kích thước hiển thị, bỏ phần đệm stride của bộ giải mã.
fn yuv420p_to_nv12(dst: &mut Vec<u8>, img: &openh264::decoder::DecodedYUV<'_>) {
    use openh264::formats::YUVSource;
    let (w, h) = img.dimensions();
    let (y_stride, uv_stride, _) = img.strides();
    if w == 0 || h == 0 {
        return;
    }
    let need = w * h * 3 / 2;
    dst.clear();
    dst.resize(need, 0);
    let (y_dst, uv_dst) = dst.split_at_mut(w * h);
    let y_src = img.y();
    for row in 0..h {
        let src = row * y_stride;
        let s = &y_src[src..src + w];
        y_dst[row * w..row * w + w].copy_from_slice(s);
    }
    // Sắc: hai điểm ảnh dùng chung một cặp U,V -> ghi từng cặp liền nhau.
    let u_src = img.u();
    let v_src = img.v();
    let cw = w / 2;
    for row in 0..h / 2 {
        let src = row * uv_stride;
        let u = &u_src[src..src + cw];
        let v = &v_src[src..src + cw];
        let d = &mut uv_dst[row * w..row * w + w];
        for col in 0..cw {
            d[col * 2] = u[col];
            d[col * 2 + 1] = v[col];
        }
    }
}

impl DecodeBackend for OpenH264Decoder {
    fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>> {
        use openh264::formats::YUVSource;
        let img = self
            .decoder
            .decode(&packet.bytes)
            .map_err(|e| BackendError::Message(format!("TS-DEC-061 openh264 decode: {e}")))?;
        let Some(img) = img else {
            return Ok(None);
        };
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return Ok(None);
        }
        if w as u32 != self.width || h as u32 != self.height {
            self.width = w as u32;
            self.height = h as u32;
        }
        let mut nv12 = std::mem::take(&mut self.nv12);
        yuv420p_to_nv12(&mut nv12, &img);
        // Giao frame bằng cách chuyển bộ đệm sang khung; khung trả về bộ đệm
        // qua `recycle` để khung sau dùng lại. Nếu nơi gọi bỏ khung thì chỉ mất
        // một lần cấp phát.
        Ok(Some(VideoFrame {
            meta: FrameMeta {
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width: self.width,
                height: self.height,
                timestamp_100ns: packet.meta.timestamp_100ns,
                keyframe: packet.meta.keyframe,
            },
            payload: FramePayload::Cpu(nv12),
        }))
    }
}

impl OpenH264Decoder {
    /// Nhận lại bộ đệm của một khung đã hiển thị xong để tái sử dụng.
    pub fn recycle(&mut self, frame: VideoFrame) {
        if let FramePayload::Cpu(buf) = frame.payload
            && self.nv12.capacity() == 0
        {
            self.nv12 = buf;
        }
    }
}

/// Chọn bộ giải mã H.264 cho máy nhận.
///
/// `LowLatency` là OpenH264 (mặc định trong giao diện); nếu khởi tạo lỗi thì
/// lùi về MFT của Windows để phiên không chết.
pub enum H264Decoder {
    Mf(MfH264Decoder),
    LowLatency(OpenH264Decoder),
}

impl H264Decoder {
    pub fn new(low_latency: bool) -> BackendResult<Self> {
        if low_latency {
            match OpenH264Decoder::new() {
                Ok(d) => return Ok(Self::LowLatency(d)),
                Err(e) => {
                    eprintln!(
                        "Không khởi tạo được bộ giải mã độ trễ thấp, dùng bộ giải mã Windows: {e}"
                    );
                }
            }
        }
        Ok(Self::Mf(MfH264Decoder::new()?))
    }

    pub fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>> {
        match self {
            Self::Mf(d) => d.decode(packet),
            Self::LowLatency(d) => d.decode(packet),
        }
    }

    /// Xả khung còn đệm. OpenH264 không đệm nên luôn trả `None`.
    pub fn drain_latest(&mut self) -> BackendResult<Option<VideoFrame>> {
        match self {
            Self::Mf(d) => d.drain_latest(),
            Self::LowLatency(_) => Ok(None),
        }
    }

    pub fn recycle(&mut self, frame: VideoFrame) {
        match self {
            Self::Mf(_) => {}
            Self::LowLatency(d) => d.recycle(frame),
        }
    }

    pub fn output_size(&self) -> (u32, u32) {
        match self {
            Self::Mf(d) => d.output_size(),
            Self::LowLatency(d) => d.output_size(),
        }
    }
}

fn sample_to_vec(sample: &IMFSample) -> BackendResult<Vec<u8>> {
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| BackendError::Message(format!("TS-DEC-050 contiguous: {e}")))?;
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: u32 = 0;
    unsafe { buffer.Lock(&mut ptr, None, Some(&mut len)) }
        .map_err(|e| BackendError::Message(format!("TS-DEC-051 lock: {e}")))?;
    let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let out = slice.to_vec();
    unsafe { buffer.Unlock() }
        .map_err(|e| BackendError::Message(format!("TS-DEC-052 unlock: {e}")))?;
    Ok(out)
}
