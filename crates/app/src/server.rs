use std::io::{Read, Write};
use std::net::TcpListener;

use crate::{PREVIEW_HTML, run_local_loop_mode_capture, run_loopback_mode_capture};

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
        let path = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");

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
