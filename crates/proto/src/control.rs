//! Khung TCP điều khiển: `[len u32][type u8][payload]`.
//!
//! Thông điệp: `Hello`, `PairRequest`, `PairResponse`, `StartStream`,
//! `StopStream`, `Settings`, `RequestKeyframe`, `NetStats`, `Ping`, `Pong`, `Bye`.

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlMessageType {
    Hello = 1,
    PairRequest = 2,
    PairResponse = 3,
    StartStream = 4,
    StopStream = 5,
    Settings = 6,
    RequestKeyframe = 7,
    NetStats = 8,
    Ping = 9,
    Pong = 10,
    Bye = 11,
}

impl ControlMessageType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Hello),
            2 => Some(Self::PairRequest),
            3 => Some(Self::PairResponse),
            4 => Some(Self::StartStream),
            5 => Some(Self::StopStream),
            6 => Some(Self::Settings),
            7 => Some(Self::RequestKeyframe),
            8 => Some(Self::NetStats),
            9 => Some(Self::Ping),
            10 => Some(Self::Pong),
            11 => Some(Self::Bye),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartStream {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: u32,
    pub bitrate_bps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetStats {
    pub lost_pct: f64,
    pub rtt_ms: f64,
    pub jitter_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ControlMessage {
    Hello,
    PairRequest,
    PairResponse,
    StartStream(StartStream),
    StopStream,
    Settings,
    RequestKeyframe,
    NetStats(NetStats),
    Ping,
    Pong,
    Bye,
}

impl ControlMessage {
    pub fn message_type(&self) -> ControlMessageType {
        match self {
            Self::Hello => ControlMessageType::Hello,
            Self::PairRequest => ControlMessageType::PairRequest,
            Self::PairResponse => ControlMessageType::PairResponse,
            Self::StartStream(_) => ControlMessageType::StartStream,
            Self::StopStream => ControlMessageType::StopStream,
            Self::Settings => ControlMessageType::Settings,
            Self::RequestKeyframe => ControlMessageType::RequestKeyframe,
            Self::NetStats(_) => ControlMessageType::NetStats,
            Self::Ping => ControlMessageType::Ping,
            Self::Pong => ControlMessageType::Pong,
            Self::Bye => ControlMessageType::Bye,
        }
    }

    fn payload(&self) -> Vec<u8> {
        match self {
            Self::Hello
            | Self::PairRequest
            | Self::PairResponse
            | Self::StopStream
            | Self::Settings
            | Self::RequestKeyframe
            | Self::Ping
            | Self::Pong
            | Self::Bye => Vec::new(),
            Self::StartStream(s) => {
                let mut p = Vec::with_capacity(20);
                p.extend_from_slice(&s.width.to_le_bytes());
                p.extend_from_slice(&s.height.to_le_bytes());
                p.extend_from_slice(&s.fps.to_le_bytes());
                p.extend_from_slice(&s.codec.to_le_bytes());
                p.extend_from_slice(&s.bitrate_bps.to_le_bytes());
                p
            }
            Self::NetStats(n) => {
                let mut p = Vec::with_capacity(24);
                for v in [n.lost_pct, n.rtt_ms, n.jitter_ms] {
                    p.extend_from_slice(&v.to_le_bytes());
                }
                p
            }
        }
    }
}

/// Encode một thông điệp thành khung `[len u32][type u8][payload]`.
pub fn encode_control_frame(msg: &ControlMessage) -> Vec<u8> {
    let payload = msg.payload();
    let mut out = Vec::with_capacity(5 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.push(msg.message_type() as u8);
    out.extend_from_slice(&payload);
    out
}

#[derive(Debug, Error)]
pub enum ControlParseError {
    #[error("khung quá ngắn (cần ít nhất 5 byte)")]
    TooShort,
    #[error("độ dài khung không khớp")]
    BadLength { expected: usize, actual: usize },
    #[error("type không thuộc hợp lệ: {0}")]
    UnknownType(u8),
}

const MAX_CONTROL_PAYLOAD: usize = 1 << 20;

/// Parse chuỗi khung `[len u32][type u8][payload]` thành các `ControlMessage`.
pub fn parse_control_frames(data: &[u8]) -> Result<Vec<ControlMessage>, ControlParseError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        if data.len() - pos < 5 {
            return Err(ControlParseError::TooShort);
        }
        let len =
            u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        if len > MAX_CONTROL_PAYLOAD {
            return Err(ControlParseError::BadLength {
                expected: len,
                actual: data.len() - pos,
            });
        }
        if data.len() - pos - 4 < 1 + len {
            return Err(ControlParseError::BadLength {
                expected: 5 + len,
                actual: data.len() - pos,
            });
        }
        let msg_type = data[pos + 4];
        let payload = &data[pos + 5..pos + 5 + len];
        let msg = match ControlMessageType::from_u8(msg_type) {
            Some(t) => match t {
                ControlMessageType::Hello => ControlMessage::Hello,
                ControlMessageType::PairRequest => ControlMessage::PairRequest,
                ControlMessageType::PairResponse => ControlMessage::PairResponse,
                ControlMessageType::StartStream => {
                    if payload.len() != 20 {
                        return Err(ControlParseError::BadLength {
                            expected: 20,
                            actual: payload.len(),
                        });
                    }
                    let s = StartStream {
                        width: u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]),
                        height: u32::from_le_bytes([
                            payload[4], payload[5], payload[6], payload[7],
                        ]),
                        fps: u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]),
                        codec: u32::from_le_bytes([
                            payload[12],
                            payload[13],
                            payload[14],
                            payload[15],
                        ]),
                        bitrate_bps: u32::from_le_bytes([
                            payload[16],
                            payload[17],
                            payload[18],
                            payload[19],
                        ]),
                    };
                    ControlMessage::StartStream(s)
                }
                ControlMessageType::StopStream => ControlMessage::StopStream,
                ControlMessageType::Settings => ControlMessage::Settings,
                ControlMessageType::RequestKeyframe => ControlMessage::RequestKeyframe,
                ControlMessageType::NetStats => {
                    if payload.len() != 24 {
                        return Err(ControlParseError::BadLength {
                            expected: 24,
                            actual: payload.len(),
                        });
                    }
                    let n = NetStats {
                        lost_pct: f64::from_le_bytes([
                            payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
                            payload[6], payload[7],
                        ]),
                        rtt_ms: f64::from_le_bytes([
                            payload[8],
                            payload[9],
                            payload[10],
                            payload[11],
                            payload[12],
                            payload[13],
                            payload[14],
                            payload[15],
                        ]),
                        jitter_ms: f64::from_le_bytes([
                            payload[16],
                            payload[17],
                            payload[18],
                            payload[19],
                            payload[20],
                            payload[21],
                            payload[22],
                            payload[23],
                        ]),
                    };
                    ControlMessage::NetStats(n)
                }
                ControlMessageType::Ping => ControlMessage::Ping,
                ControlMessageType::Pong => ControlMessage::Pong,
                ControlMessageType::Bye => ControlMessage::Bye,
            },
            None => return Err(ControlParseError::UnknownType(msg_type)),
        };
        out.push(msg);
        pos += 5 + len;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_hello_frame() {
        let frame = encode_control_frame(&ControlMessage::Hello);
        assert_eq!(frame.len(), 5);
        assert_eq!(&frame[..4], &0u32.to_le_bytes());
        assert_eq!(frame[4], 1);
        let msgs = parse_control_frames(&frame).expect("parse frames");
        assert_eq!(msgs, vec![ControlMessage::Hello]);
    }

    #[test]
    fn encode_start_stream_frame_roundtrip() {
        let s = StartStream {
            width: 1920,
            height: 1080,
            fps: 60,
            codec: 1,
            bitrate_bps: 8_000_000,
        };
        let frame = encode_control_frame(&ControlMessage::StartStream(s));
        let msgs = parse_control_frames(&frame).expect("parse frames");
        assert_eq!(
            msgs,
            vec![ControlMessage::StartStream(StartStream {
                width: 1920,
                height: 1080,
                fps: 60,
                codec: 1,
                bitrate_bps: 8_000_000
            })]
        );
    }

    #[test]
    fn parse_truncated_frame() {
        assert!(parse_control_frames(&[0, 0, 0, 5, 1]).is_err());
    }
}
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn parse_control_frames_never_panics_on_arbitrary_data(prop: Vec<u8>) {
            let _ = parse_control_frames(&prop);
        }
    }
}
