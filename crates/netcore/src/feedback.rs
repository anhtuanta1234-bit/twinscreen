//! Phản hồi của máy nhận (`TSFB`) và bộ điều tiết bitrate/fps phía máy gửi.
//!
//! Máy nhận gửi mỗi ~0,25 giây: mất gói (‰), hàng đợi giải mã, số khung bị bỏ,
//! khung ghép được/giải mã/vẽ và fps vẽ. Máy gửi hạ bitrate/fps khi mất gói
//! hoặc hàng đợi tràn, nâng lại từ từ khi mạng êm. Toàn bộ logic thuần, không
//! gọi Windows API, để test được.

use std::collections::{HashMap, HashSet};

pub const FEEDBACK_MAGIC: &[u8; 4] = b"TSFB";
pub const FEEDBACK_VERSION: u8 = 1;
/// Kích thước gói TSFB cố định (byte).
pub const FEEDBACK_LEN: usize = 28;

/// Số liệu máy nhận gửi ngược cho máy gửi trong một khoảng ~0,25 giây.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecvFeedback {
    /// Tỉ lệ mất mảnh UDP trong khoảng, phần nghìn (0..=1000).
    pub loss_permille: u16,
    /// Số access unit đang chờ giải mã lúc gửi.
    pub queue_len: u16,
    /// Số access unit bị bỏ do hàng đợi đầy trong khoảng.
    pub queue_drops: u16,
    /// Số khung ghép đủ mảnh trong khoảng.
    pub frames_ok: u32,
    /// Số khung giải mã được trong khoảng.
    pub decoded: u32,
    /// Số khung vẽ ra cửa sổ trong khoảng.
    pub displayed: u32,
    /// Fps vẽ quy đổi ×10 (600 = 60,0 fps).
    pub fps_x10: u16,
}

/// Mã hoá phản hồi thành 28 byte little-endian.
pub fn encode_feedback(fb: &RecvFeedback) -> [u8; FEEDBACK_LEN] {
    let mut out = [0u8; FEEDBACK_LEN];
    out[0..4].copy_from_slice(FEEDBACK_MAGIC);
    out[4] = FEEDBACK_VERSION;
    out[6..8].copy_from_slice(&fb.loss_permille.min(1000).to_le_bytes());
    out[8..10].copy_from_slice(&fb.queue_len.to_le_bytes());
    out[10..12].copy_from_slice(&fb.queue_drops.to_le_bytes());
    out[12..16].copy_from_slice(&fb.frames_ok.to_le_bytes());
    out[16..20].copy_from_slice(&fb.decoded.to_le_bytes());
    out[20..24].copy_from_slice(&fb.displayed.to_le_bytes());
    out[24..26].copy_from_slice(&fb.fps_x10.to_le_bytes());
    out
}

/// Đọc gói phản hồi. Trả `None` nếu sai magic/phiên bản/độ dài.
pub fn decode_feedback(buf: &[u8]) -> Option<RecvFeedback> {
    if buf.len() < FEEDBACK_LEN || &buf[0..4] != FEEDBACK_MAGIC || buf[4] != FEEDBACK_VERSION {
        return None;
    }
    let loss = u16::from_le_bytes([buf[6], buf[7]]).min(1000);
    Some(RecvFeedback {
        loss_permille: loss,
        queue_len: u16::from_le_bytes([buf[8], buf[9]]),
        queue_drops: u16::from_le_bytes([buf[10], buf[11]]),
        frames_ok: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
        decoded: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
        displayed: u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
        fps_x10: u16::from_le_bytes([buf[24], buf[25]]),
    })
}

/// Kết quả một cửa sổ đo mất mảnh UDP (0,5 giây).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LossSample {
    /// Mất gói phần nghìn (0..=1000).
    pub loss_permille: u16,
    /// Số `frame_id` khác nhau có ít nhất một mảnh tới trong cửa sổ.
    pub frames_seen: u32,
    /// Số mảnh UDP duy nhất đã nhận (không tính gói trùng).
    pub packets_received: u32,
    /// Tổng số mảnh đáng lẽ phải nhận của các khung đã thấy.
    pub packets_expected: u32,
}

