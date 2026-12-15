//! Cửa sổ hiển thị hình đã giải mã ở máy nhận.
//!
//! Chạy trên luồng riêng: tạo cửa sổ Win32 + D3D11Renderer, nhận frame BGRA
//! qua kênh, vẽ frame mới nhất. Nhấp đúp chuột vào cửa sổ để bật/tắt toàn màn hình.
//! Đóng cửa sổ (nút X) sẽ đặt cờ `closed` để luồng mạng dừng nghe.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread;
use std::time::Duration;

use twinscreen_platform::{D3D11Renderer, FrameMeta, FramePayload, RenderBackend, VideoFrame};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GetSystemMetrics, HWND_TOP, HWND_TOPMOST, IDC_ARROW, LoadCursorW, MSG, PM_REMOVE, PeekMessageW,
    PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SWP_FRAMECHANGED,
    SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY, WM_LBUTTONDBLCLK, WM_QUIT, WNDCLASSW, WS_CAPTION,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

pub struct DisplayHandle {
    pub tx: SyncSender<(Vec<u8>, u32, u32)>,
    pub closed: Arc<AtomicBool>,
}

static WINDOW_CLOSED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static FULLSCREEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn display_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            WINDOW_CLOSED.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let is_full = FULLSCREEN.with(|c| c.get());
            unsafe {
                if is_full {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOP,
                        CW_USEDEFAULT,
                        CW_USEDEFAULT,
                        1280,
                        760,
                        SWP_FRAMECHANGED,
                    );
                    FULLSCREEN.with(|c| c.set(false));
                } else {
                    let sw = GetSystemMetrics(SM_CXSCREEN);
                    let sh = GetSystemMetrics(SM_CYSCREEN);
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, sw, sh, SWP_FRAMECHANGED);
                    FULLSCREEN.with(|c| c.set(true));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Bật luồng cửa sổ hiển thị. Gửi frame BGRA qua `handle.tx`.
pub fn spawn_display() -> DisplayHandle {
    let (tx, rx) = sync_channel::<(Vec<u8>, u32, u32)>(4);
    let closed = Arc::new(AtomicBool::new(false));
    let closed_thread = Arc::clone(&closed);
    WINDOW_CLOSED.store(false, Ordering::Relaxed);

    thread::spawn(move || {
        run_display_loop(rx, closed_thread);
    });

    DisplayHandle { tx, closed }
}

fn run_display_loop(rx: Receiver<(Vec<u8>, u32, u32)>, closed: Arc<AtomicBool>) {
    // Đợi frame đầu tiên để biết kích thước hình gửi tới.
    let first = match rx.recv() {
        Ok(f) => f,
        Err(_) => return,
    };
    let (frame_w, frame_h) = (first.1.max(2), first.2.max(2));
    let mut pending: Option<(Vec<u8>, u32, u32)> = Some(first);

    let hwnd = unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(_) => return,
        };
        let class_name = w!("TwinScreenDisplayWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: class_name,
            lpfnWndProc: Some(display_wndproc),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let title = to_wide("TwinScreen - Màn hình mở rộng (nhấp đúp để toàn màn hình)");
        let win_w = (frame_w.min(1280)) as i32;
        let win_h = (((frame_w.min(1280)) as u64 * frame_h as u64) / frame_w as u64) as i32 + 39;
        match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            win_w.max(320),
            win_h.max(240),
            None,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        }
    };
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOMOVE,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOSIZE | SWP_NOMOVE,
        );
        let _ = SetForegroundWindow(hwnd);
    }

    // Crate app dùng windows 0.58 còn platform dùng 0.101: HWND của hai bản
    // chỉ khác phiên bản crate, cùng bố cục một con trỏ nên đổi thẳng được.
    let hwnd_platform: twinscreen_platform::PlatformHwnd = unsafe { std::mem::transmute(hwnd) };
    let mut renderer = match D3D11Renderer::new(hwnd_platform, frame_w, frame_h) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Lỗi tạo bộ hiển thị: {e}");
            return;
        }
    };

    let mut quit = false;
    loop {
        // Bơm thông điệp cửa sổ.
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                quit = true;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if quit || WINDOW_CLOSED.load(Ordering::Relaxed) {
            closed.store(true, Ordering::Relaxed);
            break;
        }

        // Lấy frame mới nhất (bỏ các frame cũ dồn hàng).
        match rx.try_recv() {
            Ok(f) => pending = Some(f),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                if pending.is_none() {
                    break;
                }
            }
        }
        if let Some((bgra, w, h)) = pending.take()
            && w == frame_w
            && h == frame_h
        {
            let frame = VideoFrame {
                meta: FrameMeta {
                    width: w,
                    height: h,
                    timestamp_100ns: 0,
                    keyframe: false,
                },
                payload: FramePayload::Cpu(bgra),
            };
            let _ = renderer.render(&frame);
        }
        thread::sleep(Duration::from_millis(4));
    }
}
