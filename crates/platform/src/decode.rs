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
    use windows::Win32::System::Variant::VARIANT;

    let Ok(codec) = transform.cast::<ICodecAPI>() else {
        return;
    };
    // Đo thật trên Microsoft H264 Video Decoder MFT (Win11): SetValue với
    // VT_BOOL trả E_INVALIDARG (VT_UI4 != pValue->vt) nên cờ trễ thấp chưa bao
    // giờ có tác dụng — decoder vẫn đệm ~10–17 khung chờ tái thứ tự. Giá trị
    // đúng là VT_UI4 = 1 (giống CODECAPI_AVEncVideoForceKeyFrame ở bộ nén).
    let value = VARIANT::from(1u32);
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
/// Ưu tiên giải mã GPU (Media Foundation + D3D11/DXVA): đo thật 1080p ~1,5 ms
/// mỗi khung, 0 khung đệm — thay OpenH264 phần mềm ~30 ms/khung từng làm máy
/// phụ giật và trễ chuột. Không có GPU/DXVA thì lùi về OpenH264 (`low_latency`)
/// rồi MFT phần mềm của Windows để phiên không chết.
pub enum H264Decoder {
    Hardware(MfDxvaDecoder),
    Mf(MfH264Decoder),
    LowLatency(OpenH264Decoder),
}

impl H264Decoder {
    /// `low_latency = true` (mặc định trong giao diện): ưu tiên giải mã GPU (DXVA),
    /// không được thì lùi về phần mềm. `low_latency = false` ("Bộ giải mã của
    /// Windows" trong cài đặt): bỏ qua DXVA, dùng thẳng bộ giải mã phần mềm của
    /// Windows — đường thoát khi driver GPU của máy nhận trả 0 khung mà không lỗi.
    pub fn new(low_latency: bool) -> BackendResult<Self> {
        if low_latency {
            match MfDxvaDecoder::new() {
                Ok(d) => return Ok(Self::Hardware(d)),
                Err(e) => {
                    eprintln!("Không khởi tạo được bộ giải mã GPU (DXVA), thử phần mềm: {e}");
                }
            }
        }
        Self::new_software(low_latency)
    }

    /// Bỏ qua đường GPU, chỉ dùng bộ giải mã phần mềm (dự phòng khi DXVA lỗi giữa chừng).
    pub fn new_software(low_latency: bool) -> BackendResult<Self> {
        if low_latency && let Ok(d) = OpenH264Decoder::new() {
            return Ok(Self::LowLatency(d));
        }
        match MfH264Decoder::new() {
            Ok(d) => Ok(Self::Mf(d)),
            Err(e) => OpenH264Decoder::new().map(Self::LowLatency).map_err(|_| e),
        }
    }

    pub fn is_hardware(&self) -> bool {
        matches!(self, Self::Hardware(_))
    }

    pub fn backend_name(&self) -> &'static str {
        match self {
            Self::Hardware(_) => "DXVA (Media Foundation + D3D11)",
            Self::Mf(_) => "Media Foundation phần mềm",
            Self::LowLatency(_) => "OpenH264 phần mềm",
        }
    }

    pub fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>> {
        match self {
            Self::Hardware(d) => d.decode(packet),
            Self::Mf(d) => d.decode(packet),
            Self::LowLatency(d) => d.decode(packet),
        }
    }

    /// Xả khung còn đệm. OpenH264 không đệm nên luôn trả `None`.
    pub fn drain_latest(&mut self) -> BackendResult<Option<VideoFrame>> {
        match self {
            Self::Hardware(_) | Self::LowLatency(_) => Ok(None),
            Self::Mf(d) => d.drain_latest(),
        }
    }

    pub fn recycle(&mut self, frame: VideoFrame) {
        if let FramePayload::Cpu(buf) = frame.payload {
            self.recycle_buffer(buf);
        }
    }

    /// Nhận lại bộ đệm NV12 (không cần bọc trong `VideoFrame`) để tái sử dụng
    /// ở bộ giải mã phần cứng/phần mềm độ trễ thấp.
    pub fn recycle_buffer(&mut self, buf: Vec<u8>) {
        match self {
            Self::Hardware(d) => d.recycle_buffer(buf),
            Self::Mf(_) => {}
            Self::LowLatency(d) => {
                if d.nv12.capacity() == 0 {
                    d.nv12 = buf;
                }
            }
        }
    }

    pub fn output_size(&self) -> (u32, u32) {
        match self {
            Self::Hardware(d) => d.output_size(),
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

// ---------------------------------------------------------------------------
// Đường giải mã phần cứng: Media Foundation MFT kết hợp D3D11 (DXVA).
// ---------------------------------------------------------------------------

use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIBuffer, IMFDXGIDeviceManager, MF_MT_D3D_RESOURCE_VERSION,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MFCreateDXGIDeviceManager, MFT_MESSAGE_SET_D3D_MANAGER,
};

struct MfGuard;
impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe { MFShutdown() }.ok();
    }
}

