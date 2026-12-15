//! Chụp màn hình bằng Desktop Duplication (DXGI), giữ texture trên GPU.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice,
    IDXGIOutput, IDXGIOutput1, IDXGIResource,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Interface;

use crate::traits::{
    BackendError, BackendResult, CaptureBackend, FrameMeta, FramePayload, VideoFrame,
};

pub struct DxgiCapture {
    dup: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    width: u32,
    height: u32,
}

impl DxgiCapture {
    pub fn new() -> BackendResult<Self> {
        Self::new_inner(false)
    }

    /// Chụp đầu ra cuối cùng của bộ điều hợp (thường là màn hình ảo vừa bật ở máy gửi).
    /// [CẦN NGƯỜI TEST] xác nhận thứ tự liệt kê trên máy thật có driver MttVDD.
    pub fn new_last_output() -> BackendResult<Self> {
        Self::new_inner(true)
    }

    fn new_inner(pick_last: bool) -> BackendResult<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| BackendError::Message(format!("TS-CAP-001 COM init: {e}")))?;

        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| BackendError::Message(format!("TS-CAP-002 D3D11 device: {e}")))?;

        let device =
            device.ok_or_else(|| BackendError::Message("TS-CAP-002 missing device".into()))?;
        let context =
            context.ok_or_else(|| BackendError::Message("TS-CAP-002 missing context".into()))?;

        let dxgi: IDXGIDevice = device
            .cast()
            .map_err(|e| BackendError::Message(format!("TS-CAP-003 QI IDXGIDevice: {e}")))?;
        let adapter = unsafe { dxgi.GetAdapter() }
            .map_err(|e| BackendError::Message(format!("TS-CAP-003 adapter: {e}")))?;
        let output: IDXGIOutput = if pick_last {
            let mut last: Option<IDXGIOutput> = None;
            for i in 0..16u32 {
                match unsafe { adapter.EnumOutputs(i) } {
                    Ok(o) => last = Some(o),
                    Err(_) => break,
                }
            }
            last.ok_or_else(|| BackendError::Message("TS-CAP-003 không có output nào".into()))?
        } else {
            unsafe { adapter.EnumOutputs(0) }
                .map_err(|e| BackendError::Message(format!("TS-CAP-003 output: {e}")))?
        };
        let output1: IDXGIOutput1 = output
            .cast()
            .map_err(|e| BackendError::Message(format!("TS-CAP-004 QI Output1: {e}")))?;
        let dup = unsafe { output1.DuplicateOutput(&device) }
            .map_err(|e| BackendError::Message(format!("TS-CAP-004 DuplicateOutput: {e}")))?;

        let dup_desc = unsafe { dup.GetDesc() };
        let width = dup_desc.ModeDesc.Width;
        let height = dup_desc.ModeDesc.Height;

        Ok(Self {
            dup,
            context,
            device,
            width,
            height,
        })
    }

    fn copy_to_owned_texture(&self, resource: IDXGIResource) -> BackendResult<ID3D11Texture2D> {
        let src: ID3D11Texture2D = resource
            .cast()
            .map_err(|e| BackendError::Message(format!("TS-CAP-006 cast texture: {e}")))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc) };
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.BindFlags = Default::default();
        desc.CPUAccessFlags = Default::default();
        desc.MiscFlags = Default::default();

        let mut dst: Option<ID3D11Texture2D> = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut dst)) }
            .map_err(|e| BackendError::Message(format!("TS-CAP-006 CreateTexture2D: {e}")))?;
        let dst =
            dst.ok_or_else(|| BackendError::Message("TS-CAP-006 missing dst texture".into()))?;
        unsafe { self.context.CopyResource(&dst, &src) };
        Ok(dst)
    }
}

impl CaptureBackend for DxgiCapture {
    fn next_frame(&mut self) -> BackendResult<Option<VideoFrame>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let acquired = unsafe { self.dup.AcquireNextFrame(100, &mut info, &mut resource) };
        if let Err(e) = acquired {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(None);
            }
            if e.code() == DXGI_ERROR_ACCESS_LOST {
                return Err(BackendError::Message(format!(
                    "TS-CAP-008 access lost: {e}"
                )));
            }
            return Err(BackendError::Message(format!("TS-CAP-005 acquire: {e}")));
        }

        let Some(resource) = resource else {
            unsafe { self.dup.ReleaseFrame() }
                .map_err(|e| BackendError::Message(format!("TS-CAP-007 release: {e}")))?;
            return Ok(None);
        };

        let texture = match self.copy_to_owned_texture(resource) {
            Ok(t) => t,
            Err(e) => {
                let _ = unsafe { self.dup.ReleaseFrame() };
                return Err(e);
            }
        };
        unsafe { self.dup.ReleaseFrame() }
            .map_err(|e| BackendError::Message(format!("TS-CAP-007 release: {e}")))?;

        let ts = info.LastPresentTime;
        Ok(Some(VideoFrame {
            meta: FrameMeta {
                width: self.width,
                height: self.height,
                timestamp_100ns: ts,
                keyframe: false,
            },
            payload: FramePayload::GpuTexture(texture),
        }))
    }
}

impl DxgiCapture {
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub fn context(&self) -> &ID3D11DeviceContext {
        &self.context
    }
}
