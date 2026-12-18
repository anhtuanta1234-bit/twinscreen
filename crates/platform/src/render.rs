//! Render BGRA frame lên D3D11 flip swap chain.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT_ALLOW_TEARING, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_EFFECT_FLIP_DISCARD, IDXGIDevice1, IDXGIFactory2,
    IDXGISwapChain1,
};
use windows::core::Interface;

use crate::traits::{BackendError, BackendResult, FramePayload, RenderBackend, VideoFrame};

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
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| BackendError::Message(format!("TS-REN-004 frame texture: {e}")))?;
    tex.ok_or_else(|| BackendError::Message("TS-REN-004 missing frame texture".into()))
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

        Ok(Self {
            device,
            context,
            swapchain,
            frame_tex,
            width,
            height,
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

    fn blit_and_present(&self) -> BackendResult<()> {
        let backbuffer: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0) }
            .map_err(|e| BackendError::Message(format!("TS-REN-010 GetBuffer: {e}")))?;
        // CopyResource chạy trên GPU, rẻ hơn nhiều so với tải CPU toàn khung.
        unsafe { self.context.CopyResource(&backbuffer, &self.frame_tex) };
        // Present(0) + cờ tearing: hiện ngay, không chờ đồng bộ dọc và không phải
        // xếp hàng ở DWM, nên hình tới màn hình sớm hơn ~1 khung. Swap chain đã
        // được tạo với `ALLOW_TEARING` ở trên. Nếu driver từ chối cờ này (một số
        // driver màn hình ảo) thì Present lại không cờ để không mất hình.
        if let Err(e) = unsafe { self.swapchain.Present(0, DXGI_PRESENT_ALLOW_TEARING) }.ok() {
            unsafe { self.swapchain.Present(0, Default::default()) }
                .ok()
                .map_err(|e2| BackendError::Message(format!("TS-REN-012 Present: {e} / {e2}")))?;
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