/// Giải mã H.264 bằng GPU (QuickSync/NVENC/AMF thông qua Media Foundation + D3D11
/// device manager) và tải khung NV12 về bộ đệm CPU để cửa sổ hình vẽ như trước.
///
/// Đo trên máy phát triển (i5-1135G7): 1080p giải mã ~1,1–1,6 ms/khung, xuất
/// ngay khung đầu (0 khung đệm khi bật `CODECAPI_AVLowLatencyMode`), so với
/// OpenH264 phần mềm ~30 ms/khung — nút thắt khiến máy phụ giật và trễ.
pub struct MfDxvaDecoder {
    transform: IMFTransform,
    /// Giữ device manager sống suốt vòng đời MFT (MFT chỉ giữ con trỏ tới nó).
    _manager: IMFDXGIDeviceManager,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    /// Kích thước ảnh hiển thị thật (đã trừ phần đệm căn 16 của bộ giải mã).
    width: u32,
    height: u32,
    frame_index: u32,
    provides_samples: bool,
    out_capacity: u32,
    /// Bộ đệm NV12 tái sử dụng (khung đã vẽ xong trả về) — tránh cấp phát
    /// ~3,1 MB mỗi khung 1080p ở 60 fps.
    spare: Option<Vec<u8>>,
    /// Khai báo CUỐI CÙNG để `MFShutdown` chạy sau khi đã nhả MFT và thiết bị.
    _mf: MfGuard,
}

/// Vị trí mặt UV trong texture NV12 đã Map: ngay sau mặt Y
/// (`row_pitch * chiều cao texture`). Tách thành hàm thuần để test được
/// mà không cần GPU — trước đây mốc này lấy nhầm `DepthPitch` (tổng cả
/// Y+UV) khiến vòng chép đọc tràn vùng đã Map và sập tiến trình nhận.
fn nv12_uv_offset(row_pitch: usize, texture_height: u32) -> usize {
    row_pitch * texture_height as usize
}

impl MfDxvaDecoder {
    pub fn new() -> BackendResult<Self> {
        Self::new_inner()
    }

