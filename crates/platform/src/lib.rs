//! Backend đặc thù Windows: chụp màn hình, mã hoá/giải mã H.264, vẽ, màn hình ảo.
//!
//! Mọi thứ ở đây nằm sau trait để phần còn lại của app không phụ thuộc Windows.

#![cfg(windows)]