/// Cửa sổ đo mất gói phía máy nhận: dựa trên `frag_count` trong header gói
/// (không cần biết kích thước khung), bỏ gói trùng, tính cả khung chỉ tới một
/// phần. Khung mất sạch (không gói nào tới) không xuất hiện trong cửa sổ này;
/// số khung ghép được (`frames_ok`) bù cho phần đó ở máy gửi.
#[derive(Debug, Default)]
pub struct PacketLossWindow {
    frames: HashMap<u32, (u16, HashSet<u16>)>,
    newest_frame: u32,
}

impl PacketLossWindow {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ghi nhận một gói video đã giải mã thành công (trước khi ráp mảnh).
    pub fn on_packet(&mut self, frame_id: u32, frag_index: u16, frag_count: u16) {
        if frag_count == 0 || frag_index >= frag_count {
            return;
        }
        if frame_id > self.newest_frame {
            self.newest_frame = frame_id;
        }
        let entry = self
            .frames
            .entry(frame_id)
            .or_insert_with(|| (frag_count, HashSet::new()));
        entry.1.insert(frag_index);
    }

    /// Lấy số liệu cửa sổ hiện tại. Khung đã đủ mảnh hoặc đã quá 2 khung
    /// (chắc chắn mất mảnh) được chốt; khung còn đang bay ngang mép cửa sổ
    /// được giữ lại cho cửa sổ kế tiếp để không bị tính thiếu mảnh oan.
    pub fn take(&mut self) -> LossSample {
        let mut expected = 0u32;
        let mut received = 0u32;
        let mut done = 0u32;
        let newest = self.newest_frame;
        self.frames.retain(|&id, (count, got)| {
            let complete = got.len() == usize::from(*count);
            let finalize = complete || newest.saturating_sub(id) >= 2;
            if finalize {
                expected = expected.saturating_add(u32::from(*count));
                received = received.saturating_add(got.len() as u32);
                done = done.saturating_add(1);
            }
            !finalize
        });
        let loss = if expected > 0 {
            (u64::from(expected.saturating_sub(received)) * 1000 / u64::from(expected)) as u16
        } else {
            0
        };
        LossSample {
            loss_permille: loss.min(1000),
            frames_seen: done,
            packets_received: received,
            packets_expected: expected,
        }
    }
}

/// Tham số điều tiết bitrate/fps phía máy gửi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveConfig {
    pub base_bps: u32,
    /// Sàn thường (55% mức gốc, tối thiểu 3,5 Mbps) cho mất gói nhẹ/kéo dài.
    pub min_bps: u32,
    /// Sàn khẩn cấp (25% mức gốc, tối thiểu 1,5 Mbps) chỉ dùng khi mất gói
    /// RẤT nặng/mất cả khung nặng thật sự trên WiFi — vẫn giữ đường thoát
    /// cho gói chuột/phím thay vì treo cả phiên.
    pub emergency_min_bps: u32,
    pub base_fps: u32,
    pub min_fps: u32,
    /// Mất gói từ mức này (‰) trở lên thì hạ.
    pub high_loss_permille: u16,
    /// Mất gói dưới mức này (‰) mới coi là êm.
    pub low_loss_permille: u16,
    /// Thời gian êm liên tục trước khi nâng lại.
    pub stable_ms_before_increase: u32,
    /// Hàng đợi máy nhận tối đa để coi là êm.
    pub queue_len_max_for_stable: u16,
}

