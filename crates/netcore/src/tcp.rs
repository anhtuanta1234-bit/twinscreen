//! Đọc/ghi khung TCP điều khiển `[len u32][type u8][payload]` qua `Read/Write`.

use std::io::{self, Read, Write};

/// Ghi một khung điều khiển đã mã hóa sẵn (raw bytes) vào stream.
pub fn write_frame<W: Write>(mut w: W, frame: &[u8]) -> io::Result<()> {
    w.write_all(frame)?;
    w.flush()
}

/// Đọc đúng một khung từ stream (blocking). Trả về toàn bộ frame bytes.
pub fn read_frame<R: Read>(mut r: R) -> io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let payload_len = u32::from_le_bytes(len_buf) as usize;
    let mut rest = vec![0u8; 1 + payload_len];
    r.read_exact(&mut rest)?;
    let mut frame = Vec::with_capacity(4 + 1 + payload_len);
    frame.extend_from_slice(&len_buf);
    frame.extend_from_slice(&rest);
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_frame() {
        let frame = vec![0u8, 0, 0, 0, 1]; // len=0, type=1
        let mut buf = Vec::new();
        write_frame(&mut buf, &frame).expect("write");
        let mut cur = Cursor::new(buf);
        let got = read_frame(&mut cur).expect("read");
        assert_eq!(got, frame);
    }
}
