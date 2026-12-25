//! Chụp màn hình bằng Desktop Duplication (DXGI), giữ texture trên GPU.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIOutput1, IDXGIResource,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Interface;

use crate::pipeline::{BgraToNv12Gpu, Nv12Reader};
use crate::traits::{
    BackendError, BackendResult, CaptureBackend, FrameMeta, FramePayload, VideoFrame,
};

/// Ghi chú chẩn đoán của đường chụp vào `%TEMP%\TwinScreen-capture.log`.
fn cap_log(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("TwinScreen-capture.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// Lỗi này có nghĩa Desktop Duplication đã mất quyền (đổi độ phân giải, đổi
/// topology, driver màn hình ảo nạp lại, keyed mutex bị bỏ) và phải TẠO LẠI
/// đối tượng capture thay vì kết thúc phiên.
fn is_lost_code(code: windows::core::HRESULT) -> bool {
    code == DXGI_ERROR_ACCESS_LOST
        || code == DXGI_ERROR_DEVICE_REMOVED
        || code == DXGI_ERROR_DEVICE_RESET
}

/// Đầu ra có phải màn hình ảo/mở rộng không: đang gắn vào desktop và tọa độ không
/// trùng gốc (0,0) của màn hình chính khi Extend. Tách hàm thuần để test được.
fn is_virtual_output_coords(left: i32, top: i32, attached: bool) -> bool {
    (left != 0 || top != 0) && attached
}

/// Lỗi chụp có thể phục hồi bằng cách tạo lại `DxgiCapture` (giữ phiên sống).
pub fn is_lost_error(e: &BackendError) -> bool {
    e.to_string().contains("TS-CAP-008")
}

pub struct DxgiCapture {
    dup: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    width: u32,
    height: u32,
    origin_x: i32,
    origin_y: i32,
    nv12_reader: Nv12Reader,
    /// Đường GPU BGRA -> NV12 (+scale) cho máy chính. `None` khi chưa dựng;
    /// `nv12_gpu_broken` bật khi driver không nhận để khỏi thử lại mỗi khung.
    nv12_gpu: Option<BgraToNv12Gpu>,
    nv12_gpu_broken: bool,
    /// Texture đích dùng lại giữa các khung: trước đây mỗi khung lại gọi
    /// `CreateTexture2D` (cấp phát GPU mới) rồi mới copy, tốn thêm thời gian
    /// và tạo rác GPU đều đặn. `(texture, (rộng, cao, định dạng))`.
    owned: Option<(ID3D11Texture2D, (u32, u32, u32))>,
}

impl DxgiCapture {
    pub fn new() -> BackendResult<Self> {
        Self::new_inner(0)
    }

    /// Chụp đầu ra cuối cùng của bộ điều hợp mặc định (hành vi cũ).
    pub fn new_last_output() -> BackendResult<Self> {
        Self::new_inner(1)
    }

    /// Chụp đầu ra màn hình ảo: đầu ra có tọa độ desktop không bắt đầu ở gốc (0,0)
    /// như màn hình chính khi đang Extend. KHÔNG rơi về màn hình chính khi không
    /// thấy: trước đây rơi về output (0,0) làm máy chính lặng lẽ gửi chính màn hình
    /// của nó sang máy phụ mỗi khi màn hình ảo chập chờn. Không thấy thì trả lỗi để
    /// vòng gửi chờ màn hình ảo trở lại.
    pub fn new_virtual_output() -> BackendResult<Self> {
        Self::new_inner(2)
    }

    // mode: 0 = đầu ra đầu của adapter mặc định, 1 = đầu ra cuối của adapter mặc định,
    //       2 = đầu ra màn hình ảo trên mọi adapter (rơi về đầu ra đầu khi không thấy).
    fn new_inner(mode: u8) -> BackendResult<Self> {
        cap_log(&format!("new_inner mode={mode}"));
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
        cap_log(&format!("default adapter outputs={}", outputs.len()));
        if outputs.is_empty() {
            return Err(BackendError::Message(
                "TS-CAP-003 không có output nào".into(),
            ));
        }
        for o in &outputs {
            if let Ok(d) = unsafe { o.GetDesc() } {
                cap_log(&format!(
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
            2 => match outputs
                .iter()
                .find(|o| match unsafe { (*o).GetDesc() } {
                    Ok(d) => is_virtual_output_coords(
                        d.DesktopCoordinates.left,
                        d.DesktopCoordinates.top,
                        d.AttachedToDesktop.as_bool(),
                    ),
                    Err(_) => false,
                })
                .cloned()
            {
                Some(o) => o,
                None => {
                    return Err(BackendError::Message(
                        "TS-CAP-003 chưa thấy màn hình ảo đang mở rộng (không có output phụ ở tọa độ khác 0,0)"
                            .into(),
                    ));
                }
            },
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
            nv12_reader: Nv12Reader::new(),
            nv12_gpu: None,
            nv12_gpu_broken: false,
            owned: None,
        })
    }

    /// Đọc texture chụp được sang NV12, dùng lại texture staging đã cấp.
    /// `out` được giữ dung lượng giữa các khung để không cấp phát 3 MB mỗi khung.
    pub fn read_nv12_into(
        &mut self,
        texture: &ID3D11Texture2D,
        out: &mut Vec<u8>,
    ) -> BackendResult<(u32, u32)> {
        self.nv12_reader
            .read_into(&self.device, &self.context, texture, out)
    }

    /// Thử đọc texture GPU sang NV12 (và scale nếu `out_w/out_h` khác cỡ chụp)
    /// bằng GPU máy chính. Trả `Ok(None)` khi driver không nhận đường GPU để
    /// người gọi quay về đường CPU; lỗi GPU giữa chừng cũng lùi về CPU một lần
    /// rồi thôi (không làm rớt khung).
    pub fn read_nv12_gpu_into(
        &mut self,
        texture: &ID3D11Texture2D,
        out_w: u32,
        out_h: u32,
        out: &mut Vec<u8>,
    ) -> BackendResult<Option<(u32, u32)>> {
        if self.nv12_gpu_broken {
            return Ok(None);
        }
        // Chỉ dùng GPU khi cần đổi cỡ (vd 1080p -> 720p của hồ sơ "Tiết kiệm
        // máy chính"): đo bản release trên Iris Xe thấy đường GPU cùng cỡ
        // 1080p chậm hơn đường CPU (7,3 so với 6,3 ms/khung), còn khi scale
        // thì GPU nhanh hơn hẳn vì không phải đọc BGRA 8,3 MB và scale CPU.
        // Cùng cỡ để đường CPU `Nv12Reader` (AVX2) làm như cũ.
        if out_w == self.width && out_h == self.height {
            return Ok(None);
        }
        let want_in = (self.width, self.height);
        let stale = match &self.nv12_gpu {
            Some(g) => {
                g.in_size() != want_in
                    || g.out_size() != (out_w, out_h)
                    || !g.matches_source(texture)
            }
            None => true,
        };
        if stale {
            match BgraToNv12Gpu::new(
                &self.device,
                &self.context,
                texture,
                self.width,
                self.height,
                out_w,
                out_h,
            ) {
                Ok(g) => self.nv12_gpu = Some(g),
                Err(e) => {
                    cap_log(&format!("duong GPU BGRA->NV12 khong dung duoc: {e}"));
                    self.nv12_gpu_broken = true;
                    return Ok(None);
                }
            }
        }
        let Some(g) = &mut self.nv12_gpu else {
            return Ok(None);
        };
        match g.convert(&self.context, out) {
            Ok(dims) => Ok(Some(dims)),
            Err(e) => {
                cap_log(&format!("duong GPU BGRA->NV12 loi - chuyen ve CPU: {e}"));
                self.nv12_gpu = None;
                self.nv12_gpu_broken = true;
                Ok(None)
            }
        }
    }

    /// Sao chép khung đang giữ sang texture riêng để `ReleaseFrame()` được gọi
    /// ngay (không giữ khóa của Desktop Duplication). Texture đích được dùng
    /// lại giữa các khung cùng kích thước/định dạng.
    fn copy_to_owned_texture(&mut self, resource: IDXGIResource) -> BackendResult<ID3D11Texture2D> {
        let src: ID3D11Texture2D = resource
            .cast()
            .map_err(|e| BackendError::Message(format!("TS-CAP-006 cast texture: {e}")))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc) };
        let key = (desc.Width, desc.Height, desc.Format.0 as u32);
        let reuse = self.owned.as_ref().is_some_and(|(_, k)| *k == key);
        if !reuse {
            desc.Usage = D3D11_USAGE_DEFAULT;
            // Cờ render target để texture này làm được đầu vào của
            // ID3D11VideoProcessor (đường GPU BGRA -> NV12 của máy chính).
            desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
            desc.CPUAccessFlags = Default::default();
            desc.MiscFlags = Default::default();
            desc.MipLevels = 1;
            desc.ArraySize = 1;

            let mut dst: Option<ID3D11Texture2D> = None;
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut dst)) }
                .map_err(|e| BackendError::Message(format!("TS-CAP-006 CreateTexture2D: {e}")))?;
            let dst =
                dst.ok_or_else(|| BackendError::Message("TS-CAP-006 missing dst texture".into()))?;
            self.owned = Some((dst, key));
        }
        let dst = self
            .owned
            .as_ref()
            .map(|(t, _)| t.clone())
            .ok_or_else(|| BackendError::Message("TS-CAP-006 missing dst texture".into()))?;
        unsafe { self.context.CopyResource(&dst, &src) };
        Ok(dst)
    }

    /// Nhả frame đang giữ. Lỗi mất quyền khi nhả cũng là `TS-CAP-008` để vòng
    /// gửi tạo lại capture thay vì kết thúc phiên.
    fn release_frame(&self) -> BackendResult<()> {
        match unsafe { self.dup.ReleaseFrame() } {
            Ok(()) => Ok(()),
            Err(e) if is_lost_code(e.code()) => {
                cap_log(&format!("release access lost: {e}"));
                Err(BackendError::Message(format!(
                    "TS-CAP-008 access lost (release): {e}"
                )))
            }
            Err(e) => Err(BackendError::Message(format!("TS-CAP-007 release: {e}"))),
        }
    }
}

