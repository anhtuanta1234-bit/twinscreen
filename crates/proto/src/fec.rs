//! FEC theo nhóm bằng Reed-Solomon (erasure coding): thêm parity shards,
//! có thể tái lập dữ liệu nếu đủ sót (data shards + parity shards ≥ data_shards).

use reed_solomon_erasure::{ReedSolomon, Shard, boxed_u8_into_shard, make_blank_shard};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum FecError {
    #[error("cấu hình không hợp lệ: data_shards và parity_shards phải > 0, tổng ≤ 256")]
    InvalidConfig,
    #[error("số shard không khớp cấu hình")]
    ShardCountMismatch,
    #[error("tất cả shard phải có cùng độ dài")]
    UnevenShards,
    #[error("không đủ shard để tái lập (cần data_shards shard còn sống)")]
    NotEnoughShards,
}

/// Bộ mã hóa FEC: `data_shards` shard dữ liệu + `parity_shards` shard parity.
pub struct FecCodec {
    data_shards: usize,
    parity_shards: usize,
}

impl FecCodec {
    pub fn new(data_shards: usize, parity_shards: usize) -> Result<Self, FecError> {
        if data_shards == 0 || parity_shards == 0 || data_shards + parity_shards > 256 {
            return Err(FecError::InvalidConfig);
        }
        Ok(Self {
            data_shards,
            parity_shards,
        })
    }

    /// Encode: trả về `parity_shards` shard parity cho `data_shards` shard dữ liệu.
    pub fn encode(&self, data: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, FecError> {
        if data.len() != self.data_shards {
            return Err(FecError::ShardCountMismatch);
        }
        let len = match data.first() {
            Some(s) => s.len(),
            None => return Err(FecError::ShardCountMismatch),
        };
        for s in data {
            if s.len() != len {
                return Err(FecError::UnevenShards);
            }
        }
        let mut shards: Vec<Shard> = Vec::with_capacity(self.data_shards + self.parity_shards);
        for s in data {
            shards.push(boxed_u8_into_shard(s.clone().into_boxed_slice()));
        }
        for _ in 0..self.parity_shards {
            shards.push(make_blank_shard(len));
        }
        let rs = ReedSolomon::new(self.data_shards, self.parity_shards);
        rs.encode_parity(&mut shards, None, None);
        Ok(shards[self.data_shards..]
            .iter()
            .map(|s| s.borrow().iter().cloned().collect())
            .collect())
    }

    /// Decode: `shards` gồm `data_shards + parity_shards` phần (mỗi phần là `Option`),
    /// tái lập lại `data_shards` shard dữ liệu.
    pub fn decode(&self, shards: &[Option<Vec<u8>>]) -> Result<Vec<Vec<u8>>, FecError> {
        if shards.len() != self.data_shards + self.parity_shards {
            return Err(FecError::ShardCountMismatch);
        }
        let mut opt: Vec<Option<Shard>> = Vec::with_capacity(shards.len());
        for s in shards {
            opt.push(
                s.as_ref()
                    .map(|v| boxed_u8_into_shard(v.clone().into_boxed_slice())),
            );
        }
        let rs = ReedSolomon::new(self.data_shards, self.parity_shards);
        rs.decode_missing(&mut opt, None, None)
            .map_err(|_| FecError::NotEnoughShards)?;
        let mut data = Vec::with_capacity(self.data_shards);
        for shard_opt in opt.iter().take(self.data_shards) {
            match shard_opt.as_ref() {
                Some(s) => data.push(s.borrow().iter().cloned().collect()),
                None => return Err(FecError::NotEnoughShards),
            }
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_data() -> Vec<Vec<u8>> {
        (0..3).map(|i| vec![i; 8]).collect()
    }

    #[test]
    fn encode_decode_roundtrip() {
        let codec = FecCodec::new(3, 2).expect("codec");
        let data = sample_data();
        let parity = codec.encode(&data).expect("encode");
        assert_eq!(parity.len(), 2);
        let mut shards: Vec<Option<Vec<u8>>> = data.iter().map(|s| Some(s.clone())).collect();
        for p in &parity {
            shards.push(Some(p.clone()));
        }
        let recovered = codec.decode(&shards).expect("decode");
        assert_eq!(recovered, data);
    }

    #[test]
    fn decode_with_missing_data_shards() {
        let codec = FecCodec::new(3, 2).expect("codec");
        let data = sample_data();
        let parity = codec.encode(&data).expect("encode");
        // Giả sử 1 shard dữ liệu bị mất.
        let mut shards: Vec<Option<Vec<u8>>> =
            vec![None, Some(data[1].clone()), Some(data[2].clone())];
        for p in &parity {
            shards.push(Some(p.clone()));
        }
        let recovered = codec.decode(&shards).expect("decode");
        assert_eq!(recovered, data);
    }
}
