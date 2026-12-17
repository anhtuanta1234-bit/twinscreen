//! Render BGRA frame lên D3D11 flip swap chain.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_EFFECT_FLIP_DISCARD, IDXGIFactory2,
    IDXGISwapChain1,
};

use crate::traits::{BackendError, BackendResult, FramePayload, RenderBackend, VideoFrame};

pub struct D3D11Renderer {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    swapchain: IDXGISwapChain1,
    width: u32,
    height: u32,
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

        Ok(Self {
            _device: device,
            context,
            swapchain,
            width,
            height,
        })
    }

    fn present_bgra(&self, data: &[u8]) -> BackendResult<()> {
        let backbuffer: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0) }
            .map_err(|e| BackendError::Message(format!("TS-REN-010 GetBuffer: {e}")))?;
        let pitch = self.width * 4;
        let expected = (pitch as usize) * (self.height as usize);
        if data.len() < expected {
            return Err(BackendError::Message(format!(
                "TS-REN-011 BGRA buffer quá nhỏ: {} < {expected}",
                data.len()
            )));
        }
        unsafe {
            self.context
                .UpdateSubresource(&backbuffer, 0, None, data.as_ptr().cast(), pitch, 0);
        }
        // Present(0): không chờ vsync (đã bật ALLOW_TEARING) để chuột/hình phản hồi tức thì.
        unsafe { self.swapchain.Present(0, Default::default()) }
            .ok()
            .map_err(|e| BackendError::Message(format!("TS-REN-012 Present: {e}")))?;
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
                DXGI_SWAP_CHAIN_FLAG(0),
            )
        }
        .map_err(|e| BackendError::Message(format!("TS-REN-013 ResizeBuffers: {e}")))?;
        self.width = width;
        self.height = height;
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
