//! Bảo mật TwinScreen: ghép cặp PIN 6 số (SPAKE2), dẫn xuất khóa phiên (HKDF-SHA256),
//! và mã hóa gói AEAD (AES-256-GCM) với nonce 12 byte.
//!
//! Toàn bộ crate này là logic thuần: không gọi Windows API, không I/O.

#![forbid(unsafe_code)]

pub mod crypto;
pub mod pake;

pub use crypto::{
    NONCE_LEN, SessionCipher, SessionKey, TAG_LEN, derive_session_key, nonce_from_packet,
};
pub use pake::{PairingRole, PairingSide, PakeError};
