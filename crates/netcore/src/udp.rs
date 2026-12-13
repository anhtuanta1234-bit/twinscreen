//! Helper UDP socket cho luồng hình (std::net, không phụ thuộc Windows API).

use std::io;
use std::net::{SocketAddr, UdpSocket};

pub struct UdpEndpoint {
    socket: UdpSocket,
}

impl UdpEndpoint {
    pub fn bind(addr: SocketAddr) -> io::Result<Self> {
        let socket = UdpSocket::bind(addr)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
        self.socket.send_to(buf, addr)
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.socket.recv_from(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_send_recv() {
        let a = UdpEndpoint::bind("127.0.0.1:0".parse().expect("addr")).expect("bind a");
        let b = UdpEndpoint::bind("127.0.0.1:0".parse().expect("addr")).expect("bind b");
        let addr_b = b.local_addr().expect("addr");
        let payload = b"ping";
        a.send_to(payload, addr_b).expect("send");
        let mut buf = [0u8; 64];
        // thử vài lần vì nonblocking
        let mut got = None;
        for _ in 0..50 {
            match b.recv_from(&mut buf) {
                Ok((n, _)) => {
                    got = Some(n);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => panic!("recv: {e}"),
            }
        }
        let n = got.expect("received");
        assert_eq!(&buf[..n], payload);
    }
}
