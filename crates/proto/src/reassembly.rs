//! Ráp mảnh UDP hình thành khung theo `frame_id`, theo quy tắc nhận của SPEC.

use std::collections::{HashMap, VecDeque};

use crate::udp::UdpPacket;

/// Một khung đã đầy đủ, payload là nối các mảnh theo thứ tự `frag_index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_id: u32,
    /// Khung này mở đầu bằng một IDR (có cờ keyframe ở mảnh đầu): sau khi mất
    /// gói, bộ nhận có thể bỏ qua mọi khung cho tới khung này.
    pub keyframe: bool,
    pub payload: Vec<u8>,
}

struct PendingFrame {
    frag_count: u16,
    fragments: HashMap<u16, Vec<u8>>,
    first_ts_us: u64,
    keyframe: bool,
}

/// Ráp mảnh. Bộ đệm nhận tối đa 2 khung; khung thiếu mảnh sau 2 chu kỳ khung
/// (khoảng 33 ms ở 60 fps) thì bị bỏ.
pub struct Reassembler {
    expiry_us: u64,
    max_buffer: usize,
    pending: HashMap<u32, PendingFrame>,
    completed: VecDeque<Frame>,
}

impl Reassembler {
    /// `fps` là tốc độ khung của phiên (60 fps → chu kỳ ~16,67 ms, hết hạn 2 chu kỳ ≈ 33 ms).
    pub fn new(fps: u32) -> Self {
        let cycle_us = 1_000_000u64 / fps.max(1) as u64;
        Reassembler {
            expiry_us: 2 * cycle_us,
            max_buffer: 2,
            pending: HashMap::new(),
            completed: VecDeque::new(),
        }
    }

    /// Đẩy một gói vào. Trả về `Some(Frame)` khi gói này hoàn tất khung.
    /// Gói với `frag_index >= frag_count` hoặc `frag_count == 0` bị bỏ.
    pub fn push_packet(&mut self, pkt: &UdpPacket) -> Option<Frame> {
        let h = &pkt.header;
        if h.frag_count == 0 || h.frag_index >= h.frag_count {
            return None;
        }
        let entry = self
            .pending
            .entry(h.frame_id)
            .or_insert_with(|| PendingFrame {
                frag_count: h.frag_count,
                fragments: HashMap::new(),
                first_ts_us: h.send_ts_us,
                keyframe: false,
            });
        entry.frag_count = h.frag_count;
        if h.flags & crate::udp::UDP_FLAG_KEYFRAME != 0 {
            entry.keyframe = true;
        }
        let data_len = (h.payload_len as usize).min(pkt.payload.len());
        entry
            .fragments
            .insert(h.frag_index, pkt.payload[..data_len].to_vec());
        if entry.fragments.len() < entry.frag_count as usize {
            return None;
        }
        let mut payload = Vec::new();
        for i in 0..entry.frag_count {
            if let Some(frag) = entry.fragments.get(&i) {
                payload.extend_from_slice(frag);
            }
        }
        let frame = Frame {
            frame_id: h.frame_id,
            keyframe: entry.keyframe,
            payload,
        };
        self.pending.remove(&h.frame_id);
        // Khung dở dang cũ hơn khung mới nhất quá 8 nhịp thì không thể hoàn
        // tất đúng thứ tự giải mã nữa (fragment tới muộn chỉ làm bẩn chuỗi
        // tham chiếu). Bỏ luôn để mạng mất gói kéo dài không giữ hàng chục MB
        // fragment chết mãi trong bộ nhớ — trước đây `pending` chỉ tăng.
        self.pending
            .retain(|&id, _| id == h.frame_id || h.frame_id.wrapping_sub(id) <= 8);
        self.completed.push_back(frame.clone());
        self.enforce_buffer();
        Some(frame)
    }

    /// Gọi với thời điểm hiện tại (micro giây) để bỏ khung pending quá hạn.
    pub fn advance_clock(&mut self, now_us: u64) {
        self.pending
            .retain(|_, p| now_us.saturating_sub(p.first_ts_us) <= self.expiry_us);
    }