    fn new_inner() -> BackendResult<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| BackendError::Message(format!("TS-DEC-101 COM: {e}")))?;
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-102 MFStartup: {e}")))?;
        let mf = MfGuard;

        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| BackendError::Message(format!("TS-DEC-103 D3D11CreateDevice: {e}")))?;
        let device =
            device.ok_or_else(|| BackendError::Message("TS-DEC-104 thiếu device".into()))?;
        let context =
            context.ok_or_else(|| BackendError::Message("TS-DEC-105 thiếu context".into()))?;
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = unsafe { mt.SetMultithreadProtected(true) };
        }

        let mut token: u32 = 0;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-106 DXGI manager: {e}")))?;
        let manager =
            manager.ok_or_else(|| BackendError::Message("TS-DEC-107 thiếu DXGI manager".into()))?;
        unsafe { manager.ResetDevice(&device, token) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-108 ResetDevice: {e}")))?;

        let transform = find_decoder()?;
        if let Ok(attrs) = transform.cast::<windows::Win32::Media::MediaFoundation::IMFAttributes>()
        {
            let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };
        }
        set_decoder_low_latency(&transform);
        // Phải gắn device manager TRƯỚC khi đặt kiểu vào/ra (đã kiểm chứng:
        // đặt sau thì MFT không xuất mẫu IMFDXGIBuffer).
        unsafe {
            transform.ProcessMessage(
                MFT_MESSAGE_SET_D3D_MANAGER,
                windows::core::Interface::as_raw(&manager) as usize,
            )
        }
        .map_err(|e| BackendError::Message(format!("TS-DEC-109 SET_D3D_MANAGER: {e}")))?;
        let in_type = make_h264_input()?;
        unsafe { transform.SetInputType(0, &in_type, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-110 SetInputType: {e}")))?;
        let info = unsafe { transform.GetOutputStreamInfo(0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-111 GetOutputStreamInfo: {e}")))?;
        let provides_samples = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let out_capacity = info.cbSize.max(1 << 20);
        let (width, height) = set_nv12_output_aperture(&transform)?;
        // Đặt lại cờ trễ thấp sau khi đủ kiểu vào/ra: có decoder chỉ đọc lúc này.
        set_decoder_low_latency(&transform);
        if let Ok(attrs) = transform.cast::<windows::Win32::Media::MediaFoundation::IMFAttributes>()
        {
            let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };
        }
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-112 BEGIN_STREAMING: {e}")))?;
        unsafe { transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-113 START_OF_STREAM: {e}")))?;

        Ok(Self {
            transform,
            _manager: manager,
            device,
            context,
            staging: None,
            width,
            height,
            frame_index: 0,
            provides_samples,
            out_capacity,
            spare: None,
            _mf: mf,
        })
    }

    /// Nhận lại bộ đệm của khung đã hiển thị xong để khung sau ghi đè lên.
    pub fn recycle_buffer(&mut self, buf: Vec<u8>) {
        if self
            .spare
            .as_ref()
            .is_none_or(|old| old.capacity() < buf.capacity())
        {
            self.spare = Some(buf);
        }
    }

    pub fn output_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Tải texture NV12 trên GPU về đúng bố cục NV12 liền mạch (Y rồi UV) của
    /// phần hiển thị, bỏ phần đệm căn 16 (vd 1920x1088 -> 1920x1080). Trả kèm
    /// kích thước THẬT đã cắt để bộ gọi không được âm thầm bỏ khung khi texture
    /// của driver có cỡ khác kích thước ảnh hiển thị (lỗi "decoded=0, lỗi=0").
    fn download_nv12(
        &mut self,
        tex: &ID3D11Texture2D,
        subresource: u32,
    ) -> BackendResult<(Vec<u8>, u32, u32)> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        if desc.Width == 0 || desc.Height == 0 {
            return Err(BackendError::Message("TS-DEC-130 texture rỗng".into()));
        }
        // Chỉ xử lý được NV12 8-bit đóng gói: định dạng lạ (vd P010) mà vẫn
        // chép theo NV12 sẽ ra hình sai màu thay vì lỗi rõ ràng. Báo lỗi để
        // luồng nhận tự lùi về bộ giải mã phần mềm (20 lỗi liên tiếp).
        if desc.Format != DXGI_FORMAT_NV12 {
            return Err(BackendError::Message(format!(
                "TS-DEC-136 texture DXVA không phải NV12 (format={})",
                desc.Format.0
            )));
        }
        let need_new = match &self.staging {
            Some((_, w, h)) => *w != desc.Width || *h != desc.Height,
            None => true,
        };
        if need_new {
            let sdesc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: Default::default(),
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: Default::default(),
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            unsafe {
                self.device
                    .CreateTexture2D(&sdesc, None, Some(&mut staging))
            }
            .map_err(|e| BackendError::Message(format!("TS-DEC-131 staging: {e}")))?;
            let staging =
                staging.ok_or_else(|| BackendError::Message("TS-DEC-132 thiếu staging".into()))?;
            self.staging = Some((staging, desc.Width, desc.Height));
        }
        let Some((staging, _, _)) = &self.staging else {
            return Err(BackendError::Message("TS-DEC-133 thiếu staging".into()));
        };
        // Bộ giải mã DXVA (Media Foundation) thường cấp khung ra dưới dạng
        // Texture2DArray (nhiều lát cho DPB) và ghi rõ lát đang chứa ảnh qua
        // GetSubresourceIndex. CopyResource cả texture mảng sang Texture2D
        // không hợp lệ: driver bỏ qua im lặng, staging để nguyên toàn số 0
        // (NV12 0/0 -> màn hình xanh lá) mà giải mã vẫn báo thành công.
        // Chép đúng subresource đã chỉ định sang lát 0 của staging.
        unsafe {
            self.context
                .CopySubresourceRegion(staging, 0, 0, 0, 0, tex, subresource, None)
        };
        let mut mapped = windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|e| BackendError::Message(format!("TS-DEC-134 Map: {e}")))?;
        let vw = self.width.min(desc.Width);
        let vh = self.height.min(desc.Height);
        let row_pitch = mapped.RowPitch as usize;
        // Mặt UV bắt đầu ngay sau mặt Y: `row_pitch * chiều cao texture`.
        // KHÔNG dùng `DepthPitch`: đó là tổng kích thước cả mặt Y lẫn UV
        // (vd texture 1920x1088: DepthPitch = 1920*1088*3/2), lấy nó làm
        // mốc đọc UV sẽ đọc tràn ra ngoài vùng đã Map và sập tiến trình
        // (access violation 0xC0000005 ở máy nhận, đo thật bằng loopback).
        let uv_offset = nv12_uv_offset(row_pitch, desc.Height);
        // Phòng vệ đọc tràn: byte cuối cùng định đọc phải nằm trong vùng đã
        // Map (`DepthPitch` = tổng kích thước của cấp mip). Driver lạ trả
        // pitch/độ sâu lệch chuẩn sẽ tạo hình sai màu hoặc sập tiến trình;
        // báo lỗi để tự lùi về bộ giải mã phần mềm thay vì chép bậy.
        let last_uv_end = uv_offset + (vh as usize / 2).saturating_sub(1) * row_pitch + vw as usize;
        let depth = mapped.DepthPitch as usize;
        if depth > 0 && last_uv_end > depth {
            unsafe { self.context.Unmap(staging, 0) };
            return Err(BackendError::Message(format!(
                "TS-DEC-135 NV12 vượt vùng đã Map: cần {last_uv_end} > DepthPitch {depth}"
            )));
        }
        let src = mapped.pData as *const u8;
        // Cấp phát đúng dung lượng rồi chép từng hàng vào, KHÔNG tô 0 cả 3,1 MB
        // rồi mới ghi đè (tiết kiệm một lượt ghi toàn khung mỗi nhịp 60 fps).
        // Ưu tiên bộ đệm đã dùng ở khung trước (được vòng hiển thị trả lại).
        let need = (vw as usize) * (vh as usize) * 3 / 2;
        let mut out = self.spare.take().unwrap_or_default();
        out.clear();
        if out.capacity() < need {
            out.reserve(need);
        }
        if !src.is_null() && row_pitch >= vw as usize {
            for row in 0..vh as usize {
                out.extend_from_slice(unsafe {
                    std::slice::from_raw_parts(src.add(row * row_pitch), vw as usize)
                });
            }
            for row in 0..(vh / 2) as usize {
                out.extend_from_slice(unsafe {
                    std::slice::from_raw_parts(src.add(uv_offset + row * row_pitch), vw as usize)
                });
            }
        }
        // Phòng vệ: khung NV12 toàn số 0 (Y=0, U=V=0 -> xanh lá) không phải
        // ảnh thật (ảnh đen dải giới hạn có Y=16). Nếu chép texture hỏng
        // (driver lạ, lát sai) thì báo lỗi để luồng nhận tự lùi phần mềm thay
        // vì "kết nối thành công" với màn hình xanh.
        let all_zero = out.is_empty() || out.iter().step_by(4096).all(|&b| b == 0);
        unsafe { self.context.Unmap(staging, 0) };
        if all_zero {
            return Err(BackendError::Message(format!(
                "TS-DEC-138 khung NV12 toan so 0 (texture {}x{}, array={}, sub={})",
                desc.Width, desc.Height, desc.ArraySize, subresource
            )));
        }
        Ok((out, vw, vh))
    }

    fn handle_stream_change(&mut self) -> BackendResult<()> {
        let (w, h) = set_nv12_output_aperture(&self.transform)?;
        self.width = w;
        self.height = h;
        Ok(())
    }

    fn drain_outputs(&mut self) -> BackendResult<Option<(Vec<u8>, u32, u32)>> {
        let mut latest: Option<(Vec<u8>, u32, u32)> = None;
        loop {
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            if !self.provides_samples {
                let ob = unsafe { MFCreateMemoryBuffer(self.out_capacity) }
                    .map_err(|e| BackendError::Message(format!("TS-DEC-140 out buf: {e}")))?;
                let os = unsafe { MFCreateSample() }
                    .map_err(|e| BackendError::Message(format!("TS-DEC-141 out sample: {e}")))?;
                unsafe { os.AddBuffer(&ob) }
                    .map_err(|e| BackendError::Message(format!("TS-DEC-142 add: {e}")))?;
                out.pSample = std::mem::ManuallyDrop::new(Some(os));
            }
            let mut status = 0u32;
            let res = unsafe {
                self.transform
                    .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status)
            };
            match res {
                Ok(()) => {
                    let sample = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    if let Some(s) = &sample
                        && let Ok(buffer) = unsafe { s.GetBufferByIndex(0) }
                    {
                        match buffer.cast::<IMFDXGIBuffer>() {
                            Ok(dxgi) => {
                                let mut res_tex: Option<ID3D11Texture2D> = None;
                                unsafe {
                                    dxgi.GetResource(
                                        &ID3D11Texture2D::IID,
                                        &mut res_tex as *mut _ as *mut *mut core::ffi::c_void,
                                    )
                                }
                                .map_err(|e| {
                                    BackendError::Message(format!("TS-DEC-143 GetResource: {e}"))
                                })?;
                                // Lát trong texture mảng của bộ giải mã (mặc định
                                // lát 0 khi driver không cung cấp chỉ số).
                                let sub = unsafe { dxgi.GetSubresourceIndex() }.unwrap_or(0);
                                if let Some(tex) = res_tex {
                                    latest = Some(self.download_nv12(&tex, sub)?);
                                }
                            }
                            Err(_) => {
                                latest = Some((sample_to_vec(s)?, self.width, self.height));
                            }
                        }
                    }
                    drop(sample);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    let sample = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    drop(sample);
                    break;
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let sample = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    drop(sample);
                    self.handle_stream_change()?;
                }
                Err(e) => {
                    let sample = unsafe { std::mem::ManuallyDrop::take(&mut out.pSample) };
                    drop(sample);
                    return Err(BackendError::Message(format!(
                        "TS-DEC-144 ProcessOutput: {e}"
                    )));
                }
            }
        }
        Ok(latest)
    }
}

