//! Dẫn xuất khóa phiên (HKDF-SHA256) và mã hóa gói (AES-256-GCM).

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use thiserror::Error;

/// Độ dài khóa phiên (AES-256).
pub const KEY_LEN: usize = 32;
/// Độ dài nonce AEAD (12 byte).
pub const NONCE_LEN: usize = 12;
/// Độ dài tag AEAD.
pub const TAG_LEN: usize = 16;

const HKDF_SALT: &[u8] = b"twinscreen-v1-salt";
const HKDF_INFO: &[u8] = b"twinscreen-v1-session-key";

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("không dẫn xuất được khóa phiên")]
    Hkdf,
    #[error("mã hóa thất bại")]
    Encrypt,
    #[error("giải mã thất bại (sai khóa hoặc dữ liệu bị sửa)")]
    Decrypt,
}

/// Khóa phiên 32 byte (AES-256-GCM).
#[derive(Clone)]
pub struct SessionKey([u8; KEY_LEN]);

impl SessionKey {
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl core::fmt::Debug for SessionKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SessionKey([REDACTED])")
    }
}

/// Dẫn xuất khóa phiên từ shared secret của SPAKE2 bằng HKDF-SHA256.
pub fn derive_session_key(shared_secret: &[u8]) -> Result<SessionKey, CryptoError> {
    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), shared_secret);
    let mut okm = [0u8; KEY_LEN];
    hk.expand(HKDF_INFO, &mut okm)
        .map_err(|_| CryptoError::Hkdf)?;
    Ok(SessionKey(okm))
}

/// Tạo nonce 12 byte từ (session_id, frame_id, frag_index).
/// Bố cục: session_id(4) || frame_id(4) || frag_index(2) || reserved(2) = 12 byte.
pub fn nonce_from_packet(session_id: u32, frame_id: u32, frag_index: u16) -> [u8; NONCE_LEN] {
    let mut n = [0u8; NONCE_LEN];
    n[0..4].copy_from_slice(&session_id.to_le_bytes());
    n[4..8].copy_from_slice(&frame_id.to_le_bytes());
    n[8..10].copy_from_slice(&frag_index.to_le_bytes());
    // n[10..12] reserved = 0
    n
}

/// Bộ mã hóa/giải mã phiên dùng AES-256-GCM.
pub struct SessionCipher {
    cipher: Aes256Gcm,
}

impl SessionCipher {
    pub fn new(key: &SessionKey) -> Self {
        let key = Key::<Aes256Gcm>::from(*key.as_bytes());
        Self {
            cipher: Aes256Gcm::new(&key),
        }
    }

    /// Mã hóa `plaintext`. Trả về ciphertext kèm tag 16 byte (theo dạng AEAD postfix).
    /// `aad` là dữ liệu xác thực kèm (ví dụ header).
    pub fn encrypt(
        &self,
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let nonce = Nonce::from(*nonce);
        self.cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::Encrypt)
    }

    /// Giải mã ciphertext (có tag). Trả về plaintext.
    pub fn decrypt(
        &self,
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let nonce = Nonce::from(*nonce);
        self.cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::Decrypt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> SessionKey {
        derive_session_key(b"shared-secret-test").expect("derive key")
    }

    #[test]
    fn derive_session_key_is_deterministic() {
        let k1 = derive_session_key(b"secret-a").expect("k1");
        let k2 = derive_session_key(b"secret-a").expect("k2");
        let k3 = derive_session_key(b"secret-b").expect("k3");
        assert_eq!(k1.as_bytes(), k2.as_bytes());
        assert_ne!(k1.as_bytes(), k3.as_bytes());
    }

    #[test]
    fn nonce_layout() {
        let n = nonce_from_packet(0x11223344, 0x55667788, 0x99AA);
        assert_eq!(&n[0..4], &0x11223344u32.to_le_bytes());
        assert_eq!(&n[4..8], &0x55667788u32.to_le_bytes());
        assert_eq!(&n[8..10], &0x99AAu16.to_le_bytes());
        assert_eq!(&n[10..12], &[0, 0]);
    }

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let key = test_key();
        let cipher = SessionCipher::new(&key);
        let nonce = nonce_from_packet(1, 2, 3);
        let aad = b"header";
        let plain = b"payload-bi-mat";
        let ct = cipher.encrypt(&nonce, aad, plain).expect("encrypt");
        assert_ne!(ct, plain);
        let out = cipher.decrypt(&nonce, aad, &ct).expect("decrypt");
        assert_eq!(out, plain);
    }

    #[test]
    fn decrypt_fails_on_wrong_key() {
        let key1 = derive_session_key(b"secret-1").expect("k1");
        let key2 = derive_session_key(b"secret-2").expect("k2");
        let c1 = SessionCipher::new(&key1);
        let c2 = SessionCipher::new(&key2);
        let nonce = nonce_from_packet(1, 2, 3);
        let ct = c1.encrypt(&nonce, b"aad", b"hello").expect("encrypt");
        let err = c2.decrypt(&nonce, b"aad", &ct);
        assert!(err.is_err());
    }

    #[test]
    fn decrypt_fails_on_tampered_ciphertext() {
        let key = test_key();
        let cipher = SessionCipher::new(&key);
        let nonce = nonce_from_packet(7, 8, 9);
        let mut ct = cipher.encrypt(&nonce, b"aad", b"hello").expect("encrypt");
        ct[0] ^= 0x01;
        let err = cipher.decrypt(&nonce, b"aad", &ct);
        assert!(err.is_err());
    }

    #[test]
    fn decrypt_fails_on_wrong_aad() {
        let key = test_key();
        let cipher = SessionCipher::new(&key);
        let nonce = nonce_from_packet(1, 2, 3);
        let ct = cipher.encrypt(&nonce, b"aad-1", b"hello").expect("encrypt");
        let err = cipher.decrypt(&nonce, b"aad-2", &ct);
        assert!(err.is_err());
    }
}