impl AdaptiveConfig {
    /// Cấu hình theo chất lượng người dùng chọn (bitrate/fps gốc).
    pub fn for_quality(base_bps: u32, base_fps: u32) -> Self {
        let base_fps = base_fps.max(1);
        // Sàn 30 fps thay vì 45: máy nhận yếu (giải mã/vẽ 1080p chỉ ~35 fps)
        // không thể theo 45 fps, nên trước đây sàn 45 khiến nó tràn hàng đợi
        // liên tục và xin IDR mỗi giây. 30 fps ổn định không mất khung mượt
        // hơn 45 fps kèm bỏ khung/IDR.
        let min_fps = 30.min(base_fps).max(1);
        Self {
            base_bps: base_bps.max(1),
            // Sàn bitrate = 55% mức người dùng chọn (ít nhất 3,5 Mbps): log
            // thật v0.2.74 cho thấy sàn cũ 25% (2000 kbps ở hồ sơ 8 Mbps) làm
            // hình 1080p bị vỡ/nhiễu/nhòe dù mất gói đo được 0‰; nguyên nhân
            // là bộ điều tiết hạ oan vì tràn hàng đợi giải mã và lệch cửa sổ
            // phản hồi. Sàn 55% vẫn đủ giảm tải khi mạng yếu thật nhưng giữ
            // 1080p đủ nét; mạng êm lại thì tự nâng về mức người dùng chọn.
            min_bps: (base_bps * 55 / 100).max(3_500_000).min(base_bps.max(1)),
            emergency_min_bps: (base_bps / 4).max(1_500_000).min(base_bps.max(1)),
            base_fps,
            min_fps,
            high_loss_permille: 20,
            low_loss_permille: 5,
            // 2 giây êm mới nâng lại: nâng sớm (1,5 s) từng làm bitrate/fps
            // nhảy lên rồi mất gói lại, lặp đi lặp lại và sinh IDR liên tục.
            stable_ms_before_increase: 2000,
            queue_len_max_for_stable: 1,
        }
    }
}

/// Quyết định sau một lần nhận phản hồi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateDecision {
    pub bitrate_bps: u32,
    pub fps: u32,
    pub bitrate_changed: bool,
    pub fps_changed: bool,
}

/// Bộ điều tiết bitrate + fps phía máy gửi.
pub struct AdaptiveController {
    cfg: AdaptiveConfig,
    bps: u32,
    fps: u32,
    stable_ms: u32,
    /// Số phản hồi liên tiếp có dấu hiệu quá tải (mất gói/tràn hàng đợi/mất
    /// khung). Chỉ hạ khi tình trạng kéo dài ≥2 phản hồi (hoặc rất nặng), để
    /// một lần tràn hàng đợi lúc khởi động / một cụm WiFi thoáng qua không kéo
    /// tụt bitrate cả phiên.
    high_streak: u32,
    /// Số phản hồi liên tiếp hàng đợi giải mã của máy nhận có dấu hiệu tràn.
    /// Tràn hàng đợi là máy nhận giải mã/vẽ không kịp, KHÔNG phải mất gói
    /// mạng: chỉ hạ nhịp khung để máy nhận theo kịp, giữ nguyên bitrate cho
    /// hình khỏi nhòe.
    queue_streak: u32,
}

impl AdaptiveController {
    pub fn new(cfg: AdaptiveConfig) -> Self {
        Self {
            bps: cfg.base_bps,
            fps: cfg.base_fps,
            cfg,
            stable_ms: 0,
            high_streak: 0,
            queue_streak: 0,
        }
    }