impl DecodeBackend for MfDxvaDecoder {
    fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>> {
        let sample = make_input_sample(packet.bytes.as_slice(), self.frame_index)?;
        match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            Ok(()) => {}
            Err(e) if e.code() == windows::Win32::Media::MediaFoundation::MF_E_NOTACCEPTING => {
                // Bộ giải mã còn mẫu ra chưa lấy hết: xả rồi đưa lại.
                let _ = self.drain_outputs()?;
                unsafe { self.transform.ProcessInput(0, &sample, 0) }
                    .map_err(|e| BackendError::Message(format!("TS-DEC-145 ProcessInput: {e}")))?;
            }
            Err(e) => {
                return Err(BackendError::Message(format!(
                    "TS-DEC-145 ProcessInput: {e}"
                )));
            }
        }
        self.frame_index = self.frame_index.saturating_add(1);
        let nv12 = self.drain_outputs()?;
        let Some((nv12, fw, fh)) = nv12 else {
            return Ok(None);
        };
        if fw == 0 || fh == 0 || nv12.len() != (fw as usize) * (fh as usize) * 3 / 2 {
            // Không nên xảy ra vì `download_nv12` trả đúng cỡ đã cắt; giữ kiểm
            // tra để không đưa bộ đệm sai cỡ cho bộ vẽ.
            return Err(BackendError::Message(format!(
                "TS-DEC-146 NV12 sai co: {} byte cho {fw}x{fh}",
                nv12.len()
            )));
        }
        Ok(Some(VideoFrame {
            meta: FrameMeta {
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width: fw,
                height: fh,
                timestamp_100ns: packet.meta.timestamp_100ns,
                keyframe: packet.meta.keyframe,
            },
            payload: FramePayload::Cpu(nv12),
        }))
    }
}