    /// Lấy khung tiếp theo (bộ đệm giữ tối đa `max_buffer` khung, mới nhất).
    pub fn next_frame(&mut self) -> Option<Frame> {
        self.completed.pop_front()
    }

    /// Giữ tối đa `max_buffer` khung, bỏ khung cũ.
    fn enforce_buffer(&mut self) {
        while self.completed.len() > self.max_buffer {
            self.completed.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp::{UDP_FLAG_LAST, UDP_MAGIC, UDP_TYPE_VIDEO, UDP_VERSION};

    fn packet(frame_id: u32, frag_index: u16, frag_count: u16, payload: &[u8]) -> UdpPacket {
        UdpPacket {
            header: crate::udp::VideoPacketHeader {
                magic: UDP_MAGIC,
                version: UDP_VERSION,
                packet_type: UDP_TYPE_VIDEO,
                flags: if frag_index == frag_count - 1 {
                    UDP_FLAG_LAST
                } else {
                    0
                },
                session_id: 1,
                frame_id,
                frag_index,
                frag_count,
                send_ts_us: 0,
                payload_len: payload.len() as u16,
            },
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn reassembles_two_fragments() {
        let mut r = Reassembler::new(60);
        let f = packet(10, 0, 2, b"AB");
        assert!(r.push_packet(&f).is_none());
        let f2 = packet(10, 1, 2, b"CD");
        let frame = r.push_packet(&f2).expect("frame complete");
        assert_eq!(frame.frame_id, 10);
        assert_eq!(frame.payload, b"ABCD");
        assert!(r.next_frame().is_some());
    }

    #[test]
    fn drops_packet_with_bad_frag_index() {
        let mut r = Reassembler::new(60);
        assert!(r.push_packet(&packet(1, 5, 2, b"x")).is_none());
    }

    #[test]
    fn expires_incomplete_frame() {
        let mut r = Reassembler::new(60);
        let _ = r.push_packet(&packet(2, 0, 2, b"A"));
        r.advance_clock(100_000);
        assert!(r.next_frame().is_none());
    }

    /// Khung dở dang quá cũ so với khung mới nhất bị bỏ để bộ nhớ không phình
    /// mãi trên mạng mất gói; fragment tới muộn của khung đó không được ghép.
    #[test]
    fn stale_pending_frame_is_pruned_when_newer_frames_pass() {
        let mut r = Reassembler::new(60);
        // Khung 1 chỉ tới mảnh 0 (mất mảnh 1).
        assert!(r.push_packet(&packet(1, 0, 2, b"A")).is_none());
        // Các khung 10..20 đi qua hoàn chỉnh (một mảnh).
        for id in 10..=20 {
            assert!(r.push_packet(&packet(id, 0, 1, b"P")).is_some());
        }
        // Mảnh 1 của khung 1 tới muộn rất lâu: không được ghép thành khung.
        assert!(!r.pending.contains_key(&1), "khung 1 phải bị dọn");
        assert!(r.push_packet(&packet(1, 1, 2, b"B")).is_none());
        // Khung dở dang vẫn còn trong tầm (cách khung mới nhất ≤ 8) được giữ.
        assert!(r.push_packet(&packet(30, 0, 2, b"X")).is_none());
        assert!(r.push_packet(&packet(32, 0, 1, b"Y")).is_some());
        let done = r
            .push_packet(&packet(30, 1, 2, b"Z"))
            .expect("khung 30 còn hạn");
        assert_eq!(done.frame_id, 30);
        assert_eq!(done.payload, b"XZ");
    }

    /// Cờ keyframe phải theo khung ra để máy nhận biết chỗ bắt đầu lại sau khi mất gói.
    #[test]
    fn keyframe_flag_follows_frame() {
        let mut r = Reassembler::new(60);
        let mut p0 = packet(20, 0, 2, b"ID");
        p0.header.flags |= crate::udp::UDP_FLAG_KEYFRAME;
        assert!(r.push_packet(&p0).is_none());
        let f = r.push_packet(&packet(20, 1, 2, b"R!")).expect("đủ mảnh");
        assert!(f.keyframe);
        let normal = r.push_packet(&packet(21, 0, 1, b"P")).expect("một mảnh");
        assert!(!normal.keyframe);
    }
}
