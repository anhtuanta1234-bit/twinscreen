//! Trait cho pipeline hình. Triển khai thật nằm ở backend Windows; test dùng fake.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMeta {
    pub width: u32,
    pub height: u32,
    pub timestamp_100ns: i64,
    pub keyframe: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub meta: FrameMeta,
    /// Dữ liệu khung (định dạng do backend quy ước; fake dùng bytes thô).
    pub data: Vec<u8>,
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
    fn next_frame(&mut self) -> BackendResult<VideoFrame>;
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
        fn next_frame(&mut self) -> BackendResult<VideoFrame> {
            self.n += 1;
            Ok(VideoFrame {
                meta: FrameMeta {
                    width: 2,
                    height: 2,
                    timestamp_100ns: self.n as i64,
                    keyframe: self.n == 1,
                },
                data: vec![self.n as u8; 4],
            })
        }
    }

    struct FakeEncode;
    impl EncodeBackend for FakeEncode {
        fn encode(&mut self, frame: &VideoFrame) -> BackendResult<Option<EncodedPacket>> {
            Ok(Some(EncodedPacket {
                meta: frame.meta,
                bytes: frame.data.clone(),
            }))
        }
        fn force_keyframe(&mut self) {}
    }

    struct FakeDecode;
    impl DecodeBackend for FakeDecode {
        fn decode(&mut self, packet: &EncodedPacket) -> BackendResult<Option<VideoFrame>> {
            Ok(Some(VideoFrame {
                meta: packet.meta,
                data: packet.bytes.clone(),
            }))
        }
    }

    struct FakeRender {
        last: Option<u8>,
    }
    impl RenderBackend for FakeRender {
        fn render(&mut self, frame: &VideoFrame) -> BackendResult<()> {
            self.last = frame.data.first().copied();
            Ok(())
        }
    }

    #[test]
    fn fake_pipeline_roundtrip() {
        let mut cap = FakeCapture { n: 0 };
        let mut enc = FakeEncode;
        let mut dec = FakeDecode;
        let mut ren = FakeRender { last: None };

        let f = cap.next_frame().expect("cap");
        let p = enc.encode(&f).expect("enc").expect("packet");
        let out = dec.decode(&p).expect("dec").expect("frame");
        ren.render(&out).expect("render");
        assert_eq!(ren.last, Some(1));
        assert!(f.meta.keyframe);
    }
}
