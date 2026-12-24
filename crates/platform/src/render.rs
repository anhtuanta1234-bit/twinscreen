//! Render BGRA frame lên D3D11 flip swap chain.

use windows::Win32::Foundation::{HWND, TRUE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT,
    D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    IDXGIDevice1, IDXGIFactory2, IDXGISwapChain1,
};
use windows::core::Interface;

use crate::traits::{BackendError, BackendResult, FramePayload, RenderBackend, VideoFrame};

/// Chế độ trình chiếu "độ trễ thấp nhất" (D056, mặc định bật từ D065):
/// `Present(0, ALLOW_TEARING)` thay vì khóa nhịp quét màn hình (~bớt tới 16,7 ms
/// độ trễ hiển thị). Người dùng có thể chọn lại chống rách hình ở Cài đặt.
static PRESENT_IMMEDIATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Bật/tắt chế độ trình chiếu không chờ nhịp quét.
pub fn set_present_immediate(on: bool) {
    PRESENT_IMMEDIATE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Chế độ trình chiếu hiện tại có phải "độ trễ thấp nhất" không.
pub fn present_immediate() -> bool {
    PRESENT_IMMEDIATE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Hai lần thử `Present` theo thứ tự ưu tiên: `(SyncInterval, Flags)`. Chế độ
/// "độ trễ thấp nhất" thử Present(0, ALLOW_TEARING) trước, lỗi thì lùi về
/// Present(1, 0); chế độ chống rách làm ngược lại. Trước đây nhánh dự phòng
/// lặp lại đúng lời gọi vừa lỗi nên tearing không được phép là mất hình.
fn present_attempts(immediate: bool) -> [(u32, u32); 2] {
    let tearing = (0, DXGI_PRESENT_ALLOW_TEARING.0);
    let vsync = (1, 0);
    if immediate {
        [tearing, vsync]
    } else {
        [vsync, tearing]
    }
}

pub struct D3D11Renderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swapchain: IDXGISwapChain1,
    /// Bản sao nội dung khung hình trên GPU. Nhờ nó, khi chỉ con trỏ chuột đổi
    /// ta chỉ cần tải lên vùng nhỏ rồi `CopyResource` sang backbuffer, thay vì
    /// tải lại toàn bộ ảnh 1080p (~8 MB) cho từng lần nhích chuột.
    frame_tex: ID3D11Texture2D,
    width: u32,
    height: u32,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    /// Bộ đổi màu/scale NV12 -> BGRA bằng GPU. `None` khi chưa dựng hoặc khi
    /// driver không nhận định dạng; khi đó vòng vẽ quay về đường CPU.
    conv: Option<VideoConvert>,
    /// Đã thử dựng bộ đổi màu GPU và thất bại: đừng thử lại mỗi khung (mỗi lần
    /// thử đều tạo texture/view, rất tốn).
    conv_broken: bool,
}

/// Trạng thái `ID3D11VideoProcessor` đang dùng: texture NV12 đầu vào, bộ xử lý
/// video và hai view. Vì đường GPU chỉ được dùng khi khung nhận == cỡ cửa
/// sổ (xem `nv12_gpu_size_ok`), cỡ input == cỡ output nên chỉ cần nhớ cỡ
/// output. Đổi cỡ khung/cửa sổ thì dựng lại toàn bộ.
struct VideoConvert {
    vctx: ID3D11VideoContext,
    input_tex: ID3D11Texture2D,
    processor: ID3D11VideoProcessor,
    in_view: ID3D11VideoProcessorInputView,
    out_view: ID3D11VideoProcessorOutputView,
    out_w: u32,
    out_h: u32,
}

fn create_nv12_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> BackendResult<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        // Video processor yêu cầu texture đầu vào có cờ render target.
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| BackendError::Message(format!("TS-REN-041 NV12 texture: {e}")))?;
    tex.ok_or_else(|| BackendError::Message("TS-REN-041 missing NV12 texture".into()))
}

