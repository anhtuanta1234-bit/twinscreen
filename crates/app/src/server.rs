use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    PREVIEW_HTML, run_local_loop_mode_capture, run_loopback_mode_capture, run_net_recv_on_socket,
    run_net_send_capture,
};

static LISTEN_STATE: Mutex<String> = Mutex::new(String::new());
static SEND_STATE: Mutex<String> = Mutex::new(String::new());

/// Cập nhật dòng trạng thái phiên nghe/gửi từ luồng mạng để giao diện báo được
/// nguyên nhân khi chưa có hình (chưa nhận gói, sai PIN...).
pub(crate) fn set_listen_text(text: &str) {
    if let Ok(mut st) = LISTEN_STATE.lock() {
        *st = text.to_string();
    }
}

pub(crate) fn set_send_text(text: &str) {
    if let Ok(mut st) = SEND_STATE.lock() {
        *st = text.to_string();
    }
}
/// Mỗi phiên có cờ huỷ RIÊNG. Trước đây dùng một cờ dùng chung: phiên mới đặt cờ
/// về false làm luồng cũ (gửi con trỏ, nhận chuột) sống lại, còn phiên cũ chưa
/// thoát hẳn thì giữ cổng UDP/capture, khiến lần kết nối sau báo thành công mà
/// máy phụ không có hình.
static SEND_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static LISTEN_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
/// Đang có luồng gửi/nghe chạy thật hay không (chốt để không mở hai phiên cùng lúc).
static SEND_RUNNING: AtomicBool = AtomicBool::new(false);
static LISTEN_RUNNING: AtomicBool = AtomicBool::new(false);
static UPDATE_PEER: Mutex<String> = Mutex::new(String::new());

