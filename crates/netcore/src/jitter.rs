//! Bộ đệm khung nhận: giữ tối đa 2 khung, luôn ưu tiên khung mới nhất.

use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSlot {
    pub frame_id: u32,
    pub payload: Vec<u8>,
    pub keyframe: bool,
}

/// Jitter buffer tối đa 2 khung (theo SPEC: "bộ đệm nhận tối đa 2 khung").
pub struct JitterBuffer {
    cap: usize,
    frames: VecDeque<FrameSlot>,
    last_popped_frame_id: Option<u32>,
    dropped: u64,
}

impl JitterBuffer {
    pub fn new() -> Self {
        Self::with_capacity(2)
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            frames: VecDeque::new(),
            last_popped_frame_id: None,
            dropped: 0,
        }
    }

    /// Đẩy khung đã ráp xong vào buffer. Khung cũ hơn khung đã hiển thị thì bỏ.
    pub fn push(&mut self, frame: FrameSlot) {
        if let Some(last) = self.last_popped_frame_id
            && is_older(frame.frame_id, last)
        {
            self.dropped += 1;
            return;
        }
        // Nếu đã có frame cùng id, giữ frame mới hơn (thay thế).
        if let Some(pos) = self
            .frames
            .iter()
            .position(|f| f.frame_id == frame.frame_id)
        {
            self.frames[pos] = frame;
            return;
        }
        // Bỏ frame cũ trong buffer nếu đầy, ưu tiên giữ mới nhất.
        while self.frames.len() >= self.cap {
            if let Some(front) = self.frames.front() {
                // bỏ frame cũ nhất
                if is_older(front.frame_id, frame.frame_id) {
                    self.frames.pop_front();
                    self.dropped += 1;
                } else {
                    // frame mới đến lại cũ hơn front (hiếm) -> bỏ frame mới
                    self.dropped += 1;
                    return;
                }
            } else {
                break;
            }
        }
        // chèn giữ thứ tự tăng dần frame_id
        let pos = self
            .frames
            .iter()
            .position(|f| is_older(frame.frame_id, f.frame_id))
            .unwrap_or(self.frames.len());
        self.frames.insert(pos, frame);
    }

    /// Lấy khung mới nhất để hiển thị, bỏ các khung cũ hơn.
    pub fn pop_latest(&mut self) -> Option<FrameSlot> {
        let frame = self.frames.pop_back()?;
        // bỏ mọi khung còn lại (cũ hơn)
        self.dropped += self.frames.len() as u64;
        self.frames.clear();
        self.last_popped_frame_id = Some(frame.frame_id);
        Some(frame)
    }

    /// Lấy khung tiếp theo theo thứ tự (nếu muốn phát tuần tự).
    pub fn pop_next(&mut self) -> Option<FrameSlot> {
        let frame = self.frames.pop_front()?;
        self.last_popped_frame_id = Some(frame.frame_id);
        Some(frame)
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// So sánh frame_id có wrap-around (u32).
fn is_older(a: u32, b: u32) -> bool {
    a != b && b.wrapping_sub(a) < u32::MAX / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u32) -> FrameSlot {
        FrameSlot {
            frame_id: id,
            payload: vec![id as u8],
            keyframe: false,
        }
    }

    #[test]
    fn keeps_latest_and_drops_old() {
        let mut jb = JitterBuffer::new();
        jb.push(frame(1));
        jb.push(frame(2));
        jb.push(frame(3)); // đầy (cap 2) => bỏ 1
        assert_eq!(jb.len(), 2);
        let got = jb.pop_latest().expect("latest");
        assert_eq!(got.frame_id, 3);
        assert!(jb.is_empty());
        assert!(jb.dropped() >= 1);
    }

    #[test]
    fn ignores_old_frame() {
        let mut jb = JitterBuffer::new();
        jb.push(frame(10));
        let _ = jb.pop_latest();
        jb.push(frame(9));
        assert!(jb.is_empty());
        assert_eq!(jb.dropped(), 1);
    }

    #[test]
    fn pop_next_in_order() {
        let mut jb = JitterBuffer::new();
        jb.push(frame(1));
        jb.push(frame(2));
        assert_eq!(jb.pop_next().expect("1").frame_id, 1);
        assert_eq!(jb.pop_next().expect("2").frame_id, 2);
    }
}