fn create_frame_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> BackendResult<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width.max(1),
        Height: height.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| BackendError::Message(format!("TS-REN-004 frame texture: {e}")))?;
    tex.ok_or_else(|| BackendError::Message("TS-REN-004 missing frame texture".into()))
}

/// Dựng bộ đổi màu NV12 -> BGRA + scale trên GPU cho cặp cỡ `in`/`out` đã cho.
/// Tách riêng để đổi cỡ khung hoặc cỡ cửa sổ chỉ việc gọi lại.
fn build_convert(
    device: &ID3D11Device,
    video_device: &ID3D11VideoDevice,
    video_context: &ID3D11VideoContext,
    in_size: (u32, u32),
    out_size: (u32, u32),
    out_tex: &ID3D11Texture2D,
) -> BackendResult<VideoConvert> {
    let (in_w, in_h) = in_size;
    let (out_w, out_h) = out_size;
    let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        },
        InputWidth: in_w,
        InputHeight: in_h,
        OutputFrameRate: DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        },
        OutputWidth: out_w,
        OutputHeight: out_h,
        Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    };
    let enumr = unsafe { video_device.CreateVideoProcessorEnumerator(&content) }.map_err(|e| {
        BackendError::Message(format!("TS-REN-042 CreateVideoProcessorEnumerator: {e}"))
    })?;
    // Driver phải nhận NV12 làm đầu vào và BGRA làm đầu ra; không thì trả lỗi để
    // vòng vẽ dùng lại đường CPU thay vì trình chiếu khung rác.
    let nv12_support = unsafe { enumr.CheckVideoProcessorFormat(DXGI_FORMAT_NV12) }.unwrap_or(0);
    let bgra_support =
        unsafe { enumr.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM) }.unwrap_or(0);
    if nv12_support & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0
        || bgra_support & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0
    {
        return Err(BackendError::Message(
            "TS-REN-043 video processor không nhận NV12 -> BGRA".into(),
        ));
    }
    let processor = unsafe { video_device.CreateVideoProcessor(&enumr, 0) }
        .map_err(|e| BackendError::Message(format!("TS-REN-044 CreateVideoProcessor: {e}")))?;
    let input_tex = create_nv12_texture(device, in_w, in_h)?;

    let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        FourCC: 0,
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPIV {
                MipSlice: 0,
                ArraySlice: 0,
            },
        },
    };
    let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
    unsafe {
        video_device.CreateVideoProcessorInputView(&input_tex, &enumr, &in_desc, Some(&mut in_view))
    }
    .map_err(|e| BackendError::Message(format!("TS-REN-045 input view: {e}")))?;
    let in_view =
        in_view.ok_or_else(|| BackendError::Message("TS-REN-045 missing input view".into()))?;

    let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
        },
    };
    let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
    unsafe {
        video_device.CreateVideoProcessorOutputView(out_tex, &enumr, &out_desc, Some(&mut out_view))
    }
    .map_err(|e| BackendError::Message(format!("TS-REN-046 output view: {e}")))?;
    let out_view =
        out_view.ok_or_else(|| BackendError::Message("TS-REN-046 missing output view".into()))?;

    // NV12 của bộ giải mã là dải giới hạn BT.601, giống công thức CPU cũ
    // (hệ số 298/516/-100/-208/409, trừ 16/128). Đặt cùng ma trận để màu không
    // lệch so với trước khi chuyển sang GPU.
    let color_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
    unsafe {
        video_context.VideoProcessorSetStreamFrameFormat(
            &processor,
            0,
            D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        );
        video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &color_space);
        video_context.VideoProcessorSetOutputColorSpace(&processor, &color_space);
    }

    Ok(VideoConvert {
        vctx: video_context.clone(),
        input_tex,
        processor,
        in_view,
        out_view,
        out_w,
        out_h,
    })
}

