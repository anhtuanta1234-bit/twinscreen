//! Chụp màn hình bằng Desktop Duplication (DXGI), giữ texture trên GPU.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice,
    IDXGIOutput1, IDXGIResource,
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
    origin_x: i32,
    origin_y: i32,
}

impl DxgiCapture {
    pub fn new() -> BackendResult<Self> {
        Self::new_inner(0)
    }

    /// Chụp đầu ra cuối cùng của bộ điều hợp mặc định (hành vi cũ).
    pub fn new_last_output() -> BackendResult<Self> {
        Self::new_inner(1)
    }

    /// Chụp đầu ra màn hình ảo trên bất kỳ bộ điều hợp nào: đầu ra có tọa độ desktop
    /// không bắt đầu ở gốc (0,0) như màn hình chính khi đang Extend. Không thấy thì
    /// rơi về đầu ra đầu tiên của bộ điều hợp mặc định.
    pub fn new_virtual_output() -> BackendResult<Self> {
        Self::new_inner(2)
    }

    // mode: 0 = đầu ra đầu của adapter mặc định, 1 = đầu ra cuối của adapter mặc định,
    //       2 = đầu ra màn hình ảo trên mọi adapter (rơi về đầu ra đầu khi không thấy).
    fn new_inner(mode: u8) -> BackendResult<Self> {
        let caplog = |msg: &str| {
            use std::io::Write;
            let path = std::env::temp_dir().join("TwinScreen-capture.log");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
            {
                let _ = writeln!(f, "{msg}");
            }
        };
        caplog(&format!("new_inner mode={mode}"));
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| BackendError::Message(format!("TS-CAP-001 COM init: {e}")))?;

        // Thiết bị mặc định (adapter phần cứng chính): việc truyền adapter tường minh
        // từ factory_enum luôn lỗi 0x80070057 trên máy này nên không dùng cách đó.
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

