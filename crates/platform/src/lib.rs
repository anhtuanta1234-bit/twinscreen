//! Backend đặc thù Windows: chụp màn hình, mã hoá/giải mã H.264, vẽ, màn hình ảo.
//!
//! Mọi thứ ở đây nằm sau trait để phần còn lại của app không phụ thuộc Windows.

#![cfg(windows)]

pub mod capture;
pub mod encode;
pub mod traits;

pub use capture::DxgiCapture;
pub use encode::MfH264Encoder;
pub use traits::{
    BackendError, BackendResult, CaptureBackend, DecodeBackend, EncodeBackend, EncodedPacket,
    FrameMeta, FramePayload, RenderBackend, VideoFrame,
};
