//! Lõi mạng thuần của TwinScreen: máy trạng thái phiên, jitter buffer, điều khiển bitrate.
//!
//! Logic thuần, không gọi Windows API.

#![forbid(unsafe_code)]

pub mod state;

pub use state::{ConnEvent, ConnState, ErrorCode, StateAction, Transition};