/// Đặt kiểu ra NV12 cho decoder phần cứng và đọc kích thước ảnh hiển thị thật từ
/// `MF_MT_MINIMUM_DISPLAY_APERTURE` (vd texture 1920x1088 nhưng ảnh là 1920x1080).
fn set_nv12_output_aperture(transform: &IMFTransform) -> BackendResult<(u32, u32)> {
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
        let _ = unsafe { candidate.GetUINT32(&MF_MT_D3D_RESOURCE_VERSION) };
        unsafe { transform.SetOutputType(0, &candidate, 0) }
            .map_err(|e| BackendError::Message(format!("TS-DEC-114 SetOutputType: {e}")))?;
        let fs = unsafe { candidate.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
        let fw = (fs >> 32) as u32;
        let fh = (fs & 0xFFFF_FFFF) as u32;
        let mut blob = [0u8; 16];
        let aperture =
            unsafe { candidate.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut blob, None) };
        let (mut w, mut h) = (fw, fh);
        if aperture.is_ok() {
            let cx = i32::from_le_bytes(blob[8..12].try_into().unwrap_or([0; 4]));
            let cy = i32::from_le_bytes(blob[12..16].try_into().unwrap_or([0; 4]));
            if cx > 0 && cy > 0 && cx as u32 <= fw && cy as u32 <= fh {
                w = cx as u32;
                h = cy as u32;
            }
        }
        return Ok((w, h));
    }
    Err(BackendError::Message(
        "TS-DEC-115 decoder phần cứng không có output NV12".into(),
    ))
}

