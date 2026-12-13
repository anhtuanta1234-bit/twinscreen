//! Điều khiển bitrate gửi dựa trên NetStats (logic thuần).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitrateConfig {
    pub min_bps: u32,
    pub max_bps: u32,
    /// Giới hạn do người dùng đặt (0 = không giới hạn riêng).
    pub user_max_bps: u32,
}

impl BitrateConfig {
    pub fn capped_max(&self) -> u32 {
        if self.user_max_bps == 0 {
            self.max_bps
        } else {
            self.max_bps.min(self.user_max_bps)
        }
    }
}

impl Default for BitrateConfig {
    fn default() -> Self {
        Self {
            min_bps: 2_000_000,
            max_bps: 40_000_000,
            user_max_bps: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetSample {
    pub loss_pct: f64,
    pub rtt_ms: f64,
}

/// Bộ điều khiển bitrate.
/// - Giảm 20% khi mất gói > 2% hoặc trễ tăng liên tục.
/// - Tăng 5% mỗi 2 giây khi mất gói < 0.5%.
pub struct RateController {
    cfg: BitrateConfig,
    current_bps: u32,
    last_rtt_ms: Option<f64>,
    rising_rtt_count: u8,
    ms_since_increase: u32,
}

impl RateController {
    pub fn new(initial_bps: u32, cfg: BitrateConfig) -> Self {
        let capped_max = cfg.capped_max().max(cfg.min_bps);
        let current_bps = initial_bps.clamp(cfg.min_bps, capped_max);
        Self {
            cfg,
            current_bps,
            last_rtt_ms: None,
            rising_rtt_count: 0,
            ms_since_increase: 0,
        }
    }

    pub fn current_bps(&self) -> u32 {
        self.current_bps
    }

    /// Cập nhật theo mẫu NetStats (gọi mỗi 500 ms).
    pub fn on_stats(&mut self, sample: NetSample) {
        self.on_stats_with_interval(sample, 500);
    }

    pub fn on_stats_with_interval(&mut self, sample: NetSample, interval_ms: u32) {
        let delay_rising = match self.last_rtt_ms {
            Some(prev) if sample.rtt_ms > prev + 5.0 => {
                self.rising_rtt_count = self.rising_rtt_count.saturating_add(1);
                self.rising_rtt_count >= 2
            }
            Some(_) => {
                self.rising_rtt_count = 0;
                false
            }
            None => false,
        };
        self.last_rtt_ms = Some(sample.rtt_ms);

        let max_bps = self.cfg.capped_max().max(self.cfg.min_bps);
        if sample.loss_pct > 2.0 || delay_rising {
            let reduced = (self.current_bps as f64 * 0.8) as u32;
            self.current_bps = reduced.max(self.cfg.min_bps);
            self.ms_since_increase = 0;
            self.rising_rtt_count = 0;
            return;
        }

        self.ms_since_increase = self.ms_since_increase.saturating_add(interval_ms);
        if sample.loss_pct < 0.5 && self.ms_since_increase >= 2000 {
            let increased = (self.current_bps as f64 * 1.05) as u32;
            self.current_bps = increased.min(max_bps).max(self.cfg.min_bps);
            self.ms_since_increase = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> BitrateConfig {
        BitrateConfig::default()
    }

    #[test]
    fn decreases_20_percent_on_high_loss() {
        let mut rc = RateController::new(10_000_000, cfg());
        rc.on_stats(NetSample {
            loss_pct: 3.0,
            rtt_ms: 20.0,
        });
        assert_eq!(rc.current_bps(), 8_000_000);
    }

    #[test]
    fn increases_5_percent_after_2s_of_low_loss() {
        let mut rc = RateController::new(10_000_000, cfg());
        // 4 mẫu * 500ms = 2s
        for _ in 0..4 {
            rc.on_stats(NetSample {
                loss_pct: 0.1,
                rtt_ms: 20.0,
            });
        }
        assert_eq!(rc.current_bps(), 10_500_000);
    }

    #[test]
    fn does_not_exceed_user_max() {
        let mut rc = RateController::new(
            5_000_000,
            BitrateConfig {
                min_bps: 2_000_000,
                max_bps: 40_000_000,
                user_max_bps: 5_000_000,
            },
        );
        for _ in 0..4 {
            rc.on_stats(NetSample {
                loss_pct: 0.0,
                rtt_ms: 10.0,
            });
        }
        assert_eq!(rc.current_bps(), 5_000_000);
    }

    #[test]
    fn clamps_to_min() {
        let mut rc = RateController::new(2_500_000, cfg());
        for _ in 0..10 {
            rc.on_stats(NetSample {
                loss_pct: 10.0,
                rtt_ms: 50.0,
            });
        }
        assert_eq!(rc.current_bps(), 2_000_000);
    }

    #[test]
    fn decreases_on_continuously_rising_rtt() {
        let mut rc = RateController::new(10_000_000, cfg());
        let mut rtt = 20.0;
        for _ in 0..3 {
            rtt += 10.0;
            rc.on_stats(NetSample {
                loss_pct: 0.0,
                rtt_ms: rtt,
            });
        }
        assert_eq!(rc.current_bps(), 8_000_000);
    }
}