    pub fn bitrate_bps(&self) -> u32 {
        self.bps
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    /// Cập nhật theo phản hồi máy nhận. interval_ms là thời gian từ lần
    /// phản hồi trước (thường ~500 ms).
    pub fn on_feedback(&mut self, fb: &RecvFeedback, interval_ms: u32) -> RateDecision {
        self.on_feedback_rate(fb, interval_ms, None)
    }

    /// Như on_feedback, kèm số khung máy gửi THẬT SỰ đã gửi trong khoảng
    /// (sent_fps). Dùng để phát hiện mất cả khung: loss_permille chỉ đo mảnh
    /// của những khung có ít nhất một mảnh tới, còn khung mất sạch (bão UDP trên
    /// WiFi) không xuất hiện ở đó — nhìn rames_ok so với số đã gửi mới thấy.
    pub fn on_feedback_rate(
        &mut self,
        fb: &RecvFeedback,
        interval_ms: u32,
        sent_fps: Option<f32>,
    ) -> RateDecision {
        let prev_bps = self.bps;
        let prev_fps = self.fps;
        let interval_ms = interval_ms.max(1);
        let recv_fps = fb.frames_ok as f32 * 1000.0 / interval_ms as f32;
        // Mất ≥ ~1/3 số khung nguyên (và đủ mẫu để không nhiễu lúc mới nối):
        // hạ như mất mảnh, dù bộ đo mảnh báo 0‰.
        let whole_frame_loss = sent_fps
            .is_some_and(|sent| sent > 12.0 && recv_fps > 2.0 && sent > recv_fps * 1.45 + 3.0);
        let net_bad = fb.loss_permille >= self.cfg.high_loss_permille || whole_frame_loss;
        if net_bad {
            self.high_streak = self.high_streak.saturating_add(1);
        } else {
            self.high_streak = 0;
        }
        // Hàng đợi giải mã tràn (máy nhận không giải mã/vẽ kịp) tách hẳn khỏi
        // mất gói mạng. Một lần tràn đơn lẻ lúc khởi động bị bỏ qua; lặp lại
        // hoặc tràn nặng thì chỉ hạ FPS, KHÔNG hạ bitrate (log v0.2.74 hạ về
        // 2000 kbps dù mất gói 0‰ vì chính queue_drops kích hoạt đường bitrate).
        let queue_pressure = fb.queue_drops > 0 || fb.queue_len > self.cfg.queue_len_max_for_stable;
        if queue_pressure {
            self.queue_streak = self.queue_streak.saturating_add(1);
        } else {
            self.queue_streak = 0;
        }
        // Mất gói thật rất nặng (≥80‰) hoặc mất cả khung nặng (nhận dưới 50%
        // số khung đã gửi) hạ ngay cả bitrate lẫn fps trong một cửa sổ; mất
        // gói nhẹ phải lặp lại ≥2 phản hồi liên tiếp mới hạ.
        let severe_loss = fb.loss_permille >= 80
            || (whole_frame_loss && sent_fps.is_some_and(|sent| recv_fps < sent * 0.50));
        let severe_queue = fb.queue_drops >= 4;
        if severe_loss || self.high_streak >= 2 {
            let floor = if severe_loss {
                self.cfg.emergency_min_bps
            } else {
                self.cfg.min_bps
            };
            self.bps = ((u64::from(self.bps) * 80 / 100) as u32).max(floor);
            let reduced = ((u64::from(self.fps) * 90 / 100) as u32).max(self.cfg.min_fps);
            self.fps = reduced.min(self.cfg.base_fps);
            self.stable_ms = 0;
            self.high_streak = 0;
            self.queue_streak = 0;
        } else if severe_queue || self.queue_streak >= 2 {
            let reduced = ((u64::from(self.fps) * 90 / 100) as u32).max(self.cfg.min_fps);
            self.fps = reduced.min(self.cfg.base_fps);
            self.stable_ms = 0;
            self.queue_streak = 0;
        } else if !net_bad
            && fb.loss_permille <= self.cfg.low_loss_permille
            && fb.queue_drops == 0
            && fb.queue_len <= self.cfg.queue_len_max_for_stable
        {
            self.stable_ms = self.stable_ms.saturating_add(interval_ms);
            if self.stable_ms >= self.cfg.stable_ms_before_increase {
                self.stable_ms = 0;
                let raised =
                    ((u64::from(self.bps) * 108 / 100) as u32).max(self.bps.saturating_add(50_000));
                self.bps = raised.min(self.cfg.base_bps);
                if self.fps < self.cfg.base_fps {
                    self.fps = (self.fps + 3).min(self.cfg.base_fps);
                }
            }
        } else {
            self.stable_ms = 0;
        }
        RateDecision {
            bitrate_bps: self.bps,
            fps: self.fps,
            bitrate_changed: self.bps != prev_bps,
            fps_changed: self.fps != prev_fps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_roundtrip_and_rejects_bad_packets() {
        let fb = RecvFeedback {
            loss_permille: 37,
            queue_len: 2,
            queue_drops: 3,
            frames_ok: 29,
            decoded: 28,
            displayed: 27,
            fps_x10: 598,
        };
        let raw = encode_feedback(&fb);
        assert_eq!(raw.len(), FEEDBACK_LEN);
        assert_eq!(decode_feedback(&raw), Some(fb));
        assert!(decode_feedback(&raw[..FEEDBACK_LEN - 1]).is_none());
        let mut bad = raw;
        bad[0] = b'X';
        assert!(decode_feedback(&bad).is_none());
        let mut bad_ver = raw;
        bad_ver[4] = 9;
        assert!(decode_feedback(&bad_ver).is_none());
    }

    #[test]
    fn loss_window_counts_missing_and_ignores_duplicates() {
        let mut w = PacketLossWindow::new();
        // Khung 1: 4 mảnh, nhận 2 (trùng 1 gói) -> thiếu 2.
        w.on_packet(1, 0, 4);
        w.on_packet(1, 0, 4);
        w.on_packet(1, 2, 4);
        // Khung 2: 2 mảnh, nhận đủ.
        w.on_packet(2, 0, 2);
        w.on_packet(2, 1, 2);
        // Khung 3: 1 mảnh đủ -> đẩy khung 1 quá 2 khung để chốt.
        w.on_packet(3, 0, 1);
        // Gói rác không được tính.
        w.on_packet(9, 5, 4);
        let s = w.take();
        assert_eq!(s.frames_seen, 3);
        assert_eq!(s.packets_received, 5);
        assert_eq!(s.packets_expected, 7);
        assert_eq!(s.loss_permille, 285);
        let empty = w.take();
        assert_eq!(empty.loss_permille, 0);
        assert_eq!(empty.packets_expected, 0);
    }

    #[test]
    fn loss_window_keeps_boundary_frame_for_next_window() {
        let mut w = PacketLossWindow::new();
        // Mảnh đầu của khung lớn rơi ngang mép cửa sổ.
        w.on_packet(10, 0, 4);
        w.on_packet(10, 1, 4);
        let first = w.take();
        assert_eq!(first.packets_expected, 0, "khung đang bay chưa được chốt");
        // Phần còn lại tới ở cửa sổ sau: không bị tính thiếu mảnh oan.
        w.on_packet(10, 2, 4);
        w.on_packet(10, 3, 4);
        let second = w.take();
        assert_eq!(second.frames_seen, 1);
        assert_eq!(second.packets_received, 4);
        assert_eq!(second.packets_expected, 4);
        assert_eq!(second.loss_permille, 0);
    }

    #[test]
    fn adaptive_lowers_on_loss_or_queue_drop_and_raises_when_calm() {
        let cfg = AdaptiveConfig::for_quality(24_000_000, 60);
        let mut c = AdaptiveController::new(cfg);
        let low = RecvFeedback {
            loss_permille: 0,
            queue_len: 0,
            queue_drops: 0,
            ..Default::default()
        };
        let lossy = RecvFeedback {
            loss_permille: 80,
            queue_len: 2,
            ..Default::default()
        };
        let d = c.on_feedback(&lossy, 500);
        assert!(d.bitrate_changed && d.fps_changed);
        assert_eq!(d.bitrate_bps, 19_200_000);
        assert_eq!(d.fps, 54);
        // Một lần tràn hàng đợi đơn lẻ (thường gặp lúc khởi động) chưa hạ;
        // tràn liên tiếp 2 phản hồi chỉ hạ FPS (máy nhận theo kịp), KHÔNG hạ
        // bitrate để hình khỏi nhòe khi mất gói vẫn 0‰.
        let queued = RecvFeedback {
            loss_permille: 0,
            queue_drops: 1,
            ..Default::default()
        };
        assert!(!c.on_feedback(&queued, 500).fps_changed);
        let d = c.on_feedback(&queued, 500);
        assert_eq!(d.bitrate_bps, 19_200_000);
        assert!(!d.bitrate_changed, "tràn hàng đợi không được hạ bitrate");
        assert_eq!(d.fps, 48);
        // 4 phản hồi êm * 500 ms = 2000 ms -> nâng lại.
        assert!(!c.on_feedback(&low, 500).bitrate_changed);
        assert!(!c.on_feedback(&low, 500).bitrate_changed);
        assert!(!c.on_feedback(&low, 500).bitrate_changed);
        let d = c.on_feedback(&low, 500);
        assert!(d.bitrate_changed);
        assert!(d.bitrate_bps > 19_200_000);
        assert_eq!(d.fps, 51);
        // Nâng tiếp không bao giờ vượt mức người dùng chọn.
        for _ in 0..200 {
            let d = c.on_feedback(&low, 500);
            assert!(d.bitrate_bps <= 24_000_000);
            assert!(d.fps <= 60);
        }
        assert_eq!(c.bitrate_bps(), 24_000_000);
        assert_eq!(c.fps(), 60);
    }

    #[test]
    fn whole_frame_loss_lowers_even_when_fragment_loss_is_zero() {
        let cfg = AdaptiveConfig::for_quality(24_000_000, 60);
        let mut c = AdaptiveController::new(cfg);
        // Gửi 50 fps nhưng máy nhận chỉ ghép được 15 khung / 0,5 s (30 fps):
        // mất cả khung, bộ đo mảnh vẫn báo 0‰ vì khung mất sạch không có mảnh nào.
        let fb = RecvFeedback {
            loss_permille: 0,
            frames_ok: 15,
            queue_len: 0,
            queue_drops: 0,
            ..Default::default()
        };
        // Một cửa sổ đơn lẻ chưa hạ (tránh hạ oan do lệch biên cửa sổ).
        assert!(!c.on_feedback_rate(&fb, 500, Some(50.0)).fps_changed);
        let d = c.on_feedback_rate(&fb, 500, Some(50.0));
        assert!(d.fps_changed, "mất cả khung kéo dài phải hạ nhịp");
        assert_eq!(d.fps, 54);
        assert!(d.bitrate_changed);
        assert_eq!(d.bitrate_bps, 19_200_000);
        // Nguồn chỉ phát 30 fps, máy nhận nhận đủ 30 fps: không phải mất khung.
        let mut c = AdaptiveController::new(cfg);
        let d = c.on_feedback_rate(&fb, 500, Some(30.0));
        assert!(!d.fps_changed && !d.bitrate_changed);
    }

    #[test]
    fn adaptive_ignores_single_startup_drop_but_lowers_on_sustained_or_heavy_loss() {
        let cfg = AdaptiveConfig::for_quality(24_000_000, 60);
        let mut c = AdaptiveController::new(cfg);
        // Một lần bỏ 1 khung lúc khởi động: giữ nguyên cấu hình.
        let startup = RecvFeedback {
            queue_drops: 1,
            queue_len: 0,
            ..Default::default()
        };
        let d = c.on_feedback(&startup, 500);
        assert!(!d.bitrate_changed && !d.fps_changed);
        assert_eq!(c.bitrate_bps(), 24_000_000);
        assert_eq!(c.fps(), 60);
        // Mất gói rất nặng (≥80‰) hạ ngay trong một phản hồi.
        let heavy = RecvFeedback {
            loss_permille: 120,
            ..Default::default()
        };
        let d = c.on_feedback(&heavy, 500);
        assert!(d.bitrate_changed && d.fps_changed);
        assert_eq!(d.bitrate_bps, 19_200_000);
        assert_eq!(d.fps, 54);
        // Mất gói rất nặng được phép tụt tới sàn khẩn cấp 25% (24 Mbps → 6 Mbps),
        // còn tràn hàng đợi/ê mạng thì không bao giờ đụng tới bitrate.
        for _ in 0..50 {
            c.on_feedback(&heavy, 500);
        }
        assert_eq!(c.bitrate_bps(), 6_000_000);
        assert_eq!(c.fps(), 30);
    }

    /// Mất cả khung nặng (nhận dưới 40% số khung đã gửi) phải hạ ngay trong
    /// một cửa sổ phản hồi, không chờ cửa sổ thứ hai: WiFi yếu kéo dài thêm
    /// 0,5 giây video ở mức cũ sẽ tiếp tục làm gói chuột/phím xếp hàng.
    #[test]
    fn severe_whole_frame_loss_lowers_immediately() {
        let cfg = AdaptiveConfig::for_quality(8_000_000, 60);
        let mut c = AdaptiveController::new(cfg);
        let fb = RecvFeedback {
            frames_ok: 7, // 14 fps nhận được
            ..Default::default()
        };
        let d = c.on_feedback_rate(&fb, 500, Some(50.0));
        assert!(d.bitrate_changed && d.fps_changed, "phải hạ ngay");
        assert_eq!(d.bitrate_bps, 6_400_000);
        assert_eq!(d.fps, 54);
        // Mất khung nhẹ hơn (nhận 65% số gửi) vẫn chờ 2 cửa sổ như trước.
        let mut c = AdaptiveController::new(cfg);
        let mild = RecvFeedback {
            frames_ok: 16, // 32 fps nhận được / 50 fps gửi
            ..Default::default()
        };
        assert!(!c.on_feedback_rate(&mild, 500, Some(50.0)).bitrate_changed);
        assert!(c.on_feedback_rate(&mild, 500, Some(50.0)).bitrate_changed);
    }

    /// Các hồ sơ v0.2.71: Mượt 4 / Cân bằng 8 / Nét 16 / Nét tối đa 28 Mbps;
    /// từ v0.2.75 sàn 55% (tối thiểu 3,5 Mbps) để 1080p không bị nhòe khi mạng
    /// vẫn êm mà chỉ tràn hàng đợi / lệch cửa sổ phản hồi.
    #[test]
    fn lower_profiles_have_low_floor() {
        let smooth = AdaptiveConfig::for_quality(4_000_000, 60);
        assert_eq!(smooth.min_bps, 3_500_000);
        let balanced = AdaptiveConfig::for_quality(8_000_000, 60);
        assert_eq!(balanced.min_bps, 4_400_000);
        let sharp = AdaptiveConfig::for_quality(16_000_000, 60);
        assert_eq!(sharp.min_bps, 8_800_000);
        let ultra = AdaptiveConfig::for_quality(28_000_000, 60);
        assert_eq!(ultra.min_bps, 15_400_000);
    }

    /// Hồ sơ mặc định v0.2.71 (4/8/16/28 Mbps) giữ nguyên sàn 55% mới.
    #[test]
    fn default_profiles_v0271_floors() {
        assert_eq!(
            AdaptiveConfig::for_quality(4_000_000, 60).min_bps,
            3_500_000
        );
        assert_eq!(
            AdaptiveConfig::for_quality(8_000_000, 60).min_bps,
            4_400_000
        );
        assert_eq!(
            AdaptiveConfig::for_quality(16_000_000, 60).min_bps,
            8_800_000
        );
        assert_eq!(
            AdaptiveConfig::for_quality(28_000_000, 60).min_bps,
            15_400_000
        );
    }

    /// Tràn hàng đợi giải mã kéo dài (mất gói 0‰) chỉ hạ FPS tới sàn 30, không
    /// bao giờ kéo bitrate xuống dưới mức người dùng chọn: log v0.2.74 bị
    /// 2000 kbps vì queue_drops kích hoạt hạ bitrate dù mạng êm.
    #[test]
    fn decoder_queue_pressure_never_blurs_bitrate() {
        let base = 8_000_000;
        let cfg = AdaptiveConfig::for_quality(base, 60);
        let mut c = AdaptiveController::new(cfg);
        let fb = RecvFeedback {
            loss_permille: 0,
            queue_len: 1,
            queue_drops: 2,
            ..Default::default()
        };
        for _ in 0..20 {
            let d = c.on_feedback(&fb, 250);
            assert_eq!(d.bitrate_bps, base, "bitrate phải giữ nguyên");
            assert!(!d.bitrate_changed);
        }
        assert_eq!(c.fps(), 30);
    }

    /// Phản hồi 250 ms: mất cả khung nặng vẫn hạ ngay trong một cửa sổ, thời
    /// gian phản ứng ngắn hơn trước (~0,25 s thay vì 0,5 s).
    #[test]
    fn quarter_second_feedback_lowers_immediately() {
        let cfg = AdaptiveConfig::for_quality(6_000_000, 60);
        let mut c = AdaptiveController::new(cfg);
        let fb = RecvFeedback {
            frames_ok: 3, // 12 fps nhận được trong 250 ms
            ..Default::default()
        };
        let d = c.on_feedback_rate(&fb, 250, Some(50.0));
        assert!(d.bitrate_changed && d.fps_changed, "phải hạ ngay");
        assert_eq!(d.bitrate_bps, 4_800_000);
        assert_eq!(d.fps, 54);
    }

    #[test]
    fn adaptive_never_goes_below_floor() {
        let cfg = AdaptiveConfig::for_quality(8_000_000, 60);
        let mut c = AdaptiveController::new(cfg);
        let awful = RecvFeedback {
            loss_permille: 1000,
            queue_len: 4,
            queue_drops: 10,
            ..Default::default()
        };
        for _ in 0..100 {
            c.on_feedback(&awful, 500);
        }
        assert_eq!(c.bitrate_bps(), cfg.emergency_min_bps);
        assert_eq!(c.fps(), cfg.min_fps);
    }
}