/// Đường GPU cho khung NV12 chỉ hợp lệ khi khung nhận đúng cỡ cửa sổ
/// (`out_w`/`out_h`). Khi hai cỡ khác, `ID3D11VideoProcessor` phải scale khung
/// input sang output, và scale của video processor là bilinear nên hình bị
/// mờ; người gọi phải quay về đường CPU (nearest-neighbor) để sắc nét.
fn nv12_gpu_size_ok(src_w: u32, src_h: u32, out_w: u32, out_h: u32) -> bool {
    src_w == out_w && src_h == out_h
}

impl D3D11Renderer {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> BackendResult<Self> {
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
        }
        .map_err(|e| BackendError::Message(format!("TS-REN-001 D3D11CreateDevice: {e}")))?;
        let device =
            device.ok_or_else(|| BackendError::Message("TS-REN-001 missing device".into()))?;
        let context =
            context.ok_or_else(|| BackendError::Message("TS-REN-001 missing context".into()))?;
        // Hàng đợi trình chiếu = 1 khung. Mặc định DXGI giữ tới 3 khung chờ, nghĩa
        // là hình có thể trễ thêm 2 khung (~33 ms ở 60 fps) so với lúc vẽ xong.
        // Đặt 1 để khung vừa vẽ là khung sắp hiện.
        if let Ok(dxgi_dev) = device.cast::<IDXGIDevice1>() {
            unsafe {
                let _ = dxgi_dev.SetMaximumFrameLatency(1);
            }
        }