        let mut outputs: Vec<windows::Win32::Graphics::Dxgi::IDXGIOutput> = Vec::new();
        for oi in 0..16u32 {
            match unsafe { adapter.EnumOutputs(oi) } {
                Ok(o) => outputs.push(o),
                Err(_) => break,
            }
        }
        caplog(&format!("default adapter outputs={}", outputs.len()));
        if outputs.is_empty() {
            return Err(BackendError::Message(
                "TS-CAP-003 không có output nào".into(),
            ));
        }
        for o in &outputs {
            if let Ok(d) = unsafe { o.GetDesc() } {
                caplog(&format!(
                    "output coords=({},{})-({},{}) attached={}",
                    d.DesktopCoordinates.left,
                    d.DesktopCoordinates.top,
                    d.DesktopCoordinates.right,
                    d.DesktopCoordinates.bottom,
                    d.AttachedToDesktop.as_bool()
                ));
            }
        }
        let output: windows::Win32::Graphics::Dxgi::IDXGIOutput = match mode {
            1 => outputs
                .last()
                .cloned()
                .unwrap_or_else(|| outputs[0].clone()),
            2 => outputs
                .iter()
                .find(|o| match unsafe { (*o).GetDesc() } {
                    Ok(d) => {
                        (d.DesktopCoordinates.left != 0 || d.DesktopCoordinates.top != 0)
                            && d.AttachedToDesktop.as_bool()
                    }
                    Err(_) => false,
                })
                .cloned()
                .unwrap_or_else(|| outputs[0].clone()),
            _ => outputs[0].clone(),
        };
        let (origin_x, origin_y) = match unsafe { output.GetDesc() } {
            Ok(d) => (d.DesktopCoordinates.left, d.DesktopCoordinates.top),
            Err(_) => (0, 0),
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
            origin_x,
            origin_y,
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
        let pp = info.PointerPosition;
        Ok(Some(VideoFrame {
            meta: FrameMeta {
                width: self.width,
                height: self.height,
                timestamp_100ns: ts,
                keyframe: false,
                cursor_x: pp.Position.x - self.origin_x,
                cursor_y: pp.Position.y - self.origin_y,
                cursor_visible: pp.Visible.as_bool(),
                output_origin_x: self.origin_x,
                output_origin_y: self.origin_y,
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

#[cfg(test)]
mod diag_tests {
    #[test]
    #[ignore = "diagnostic enumerates DXGI adapters/outputs"]
    fn diag_enumerate_displays() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            )
        };
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.expect("factory");
        for ai in 0..8u32 {
            let Ok(adapter) = (unsafe { factory.EnumAdapters(ai) }) else {
                break;
            };
            let desc = unsafe { adapter.GetDesc() }.expect("adapter desc");
            {
                use windows::Win32::Foundation::HMODULE;
                use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
                use windows::Win32::Graphics::Direct3D11::{
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                    ID3D11Device, ID3D11DeviceContext,
                };
                let mut dev: Option<ID3D11Device> = None;
                let mut ctx: Option<ID3D11DeviceContext> = None;
                let levels = [
                    windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
                    windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_10_1,
                ];
                let r1 = unsafe {
                    D3D11CreateDevice(
                        Some(&adapter),
                        D3D_DRIVER_TYPE_HARDWARE,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut dev),
                        None,
                        Some(&mut ctx),
                    )
                };
                eprintln!("  CREATE_DEVICE_ON_ADAPTER: {r1:?}");
                {
                    use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_FLAG;
                    let mut d3: Option<ID3D11Device> = None;
                    let mut c3: Option<ID3D11DeviceContext> = None;
                    let r3 = unsafe {
                        D3D11CreateDevice(
                            Some(&adapter),
                            D3D_DRIVER_TYPE_HARDWARE,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_FLAG(0),
                            None,
                            D3D11_SDK_VERSION,
                            Some(&mut d3),
                            None,
                            Some(&mut c3),
                        )
                    };
                    eprintln!("  CREATE_NO_FLAGS: {r3:?}");
                    let mut d4: Option<ID3D11Device> = None;
                    let mut c4: Option<ID3D11DeviceContext> = None;
                    let r4 = unsafe {
                        D3D11CreateDevice(
                            Some(&adapter),
                            windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_REFERENCE,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_FLAG(0),
                            None,
                            D3D11_SDK_VERSION,
                            Some(&mut d4),
                            None,
                            Some(&mut c4),
                        )
                    };
                    eprintln!("  CREATE_REFERENCE: {r4:?}");
                }
                let mut dev2: Option<ID3D11Device> = None;
                let mut ctx2: Option<ID3D11DeviceContext> = None;
                let r2 = unsafe {
                    D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut dev2),
                        None,
                        Some(&mut ctx2),
                    )
                };
                eprintln!("  CREATE_DEVICE_DEFAULT: {r2:?}");
            }
            let name: String = desc
                .Description
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| char::from_u32(*c as u32).unwrap_or('?'))
                .collect();
            eprintln!("ADAPTER {ai}: {name}");
            for oi in 0..16u32 {
                let Ok(out) = (unsafe { adapter.EnumOutputs(oi) }) else {
                    break;
                };
                match unsafe { out.GetDesc() } {
                    Ok(d) => {
                        let oname: String = d
                            .DeviceName
                            .iter()
                            .take_while(|c| **c != 0)
                            .map(|c| char::from_u32(*c as u32).unwrap_or('?'))
                            .collect();
                        eprintln!(
                            "  OUTPUT {oi}: {oname} coords=({},{})-({},{}) attached={}",
                            d.DesktopCoordinates.left,
                            d.DesktopCoordinates.top,
                            d.DesktopCoordinates.right,
                            d.DesktopCoordinates.bottom,
                            d.AttachedToDesktop.as_bool()
                        );
                    }
                    Err(e) => eprintln!("  OUTPUT {oi}: GetDesc loi {e}"),
                }
            }
        }
    }
}
