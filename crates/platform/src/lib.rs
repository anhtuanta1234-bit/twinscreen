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

pub use capture::DxgiCapture;
pub use decode::MfH264Decoder;
pub use encode::MfH264Encoder;
pub use pipeline::{
    LocalLoopReport, StageTiming, bgra_to_nv12, encode_decode_loop, read_texture_bgra,
    run_local_loop_baseline,
};
pub use render::D3D11Renderer;
pub use traits::{
    BackendError, BackendResult, CaptureBackend, DecodeBackend, EncodeBackend, EncodedPacket,
    FrameMeta, FramePayload, RenderBackend, VideoFrame,
};