        let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory1() }
            .map_err(|e| BackendError::Message(format!("TS-REN-002 DXGI factory: {e}")))?;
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
            // Cho phép tearing: Presents ngay không chờ đồng bộ dọc để giảm độ trễ hiển thị.
            Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
        };
        let swapchain = unsafe { factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None) }
            .map_err(|e| BackendError::Message(format!("TS-REN-003 swapchain: {e}")))?;
        let frame_tex = create_frame_texture(&device, width, height)?;
        let video_device = device
            .cast::<ID3D11VideoDevice>()
            .map_err(|e| BackendError::Message(format!("TS-REN-005 ID3D11VideoDevice: {e}")))?;
        let video_context = context
            .cast::<ID3D11VideoContext>()
            .map_err(|e| BackendError::Message(format!("TS-REN-006 ID3D11VideoContext: {e}")))?;

        Ok(Self {
            device,
            context,
            swapchain,
            frame_tex,
            width,
            height,
            video_device,
            video_context,
            conv: None,
            conv_broken: false,
        })
    }

    fn present_bgra(&mut self, data: &[u8]) -> BackendResult<()> {
        let pitch = self.width * 4;
        let expected = (pitch as usize) * (self.height as usize);
        if data.len() < expected {
            return Err(BackendError::Message(format!(
                "TS-REN-011 BGRA buffer quá nhỏ: {} < {expected}",
                data.len()
            )));
        }
        // Tải toàn bộ khung lên texture nội bộ, rồi chép sang backbuffer trên GPU.
        // Nhờ vậy các lần sau chỉ cần cập nhật vùng con trỏ nhỏ (xem
        // `present_region_bgra`) mà vẫn giữ đúng nội dung nền.
        unsafe {
            self.context.UpdateSubresource(
                &self.frame_tex,
                0,
                None,
                data.as_ptr().cast(),
                pitch,
                0,
            );
        }
        self.blit_and_present()
    }

    /// Chỉ tải lên vùng `(x, y, w, h)` của buffer BGRA rồi trình chiếu. Dùng cho
    /// đường vẽ lại con trỏ: vùng thường chỉ vài chục pixel, thay vì 8 MB.
    fn present_region_bgra(
        &mut self,
        data: &[u8],
        rect: (i32, i32, i32, i32),
    ) -> BackendResult<()> {
        let (x, y, w, h) = rect;
        let pitch = self.width * 4;
        let expected = (pitch as usize) * (self.height as usize);
        if data.len() < expected {
            return Err(BackendError::Message(format!(
                "TS-REN-031 BGRA buffer quá nhỏ: {} < {expected}",
                data.len()
            )));
        }
        let fw = self.width as i32;
        let fh = self.height as i32;
        let x0 = x.max(0).min(fw);
        let y0 = y.max(0).min(fh);
        let x1 = x.saturating_add(w).max(0).min(fw);
        let y1 = y.saturating_add(h).max(0).min(fh);
        if x1 <= x0 || y1 <= y0 {
            // Vùng rỗng (ngoài khung): không có gì để cập nhật.
            return Ok(());
        }
        let offset = (y0 as usize) * (pitch as usize) + (x0 as usize) * 4;
        let box_ = D3D11_BOX {
            left: x0 as u32,
            top: y0 as u32,
            front: 0,
            right: x1 as u32,
            bottom: y1 as u32,
            back: 1,
        };
        // Con trỏ trỏ vào đầu vùng; mỗi hàng nguồn vẫn cách nhau đúng `pitch`
        // của cả khung (UpdateSubresource đọc theo pSrcRowPitch).
        unsafe {
            self.context.UpdateSubresource(
                &self.frame_tex,
                0,
                Some(&box_),
                data.as_ptr().add(offset).cast(),
                pitch,
                0,
            );
        }
        self.blit_and_present()
    }

    /// Đổi màu NV12 -> BGRA trên GPU rồi Present (chỉ khi khung nhận đúng
    /// cỡ cửa sổ, không scale). Nhờ vậy máy nhận không còn cấp phát 8,3 MB và
    /// chạy vòng lặp điểm ảnh trên CPU mỗi khung. Trả `Ok(false)` khi dữ liệu,
    /// cỡ không hợp lệ (kể cả cỡ khác cửa sổ) hoặc driver thiếu video
    /// processor — người gọi dùng lại đường CPU, không vẽ khung rác.
    pub fn render_nv12(&mut self, nv12: &[u8], src_w: u32, src_h: u32) -> BackendResult<bool> {
        if src_w < 2 || src_h < 2 || !src_w.is_multiple_of(2) || !src_h.is_multiple_of(2) {
            return Ok(false);
        }
        // Khung nhận phải cùng cỡ cửa sổ: nếu khác, video processor sẽ scale
        // (bilinear) nên hình bị mờ. Trả `Ok(false)` để người gọi dùng lại
        // đường CPU (nearest-neighbor) thay vì vẽ khung mờ.
        if !nv12_gpu_size_ok(src_w, src_h, self.width, self.height) {
            return Ok(false);
        }
        // NV12: mặt Y đủ khung + mặt UV nửa khung.
        let need = (src_w as usize) * (src_h as usize) * 3 / 2;
        if nv12.len() < need || self.conv_broken {
            return Ok(false);
        }
        // Đầu check trên đã yêu cầu khung nhận == cỡ cửa sổ, nên chỉ cần
        // kiểm tra bộ đổi màu còn dùng đúng cỡ hiện tại của renderer.
        let stale = match &self.conv {
            Some(c) => c.out_w != self.width || c.out_h != self.height,
            None => true,
        };
        if stale {
            match build_convert(
                &self.device,
                &self.video_device,
                &self.video_context,
                (src_w, src_h),
                (self.width, self.height),
                &self.frame_tex,
            ) {
                Ok(c) => self.conv = Some(c),
                Err(e) => {
                    self.conv_broken = true;
                    return Err(e);
                }
            }
        }
        let Some(conv) = &self.conv else {
            return Ok(false);
        };
        // Tải 3,1 MB NV12 lên GPU (thay vì 8,3 MB BGRA) rồi để GPU đổi màu/scale.
        unsafe {
            self.context.UpdateSubresource(
                &conv.input_tex,
                0,
                None,
                nv12.as_ptr().cast(),
                src_w,
                0,
            );
        }
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: TRUE,
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: core::mem::ManuallyDrop::new(Some(conv.in_view.clone())),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: core::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        let blt = unsafe {
            conv.vctx
                .VideoProcessorBlt(&conv.processor, &conv.out_view, 0, &[stream])
        };
        if let Err(e) = blt {
            // Lỗi một lần thì bỏ hẳn đường GPU cho phiên này; đường CPU vẫn cho
            // hình đúng thay vì đứng im.
            self.conv = None;
            self.conv_broken = true;
            return Err(BackendError::Message(format!(
                "TS-REN-047 VideoProcessorBlt: {e}"
            )));
        }
        self.blit_and_present()?;
        Ok(true)
    }

    fn blit_and_present(&self) -> BackendResult<()> {
        let backbuffer: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0) }
            .map_err(|e| BackendError::Message(format!("TS-REN-010 GetBuffer: {e}")))?;
        // CopyResource chạy trên GPU, rẻ hơn nhiều so với tải CPU toàn khung.
        unsafe { self.context.CopyResource(&backbuffer, &self.frame_tex) };
        // Mặc định đồng bộ theo nhịp quét màn hình (SyncInterval = 1) để hình
        // chuyển động đều 60 nhịp/giây, không rách hình. Trước đây dùng
        // Present(0, ALLOW_TEARING): khung hiện ngay giữa lúc màn hình đang quét
        // nên khi kéo cửa sổ, nửa trên và nửa dưới của cửa sổ lệch nhau một nhịp.
        // Người dùng có thể chọn chế độ "Độ trễ thấp nhất" (D056): Present(0,
        // ALLOW_TEARING) hiện khung ngay, không chờ nhịp quét kế tiếp (bớt tới
        // ~16,7 ms), đổi lại có thể thấy rách hình khi hình chuyển động nhanh.
        // Vẫn giữ SetMaximumFrameLatency(1) để chỉ chờ tối đa một nhịp; driver
        // không nhận SyncInterval 1 thì mới quay lại Present(0, tearing) để
        // không mất hình.
        // Gọi lần một theo chế độ chọn; lỗi thì thử cách CÒN LẠI chứ không lặp
        // lại đúng lời gọi vừa lỗi. Trước đây nhánh dự phòng gọi lại Present(0,
        // ALLOW_TEARING) y hệt nên khi cửa sổ/driver không cho tearing thì mọi
        // khung đều báo lỗi TS-REN-012 (hình đứng hoặc giật). Giờ tearing lỗi
        // thì quay sang Present(1, 0) khóa vsync; vsync lỗi thì thử tearing.
        let [first_try, fallback_try] = present_attempts(present_immediate());
        let first = unsafe {
            self.swapchain
                .Present(first_try.0, DXGI_PRESENT(first_try.1))
        };
        if first.is_err() {
            let retry = unsafe {
                self.swapchain
                    .Present(fallback_try.0, DXGI_PRESENT(fallback_try.1))
            };
            if retry.is_err() {
                return Err(BackendError::Message(format!(
                    "TS-REN-012 Present: {first:?} / {retry:?}"
                )));
            }
        }
        Ok(())
    }
}

