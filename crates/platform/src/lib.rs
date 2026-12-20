//! Backend đặc thù Windows: chụp màn hình, mã hoá/giải mã H.264, vẽ, màn hình ảo.
//!
//! Mọi thứ ở đây nằm sau trait để phần còn lại của app không phụ thuộc Windows.

#![cfg(windows)]

pub mod capture;
pub mod decode;
pub mod encode;
pub mod pipeline;
pub mod render;
pub mod traits;

/// HWND của phiên bản crate `windows` mà platform dùng (app dùng bản khác nên cần kiểu này để đổi).
pub type PlatformHwnd = windows::Win32::Foundation::HWND;

pub use capture::{DxgiCapture, is_lost_error};
pub use decode::{H264Decoder, MfH264Decoder, OpenH264Decoder};
pub use encode::{HwEncodeWorker, HwH264Encoder, MfH264Encoder, h264_contains_idr};
pub use pipeline::{
    LocalLoopReport, Nv12Reader, StageTiming, bgra_pitch_to_nv12_into, bgra_to_nv12,
    encode_decode_loop, nv12_to_bgra, nv12_to_bgra_into, read_texture_bgra, read_texture_nv12,
    run_local_loop_baseline,
};
pub use render::{D3D11Renderer, present_immediate, set_present_immediate};
pub use traits::{
    BackendError, BackendResult, CaptureBackend, DecodeBackend, EncodeBackend, EncodedPacket,
    FrameMeta, FramePayload, RenderBackend, VideoFrame,
};