impl CaptureBackend for DxgiCapture {
    fn next_frame(&mut self) -> BackendResult<Option<VideoFrame>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let acquired = unsafe { self.dup.AcquireNextFrame(16, &mut info, &mut resource) };
        if let Err(e) = acquired {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(None);
            }
            // Mất quyền chụp (đổi độ phân giải/topology, driver màn hình ảo nạp
            // lại, keyed mutex bị bỏ) hoặc thiết bị bị gỡ/đặt lại: báo mã phục
            // hồi được để vòng gửi tạo lại capture và tiếp tục phiên.
            if is_lost_code(e.code()) {
                cap_log(&format!("acquire access lost: {e}"));
                return Err(BackendError::Message(format!(
                    "TS-CAP-008 access lost: {e}"
                )));
            }
            return Err(BackendError::Message(format!("TS-CAP-005 acquire: {e}")));
        }

        let Some(resource) = resource else {
            self.release_frame()?;
            return Ok(None);
        };

        let texture = match self.copy_to_owned_texture(resource) {
            Ok(t) => t,
            Err(e) => {
                let _ = unsafe { self.dup.ReleaseFrame() };
                return Err(e);
            }
        };
        self.release_frame()?;

        let ts = info.LastPresentTime;
        let pp = info.PointerPosition;
        Ok(Some(VideoFrame {
            meta: FrameMeta {
                width: self.width,
                height: self.height,
                timestamp_100ns: ts,
                keyframe: false,
                // DXGI trả toạ độ con trỏ tương đối so với góc trên-trái của chính
                // output; trước đây trừ thêm origin nên trên màn hình ảo toạ độ
                // thành số âm (sai).
                cursor_x: pp.Position.x,
                cursor_y: pp.Position.y,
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

    /// Gốc toạ độ desktop của output đang chụp (màn hình ảo thường ở (1920, 0)).
    pub fn origin(&self) -> (i32, i32) {
        (self.origin_x, self.origin_y)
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
    use super::*;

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

    /// Đo thật: khung DDA của màn hình ảo có chứa sẵn hình con trỏ chuột hay không.
    /// Nếu có (driver IddCx vẽ con trỏ phần cứng vào khung), máy nhận không được vẽ
    /// thêm con trỏ nữa, nếu không sẽ thấy hai con trỏ lệch nhau và nhấp nháy.
    #[test]
    #[ignore = "diagnostic can chay tren may co man hinh ao MttVDD"]
    fn diag_cursor_baked_into_frame() {
        use std::time::Duration;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
        };

        let mut cap = match DxgiCapture::new_virtual_output() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("BO QUA: khong mo duoc man hinh ao: {e}");
                return;
            }
        };
        let (cw, ch) = cap.size();
        let (ox, oy) = (cap.origin_x, cap.origin_y);
        eprintln!("virtual output {cw}x{ch} origin=({ox},{oy})");

        std::thread::sleep(Duration::from_millis(120));

        struct LastFrame {
            w: u32,
            h: u32,
            pitch: usize,
            px: Vec<u8>,
            vis: bool,
            cx: i32,
            cy: i32,
        }
        let mut last: Option<LastFrame> = None;
        for _ in 0..40 {
            let f = match cap.next_frame() {
                Ok(Some(f)) => f,
                Ok(None) => {
                    std::thread::sleep(Duration::from_millis(16));
                    continue;
                }
                Err(e) => {
                    eprintln!("capture loi: {e}");
                    return;
                }
            };
            let tex = match &f.payload {
                crate::traits::FramePayload::GpuTexture(t) => t.clone(),
                _ => continue,
            };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { tex.GetDesc(&mut desc) };
            let sdesc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: Default::default(),
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: Default::default(),
            };
            let mut staging: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> = None;
            unsafe {
                cap.device()
                    .CreateTexture2D(&sdesc, None, Some(&mut staging))
            }
            .expect("staging texture");
            let staging = staging.expect("staging");
            unsafe { cap.context().CopyResource(&staging, &tex) };
            let mut mapped = std::mem::MaybeUninit::<
                windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE,
            >::uninit();
            unsafe {
                cap.context()
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(mapped.as_mut_ptr()))
            }
            .expect("map");
            let mapped = unsafe { mapped.assume_init() };
            let pitch = mapped.RowPitch as usize;
            let mut pixels = vec![0u8; pitch * desc.Height as usize];
            unsafe {
                std::ptr::copy_nonoverlapping(
                    mapped.pData as *const u8,
                    pixels.as_mut_ptr(),
                    pixels.len(),
                )
            };
            unsafe { cap.context().Unmap(&staging, 0) };
            last = Some(LastFrame {
                w: desc.Width,
                h: desc.Height,
                pitch,
                px: pixels,
                vis: f.meta.cursor_visible,
                cx: f.meta.cursor_x,
                cy: f.meta.cursor_y,
            });
            std::thread::sleep(Duration::from_millis(16));
        }

        let Some(LastFrame {
            w,
            h,
            pitch,
            px,
            vis,
            cx,
            cy,
        }) = last
        else {
            eprintln!("KHONG CO KHUNG");
            return;
        };
        // pitch là RowPitch thật của texture (có thể lớn hơn w*4).
        let mut sum: u64 = 0;
        for y in 0..h as usize {
            let row = y * pitch;
            for x in 0..w as usize {
                let p = row + x * 4;
                sum += px[p] as u64 + px[p + 1] as u64 + px[p + 2] as u64;
            }
        }
        let mean = sum / (w as u64 * h as u64 * 3).max(1);
        // Vị trí con trỏ do DDA báo có thể bằng 0 khi khung chỉ là cập nhật hình.
        let (px_cur, py_cur) = if cx >= 0 && cy >= 0 {
            (cx, cy)
        } else {
            (960, 540)
        };
        eprintln!(
            "do sang trung binh={mean} cursor_visible={vis} cursor=({cx},{cy}) dung vung tai ({px_cur},{py_cur})"
        );

        // Lưu vùng 200x200 quanh con trỏ ra BMP để xem bằng mắt.
        let x0 = (px_cur as usize).saturating_sub(60);
        let y0 = (py_cur as usize).saturating_sub(60);
        let bw = 200usize.min(w as usize - x0);
        let bh = 200usize.min(h as usize - y0);
        let mut bmp = Vec::with_capacity(54 + bw * bh * 4);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&((54 + bw * bh * 4) as u32).to_le_bytes());
        bmp.extend_from_slice(&[0u8; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(bw as i32).to_le_bytes());
        bmp.extend_from_slice(&(-(bh as i32)).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0u8; 24]);
        for yy in y0..(y0 + bh) {
            let start = yy * pitch + x0 * 4;
            bmp.extend_from_slice(&px[start..start + bw * 4]);
        }
        let path = std::env::temp_dir().join("TwinScreen-cursor-crop.bmp");
        std::fs::write(&path, &bmp).expect("ghi bmp");
        eprintln!("da ghi {}", path.display());
    }

    /// Màn hình chính ở (0,0) không được coi là màn hình ảo; chỉ output phụ đã gắn
    /// mới được chọn, nếu không máy chính sẽ gửi chính màn hình của nó.
    #[test]
    fn virtual_output_selection_never_picks_primary() {
        assert!(!is_virtual_output_coords(0, 0, true));
        assert!(!is_virtual_output_coords(1920, 0, false));
        assert!(is_virtual_output_coords(1920, 0, true));
        assert!(is_virtual_output_coords(0, 1080, true));
    }
}
