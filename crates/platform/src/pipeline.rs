//! Vòng lặp cục bộ baseline: NV12 CPU -> encode -> decode, đo thời gian từng chặng.
//!
//! Đây là đường đo baseline, KHÔNG phải đường sản phẩm D014 (GPU-only).
//! Dùng để kiểm chứng nối ống và đo độ trễ từng chặng trên một máy.

use std::time::Instant;

use crate::decode::MfH264Decoder;
use crate::encode::MfH264Encoder;
use crate::traits::{
    BackendError, BackendResult, DecodeBackend, EncodeBackend, FrameMeta, FramePayload, VideoFrame,
};

#[derive(Debug, Clone, Default)]
pub struct StageTiming {
    pub frames: u32,
    pub encode_ms_total: f64,
    pub decode_ms_total: f64,
    pub encode_ms_max: f64,
    pub decode_ms_max: f64,
}

impl StageTiming {
    pub fn encode_avg_ms(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.encode_ms_total / self.frames as f64
        }
    }

    pub fn decode_avg_ms(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.decode_ms_total / self.frames as f64
        }
    }
}

/// Chuyển BGRA (packed) sang NV12 (CPU). Baseline only.
pub fn bgra_to_nv12(bgra: &[u8], width: u32, height: u32) -> BackendResult<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let expected = w * h * 4;
    if bgra.len() < expected {
        return Err(BackendError::Message(format!(
            "TS-PIPE-001 BGRA quá nhỏ: {} < {expected}",
            bgra.len()
        )));
    }
    let mut out = vec![0u8; w * h * 3 / 2];
    let (y_plane, uv_plane) = out.split_at_mut(w * h);
    for row in 0..h {
        for col in 0..w {
            let i = (row * w + col) * 4;
            let b = bgra[i] as i32;
            let g = bgra[i + 1] as i32;
            let r = bgra[i + 2] as i32;
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            y_plane[row * w + col] = y.clamp(0, 255) as u8;
        }
    }
    for row in (0..h).step_by(2) {
        for col in (0..w).step_by(2) {
            let i = (row * w + col) * 4;
            let b = bgra[i] as i32;
            let g = bgra[i + 1] as i32;
            let r = bgra[i + 2] as i32;
            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            let uv = (row / 2) * w + col;
            uv_plane[uv] = u.clamp(0, 255) as u8;
            uv_plane[uv + 1] = v.clamp(0, 255) as u8;
        }
    }
    Ok(out)
}

/// Chạy vòng lặp encode->decode trên các frame NV12 CPU có sẵn.
pub fn encode_decode_loop(
    encoder: &mut MfH264Encoder,
    decoder: &mut MfH264Decoder,
    frames: &[Vec<u8>],
    width: u32,
    height: u32,
) -> BackendResult<StageTiming> {
    let mut t = StageTiming::default();
    for (i, nv12) in frames.iter().enumerate() {
        let frame = VideoFrame {
            meta: FrameMeta {
                width,
                height,
                timestamp_100ns: i as i64,
                keyframe: i == 0,
            },
            payload: FramePayload::Cpu(nv12.clone()),
        };

        let e0 = Instant::now();
        let packet = encoder.encode(&frame)?;
        let e_ms = e0.elapsed().as_secs_f64() * 1000.0;
        t.encode_ms_total += e_ms;
        t.encode_ms_max = t.encode_ms_max.max(e_ms);

        if let Some(packet) = packet {
            let d0 = Instant::now();
            let _decoded = decoder.decode(&packet)?;
            let d_ms = d0.elapsed().as_secs_f64() * 1000.0;
            t.decode_ms_total += d_ms;
            t.decode_ms_max = t.decode_ms_max.max(d_ms);
            t.frames += 1;
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_to_nv12_size() {
        let bgra = vec![0u8; 4 * 2 * 2];
        let nv12 = bgra_to_nv12(&bgra, 2, 2).expect("nv12");
        assert_eq!(nv12.len(), 2 * 2 * 3 / 2);
    }
}