impl D3D11Renderer {
    /// Đổi kích thước bộ đệm theo cửa sổ (gọi khi cửa sổ đổi cỡ/full màn hình).
    pub fn resize_buffers(&mut self, width: u32, height: u32) -> BackendResult<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        unsafe {
            self.swapchain.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING,
            )
        }
        .map_err(|e| BackendError::Message(format!("TS-REN-013 ResizeBuffers: {e}")))?;
        self.width = width;
        self.height = height;
        self.frame_tex = create_frame_texture(&self.device, width, height)?;
        // Output view cũ trỏ vào texture vừa bị thay: dựng lại ở khung kế tiếp.
        self.conv = None;
        self.conv_broken = false;
        Ok(())
    }
}

impl D3D11Renderer {
    /// Present thẳng một buffer BGRA có sẵn mà không sao chép thêm: dùng cho
    /// đường vẽ lại con trỏ (gọi tới vài trăm lần/giây ở máy nhận).
    pub fn render_bgra(&mut self, data: &[u8], width: u32, height: u32) -> BackendResult<()> {
        if width != self.width || height != self.height {
            return Err(BackendError::Message(format!(
                "TS-REN-030 render_bgra sai cỡ: {width}x{height} != {}x{}",
                self.width, self.height
            )));
        }
        self.present_bgra(data)
    }

