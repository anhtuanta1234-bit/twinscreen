//! Wire format của TwinScreen: khung TCP điều khiển, gói UDP hình, ráp mảnh, FEC.
//!
//! Toàn bộ crate này là logic thuần: không gọi Windows API, không I/O, để test được trên mọi máy.

#![forbid(unsafe_code)]
