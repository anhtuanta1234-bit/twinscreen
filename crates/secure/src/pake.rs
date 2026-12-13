//! Ghép cặp một lần bằng PIN 6 số dùng SPAKE2 (Ed25519 group).

use spake2::{Ed25519Group, Identity, Password, Spake2};
use thiserror::Error;

const ID_HOST: &[u8] = b"twinscreen-host";
const ID_CLIENT: &[u8] = b"twinscreen-client";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingRole {
    /// Máy tạo màn hình ảo / máy gửi (bên A trong SPAKE2).
    Host,
    /// Máy phụ / máy nhận (bên B trong SPAKE2).
    Client,
}

#[derive(Debug, Error)]
pub enum PakeError {
    #[error("PIN phải gồm đúng 6 chữ số")]
    InvalidPin,
    #[error("thông điệp SPAKE2 không hợp lệ hoặc PIN sai")]
    BadPeerMessage,
}

/// Trạng thái một phía của phiên ghép cặp SPAKE2.
pub struct PairingSide {
    state: Spake2<Ed25519Group>,
}

impl PairingSide {
    /// Bắt đầu ghép cặp. `pin` phải là đúng 6 chữ số ASCII.
    /// Trả về (trạng thái, thông điệp công khai gửi cho phía kia).
    pub fn begin(role: PairingRole, pin: &str) -> Result<(Self, Vec<u8>), PakeError> {
        validate_pin(pin)?;
        let password = Password::new(pin.as_bytes());
        let id_host = Identity::new(ID_HOST);
        let id_client = Identity::new(ID_CLIENT);
        let (state, msg) = match role {
            PairingRole::Host => Spake2::<Ed25519Group>::start_a(&password, &id_host, &id_client),
            PairingRole::Client => Spake2::<Ed25519Group>::start_b(&password, &id_host, &id_client),
        };
        Ok((Self { state }, msg))
    }

    /// Hoàn tất ghép cặp bằng thông điệp công khai của phía kia.
    /// Trả về khóa chung (shared secret) để dẫn xuất khóa phiên.
    pub fn finish(self, peer_msg: &[u8]) -> Result<Vec<u8>, PakeError> {
        self.state
            .finish(peer_msg)
            .map_err(|_| PakeError::BadPeerMessage)
    }
}

fn validate_pin(pin: &str) -> Result<(), PakeError> {
    let bytes = pin.as_bytes();
    if bytes.len() != 6 || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return Err(PakeError::InvalidPin);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_succeeds_with_same_pin() {
        let (host, host_msg) = PairingSide::begin(PairingRole::Host, "123456").expect("host begin");
        let (client, client_msg) =
            PairingSide::begin(PairingRole::Client, "123456").expect("client begin");
        let key_host = host.finish(&client_msg).expect("host finish");
        let key_client = client.finish(&host_msg).expect("client finish");
        assert_eq!(key_host, key_client);
        assert!(!key_host.is_empty());
    }

    #[test]
    fn pairing_fails_with_wrong_pin() {
        let (host, host_msg) = PairingSide::begin(PairingRole::Host, "123456").expect("host begin");
        let (client, client_msg) =
            PairingSide::begin(PairingRole::Client, "654321").expect("client begin");
        let key_host = host.finish(&client_msg).expect("host finish");
        let key_client = client.finish(&host_msg).expect("client finish");
        // SPAKE2 cho ra khóa khác nhau khi PIN sai; xác nhận bằng AEAD ở lớp trên.
        assert_ne!(key_host, key_client);

        let k1 = crate::crypto::derive_session_key(&key_host).expect("derive");
        let k2 = crate::crypto::derive_session_key(&key_client).expect("derive");
        let c1 = crate::crypto::SessionCipher::new(&k1);
        let c2 = crate::crypto::SessionCipher::new(&k2);
        let nonce = crate::crypto::nonce_from_packet(1, 0, 0);
        let ct = c1.encrypt(&nonce, b"hdr", b"secret").expect("encrypt");
        assert!(c2.decrypt(&nonce, b"hdr", &ct).is_err());
    }

    #[test]
    fn rejects_non_6_digit_pin() {
        assert!(PairingSide::begin(PairingRole::Host, "12345").is_err());
        assert!(PairingSide::begin(PairingRole::Host, "1234567").is_err());
        assert!(PairingSide::begin(PairingRole::Host, "12ab56").is_err());
    }
}