    /// Cập nhật một vùng nhỏ của buffer BGRA rồi trình chiếu. Dùng khi chỉ con
    /// trỏ/dải nút đổi: giảm mạnh dữ liệu phải tải lên GPU so với toàn khung.
    pub fn render_region_bgra(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        rect: (i32, i32, i32, i32),
    ) -> BackendResult<()> {
        if width != self.width || height != self.height {
            return Err(BackendError::Message(format!(
                "TS-REN-032 render_region_bgra sai cỡ: {width}x{height} != {}x{}",
                self.width, self.height
            )));
        }
        self.present_region_bgra(data, rect)
    }
}

impl RenderBackend for D3D11Renderer {
    fn render(&mut self, frame: &VideoFrame) -> BackendResult<()> {
        match &frame.payload {
            FramePayload::Cpu(data) => self.present_bgra(data),
            FramePayload::GpuTexture(_) => Err(BackendError::Message(
                "TS-REN-020 render GPU texture chưa nối (cần GPU color convert)".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_STAGING,
    };

    /// Nhánh dự phòng của Present phải là cách KHÁC nhánh đầu (trước đây lặp
    /// lại đúng Present(0, ALLOW_TEARING) nên tearing lỗi là mọi khung lỗi theo).
    #[test]
    fn present_fallback_uses_other_sync_mode() {
        let imm = present_attempts(true);
        assert_eq!(imm[0], (0, DXGI_PRESENT_ALLOW_TEARING.0));
        assert_eq!(imm[1], (1, 0));
        let vs = present_attempts(false);
        assert_eq!(vs[0], (1, 0));
        assert_eq!(vs[1], (0, DXGI_PRESENT_ALLOW_TEARING.0));
    }

    /// Đường GPU NV12 chỉ dùng khi khung nhận đúng cỡ cửa sổ (không scale).
    /// Cỡ khác (vd khung 1920x1088, cửa sổ 1920x1080) phải quay về CPU
    /// nearest-neighbor để không bị video processor scale theo bilinear.
    #[test]
    fn nv12_gpu_size_ok_requires_same_size_as_output() {
        // Cùng cỡ: GPU được dùng.
        assert!(nv12_gpu_size_ok(1920, 1080, 1920, 1080));
        // Khác chiều cao (1088 vs 1080): không được dùng GPU.
        assert!(!nv12_gpu_size_ok(1920, 1088, 1920, 1080));
        // Khác chiều rộng: không được dùng GPU.
        assert!(!nv12_gpu_size_ok(1280, 720, 1920, 1080));
        // Cả hai khác: không được dùng GPU.
        assert!(!nv12_gpu_size_ok(1280, 720, 1920, 1080));
    }

    /// Đường GPU NV12 -> BGRA phải chạy thật trên máy này và cho màu đúng: Y=235,
    /// UV=128 là trắng. Máy không có video processor thì bỏ qua (đường CPU vẫn là
    /// phương án dự phòng), không báo hỏng.
    #[test]
    fn gpu_nv12_convert_produces_expected_colors() {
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
        let video_device: ID3D11VideoDevice = match device.cast() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("bỏ qua: thiết bị không có ID3D11VideoDevice");
                return;
            }
        };
        let video_context: ID3D11VideoContext = match context.cast() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("bỏ qua: thiết bị không có ID3D11VideoContext");
                return;
            }
        };
        let (w, h) = (64u32, 36u32);
        let out_tex = create_frame_texture(&device, w, h).expect("out texture");
        let conv = match build_convert(
            &device,
            &video_device,
            &video_context,
            (w, h),
            (w, h),
            &out_tex,
        ) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("bỏ qua: {e}");
                return;
            }
        };
        // Khung trắng: Y = 235 (dải giới hạn), UV = 128 (không sắc).
        let mut nv12 = vec![235u8; (w * h) as usize];
        nv12.extend(std::iter::repeat_n(128u8, (w * h / 2) as usize));
        unsafe {
            context.UpdateSubresource(&conv.input_tex, 0, None, nv12.as_ptr().cast(), w, 0);
        }
        let make_stream = || D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: TRUE,
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: core::mem::ManuallyDrop::new(Some(conv.in_view.clone())),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: core::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        unsafe {
            conv.vctx
                .VideoProcessorBlt(&conv.processor, &conv.out_view, 0, &[make_stream()])
                .expect("video processor blt");
        }
        let sdesc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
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
        unsafe { context.CopyResource(&staging, &out_tex) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.expect("map");
        let px = mapped.pData as *const u8;
        let (b, g, r, a) = unsafe { (*px, *px.add(1), *px.add(2), *px.add(3)) };
        unsafe { context.Unmap(&staging, 0) };
        assert!(
            b >= 250 && g >= 250 && r >= 250 && a == 255,
            "Y=235 phải ra trắng, nhận được B={b} G={g} R={r} A={a}"
        );

        // Đỏ: Y=81, U=90, V=240 (BT.601 dải giới hạn). Nếu hoán vị U/V thì sẽ ra
        // xanh dương — đây là lỗi rất khó thấy bằng mắt khi xem hình thật.
        let mut nv12 = vec![81u8; (w * h) as usize];
        for i in 0..(w * h / 2) as usize {
            nv12.push(if i % 2 == 0 { 90 } else { 240 });
        }
        unsafe {
            context.UpdateSubresource(&conv.input_tex, 0, None, nv12.as_ptr().cast(), w, 0);
            conv.vctx
                .VideoProcessorBlt(&conv.processor, &conv.out_view, 0, &[make_stream()])
                .expect("blt đỏ");
            context.CopyResource(&staging, &out_tex);
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map đỏ");
        }
        let px = mapped.pData as *const u8;
        let (b, g, r, a) = unsafe { (*px, *px.add(1), *px.add(2), *px.add(3)) };
        unsafe { context.Unmap(&staging, 0) };
        assert!(
            r >= 240 && g <= 20 && b <= 20 && a == 255,
            "Y=81 U=90 V=240 phải ra đỏ, nhận được B={b} G={g} R={r} A={a}"
        );
    }

    /// Đo chi phí thật của đường GPU ở 1080p: tải NV12 lên + đổi màu/scale.
    /// So với đường CPU cũ (8,66 ms decode + 4,87 ms đổi màu) để biết đã bớt được gì.
    #[test]
    #[ignore = "đo GPU NV12 -> BGRA 1080p"]
    fn bench_gpu_nv12_1080p() {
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
        assert!(created.is_ok(), "cần thiết bị D3D11 để đo");
        let device = device.expect("device");
        let context = context.expect("context");
        let video_device: ID3D11VideoDevice = device.cast().expect("video device");
        let video_context: ID3D11VideoContext = context.cast().expect("video context");
        let (w, h) = (1920u32, 1080u32);
        let out_tex = create_frame_texture(&device, w, h).expect("out texture");
        let conv = build_convert(
            &device,
            &video_device,
            &video_context,
            (w, h),
            (w, h),
            &out_tex,
        )
        .expect("video processor");
        let nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        let make_stream = || D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: TRUE,
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: core::mem::ManuallyDrop::new(Some(conv.in_view.clone())),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: core::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        let n = 120u32;
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            unsafe {
                context.UpdateSubresource(&conv.input_tex, 0, None, nv12.as_ptr().cast(), w, 0);
                conv.vctx
                    .VideoProcessorBlt(&conv.processor, &conv.out_view, 0, &[make_stream()])
                    .expect("blt");
            }
        }
        let per = t0.elapsed().as_secs_f64() * 1000.0 / f64::from(n);
        eprintln!("GPU NV12->BGRA 1080p: {per:.2} ms/khung (gồm tải 3,1 MB lên GPU)");
    }
}
