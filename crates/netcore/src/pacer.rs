//! Giới hạn nhịp gửi khung phía máy chính.
//!
//! Desktop Duplication trả khung mới mỗi lần desktop đổi, kể cả khi chỉ con trỏ
//! di chuyển (SetCursorPos theo `TSIN` có thể tới 500 lần/giây). Nếu không chặn
//! trần, máy chính nén/gửi vượt xa fps người dùng chọn, làm nghẽn WiFi rồi máy
//! nhận tràn hàng đợi giải mã, rớt khung và gói chuột về muộn.
//!
//! Logic thuần (mốc thời gian micro giây), không gọi Windows API.

/// Chặn trần nhịp khung theo mốc thời gian.
///
/// Mỗi khung được phép có mốc kế tiếp `due`; khung tới sớm hơn `due` quá dung
/// sai bị bỏ, khung đủ nhịp được gửi và dời `due` thêm đúng một khoảng `1/fps`
/// (không dời từ `now`), nhờ vậy nhịp trung bình bám sát `target_fps` kể cả khi
/// nguồn chụp nhanh gấp đôi (120 Hz) và không bị rơi hẳn xuống nửa nhịp (60 →
/// 30 fps) khi nguồn chỉ hơi nhanh hơn mục tiêu.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FramePacer {
    next_due_us: Option<u64>,
}

impl FramePacer {
    pub const fn new() -> Self {
        Self { next_due_us: None }
    }

    /// Có gửi khung chụp tại `now_us` cho nhịp `target_fps` hay không.
    /// `target_fps == 0` được coi như 1 fps (không bao giờ chia cho 0).
    pub fn allow(&mut self, now_us: u64, target_fps: u32) -> bool {
        let interval_us = 1_000_000u64 / u64::from(target_fps.max(1));
        // Dung sai 12%: nguồn 60 Hz gửi đều 16,67 ms không bị bỏ oan khi mục
        // tiêu 54–60 fps (bỏ oan sẽ thành hình giật cách quãng 33 ms).
        let tolerance_us = interval_us * 12 / 100;
        let Some(due) = self.next_due_us else {
            self.next_due_us = Some(now_us.saturating_add(interval_us));
            return true;
        };
        if now_us.saturating_add(tolerance_us) < due {
            return false;
        }
        let scheduled = due.saturating_add(interval_us);
        // Kẹt lâu (màn hình đứng yên/đổi nhịp) thì bám lại từ bây giờ, không bù
        // dồn một loạt khung để tránh bùng nổ ngay sau khi nguồn chạy lại.
        self.next_due_us = Some(if scheduled <= now_us {
            now_us.saturating_add(interval_us)
        } else {
            scheduled
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_allowed(src_fps: u64, target_fps: u32, seconds: u64) -> (u32, u64) {
        let step = 1_000_000 / src_fps;
        let mut pacer = FramePacer::new();
        let mut allowed = 0u32;
        let mut max_gap: u64 = 0;
        let mut last_allowed: Option<u64> = None;
        let frames = src_fps * seconds;
        for i in 0..frames {
            let now = i * step;
            if pacer.allow(now, target_fps) {
                allowed += 1;
                if let Some(prev) = last_allowed {
                    max_gap = max_gap.max(now - prev);
                }
                last_allowed = Some(now);
            }
        }
        (allowed, max_gap)
    }

    #[test]
    fn caps_120hz_source_to_60fps() {
        let (allowed, max_gap) = count_allowed(120, 60, 10);
        assert!((595..=605).contains(&allowed), "allowed={allowed}");
        // Không được bỏ quá một khung nguồn liên tiếp (khoảng hở ≤ ~17 ms).
        assert!(max_gap <= 17_500, "max_gap={max_gap}");
    }

    #[test]
    fn leaves_60hz_source_untouched_at_60fps() {
        let (allowed, max_gap) = count_allowed(60, 60, 10);
        assert_eq!(allowed, 600);
        assert!(max_gap <= 17_000, "max_gap={max_gap}");
    }

    #[test]
    fn lower_target_does_not_halve_source_to_30fps() {
        // Mục tiêu 54 fps từ nguồn 60 Hz: phải ra ~54 fps, không rơi hẳn 30 fps.
        let (allowed, _) = count_allowed(60, 54, 10);
        assert!((535..=545).contains(&allowed), "allowed={allowed}");
    }

    #[test]
    fn no_burst_after_long_pause_and_zero_fps_is_safe() {
        let mut pacer = FramePacer::new();
        assert!(pacer.allow(0, 60));
        assert!(!pacer.allow(5_000, 60));
        assert!(pacer.allow(5_000_000, 60));
        // Ngay sau khi chạy lại phải chờ đúng một khoảng, không gửi dồn.
        assert!(!pacer.allow(5_001_000, 60));
        assert!(pacer.allow(5_016_700, 60));

        let mut slow = FramePacer::new();
        assert!(slow.allow(0, 0));
        assert!(!slow.allow(100_000, 0));
        assert!(slow.allow(1_000_000, 0));
    }
}
