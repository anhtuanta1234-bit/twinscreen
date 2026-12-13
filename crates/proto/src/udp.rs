//! Gói UDP hình: header 27 byte, parse, kiểm tra magic/version/length.

use thiserror::Error;

pub const UDP_MAGIC: u16 = 0x5453;
pub const UDP_VERSION: u8 = 1;
pub const UDP_TYPE_VIDEO: u8 = 1;
pub const UDP_TYPE_FEC: u8 = 2;
pub const UDP_FLAG_KEYFRAME: u8 = 0x01;
pub const UDP_FLAG_LAST: u8 = 0x02;

/// Độ dài header gói UDP (đúng 27 byte).
pub const UDP_HEADER_LEN: usize = 27;
/// Tag AEAD 16 byte nằm sau payload.
pub const AEAD_TAG_LEN: usize = 16;
/// Tổng gói tối đa 1200 byte để không bị phân mảnh IP.
pub const UDP_MAX_TOTAL: usize = 1200;

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("dữ liệu ngắn hơn header 27 byte")]
    TooShort,
    #[error("header không hợp lệ: magic/version sai")]
    BadHeader,
    #[error("độ dài gói không khớp header")]
    BadLength { expected: usize, actual: usize },
    #[error("payload_len vượt giới hạn tổng gói 1200 byte")]
    TooLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoPacketHeader {
    pub magic: u16,
    pub version: u8,
    pub packet_type: u8,
    pub flags: u8,
    pub session_id: u32,
    pub frame_id: u32,
    pub frag_index: u16,
    pub frag_count: u16,
    pub send_ts_us: u64,
    pub payload_len: u16,
}

impl VideoPacketHeader {
    /// Đọc header từ đầu `buf` (cần ít nhất 27 byte).
    pub fn decode(buf: &[u8]) -> Result<Self, ParseError> {
        if buf.len() < UDP_HEADER_LEN {
            return Err(ParseError::TooShort);
        }
        Ok(Self {
            magic: u16::from_le_bytes([buf[0], buf[1]]),
            version: buf[2],
            packet_type: buf[3],
            flags: buf[4],
            session_id: u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]),
            frame_id: u32::from_le_bytes([buf[9], buf[10], buf[11], buf[12]]),
            frag_index: u16::from_le_bytes([buf[13], buf[14]]),
            frag_count: u16::from_le_bytes([buf[15], buf[16]]),
            send_ts_us: u64::from_le_bytes([
                buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23], buf[24],
            ]),
            payload_len: u16::from_le_bytes([buf[25], buf[26]]),
        })
    }

    /// Encode header thành 27 byte little-endian.
    pub fn encode(&self) -> [u8; UDP_HEADER_LEN] {
        let mut out = [0u8; UDP_HEADER_LEN];
        out[0..2].copy_from_slice(&self.magic.to_le_bytes());
        out[2] = self.version;
        out[3] = self.packet_type;
        out[4] = self.flags;
        out[5..9].copy_from_slice(&self.session_id.to_le_bytes());
        out[9..13].copy_from_slice(&self.frame_id.to_le_bytes());
        out[13..15].copy_from_slice(&self.frag_index.to_le_bytes());
        out[15..17].copy_from_slice(&self.frag_count.to_le_bytes());
        out[17..25].copy_from_slice(&self.send_ts_us.to_le_bytes());
        out[25..27].copy_from_slice(&self.payload_len.to_le_bytes());
        out
    }

    /// Tổng độ dài gói = header + payload_len + tag AEAD 16 byte.
    pub fn total_len(&self) -> usize {
        UDP_HEADER_LEN + self.payload_len as usize + AEAD_TAG_LEN
    }

    /// Kiểm tra magic/version cơ bản.
    pub fn is_valid(&self) -> bool {
        self.magic == UDP_MAGIC && self.version == UDP_VERSION
    }
}

#[derive(Debug, Clone)]
pub struct UdpPacket {
    pub header: VideoPacketHeader,
    /// Payload đã mã hóa AEAD (payload_len byte dữ liệu + 16 byte tag).
    pub payload: Vec<u8>,
}

/// Parse một gói UDP: kiểm tra header, độ dài gói khớp `total_len`, tổng ≤ 1200.
pub fn parse_udp_packet(buf: &[u8]) -> Result<UdpPacket, ParseError> {
    if buf.len() < UDP_HEADER_LEN {
        return Err(ParseError::TooShort);
    }
    let header = VideoPacketHeader::decode(buf)?;
    if !header.is_valid() {
        return Err(ParseError::BadHeader);
    }
    let expected = header.total_len();
    if expected > UDP_MAX_TOTAL {
        return Err(ParseError::TooLarge);
    }
    if buf.len() != expected {
        return Err(ParseError::BadLength {
            expected,
            actual: buf.len(),
        });
    }
    Ok(UdpPacket {
        header,
        payload: buf[UDP_HEADER_LEN..expected].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_header() -> VideoPacketHeader {
        VideoPacketHeader {
            magic: UDP_MAGIC,
            version: UDP_VERSION,
            packet_type: UDP_TYPE_VIDEO,
            flags: UDP_FLAG_KEYFRAME | UDP_FLAG_LAST,
            session_id: 7,
            frame_id: 3,
            frag_index: 0,
            frag_count: 1,
            send_ts_us: 1_000_000,
            payload_len: 4,
        }
    }

    #[test]
    fn header_encode_decode_roundtrip() {
        let h = sample_header();
        let buf = h.encode();
        assert_eq!(buf.len(), UDP_HEADER_LEN);
        let h2 = VideoPacketHeader::decode(&buf).expect("decode header");
        assert_eq!(h, h2);
        assert!(h2.is_valid());
    }

    #[test]
    fn parse_udp_packet_ok() {
        let h = sample_header();
        let mut buf = h.encode().to_vec();
        buf.extend_from_slice(&[1, 2, 3, 4]);
        buf.extend_from_slice(&[9; AEAD_TAG_LEN]);
        let pkt = parse_udp_packet(&buf).expect("parse packet");
        assert_eq!(pkt.header, h);
        assert_eq!(pkt.payload.len(), 4 + AEAD_TAG_LEN);
    }

    #[test]
    fn parse_udp_packet_rejects_bad_magic() {
        let h = sample_header();
        let mut buf = h.encode().to_vec();
        buf[0] = 0xFF;
        assert!(parse_udp_packet(&buf).is_err());
    }
}
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn parse_udp_packet_never_panics_on_arbitrary_data(prop: Vec<u8>) {
            let _ = parse_udp_packet(&prop);
        }
    }
}