/// Đánh dấu một phiên đang chạy; tự hạ cờ khi luồng phiên kết thúc (kể cả panic).
struct RunningGuard(&'static AtomicBool);

impl RunningGuard {
    fn new(flag: &'static AtomicBool) -> Self {
        flag.store(true, Ordering::Relaxed);
        Self(flag)
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Dừng phiên đang chạy rồi chờ luồng cũ thoát hẳn (tối đa `timeout`).
/// Trả `true` khi đã sạch, `false` khi phiên cũ vẫn chưa thoát.
fn stop_and_wait(
    running: &AtomicBool,
    cancel_slot: &Mutex<Option<Arc<AtomicBool>>>,
    timeout: Duration,
) -> bool {
    if !running.load(Ordering::Relaxed) {
        return true;
    }
    if let Ok(slot) = cancel_slot.lock()
        && let Some(c) = slot.as_ref()
    {
        c.store(true, Ordering::Relaxed);
    }
    let started = std::time::Instant::now();
    while running.load(Ordering::Relaxed) {
        if started.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Dừng mọi phiên đang chạy trước khi thoát ứng dụng (đóng cửa sổ hoặc /api/quit):
/// bật cờ huỷ để phiên gửi/nghe kịp gửi "TSST" báo máy kia dừng theo và nhả cổng,
/// tránh máy kia treo ở "đã kết nối" khi một bên đã tắt ứng dụng.
fn shutdown_sessions() {
    let _ = stop_and_wait(&SEND_RUNNING, &SEND_CANCEL, Duration::from_millis(1500));
    let _ = stop_and_wait(&LISTEN_RUNNING, &LISTEN_CANCEL, Duration::from_millis(1500));
    // Dừng/đóng app thì máy chính phải về lại 1 màn hình (gỡ màn hình ảo nếu có).
    let _ = crate::driver::restore_single_display();
}

/// Dừng CẢ HAI loại phiên (đang gửi và đang nghe) trước khi bắt đầu phiên mới.
/// Trước đây `/api/send` chỉ dừng phiên gửi và `/api/listen` chỉ dừng phiên nghe:
/// khi máy đổi vai trò (gửi ↔ nhận) thì phiên cũ vẫn giữ cổng UDP/cửa sổ hình
/// nên chiều ngược lại không kết nối được. Trả `true` khi cả hai đã thoát hẳn.
fn stop_both_sessions(
    own_running: &AtomicBool,
    own_cancel: &Mutex<Option<Arc<AtomicBool>>>,
    other_running: &AtomicBool,
    other_cancel: &Mutex<Option<Arc<AtomicBool>>>,
    timeout: Duration,
) -> bool {
    let own = stop_and_wait(own_running, own_cancel, timeout);
    let other = stop_and_wait(other_running, other_cancel, timeout);
    // Phiên gửi cũ đã dừng (kể cả khi đổi vai trò gửi ↔ nhận): trả máy về
    // 1 màn hình. Idempotent, không làm gì nếu màn hình ảo chưa từng bật.
    let _ = crate::driver::restore_single_display();
    own && other
}

/// Kho tùy chọn bền vững nằm NGOÀI trang web (file JSON cố định), vì trang nội
/// bộ chạy ở cổng ngẫu nhiên mỗi lần mở nên `localStorage` đổi origin và mất
/// sạch IP ưa thích/cài đặt. Chỉ nhận khóa chữ-số-gạch ngắn, giá trị giới hạn.
fn prefs_file_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("TwinScreen").join("prefs.json")
}

fn valid_pref_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn read_prefs_map(path: &std::path::Path) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn pref_get_in(path: &std::path::Path, key: &str) -> Option<String> {
    if !valid_pref_key(key) {
        return None;
    }
    read_prefs_map(path)
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Ghi/đọc tuỳ chọn (hàm thuần theo đường dẫn để test được). Giá trị rỗng thì xoá.
fn pref_set_in(path: &std::path::Path, key: &str, value: &str) -> Result<(), String> {
    if !valid_pref_key(key) {
        return Err("Khóa không hợp lệ".to_string());
    }
    if value.len() > 8000 {
        return Err("Giá trị quá dài".to_string());
    }
    let mut map = read_prefs_map(path);
    if value.is_empty() {
        map.remove(key);
    } else {
        map.insert(
            key.to_string(),
            serde_json::Value::String(value.to_string()),
        );
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // Ghi file tạm rồi đổi tên: không để lại file hỏng dở dang nếu bị tắt giữa chừng.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::Value::Object(map).to_string()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

const FAVICON: &[u8] = include_bytes!("../app.ico");

/// WebView2Loader.dll phát kèm cạnh exe (toolchain GNU liên kết động tới file này).
const LOADER_BYTES: &[u8] = include_bytes!("../WebView2Loader.dll");

/// Repo GitHub chứa bản phát hành (dạng "owner/repo"). Điền sau khi tạo repo rồi phát hành bản đầu qua GitHub Releases.
const UPDATE_REPO: &str = "anhtuanta1234-bit/twinscreen";

/// Ghi mốc vòng đời ứng dụng (khởi động, cửa sổ đóng, thoát) để lần sau có thể
/// xác định hiện tượng "app tự tắt/mở lại" là do cửa sổ bị đóng, tiến trình
/// thoát hay có bản thứ hai khởi động.
fn app_log(msg: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("TwinScreen-app.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

pub fn serve() -> Result<(), String> {
    // Chỉ một tiến trình được chạy; mở thêm bản nữa thì thoát ngay, tránh chạy ngầm trùng lặp.
    let _instance_mutex = match create_instance_mutex() {
        Some(h) => h,
        None => {
            app_log("thoat ngay: da co mot TwinScreen khac dang chay");
            return Ok(());
        }
    };
    app_log(&format!("khoi dong TwinScreen pid={}", std::process::id()));
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Không mở cổng nội bộ: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Không đặt cổng nội bộ ở chế độ không chặn: {e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("Không lấy địa chỉ cổng nội bộ: {e}"))?;
    close_stale_app_windows();
    std::thread::spawn(serve_lan);
    std::thread::spawn(beacon_send);
    std::thread::spawn(beacon_recv);
    let url = format!("http://127.0.0.1:{}/", addr.port());
    std::thread::spawn(move || serve_http_loop(listener));
    match run_native_window(&url) {
        Ok(()) => {
            shutdown_sessions();
            app_log("cua so native da dong - tien trinh thoat");
            Ok(())
        }
        Err(e) => {
            // Không tạo được cửa sổ native: dự phòng cửa sổ ứng dụng Edge như trước.
            app_log(&format!(
                "khong tao duoc cua so native ({e}) - dung cua so Edge"
            ));
            close_stale_app_windows();
            open_app_window(&url)?;
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
    }
}

fn sanitize_target(raw: &str, port_param: Option<String>) -> Result<String, String> {
    use std::net::ToSocketAddrs;
    let cleaned: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let cleaned = cleaned.trim_end_matches('.').to_string();
    if cleaned.is_empty() {
        return Err("Chưa nhập địa chỉ IP của máy còn lại".to_string());
    }
    let parts: Vec<&str> = cleaned.split(':').collect();
    let (host, port_text) = match parts.len() {
        1 => (parts[0], port_param.unwrap_or_else(|| "9999".to_string())),
        _ => (
            parts[0],
            parts.get(1).copied().unwrap_or("9999").to_string(),
        ),
    };
    let port_num: u16 = port_text
        .parse()
        .map_err(|_| format!("Cổng kết nối '{port_text}' không hợp lệ"))?;
    if host.parse::<std::net::Ipv4Addr>().is_err() {
        let probe = format!("{host}:{port_num}");
        if probe.to_socket_addrs().is_err() {
            return Err(format!(
                "Địa chỉ IP '{raw}' không đúng (đã nhận thành '{cleaned}'). Hãy nhập đúng dạng 192.168.1.170"
            ));
        }
    }
    Ok(format!("{host}:{port_num}"))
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

/// PIN của giao diện phải được nhập tường minh. Trước đây PIN rỗng lặng lẽ rơi về
/// khóa mặc định trong khi máy nhận dùng PIN ngẫu nhiên -> hai bên lệch khóa và
/// "đang kết nối" mãi mà không báo lỗi.
fn ui_pin(raw: Option<String>) -> Result<String, String> {
    let pin = raw.unwrap_or_default();
    if pin.trim().is_empty() {
        return Err(
            "Thiếu mã PIN. Hãy nhập đúng mã PIN đang hiển thị ở ô “Mã PIN của máy này” trên máy còn lại."
                .to_string(),
        );
    }
    Ok(pin)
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

/// Trạng thái phiên để giao diện đổi nút: "idle", "connecting", "connected",
/// "stopped", "error". `text` vẫn là câu tiếng Việt cho dòng trạng thái.
fn json_status(state: &str, text: &str) -> String {
    format!(
        "{{\"ok\":true,\"state\":{},\"text\":{}}}",
        json_string(state),
        json_string(text)
    )
}

fn state_of(text: &str, connected: bool, running: bool) -> &'static str {
    if text.starts_with("ĐANG") {
        // Luồng phiên đã thoát mà dòng trạng thái còn sót "ĐANG ..." (lỗi nội
        // bộ/panic): báo đã dừng thay vì kẹt "Đang kết nối..." mãi.
        if !running {
            "stopped"
        } else if connected {
            "connected"
        } else {
            "connecting"
        }
    } else if text.starts_with("XONG") {
        if text.contains("lỗi") {
            "error"
        } else {
            "stopped"
        }
    } else {
        "idle"
    }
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

pub(crate) fn version_manifest() -> String {
    let size = std::env::current_exe()
        .and_then(std::fs::metadata)
        .map(|m| m.len())
        .unwrap_or(0);
    format!(
        "{{\"version\":\"{}\",\"exe_size\":{size}}}",
        env!("CARGO_PKG_VERSION")
    )
}

/// Phát sóng UDP phiên bản của chính máy này trong LAN (cổng 17891) để máy còn lại
/// tự phát hiện bản mới mà không cần nhập IP (xem DECISIONS D017 mở rộng).
fn beacon_send() {
    use std::net::UdpSocket;
    let sock = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(_) => return,
    };
    let _ = sock.set_broadcast(true);
    loop {
        let msg = format!("TSUPDATE:{}", env!("CARGO_PKG_VERSION"));
        let _ = sock.send_to(msg.as_bytes(), ("255.255.255.255", 17891));
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
}

/// Lắng nghe sóng phiên bản từ máy còn lại; lưu máy có phiên bản đầu tiên thấy được.
fn beacon_recv() {
    use std::net::UdpSocket;
    let sock = match UdpSocket::bind("0.0.0.0:17891") {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut buf = [0u8; 512];
    loop {
        let (n, addr) = match sock.recv_from(&mut buf) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let text = String::from_utf8_lossy(&buf[..n]);
        let Some(version) = text.strip_prefix("TSUPDATE:") else {
            continue;
        };
        let ip = addr.ip().to_string();
        if ip == local_lan_ip() {
            continue;
        }
        if let Ok(mut st) = UPDATE_PEER.lock() {
            *st = format!("{{\"version\":\"{}\",\"host\":\"{}\"}}", version.trim(), ip);
        }
    }
}

/// Cổng LAN chỉ-đọc 17890: phát manifest phiên bản và file exe của chính tiến trình này
/// để máy còn lại tự kiểm tra và tải bản cập nhật (xem DECISIONS D017).
fn serve_lan() {
    let listener = match TcpListener::bind("0.0.0.0:17890") {
        Ok(l) => l,
        Err(_) => return,
    };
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
        if path == "/api/peer-status" {
            let listen = LISTEN_STATE.lock().map(|s| s.clone()).unwrap_or_default();
            let send = SEND_STATE.lock().map(|s| s.clone()).unwrap_or_default();
            let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "'");
            let body = format!(
                "{{\"listen\":\"{}\",\"send\":\"{}\"}}",
                esc(&listen),
                esc(&send)
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        } else if path == "/api/version" {
            let body = version_manifest();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        } else if path == "/api/download-dll" {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                LOADER_BYTES.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(LOADER_BYTES);
            let _ = stream.flush();
        } else if path == "/api/download-exe" {
            let exe = match std::env::current_exe().and_then(std::fs::read) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                exe.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&exe);
            let _ = stream.flush();
        } else {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            let _ = stream.flush();
        }
    }
}

fn version_is_newer(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches('v')
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(candidate), parse(current));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

fn parse_release_manifest(text: &str) -> Result<(String, String, String, String), String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("đọc dữ liệu GitHub lỗi: {e}"))?;
    let version = v["tag_name"]
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_start_matches('v')
        .to_string();
    let assets = v["assets"]
        .as_array()
        .ok_or_else(|| "GitHub không trả danh sách file đính kèm".to_string())?;
    let (mut exe_url, mut digest, mut dll_url) = (String::new(), String::new(), String::new());
    for asset in assets {
        match asset["name"].as_str() {
            Some("TwinScreen.exe") => {
                exe_url = asset["browser_download_url"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                digest = asset["digest"]
                    .as_str()
                    .unwrap_or("")
                    .trim_start_matches("sha256:")
                    .to_string();
            }
            Some("WebView2Loader.dll") => {
                dll_url = asset["browser_download_url"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
            }
            _ => {}
        }
    }
    if !version.is_empty() && !exe_url.is_empty() {
        return Ok((version, exe_url, digest, dll_url));
    }
    Err("Không tìm thấy file TwinScreen.exe trong bản phát hành mới nhất".to_string())
}

fn fetch_online_manifest() -> Result<(String, String, String, String), String> {
    if UPDATE_REPO.trim().is_empty() {
        return Err(
            "Chưa cấu hình máy chủ cập nhật GitHub (repo trống). Hãy tạo repo rồi điền vào UPDATE_REPO."
                .to_string(),
        );
    }
    let api_url = format!("https://api.github.com/repos/{UPDATE_REPO}/releases/latest");
    let output = std::process::Command::new("curl")
        .args(["-sL", "-H", "Accept: application/vnd.github+json", &api_url])
        .output()
        .map_err(|e| format!("không chạy được curl để kiểm tra GitHub: {e}"))?;
    if !output.status.success() {
        return Err("kiểm tra GitHub thất bại (mạng?)".to_string());
    }
    parse_release_manifest(&String::from_utf8_lossy(&output.stdout))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Tải bản phát hành mới nhất từ GitHub Releases, đối chiếu SHA256 rồi cài như luồng LAN.
fn update_online() -> Result<String, String> {
    let (version, url, digest, dll_url) = fetch_online_manifest()?;
    let current = env!("CARGO_PKG_VERSION");
    if !version_is_newer(&version, current) {
        return Err(format!("Đang dùng bản mới nhất ({current})"));
    }
    let exe_path = std::env::current_exe().map_err(|e| format!("không rõ đường dẫn app: {e}"))?;
    let dir = exe_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(std::env::temp_dir);
    let update_path = dir.join("TwinScreen-update.exe");
    let status = std::process::Command::new("curl")
        .args(["-sL", "-o", &update_path.to_string_lossy(), &url])
        .status()
        .map_err(|e| format!("không chạy được curl để tải bản mới: {e}"))?;
    if !status.success() {
        return Err("tải bản mới từ GitHub thất bại".to_string());
    }
    let bytes = std::fs::read(&update_path).map_err(|e| format!("đọc file vừa tải: {e}"))?;
    if bytes.len() < 2 || bytes[0] != b'M' || bytes[1] != b'Z' {
        return Err("file tải về không phải chương trình Windows hợp lệ".to_string());
    }
    if !digest.is_empty() && sha256_hex(&bytes) != digest.to_ascii_lowercase() {
        return Err("Sai chữ ký SHA256 của file tải về, hủy cập nhật".to_string());
    }
    if !dll_url.is_empty() {
        let dll_path = dir.join("WebView2Loader.dll");
        let _ = std::process::Command::new("curl")
            .args(["-sL", "-o", &dll_path.to_string_lossy(), &dll_url])
            .status();
    }
    install_update_file(&update_path, &exe_path, bytes.len())
}

/// Ghi kịch bản thay file rồi mở lại bản mới (dùng chung cho cập nhật LAN và GitHub).
fn install_update_file(
    update_path: &std::path::Path,
    exe_path: &std::path::Path,
    size: usize,
) -> Result<String, String> {
    let bat_path = std::env::temp_dir().join("TwinScreen-update.bat");
    let bat = format!(
        "@echo off\r\necho ==== bat dau cap nhat ====>>\"%TEMP%\\TwinScreen-update.log\"\r\nset n=0\r\n:retry\r\ncopy /y \"{}\" \"{}\" >>\"%TEMP%\\TwinScreen-update.log\" 2>&1\r\nif %errorlevel%==0 goto copied\r\nset /a n+=1\r\necho copy lan %n% loi, thu lai>>\"%TEMP%\\TwinScreen-update.log\"\r\nif %n% GEQ 15 goto failed\r\nping -n 2 127.0.0.1 >nul\r\ngoto retry\r\n:copied\r\necho copy thanh cong sau %n% lan thu>>\"%TEMP%\\TwinScreen-update.log\"\r\nstart \"\" \"{}\"\r\necho da khoi dong lai ban moi>>\"%TEMP%\\TwinScreen-update.log\"\r\ndel \"{}\" >nul 2>&1\r\ndel \"%~f0\" >nul 2>&1\r\nexit\r\n:failed\r\necho copy THAT BAI sau 15 lan thu>>\"%TEMP%\\TwinScreen-update.log\"\r\ndel \"%~f0\" >nul 2>&1\r\n",
        update_path.display(),
        exe_path.display(),
        exe_path.display(),
        update_path.display()
    );
    std::fs::write(&bat_path, bat).map_err(|e| format!("ghi kịch bản cập nhật: {e}"))?;
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .args(["/C", &bat_path.to_string_lossy()])
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|e| format!("khởi chạy cập nhật: {e}"))?;
    }
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        shutdown_sessions();
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::process::exit(0);
    });
    Ok(format!(
        "Đã tải bản cập nhật ({} byte). App sẽ tự đóng, thay file rồi mở lại bằng bản mới.",
        size
    ))
}

fn fetch_lan_file(host: &str, path: &str) -> Result<Vec<u8>, String> {
    use std::net::TcpStream;
    let mut conn = TcpStream::connect(format!("{host}:17890")).map_err(|e| {
        format!("không nối được tới máy {host}:17890 (máy kia đã mở app chưa?): {e}")
    })?;
    conn.set_read_timeout(Some(std::time::Duration::from_secs(15)))
        .map_err(|e| format!("đặt timeout: {e}"))?;
    conn.write_all(format!("GET {path} HTTP/1.0\r\nHost: x\r\n\r\n").as_bytes())
        .map_err(|e| format!("gửi yêu cầu tải: {e}"))?;
    let mut raw = Vec::new();
    conn.read_to_end(&mut raw)
        .map_err(|e| format!("nhận dữ liệu tải: {e}"))?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "phản hồi tải không hợp lệ".to_string())?;
    let body = &raw[split + 4..];
    let header_text = String::from_utf8_lossy(&raw[..split]).to_string();
    if let Some(pos) = header_text.to_ascii_lowercase().find("content-length:") {
        let rest = &header_text[pos + "content-length:".len()..];
        let expected: usize = rest
            .trim_start()
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if expected > 0 && body.len() != expected {
            return Err(format!(
                "tải thiếu dữ liệu: nhận {}/{} byte",
                body.len(),
                expected
            ));
        }
    }
    Ok(body.to_vec())
}

/// Tải exe bản mới từ máy còn lại (cổng 17890), xếp lịch thay file khi app tắt rồi mở lại.
fn download_update(host: &str) -> Result<String, String> {
    use std::net::TcpStream;
    let mut conn = TcpStream::connect(format!("{host}:17890")).map_err(|e| {
        format!("không nối được tới máy {host}:17890 (máy kia đã mở app chưa?): {e}")
    })?;
    conn.set_read_timeout(Some(std::time::Duration::from_secs(15)))
        .map_err(|e| format!("đặt timeout: {e}"))?;
    conn.write_all(b"GET /api/download-exe HTTP/1.0\r\nHost: x\r\n\r\n")
        .map_err(|e| format!("gửi yêu cầu tải bản mới: {e}"))?;
    let mut raw = Vec::new();
    conn.read_to_end(&mut raw)
        .map_err(|e| format!("nhận bản mới: {e}"))?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "phản hồi tải bản mới không hợp lệ".to_string())?;
    let body = &raw[split + 4..];
    let header_text = String::from_utf8_lossy(&raw[..split]).to_string();
    if let Some(pos) = header_text.to_ascii_lowercase().find("content-length:") {
        let rest = &header_text[pos + "content-length:".len()..];
        let expected: usize = rest
            .trim_start()
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if expected > 0 && body.len() != expected {
            return Err(format!(
                "tải thiếu file bản mới: nhận {}/{} byte",
                body.len(),
                expected
            ));
        }
    }
    if body.len() < 2 || body[0] != b'M' || body[1] != b'Z' {
        return Err("file tải về không phải chương trình Windows hợp lệ".to_string());
    }
    let exe_path = std::env::current_exe().map_err(|e| format!("không rõ đường dẫn app: {e}"))?;
    let dir = exe_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(std::env::temp_dir);
    let update_path = dir.join("TwinScreen-update.exe");
    std::fs::write(&update_path, body).map_err(|e| format!("ghi file bản mới: {e}"))?;
    if let Ok(dll_body) = fetch_lan_file(host, "/api/download-dll")
        && dll_body.len() >= 2
        && dll_body[0] == b'M'
        && dll_body[1] == b'Z'
    {
        let _ = std::fs::write(dir.join("WebView2Loader.dll"), &dll_body);
    }
    install_update_file(&update_path, &exe_path, body.len())
}

/// Cửa sổ ứng dụng chạy trực tiếp trên máy bằng WebView2 nhúng (không mở trình duyệt).
/// Đóng cửa sổ là tiến trình thoát theo vòng lặp sự kiện.
fn run_native_window(url: &str) -> Result<(), String> {
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    let (sw, sh) = screen_size();
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("TwinScreen")
        .with_inner_size(tao::dpi::LogicalSize::new(900.0, 600.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(840.0, 560.0))
        .with_position(tao::dpi::LogicalPosition::new(
            ((sw - 900).max(0) / 2) as f64,
            ((sh - 600).max(0) / 2) as f64,
        ))
        .build(&event_loop)
        .map_err(|e| format!("tạo cửa sổ lỗi: {e}"))?;
    // Để thư mục dữ liệu WebView2 vào thư mục tạm, thư mục chứa exe luôn sạch (chỉ một file exe).
    unsafe {
        std::env::set_var(
            "WEBVIEW2_USER_DATA_FOLDER",
            std::env::temp_dir().join("TwinScreenWebViewData"),
        );
    }
    let _webview = WebViewBuilder::new()
        .with_url(url)
        .with_devtools(false)
        .build(&window)
        .map_err(|e| format!("tạo WebView lỗi: {e}"))?;
    window.set_focus();
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            app_log("nhan yeu cau dong cua so (CloseRequested) - thoat");
            shutdown_sessions();
            *control_flow = ControlFlow::Exit;
        }
    });
}

fn serve_http_loop(listener: TcpListener) {
    loop {
        let mut stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // KHÔNG tự dừng HTTP server khi không tìm thấy cửa sổ tên "TwinScreen":
                // trước đây sau 30 giây nó tự thoát, giao diện mất hết API nội bộ
                // (nút Kết nối/Cài đặt ngừng hoạt động, trông như app tự tắt).
                // Vòng đời tiến trình do cửa sổ native/Edge quyết định.
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(_) => continue,
        };
        // Đặt hạn đọc/ghi: WebView2 có thể mở kết nối trước (preconnect) mà không
        // gửi gì; trước đây server đơn luồng đứng chờ mãi ở `read`, làm mọi lệnh
        // API khác (kể cả `/api/local-ip`) bị treo -> giao diện kẹt "Đang lấy IP...".
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        // 16 KB: đủ chứa dòng yêu cầu `/api/prefs` với giá trị tuỳ chọn đã mã hoá.
        let mut buf = [0u8; 16384];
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
            // Kho tuỳ chọn bền vững của giao diện (IP ưa thích, cài đặt, IP nguồn):
            // GET `/api/prefs?key=K` đọc; GET kèm `&value=V` ghi (V rỗng = xoá).
            "/api/prefs" => {
                let key = query_param(&raw_path, "key").unwrap_or_default();
                let path = prefs_file_path();
                let body = match query_param(&raw_path, "value") {
                    Some(value) => match pref_set_in(&path, &key, &value) {
                        Ok(()) => json_ok(&value),
                        Err(e) => json_err(&format!("Không lưu được tùy chọn: {e}")),
                    },
                    None => {
                        if valid_pref_key(&key) {
                            json_ok(&pref_get_in(&path, &key).unwrap_or_default())
                        } else {
                            json_err("Khóa tùy chọn không hợp lệ")
                        }
                    }
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/update-peer" => {
                let st = UPDATE_PEER.lock().map(|s| s.clone()).unwrap_or_default();
                let body = json_ok(&st);
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/stop-listen" => {
                if let Ok(slot) = LISTEN_CANCEL.lock()
                    && let Some(c) = slot.as_ref()
                {
                    c.store(true, Ordering::Relaxed);
                }
                let body = json_ok("Đang dừng nghe...");
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/quit" => {
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    shutdown_sessions();
                    std::process::exit(0);
                });
                let body = json_ok("Đang đóng ứng dụng...");
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/online-version" => {
                let body = match fetch_online_manifest() {
                    Ok((version, url, digest, dll_url)) => json_ok(&format!(
                        "{{\"version\":\"{version}\",\"url\":\"{url}\",\"digest\":\"{digest}\",\"dll_url\":\"{dll_url}\"}}"
                    )),
                    Err(e) => json_err(&e),
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/update-online" => {
                let body = match update_online() {
                    Ok(s) => json_ok(&s),
                    Err(e) => json_err(&e),
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/version" => {
                let body = json_ok(&version_manifest());
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/update-from" => {
                let host = query_param(&raw_path, "host").unwrap_or_default();
                let body = if host.trim().is_empty() {
                    json_err("Thiếu địa chỉ máy chứa bản mới.")
                } else {
                    match download_update(host.trim()) {
                        Ok(s) => json_ok(&s),
                        Err(e) => json_err(&e),
                    }
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/send" => {
                let raw_target =
                    query_param(&raw_path, "target").unwrap_or_else(|| "127.0.0.1".to_string());
                let body = match sanitize_target(&raw_target, query_param(&raw_path, "port")) {
                    Err(e) => json_err(&e),
                    Ok(target) => match ui_pin(query_param(&raw_path, "pin")) {
                        Err(e) => json_err(&e),
                        Ok(pin) => {
                            // 0 = không giới hạn: phiên chỉ dừng khi người dùng bấm Dừng
                            // kết nối. Trước đây mặc định 600 giây nên tự ngắt sau 10 phút.
                            let secs: u64 = query_param(&raw_path, "seconds")
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            let (max_edge, bitrate, fps) =
                                match query_param(&raw_path, "quality").as_deref() {
                                    // Hồ sơ chất lượng (v0.2.71): bộ nén phần cứng dùng
                                    // High profile + ưu tiên chất lượng + trần QP theo
                                    // bitrate nên rõ nét hơn ở cùng mức băng thông. Cân
                                    // bằng (mặc định) 8 Mbps; Nét hơn 16 Mbps; Nét tối
                                    // đa 28 Mbps và chụp tới 2560 cho màn 2K/4K; Mượt
                                    // 4 Mbps cho WiFi yếu. Bộ điều tiết vẫn hạ tới 25%
                                    // khi mạng nghẽn rồi tự nâng lại, trần QP cũng nới
                                    // theo bitrate để không vượt băng thông gây mất gói.
                                    // Hồ sơ "Tiết kiệm máy chính" (v0.2.80): chụp/nén
                                    // 720p @ 30 fps. Ít điểm ảnh và ít khung hơn nên
                                    // máy chính nhẹ khoảng 4 lần lúc hình động, đổi
                                    // lại hình kém nét hơn (máy phụ tự phóng to).
                                    Some("eco") => (1280u32, 4_000_000u32, 30u32),
                                    Some("smooth") => (1920u32, 4_000_000u32, 60u32),
                                    Some("sharp") => (1920u32, 16_000_000u32, 60u32),
                                    Some("ultra") => (2560u32, 28_000_000u32, 60u32),
                                    _ => (1920u32, 8_000_000u32, 60u32),
                                };
                            // Phiên cũ (CẢ phiên gửi lẫn phiên nghe — đổi vai trò máy
                            // chính/máy phụ) phải thoát HẲN trước khi mở phiên mới, nếu
                            // không hai luồng cùng chụp/ghi trạng thái và cổng sẽ chồng nhau.
                            if !stop_both_sessions(
                                &SEND_RUNNING,
                                &SEND_CANCEL,
                                &LISTEN_RUNNING,
                                &LISTEN_CANCEL,
                                Duration::from_millis(5000),
                            ) {
                                json_err(
                                    "Phiên trước chưa dừng xong. Hãy bấm Dừng kết nối rồi thử lại.",
                                )
                            } else {
                                // Đặt lại cờ "đã kết nối" TRƯỚC khi chạy: nếu để cờ cũ,
                                // giao diện đọc được true của phiên trước và báo thành
                                // công trong khi chưa có khung hình nào tới máy nhận.
                                crate::SEND_CONNECTED.store(false, Ordering::Relaxed);
                                let cancel = Arc::new(AtomicBool::new(false));
                                if let Ok(mut slot) = SEND_CANCEL.lock() {
                                    *slot = Some(Arc::clone(&cancel));
                                }
                                if let Ok(mut st) = SEND_STATE.lock() {
                                    *st = format!("ĐANG GỬI tới {target}...");
                                }
                                let run_guard = RunningGuard::new(&SEND_RUNNING);
                                let target_move = target.clone();
                                std::thread::spawn(move || {
                                    // Sống tới hết luồng: hạ cờ RUNNING khi phiên kết thúc.
                                    let _run_guard = run_guard;
                                    let msg = match std::panic::catch_unwind(
                                        std::panic::AssertUnwindSafe(|| {
                                            run_net_send_capture(
                                                &target_move,
                                                &pin,
                                                secs,
                                                u32::MAX,
                                                &cancel,
                                                max_edge,
                                                bitrate,
                                                fps,
                                            )
                                        }),
                                    ) {
                                        Ok(Ok(s)) => format!("XONG: {s}"),
                                        Ok(Err(e)) => format!("XONG (lỗi): {e}"),
                                        Err(_) => "XONG (lỗi): luồng gửi bị lỗi nội bộ".to_string(),
                                    };
                                    // Vòng lặp chính có thể thoát vì hết thời gian: dừng
                                    // luôn luồng gửi con trỏ và luồng nhận chuột của phiên.
                                    cancel.store(true, Ordering::Relaxed);
                                    if let Ok(mut st) = SEND_STATE.lock() {
                                        *st = msg;
                                    }
                                });
                                json_ok(&format!("Đã bắt đầu gửi tới {target}."))
                            }
                        }
                    },
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/send-status" => {
                let st = SEND_STATE.lock().map(|s| s.clone()).unwrap_or_default();
                let connected = crate::SEND_CONNECTED.load(Ordering::Relaxed);
                let running = SEND_RUNNING.load(Ordering::Relaxed);
                let text = if st.is_empty() {
                    "Chưa gửi kết nối nào.".to_string()
                } else {
                    st
                };
                let state = state_of(&text, connected, running);
                let text = if state == "stopped" && text.starts_with("ĐANG") {
                    "Phiên gửi đã dừng.".to_string()
                } else {
                    text
                };
                let body = json_status(state, &text);
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/send-stop" => {
                if let Ok(slot) = SEND_CANCEL.lock()
                    && let Some(c) = slot.as_ref()
                {
                    c.store(true, Ordering::Relaxed);
                }
                let body = json_ok("Đang dừng gửi...");
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/listen" => {
                let port: u16 = query_param(&raw_path, "port")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(9999);
                // 0 = không giới hạn thời gian nghe: cửa sổ hình chỉ đóng khi người
                // dùng bấm Esc hoặc bấm Dừng kết nối ở máy chính.
                let secs: u64 = query_param(&raw_path, "seconds")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                // Mặc định ("lowlatency"): ưu tiên giải mã GPU DXVA, không ra khung
                // thì tự lùi về phần mềm. Chọn "windows" để bỏ qua hẳn DXVA, dùng
                // thẳng bộ giải mã phần mềm của Windows.
                let low_latency = query_param(&raw_path, "decoder").as_deref() != Some("windows");
                let body = match ui_pin(query_param(&raw_path, "pin")) {
                    Err(e) => json_err(&e),
                    Ok(pin) => {
                        // Dừng cả phiên nghe cũ lẫn phiên gửi (nếu máy vừa đổi từ vai
                        // trò máy chính sang máy phụ): phiên gửi cũ còn sống sẽ giữ kết
                        // nối/cửa sổ của nó và chiều ngược lại không kết nối được.
                        if !stop_both_sessions(
                            &LISTEN_RUNNING,
                            &LISTEN_CANCEL,
                            &SEND_RUNNING,
                            &SEND_CANCEL,
                            Duration::from_millis(5000),
                        ) {
                            json_err(
                                "Phiên trước chưa dừng xong. Hãy bấm Dừng kết nối rồi thử lại.",
                            )
                        } else {
                            // Mở cổng NGAY trong yêu cầu này: nếu cổng còn bị phiên cũ giữ,
                            // báo lỗi thật cho giao diện thay vì trả "thành công" rồi mới
                            // chết trong luồng nền.
                            match std::net::UdpSocket::bind(("0.0.0.0", port)) {
                                Err(e) => json_err(&format!(
                                    "Không mở được cổng UDP {port}: {e}. Hãy bấm Dừng kết nối ở phiên cũ hoặc kiểm tra ứng dụng khác đang dùng cổng này."
                                )),
                                Ok(sock) => {
                                    crate::DISPLAY_CONNECTED.store(false, Ordering::Relaxed);
                                    let cancel = Arc::new(AtomicBool::new(false));
                                    if let Ok(mut slot) = LISTEN_CANCEL.lock() {
                                        *slot = Some(Arc::clone(&cancel));
                                    }
                                    if let Ok(mut st) = LISTEN_STATE.lock() {
                                        *st = format!(
                                            "ĐANG NGHE cổng {port}... Hãy bấm Kết nối ở máy gửi."
                                        );
                                    }
                                    let run_guard = RunningGuard::new(&LISTEN_RUNNING);
                                    std::thread::spawn(move || {
                                        let _run_guard = run_guard;
                                        let msg = match std::panic::catch_unwind(
                                            std::panic::AssertUnwindSafe(|| {
                                                run_net_recv_on_socket(
                                                    sock,
                                                    port,
                                                    secs,
                                                    &pin,
                                                    0,
                                                    &cancel,
                                                    low_latency,
                                                )
                                            }),
                                        ) {
                                            Ok(Ok(s)) => format!("XONG: {s}"),
                                            Ok(Err(e)) => format!("XONG (lỗi): {e}"),
                                            Err(_) => {
                                                "XONG (lỗi): luồng nghe bị lỗi nội bộ".to_string()
                                            }
                                        };
                                        cancel.store(true, Ordering::Relaxed);
                                        if let Ok(mut st) = LISTEN_STATE.lock() {
                                            *st = msg;
                                        }
                                    });
                                    json_ok(&format!(
                                        "Đã bắt đầu nghe UDP cổng {port}. Hãy bấm Kết nối ở máy gửi. Bấm Dừng kết nối hoặc nhấn Esc ở cửa sổ hình để dừng."
                                    ))
                                }
                            }
                        }
                    }
                };
                ("200 OK", "application/json; charset=utf-8", body)
            }
            "/api/listen-status" => {
                let st = LISTEN_STATE.lock().map(|s| s.clone()).unwrap_or_default();
                let connected = crate::DISPLAY_CONNECTED.load(Ordering::Relaxed);
                let running = LISTEN_RUNNING.load(Ordering::Relaxed);
                let text = if st.is_empty() {
                    "Chưa nghe kết nối nào.".to_string()
                } else {
                    st
                };
                let state = state_of(&text, connected, running);
                let text = if state == "stopped" && text.starts_with("ĐANG") {
                    "Phiên nghe đã dừng.".to_string()
                } else {
                    text
                };
                let body = json_status(state, &text);
                ("200 OK", "application/json; charset=utf-8", body)
            }
            // Chế độ trình chiếu ở máy nhận (D056): "immediate" = Present(0,
            // ALLOW_TEARING) hiện khung ngay, không chờ nhịp quét (bớt tới
            // ~16,7 ms, có thể rách hình); mặc định/khác = khóa vsync chống rách.
            "/api/present-mode" => {
                if let Some(v) = query_param(&raw_path, "value") {
                    twinscreen_platform::set_present_immediate(v == "immediate");
                }
                let mode = if twinscreen_platform::present_immediate() {
                    "immediate"
                } else {
                    "vsync"
                };
                let body = json_ok(mode);
                ("200 OK", "application/json; charset=utf-8", body)
            }
            // Kích thước con trỏ RIÊNG của màn hình phụ (máy nhận), 1.0–3.0.
            // Không đụng tới con trỏ thật của máy chính.
            "/api/cursor-zoom" => {
                if let Some(v) =
                    query_param(&raw_path, "value").and_then(|s| s.trim().parse::<f32>().ok())
                {
                    crate::display::set_cursor_zoom(v);
                }
                let body = json_ok(&format!("{:.2}", crate::display::cursor_zoom()));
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
}

/// Giữ mutex một tiến trình duy nhất. Trả None nếu đã có tiến trình TwinScreen khác đang chạy.
fn create_instance_mutex() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::FALSE;
    use windows::Win32::System::Threading::CreateMutexW;
    match unsafe {
        CreateMutexW(
            None,
            FALSE,
            windows::core::w!("TwinScreenSingleInstanceMutex"),
        )
    } {
        Ok(h) => {
            let last = unsafe { windows::Win32::Foundation::GetLastError() };
            if last == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
                None
            } else {
                Some(h)
            }
        }
        Err(_) => Some(windows::Win32::Foundation::HANDLE::default()),
    }
}

/// Đóng các cửa sổ Edge app-mode "TwinScreen" còn sót từ tiến trình trước (ví dụ sau tự cập nhật),
/// để người dùng không nhìn nhầm giao diện cũ đã đóng băng.
fn close_stale_app_windows() {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, PostMessageW, WM_CLOSE,
    };

    #[allow(unsafe_op_in_unsafe_fn)]
    unsafe extern "system" fn enum_cb(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        let mut buf = [0u16; 64];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n > 0 {
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if title == "TwinScreen" {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(0));
    }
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

#[cfg(test)]
mod online_tests {
    use super::parse_release_manifest;

    #[test]
    fn parse_release_finds_exe_asset() {
        let json = r#"{"tag_name":"v0.2.4","assets":[{"name":"TwinScreen.exe","browser_download_url":"https://example.invalid/TwinScreen.exe","digest":"sha256:ABCDEF"}]}"#;
        let (v, url, digest, dll_url) = parse_release_manifest(json).expect("parse ok");
        assert_eq!(v, "0.2.4");
        assert_eq!(url, "https://example.invalid/TwinScreen.exe");
        assert_eq!(digest, "ABCDEF");
        assert_eq!(dll_url, "");
    }

    fn save_bmp_diag(bgra: &[u8], w: u32, h: u32, path: &std::path::Path) {
        let row = (w * 4) as usize;
        let pixels = row * h as usize;
        let mut out = Vec::with_capacity(54 + pixels);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + pixels) as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(-(h as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&[0u8; 24]);
        out.extend_from_slice(&bgra[..pixels]);
        std::fs::write(path, out).expect("ghi bmp");
    }

    /// Chẩn đoán: đưa frame tổng hợp qua đúng tầng phân mảnh/mã hóa/ráp mảnh như đường thật.
    #[test]
    #[ignore = "diagnostic writes BMP files to TEMP"]
    fn diag_crypto_roundtrip_frames() {
        use twinscreen_platform::{
            DecodeBackend, EncodeBackend, FrameMeta, FramePayload, MfH264Decoder, MfH264Encoder,
            VideoFrame, bgra_to_nv12, nv12_to_bgra,
        };
        use twinscreen_proto::reassembly::Reassembler;
        use twinscreen_proto::udp::{
            UDP_FLAG_KEYFRAME, UDP_FLAG_LAST, UDP_MAGIC, UDP_MAX_TOTAL, UDP_TYPE_VIDEO,
            UDP_VERSION, UdpPacket, VideoPacketHeader, parse_udp_packet,
        };
        use twinscreen_secure::{SessionCipher, derive_session_key, nonce_from_packet};

        let (w, h) = (1280u32, 720u32);
        let key = derive_session_key(b"123456").expect("key");
        let cipher = SessionCipher::new(&key);
        let mut encoder = MfH264Encoder::new(w, h, 30, 4_000_000).expect("encoder");
        let mut decoder = MfH264Decoder::new().expect("decoder");
        let mut reasm = Reassembler::new(60);
        let max_payload = UDP_MAX_TOTAL - 27 - 16;
        let (mut encoded, mut reassembled, mut decoded) = (0u32, 0u32, 0u32);
        for i in 0..40u32 {
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let p = ((y * w + x) * 4) as usize;
                    bgra[p] = (x % 256) as u8;
                    bgra[p + 1] = (y % 256) as u8;
                    bgra[p + 2] = 128u8;
                    bgra[p + 3] = 255u8;
                }
            }
            let rx = 40 + i * 4;
            for y in 80..200u32 {
                for x in rx..rx + 120 {
                    let p = ((y * w + x) * 4) as usize;
                    bgra[p] = 255u8;
                    bgra[p + 1] = 255u8;
                    bgra[p + 2] = 255u8;
                }
            }
            let nv12 = bgra_to_nv12(&bgra, w, h).expect("nv12");
            let frame = VideoFrame {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: w,
                    height: h,
                    timestamp_100ns: i64::from(i) * 333_333,
                    keyframe: encoded == 0,
                },
                payload: FramePayload::Cpu(nv12),
            };
            let Some(pkt) = encoder.encode(&frame).expect("encode") else {
                continue;
            };
            encoded += 1;
            let frame_id = encoded - 1;
            let orig_bytes = pkt.bytes.clone();
            let chunks: Vec<&[u8]> = pkt.bytes.chunks(max_payload).collect();
            let frag_count = chunks.len() as u16;
            for (fi, chunk) in chunks.iter().enumerate() {
                let mut flags = 0u8;
                if fi == 0 && pkt.meta.keyframe {
                    flags |= UDP_FLAG_KEYFRAME;
                }
                if fi == chunks.len() - 1 {
                    flags |= UDP_FLAG_LAST;
                }
                let nonce = nonce_from_packet(1, frame_id, fi as u16);
                let enc = cipher.encrypt(&nonce, &[], chunk).expect("encrypt");
                let header = VideoPacketHeader {
                    magic: UDP_MAGIC,
                    version: UDP_VERSION,
                    packet_type: UDP_TYPE_VIDEO,
                    flags,
                    session_id: 1,
                    frame_id,
                    frag_index: fi as u16,
                    frag_count,
                    send_ts_us: u64::from(frame_id) * 16_667,
                    payload_len: chunk.len() as u16,
                };
                let mut wire = header.encode().to_vec();
                wire.extend_from_slice(&enc);
                let parsed = parse_udp_packet(&wire).expect("parse");
                let nonce2 = nonce_from_packet(
                    parsed.header.session_id,
                    parsed.header.frame_id,
                    parsed.header.frag_index,
                );
                let pt = cipher
                    .decrypt(&nonce2, &[], &parsed.payload)
                    .expect("decrypt");
                let dec_pkt = UdpPacket {
                    header: parsed.header,
                    payload: pt,
                };
                if let Some(f) = reasm.push_packet(&dec_pkt) {
                    reassembled += 1;
                    if f.payload != orig_bytes {
                        let first_diff = f
                            .payload
                            .iter()
                            .zip(orig_bytes.iter())
                            .position(|(a, b)| a != b)
                            .unwrap_or(usize::MAX);
                        eprintln!(
                            "MISMATCH frame={} reassembled_len={} orig_len={} first_diff={first_diff}",
                            f.frame_id,
                            f.payload.len(),
                            orig_bytes.len()
                        );
                    }
                    let dp = twinscreen_platform::EncodedPacket {
                        meta: FrameMeta {
                            cursor_x: 0,
                            cursor_y: 0,
                            cursor_visible: false,
                            output_origin_x: 0,
                            output_origin_y: 0,
                            width: 0,
                            height: 0,
                            timestamp_100ns: 0,
                            keyframe: false,
                        },
                        bytes: f.payload,
                    };
                    if let Some(out) = decoder.decode(&dp).expect("decode") {
                        decoded += 1;
                        if matches!(decoded, 1 | 25) {
                            let FramePayload::Cpu(nv12_out) = &out.payload else {
                                continue;
                            };
                            if let Ok(b) = nv12_to_bgra(nv12_out, out.meta.width, out.meta.height) {
                                let path =
                                    std::env::temp_dir().join(format!("ts_crypto_{decoded}.bmp"));
                                save_bmp_diag(&b, out.meta.width, out.meta.height, &path);
                            }
                        }
                    }
                }
            }
        }
        eprintln!("CRYPTO encoded={encoded} reassembled={reassembled} decoded={decoded}");
    }
}

#[cfg(test)]
mod reconnect_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    static IDLE_FLAG: AtomicBool = AtomicBool::new(false);
    static IDLE_SLOT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

    /// Không có phiên nào chạy: phải trả về ngay, không chờ.
    #[test]
    fn stop_and_wait_is_instant_when_idle() {
        let started = std::time::Instant::now();
        assert!(stop_and_wait(
            &IDLE_FLAG,
            &IDLE_SLOT,
            Duration::from_millis(500)
        ));
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    static BUSY_FLAG: AtomicBool = AtomicBool::new(true);
    static BUSY_SLOT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

    /// Phiên cũ đang chạy: stop_and_wait phải bật cờ huỷ RIÊNG của phiên đó và
    /// chờ nó thoát hẳn — đây là điều kiện để kết nối lại không bị chồng cổng.
    #[test]
    fn stop_and_wait_cancels_current_session() {
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut slot) = BUSY_SLOT.lock() {
            *slot = Some(Arc::clone(&cancel));
        }
        let worker_cancel = Arc::clone(&cancel);
        let worker = std::thread::spawn(move || {
            while !worker_cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            BUSY_FLAG.store(false, Ordering::Relaxed);
        });
        assert!(stop_and_wait(
            &BUSY_FLAG,
            &BUSY_SLOT,
            Duration::from_secs(2)
        ));
        assert!(worker.join().is_ok());
        assert!(cancel.load(Ordering::Relaxed));
    }

    static GUARD_FLAG: AtomicBool = AtomicBool::new(false);

    /// Cờ RUNNING phải tự hạ khi luồng phiên kết thúc, nếu không lần kết nối
    /// sau sẽ bị chặn mãi.
    #[test]
    fn running_guard_lowers_flag_on_exit() {
        let flag: &'static AtomicBool = &GUARD_FLAG;
        let h = std::thread::spawn(move || {
            let _g = RunningGuard::new(flag);
            assert!(GUARD_FLAG.load(Ordering::Relaxed));
        });
        assert!(h.join().is_ok());
        assert!(!GUARD_FLAG.load(Ordering::Relaxed));
    }

    /// Trạng thái không được kẹt "đang kết nối" khi luồng phiên đã thoát.
    #[test]
    fn state_of_reports_stopped_when_session_not_running() {
        assert_eq!(
            state_of("ĐANG GỬI tới 1.2.3.4:9999...", false, true),
            "connecting"
        );
        assert_eq!(
            state_of("ĐANG GỬI tới 1.2.3.4:9999...", true, true),
            "connected"
        );
        assert_eq!(
            state_of("ĐANG GỬI tới 1.2.3.4:9999...", true, false),
            "stopped"
        );
        assert_eq!(state_of("XONG: ok", false, false), "stopped");
        assert_eq!(state_of("XONG (lỗi): hỏng", false, false), "error");
        assert_eq!(state_of("", false, false), "idle");
    }

    /// PIN rỗng phải bị từ chối thay vì lặng lẽ dùng khóa mặc định (lệch PIN máy nhận).
    #[test]
    fn ui_pin_requires_explicit_pin() {
        assert!(ui_pin(None).is_err());
        assert!(ui_pin(Some(String::new())).is_err());
        assert!(ui_pin(Some("   ".to_string())).is_err());
        assert_eq!(
            ui_pin(Some("123456".to_string())).unwrap_or_default(),
            "123456"
        );
    }

    static OTHER_FLAG: AtomicBool = AtomicBool::new(false);
    static OTHER_SLOT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

    /// Đổi vai trò máy chính ↔ máy phụ: mở phiên mới phải dừng cả phiên LOẠI
    /// KIA đang chạy (không chỉ phiên cùng loại), nếu không phiên cũ giữ cổng/cửa
    /// sổ và chiều ngược lại không kết nối được.
    #[test]
    fn stop_both_sessions_cancels_the_other_role_too() {
        static OWN_FLAG: AtomicBool = AtomicBool::new(false);
        static OWN_SLOT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut slot) = OTHER_SLOT.lock() {
            *slot = Some(Arc::clone(&cancel));
        }
        OTHER_FLAG.store(true, Ordering::Relaxed);
        let worker_cancel = Arc::clone(&cancel);
        let worker = std::thread::spawn(move || {
            while !worker_cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            OTHER_FLAG.store(false, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        assert!(stop_both_sessions(
            &OWN_FLAG,
            &OWN_SLOT,
            &OTHER_FLAG,
            &OTHER_SLOT,
            Duration::from_secs(2)
        ));
        assert!(worker.join().is_ok());
        assert!(
            cancel.load(Ordering::Relaxed),
            "phiên khác loại phải bị huỷ"
        );
        assert!(!OTHER_FLAG.load(Ordering::Relaxed));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// Tuỳ chọn giao diện (IP ưa thích, cài đặt, IP nguồn) phải sống ngoài
    /// `localStorage` — đọc lại được sau khi tiến trình mới chạy (cổng đổi).
    #[test]
    fn prefs_persist_and_reject_bad_keys() {
        let dir = std::env::temp_dir().join(format!(
            "twinscreen-prefs-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let path = dir.join("prefs.json");
        assert_eq!(pref_get_in(&path, "ts-favs"), None);
        let favs = r#"["192.168.1.170","192.168.2.57"]"#;
        assert!(pref_set_in(&path, "ts-favs", favs).is_ok());
        assert!(pref_set_in(&path, "ts-source-ip", "192.168.1.170").is_ok());
        // Đọc lại từ file (mô phỏng lần mở app sau, origin cổng khác).
        assert_eq!(pref_get_in(&path, "ts-favs").as_deref(), Some(favs));
        assert_eq!(
            pref_get_in(&path, "ts-source-ip").as_deref(),
            Some("192.168.1.170")
        );
        // Giá trị rỗng = xoá; khóa lạ bị từ chối.
        assert!(pref_set_in(&path, "ts-source-ip", "").is_ok());
        assert_eq!(pref_get_in(&path, "ts-source-ip"), None);
        assert_eq!(pref_get_in(&path, "ts-favs").as_deref(), Some(favs));
        assert!(pref_set_in(&path, "../evil", "x").is_err());
        assert_eq!(pref_get_in(&path, "khóa có dấu cách"), None::<String>);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
