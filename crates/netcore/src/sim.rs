//! Harness mạng giả lập: mất gói, trễ/jitter, đảo thứ tự, giới hạn băng thông.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SimConfig {
    /// Xác suất mất gói (0..=100).
    pub loss_pct: u8,
    /// Trễ cơ bản (ms).
    pub delay_ms: u32,
    /// Jitter cộng thêm tối đa (ms), xác định theo bộ sinh đơn giản.
    pub jitter_ms: u32,
    /// Giới hạn băng thông (byte/giây), 0 = không giới hạn.
    pub bandwidth_bps: u32,
}

#[derive(Debug, Clone)]
pub struct SimPacket {
    pub payload: Vec<u8>,
    pub deliver_at_ms: u64,
    pub size: usize,
}

/// Bộ mô phỏng mạng quyết định theo seed/clock do caller điều khiển (deterministic).
pub struct SimLink {
    cfg: SimConfig,
    now_ms: u64,
    rng: u32,
    queue: Vec<SimPacket>,
    sent_bytes_window: u64,
    window_start_ms: u64,
}

impl SimLink {
    pub fn new(cfg: SimConfig) -> Self {
        Self {
            cfg,
            now_ms: 0,
            rng: 0xC0FF_EE01,
            queue: Vec::new(),
            sent_bytes_window: 0,
            window_start_ms: 0,
        }
    }

    pub fn advance(&mut self, delta_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        if self.now_ms.saturating_sub(self.window_start_ms) >= 1000 {
            self.window_start_ms = self.now_ms;
            self.sent_bytes_window = 0;
        }
    }

    /// Gửi một gói qua link. Trả về `true` nếu được nhận (không bị mất/giới hạn).
    pub fn send(&mut self, payload: Vec<u8>) -> bool {
        if self.should_drop(payload.len()) {
            return false;
        }
        let jitter = self.next_jitter();
        let deliver_at_ms = self.now_ms + self.cfg.delay_ms as u64 + jitter as u64;
        self.queue.push(SimPacket {
            size: payload.len(),
            payload,
            deliver_at_ms,
        });
        // đảo thứ tự nhẹ: nếu có jitter, giữ queue theo deliver_at_ms
        self.queue.sort_by_key(|p| p.deliver_at_ms);
        true
    }

    /// Lấy các gói đã đến hạn.
    pub fn drain_deliverable(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.queue.len() {
            if self.queue[i].deliver_at_ms <= self.now_ms {
                out.push(self.queue.remove(i).payload);
            } else {
                i += 1;
            }
        }
        out
    }

    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    fn should_drop(&mut self, size: usize) -> bool {
        let roll = (self.next_u32() % 100) as u8;
        if roll < self.cfg.loss_pct {
            return true;
        }
        if self.cfg.bandwidth_bps > 0 {
            if self.now_ms.saturating_sub(self.window_start_ms) >= 1000 {
                self.window_start_ms = self.now_ms;
                self.sent_bytes_window = 0;
            }
            let next = self.sent_bytes_window + size as u64;
            if next > self.cfg.bandwidth_bps as u64 {
                return true;
            }
            self.sent_bytes_window = next;
        } else {
            self.sent_bytes_window += size as u64;
        }
        false
    }

    fn next_jitter(&mut self) -> u32 {
        if self.cfg.jitter_ms == 0 {
            return 0;
        }
        self.next_u32() % (self.cfg.jitter_ms + 1)
    }

    fn next_u32(&mut self) -> u32 {
        // LCG đơn giản, đủ cho harness deterministic.
        self.rng = self.rng.wrapping_mul(1664525).wrapping_add(1013904223);
        self.rng
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rate::{BitrateConfig, NetSample, RateController};

    #[test]
    fn drops_some_packets_when_loss_enabled() {
        let mut link = SimLink::new(SimConfig {
            loss_pct: 10,
            ..SimConfig::default()
        });
        let mut accepted = 0usize;
        for _ in 0..100 {
            if link.send(vec![1, 2, 3]) {
                accepted += 1;
            }
        }
        assert!(accepted < 100);
        assert!(accepted > 50);
    }

    #[test]
    fn delay_and_jitter_are_applied() {
        let mut link = SimLink::new(SimConfig {
            loss_pct: 0,
            delay_ms: 20,
            jitter_ms: 10,
            bandwidth_bps: 0,
        });
        assert!(link.send(vec![9]));
        assert!(link.drain_deliverable().is_empty());
        link.advance(40);
        let got = link.drain_deliverable();
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn bandwidth_limit_drops_excess() {
        let mut link = SimLink::new(SimConfig {
            bandwidth_bps: 100,
            ..SimConfig::default()
        });
        assert!(link.send(vec![0u8; 60]));
        assert!(!link.send(vec![0u8; 60])); // vượt giới hạn cửa sổ 1s
    }

    #[test]
    fn harness_drives_rate_controller_down() {
        let mut rc = RateController::new(10_000_000, BitrateConfig::default());
        // mô phỏng mất gói cao
        let sample = NetSample {
            loss_pct: 5.0,
            rtt_ms: 80.0,
        };
        rc.on_stats(sample);
        assert!(rc.current_bps() < 10_000_000);
    }
}
