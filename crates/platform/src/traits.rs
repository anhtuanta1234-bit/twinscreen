//! Trait cho pipeline hình. Triển khai thật nằm ở backend Windows; test dùng fake.

use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameMeta {
    pub width: u32,
    pub height: u32,
    pub timestamp_100ns: i64,
    pub keyframe: bool,
    /// Vị trí con trỏ trong hệ tọa độ đầu ra này (pixel), từ thông tin con trỏ của DXGI duplication.
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub cursor_visible: bool,
    /// Gốc desktop của đầu ra này (để đổi sang tọa độ tương đối đầu ra).
    pub output_origin_x: i32,
    pub output_origin_y: i32,
}

#[derive(Clone)]
pub enum FramePayload {
    /// Dữ liệu CPU (dùng cho test/fake).
    Cpu(Vec<u8>),
    /// Texture GPU BGRA (đường thật, giữ trên GPU).
    GpuTexture(ID3D11Texture2D),
}

#[derive(Clone)]
pub struct VideoFrame {
    pub meta: FrameMeta,
    pub payload: FramePayload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPacket {
    pub meta: FrameMeta,
    /// NAL/bitstream H.264 access unit.
    pub bytes: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("backend chưa sẵn sàng")]
    NotReady,
    #[error("hết dữ liệu")]
    EndOfStream,
    #[error("lỗi backend: {0}")]
    Message(String),
}

pub type BackendResult<T> = Result<T, BackendError>;

pub trait CaptureBackend {
    fn next_frame(&mut self) -> BackendResult<Option<VideoFrame>>;
}

pub trait EncodeBackend {
    fn encode(&mut self, frame: &VideoFrame) -> BackendResult<Option<EncodedPacket>>;
    fn force_keyframe(&mut self);
}

pub trait DecodeBackend {
    fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>>;
}

pub trait RenderBackend {
    fn render(&mut self, frame: &VideoFrame) -> BackendResult<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeCapture {
        n: u32,
    }
    impl CaptureBackend for FakeCapture {
        fn next_frame(&mut self) -> BackendResult<Option<VideoFrame>> {
            self.n += 1;
            Ok(Some(VideoFrame {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: 2,
                    height: 2,
                    timestamp_100ns: i64::from(self.n),
                    keyframe: self.n == 1,
                },
                payload: FramePayload::Cpu(vec![self.n as u8; 4]),
            }))
        }
    }

    struct FakeEncode;
    impl EncodeBackend for FakeEncode {
        fn encode(&mut self, frame: &VideoFrame) -> BackendResult<Option<EncodedPacket>> {
            let bytes = match &frame.payload {
                FramePayload::Cpu(b) => b.clone(),
                FramePayload::GpuTexture(_) => Vec::new(),
            };
            Ok(Some(EncodedPacket {
                meta: frame.meta,
                bytes,
            }))
        }
        fn force_keyframe(&mut self) {}
    }

    struct FakeDecode;
    impl DecodeBackend for FakeDecode {
        fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>> {
            Ok(Some(VideoFrame {
                meta: packet.meta,
                payload: FramePayload::Cpu(packet.bytes.clone()),
            }))
        }
    }

    struct FakeRender {
        last: Option<u8>,
    }
    impl RenderBackend for FakeRender {
        fn render(&mut self, frame: &VideoFrame) -> BackendResult<()> {
            if let FramePayload::Cpu(data) = &frame.payload {
                self.last = data.first().copied();
            }
            Ok(())
        }
    }

    #[test]
    fn fake_pipeline_roundtrip() {
        let mut cap = FakeCapture { n: 0 };
        let mut enc = FakeEncode;
        let mut dec = FakeDecode;
        let mut ren = FakeRender { last: None };

        let f = cap.next_frame().expect("cap").expect("frame");
        let p = enc.encode(&f).expect("enc").expect("packet");
        let out = dec.decode(&p).expect("dec").expect("frame");
        ren.render(&out).expect("render");
        assert_eq!(ren.last, Some(1));
        assert!(f.meta.keyframe);
    }
}
