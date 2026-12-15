use std::io::{Read, Write};
use std::net::TcpListener;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    PREVIEW_HTML, run_local_loop_mode_capture, run_loopback_mode_capture, run_net_recv_capture,
    run_net_send_capture,
};

static LISTEN_STATE: Mutex<String> = Mutex::new(String::new());
static SEND_STATE: Mutex<String> = Mutex::new(String::new());
static SEND_CANCEL: AtomicBool = AtomicBool::new(false);

const FAVICON: &[u8] = include_bytes!("../app.ico");

pub fn serve() -> Result<(), String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Không mở cổng nội bộ: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("Không lấy địa chỉ cổng nội bộ: {e}"))?;
    let url = format!("http://127.0.0.1:{}/", addr.port());
    open_app_window(&url)?;

    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut buf = [0u8; 4096];
        let n = match stream.read(&mut buf) {
            Ok(0) | Err(_) => continue,
            Ok(n) => n,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let raw_path = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/")
            .to_string();
        let path = raw_path.split('?').next().unwrap_or("/");

        if path == "/favicon.ico" {
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/x-icon\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                FAVICON.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(FAVICON);
            let _ = stream.flush();
            continue;
        }

        let (status, content_type, body) = match path {
            "/" | "/index.html" => (
                "200 OK",
                "text/html; charset=utf-8",
                PREVIEW_HTML.to_string(),
            ),
            "/api/run-local-loop" => {
                let body = match run_local_loop_mode_capture() {
                    Ok(s) => json_ok(&s),
                    Err(e) => json_err(&e),
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/run-loopback" => {
                let body = match run_loopback_mode_capture() {
                    Ok(s) => json_ok(&s),
                    Err(e) => json_err(&e),
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/local-ip" => {
                let body = json_ok(&local_lan_ip());
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/send" => {
                let mut target =
                    query_param(&raw_path, "target").unwrap_or_else(|| "127.0.0.1".to_string());
                if !target.contains(':') {
                    let port = query_param(&raw_path, "port").unwrap_or_else(|| "9999".to_string());
                    target = format!("{target}:{port}");
                }
                let pin = query_param(&raw_path, "pin")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "twinscreen-loopback-test-secret".to_string());
                let secs: u64 = query_param(&raw_path, "seconds")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(600);
                let already = SEND_STATE
                    .lock()
                    .map(|s| s.starts_with("ĐANG GỬI"))
                    .unwrap_or(false);
                let body = if already {
                    json_err("Đang gửi rồi. Bấm Dừng gửi trước khi gửi lại.")
                } else {
                    SEND_CANCEL.store(false, Ordering::Relaxed);
                    if let Ok(mut st) = SEND_STATE.lock() {
                        *st = format!("ĐANG GỬI tới {target}...");
                    }
                    let target_move = target.clone();
                    std::thread::spawn(move || {
                        let msg = match run_net_send_capture(
                            &target_move,
                            &pin,
                            secs,
                            3_600_000,
                            &SEND_CANCEL,
                        ) {
                            Ok(s) => format!("XONG: {s}"),
                            Err(e) => format!("XONG (lỗi): {e}"),
                        };
                        if let Ok(mut st) = SEND_STATE.lock() {
                            *st = msg;
                        }
                    });
                    json_ok(&format!("Đã bắt đầu gửi tới {target}."))
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/send-status" => {
                let st = SEND_STATE.lock().map(|s| s.clone()).unwrap_or_default();
                let body = json_ok(if st.is_empty() {
                    "Chưa gửi kết nối nào."
                } else {
                    &st
                });
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/send-stop" => {
                SEND_CANCEL.store(true, Ordering::Relaxed);
                let body = json_ok("Đang dừng gửi...");
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/listen" => {
                let port: u16 = query_param(&raw_path, "port")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(9999);
                if let Ok(mut st) = LISTEN_STATE.lock() {
                    *st = format!("ĐANG NGHE cổng {port}... Hãy bấm Kết nối ở máy gửi.");
                }
                let pin = query_param(&raw_path, "pin")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "twinscreen-loopback-test-secret".to_string());
                let secs: u64 = query_param(&raw_path, "seconds")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(600);
                std::thread::spawn(move || {
                    let msg = match run_net_recv_capture(port, secs, &pin) {
                        Ok(s) => format!("XONG: {s}"),
                        Err(e) => format!("XONG (lỗi): {e}"),
                    };
                    if let Ok(mut st) = LISTEN_STATE.lock() {
                        *st = msg;
                    }
                });
                let body = json_ok(&format!(
                    "Đã bắt đầu nghe UDP cổng {port}. Hãy bấm Kết nối ở máy gửi. Đóng cửa sổ hình để dừng."
                ));
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/listen-status" => {
                let st = LISTEN_STATE.lock().map(|s| s.clone()).unwrap_or_default();
                let body = json_ok(if st.is_empty() {
                    "Chưa nghe kết nối nào."
                } else {
                    &st
                });
                ("200 OK", "application/json; charset=utf-8", body)
            }
            _ => (
                "404 Not Found",
                "text/plain; charset=utf-8",
                "Không tìm thấy".to_string(),
            ),
        };

        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
    }
    Ok(())
}

fn query_param(path: &str, key: &str) -> Option<String> {
    let qs = path.split('?').nth(1)?;
    for pair in qs.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(url_decode(v));
        }
    }
    None
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn local_lan_ip() -> String {
    use std::net::UdpSocket;
    match UdpSocket::bind("0.0.0.0:0").and_then(|s| {
        s.connect("8.8.8.8:80")?;
        s.local_addr()
    }) {
        Ok(addr) => addr.ip().to_string(),
        Err(_) => "127.0.0.1".to_string(),
    }
}

fn json_ok(text: &str) -> String {
    format!("{{\"ok\":true,\"text\":{}}}", json_string(text))
}

fn json_err(text: &str) -> String {
    format!("{{\"ok\":false,\"text\":{}}}", json_string(text))
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn screen_size() -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

fn open_app_window(url: &str) -> Result<(), String> {
    let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
    let edge2 = r"C:\Program Files\Microsoft\Edge\Application\msedge.exe";
    let browser = if std::path::Path::new(edge).exists() {
        Some(edge)
    } else if std::path::Path::new(edge2).exists() {
        Some(edge2)
    } else {
        None
    };
    if let Some(b) = browser {
        let (win_w, win_h) = (900, 600);
        let (sw, sh) = screen_size();
        let x = (sw - win_w).max(0) / 2;
        let y = (sh - win_h).max(0) / 2;
        let profile = std::env::temp_dir().join("TwinScreenEdgeProfile");
        std::process::Command::new(b)
            .args([
                format!("--app={url}"),
                format!("--user-data-dir={}", profile.display()),
                format!("--window-size={win_w},{win_h}"),
                format!("--window-position={x},{y}"),
                "--no-first-run".to_string(),
            ])
            .spawn()
            .map_err(|e| format!("Không mở được giao diện: {e}"))?;
    } else {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map_err(|e| format!("Không mở được giao diện: {e}"))?;
    }
    Ok(())
}