#[cfg(test)]
mod hw_decoder_bench {
    use super::*;

    /// Đo thật bộ giải mã GPU (DXVA) 1080p trên dòng bit của bộ nén phần cứng:
    /// thời gian mỗi khung, độ trễ khung đầu và kích thước NV12 trả ra.
    #[test]
    #[ignore = "bench: do giai ma GPU DXVA 1080p"]
    fn bench_mf_dxva_decode_1080p() {
        let (w, h, fps) = (1920u32, 1080u32, 60u32);
        let mut worker = match crate::encode::HwEncodeWorker::start(w, h, fps, 16_000_000) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("BENCH dxva: khong tao duoc bo nen phan cung: {e}");
                return;
            }
        };
        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                nv12[y * w as usize + x] = (((x / 8 + y / 8) % 200) + 20) as u8;
            }
        }
        let mut packets: Vec<EncodedPacket> = Vec::new();
        let t0 = std::time::Instant::now();
        let mut submitted = 0u32;
        let mut last = t0;
        while packets.len() < 90 && t0.elapsed() < std::time::Duration::from_secs(10) {
            while let Some(p) = worker.try_recv() {
                packets.push(p);
            }
            if submitted < 100 && last.elapsed() >= std::time::Duration::from_millis(16) {
                let meta = FrameMeta {
                    width: w,
                    height: h,
                    keyframe: submitted == 0 || submitted.is_multiple_of(30),
                    ..Default::default()
                };
                if worker.submit(meta, &nv12) {
                    submitted += 1;
                }
                last = std::time::Instant::now();
                nv12[100] = nv12[100].wrapping_add(3);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        drop(worker);
        let mut dec = match MfDxvaDecoder::new() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("BENCH dxva: khong dung duoc bo giai ma GPU: {e}");
                return;
            }
        };
        let mut times: Vec<f64> = Vec::new();
        let mut out_frames = 0usize;
        let mut first_out_packet: Option<usize> = None;
        let mut last_len = 0usize;
        let mut last_dims = (0u32, 0u32);
        for (i, p) in packets.iter().enumerate() {
            let t = std::time::Instant::now();
            match dec.decode(p) {
                Ok(Some(f)) => {
                    out_frames += 1;
                    if first_out_packet.is_none() {
                        first_out_packet = Some(i);
                    }
                    last_dims = (f.meta.width, f.meta.height);
                    if let FramePayload::Cpu(b) = &f.payload {
                        last_len = b.len();
                    }
                    if i > 0 {
                        times.push(t.elapsed().as_secs_f64() * 1000.0);
                    }
                }
                Ok(None) => {}
                Err(e) => eprintln!("BENCH dxva: loi goi #{i}: {e}"),
            }
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let avg = times.iter().sum::<f64>() / times.len().max(1) as f64;
        let p95 = times.get(times.len() * 95 / 100).copied().unwrap_or(0.0);
        let max = times.last().copied().unwrap_or(0.0);
        eprintln!(
            "BENCH dxva decode 1080p: packets={} out={out_frames} first_out_packet={first_out_packet:?} avg={avg:.2}ms p95={p95:.2}ms max={max:.2}ms dims={last_dims:?} nv12={last_len}",
            packets.len()
        );
        assert!(
            out_frames >= packets.len() * 9 / 10,
            "bo giai ma GPU mat qua nhieu khung"
        );
        assert_eq!(
            last_dims,
            (w, h),
            "kich thuoc anh hien thi phai la 1920x1080"
        );
        assert_eq!(last_len, (w * h * 3 / 2) as usize);
        assert_eq!(
            first_out_packet,
            Some(0),
            "phai xuat ngay khung dau (0 khung dem)"
        );
    }

    /// Mốc UV phải là ngay sau mặt Y (`row_pitch * height`), KHÔNG phải
    /// `DepthPitch` (tổng Y+UV). Lấy nhầm DepthPitch từng làm tiến trình
    /// nhận sập bằng access violation khi chép mặt UV (đo thật loopback).
    #[test]
    fn uv_offset_is_right_after_y_plane() {
        // Texture 1920x1088, row_pitch 1920: mặt Y chiếm 1920*1088 byte;
        // DepthPitch (tổng) là 1920*1088*3/2 — mốc đúng phải nhỏ hơn thế.
        assert_eq!(nv12_uv_offset(1920, 1088), 1920 * 1088);
        assert_eq!(nv12_uv_offset(2048, 1080), 2048 * 1080);
        assert_eq!(nv12_uv_offset(1920, 0), 0);
    }

    /// Bộ giải mã DXVA đưa khung ra dưới dạng texture mảng (nhiều lát cho DPB)
    /// và chỉ rõ lát chứa ảnh bằng `GetSubresourceIndex`. `CopyResource` cả mảng
    /// sang staging 2D không hợp lệ (driver bỏ qua, staging toàn 0 -> màn hình
    /// xanh), nên phải chép đúng lát bằng `CopySubresourceRegion`.
    #[test]
    fn copy_subresource_from_nv12_array_reads_selected_slice() {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_DEFAULT,
        };
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let created = unsafe {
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
        };
        if created.is_err() {
            eprintln!("bỏ qua: không tạo được thiết bị D3D11");
            return;
        }
        let device = device.expect("device");
        let context = context.expect("context");
        let (w, h) = (64u32, 32u32);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 2,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut arr: Option<ID3D11Texture2D> = None;
        if unsafe { device.CreateTexture2D(&desc, None, Some(&mut arr)) }.is_err() {
            eprintln!("bỏ qua: driver không tạo được texture NV12 mảng");
            return;
        }
        let arr = arr.expect("array texture");
        // Lát 0: ảnh xám tối (Y=40, U=V=16); lát 1: Y=200, U=64, V=240.
        let make = |y: u8, u: u8, v: u8| {
            let mut b = vec![y; (w * h) as usize];
            for _ in 0..(w * h / 2) {
                b.push(u);
                b.push(v);
            }
            b
        };
        let d0 = make(40, 16, 16);
        let d1 = make(200, 64, 240);
        let depth = w * h * 3 / 2;
        unsafe {
            context.UpdateSubresource(&arr, 0, None, d0.as_ptr().cast(), w, depth);
            context.UpdateSubresource(&arr, 1, None, d1.as_ptr().cast(), w, depth);
        }
        let sdesc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&sdesc, None, Some(&mut staging)) }.expect("staging");
        let staging = staging.expect("staging texture");
        // Chép lát 1 (không phải lát 0) sang staging.
        unsafe { context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &arr, 1, None) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.expect("map");
        let src = mapped.pData as *const u8;
        let row = mapped.RowPitch as usize;
        let uv = unsafe { *src.add(row * h as usize) };
        let v = unsafe { *src.add(row * h as usize + 1) };
        let y = unsafe { *src };
        unsafe { context.Unmap(&staging, 0) };
        assert_eq!(y, 200, "phải đọc mặt Y của lát được chỉ định");
        assert_eq!((uv, v), (64, 240), "phải đọc mặt UV của lát 1");
    }

    /// Bộ giải mã mặc định của giao diện phải chọn đường GPU khi máy có DXVA.
    #[test]
    #[ignore = "diag: kiem tra lua chon bo giai ma tren may that"]
    fn diag_selected_decoder_backend() {
        match H264Decoder::new(true) {
            Ok(d) => eprintln!("DECODER backend={}", d.backend_name()),
            Err(e) => eprintln!("DECODER khong tao duoc: {e}"),
        }
    }
}
