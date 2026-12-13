//! Máy trạng thái kết nối F13 (thuần, có thể test).

use thiserror::Error;

/// Mã lỗi có thể hiển thị/ghi log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorCode(pub u16);

impl ErrorCode {
    pub const PAIRING_FAILED: Self = Self(1001);
    pub const CONNECT_FAILED: Self = Self(1002);
    pub const NETWORK_LOST: Self = Self(1003);
    pub const PROTOCOL: Self = Self(1004);
    pub const UNKNOWN: Self = Self(1099);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState {
    Idle,
    Discovering,
    Pairing,
    Connecting,
    Streaming,
    Reconnecting,
    Error(ErrorCode),
}

/// Sự kiện đầu vào cho máy trạng thái.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnEvent {
    /// Người dùng bật tìm máy / bắt đầu.
    StartDiscovery,
    /// Tìm thấy máy kia.
    PeerFound,
    /// Cần ghép cặp lần đầu.
    PairingRequired,
    /// Ghép cặp xong.
    PairingDone,
    /// Kết nối TCP/phiên sẵn sàng.
    Connected,
    /// Bắt đầu nhận/gửi luồng hình.
    StreamStarted,
    /// Mất mạng hoặc mất kết nối trong lúc streaming.
    NetworkLost,
    /// Nối lại thành công khi đang reconnecting.
    Reconnected,
    /// Lỗi nghiêm trọng có mã.
    Fatal(ErrorCode),
    /// Người dùng dừng/chủ động ngắt.
    UserStop,
    /// Xác nhận lỗi xong, quay về Idle.
    AcknowledgeError,
}

/// Hành động kèm theo chuyển trạng thái (để caller log/cập nhật tray).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateAction {
    None,
    /// Ghi log và cập nhật tray icon.
    LogAndUpdateTray,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub from: ConnState,
    pub event: ConnEvent,
    pub to: ConnState,
    pub action: StateAction,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TransitionError {
    #[error("chuyển trạng thái không hợp lệ: {from:?} + {event:?}")]
    Invalid { from: ConnState, event: ConnEvent },
}

/// Hàm chuyển thuần: (trạng thái hiện tại, sự kiện) -> trạng thái mới.
pub fn apply(state: ConnState, event: ConnEvent) -> Result<Transition, TransitionError> {
    let to = match (state, event) {
        (ConnState::Idle, ConnEvent::StartDiscovery) => ConnState::Discovering,
        (ConnState::Discovering, ConnEvent::PeerFound) => ConnState::Connecting,
        (ConnState::Discovering, ConnEvent::PairingRequired) => ConnState::Pairing,
        (ConnState::Discovering, ConnEvent::Fatal(code)) => ConnState::Error(code),
        (ConnState::Discovering, ConnEvent::UserStop) => ConnState::Idle,

        (ConnState::Pairing, ConnEvent::PairingDone) => ConnState::Connecting,
        (ConnState::Pairing, ConnEvent::Fatal(code)) => ConnState::Error(code),
        (ConnState::Pairing, ConnEvent::UserStop) => ConnState::Idle,

        (ConnState::Connecting, ConnEvent::Connected) => ConnState::Connecting, // TCP ok, chờ start
        (ConnState::Connecting, ConnEvent::StreamStarted) => ConnState::Streaming,
        (ConnState::Connecting, ConnEvent::Fatal(code)) => ConnState::Error(code),
        (ConnState::Connecting, ConnEvent::UserStop) => ConnState::Idle,

        (ConnState::Streaming, ConnEvent::NetworkLost) => ConnState::Reconnecting,
        (ConnState::Streaming, ConnEvent::Fatal(code)) => ConnState::Error(code),
        (ConnState::Streaming, ConnEvent::UserStop) => ConnState::Idle,

        (ConnState::Reconnecting, ConnEvent::Reconnected) => ConnState::Streaming,
        (ConnState::Reconnecting, ConnEvent::NetworkLost) => ConnState::Reconnecting,
        (ConnState::Reconnecting, ConnEvent::Fatal(code)) => ConnState::Error(code),
        (ConnState::Reconnecting, ConnEvent::UserStop) => ConnState::Idle,

        (ConnState::Error(_), ConnEvent::AcknowledgeError) => ConnState::Idle,
        (ConnState::Error(_), ConnEvent::UserStop) => ConnState::Idle,

        _ => return Err(TransitionError::Invalid { from: state, event }),
    };

    Ok(Transition {
        from: state,
        event,
        to,
        action: StateAction::LogAndUpdateTray,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(state: ConnState, event: ConnEvent) -> ConnState {
        apply(state, event).expect("transition").to
    }

    #[test]
    fn happy_path_idle_to_streaming() {
        let s = ConnState::Idle;
        let s = step(s, ConnEvent::StartDiscovery);
        assert_eq!(s, ConnState::Discovering);
        let s = step(s, ConnEvent::PeerFound);
        assert_eq!(s, ConnState::Connecting);
        let s = step(s, ConnEvent::StreamStarted);
        assert_eq!(s, ConnState::Streaming);
    }

    #[test]
    fn pairing_path() {
        let s = step(ConnState::Idle, ConnEvent::StartDiscovery);
        let s = step(s, ConnEvent::PairingRequired);
        assert_eq!(s, ConnState::Pairing);
        let s = step(s, ConnEvent::PairingDone);
        assert_eq!(s, ConnState::Connecting);
        let s = step(s, ConnEvent::StreamStarted);
        assert_eq!(s, ConnState::Streaming);
    }

    #[test]
    fn streaming_reconnecting_roundtrip() {
        let s = step(ConnState::Streaming, ConnEvent::NetworkLost);
        assert_eq!(s, ConnState::Reconnecting);
        let s = step(s, ConnEvent::Reconnected);
        assert_eq!(s, ConnState::Streaming);
    }

    #[test]
    fn error_then_ack_to_idle() {
        let s = step(
            ConnState::Connecting,
            ConnEvent::Fatal(ErrorCode::CONNECT_FAILED),
        );
        assert_eq!(s, ConnState::Error(ErrorCode::CONNECT_FAILED));
        let s = step(s, ConnEvent::AcknowledgeError);
        assert_eq!(s, ConnState::Idle);
    }

    #[test]
    fn user_stop_from_active_states() {
        for state in [
            ConnState::Discovering,
            ConnState::Pairing,
            ConnState::Connecting,
            ConnState::Streaming,
            ConnState::Reconnecting,
            ConnState::Error(ErrorCode::UNKNOWN),
        ] {
            let t = apply(state, ConnEvent::UserStop).expect("user stop");
            assert_eq!(t.to, ConnState::Idle);
            assert_eq!(t.action, StateAction::LogAndUpdateTray);
        }
    }

    #[test]
    fn invalid_transition_is_rejected() {
        let err = apply(ConnState::Idle, ConnEvent::PeerFound).unwrap_err();
        assert_eq!(
            err,
            TransitionError::Invalid {
                from: ConnState::Idle,
                event: ConnEvent::PeerFound
            }
        );
    }

    #[test]
    fn reconnecting_can_stay_while_lost() {
        let s = step(ConnState::Reconnecting, ConnEvent::NetworkLost);
        assert_eq!(s, ConnState::Reconnecting);
    }
}
