//! Lõi mạng thuần của TwinScreen: máy trạng thái phiên, jitter buffer, điều khiển bitrate.
//!
//! Logic thuần, không gọi Windows API.

#![forbid(unsafe_code)]

pub mod feedback;
pub mod jitter;
pub mod pacer;
pub mod rate;
pub mod sim;
pub mod state;
pub mod tcp;
pub mod udp;

pub use feedback::{
    AdaptiveConfig, AdaptiveController, FEEDBACK_LEN, LossSample, PacketLossWindow, RateDecision,
    RecvFeedback, decode_feedback, encode_feedback,
};
pub use jitter::{FrameSlot, JitterBuffer};
pub use pacer::FramePacer;
pub use rate::{BitrateConfig, NetSample, RateController};
pub use sim::{SimConfig, SimLink, SimPacket};
pub use state::{ConnEvent, ConnState, ErrorCode, StateAction, Transition};
