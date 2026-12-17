use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.ico");

    // Bộ giải mã OpenH264 viết bằng C++ nên cần libstdc++/libgcc. Trên target
    // `windows-gnu` mặc định hai thư viện này được link động, khiến file .exe
    // đòi `libstdc++-6.dll` và không chạy trên máy không cài MinGW
    // (`0xC000007B`). `cc` không khai báo stdlib nữa (xem `.cargo/config.toml`),
    // ở đây link tĩnh để giữ đúng cam kết "một file .exe".
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        // Đặt ở cuối dòng lệnh link để thư viện C++ đứng sau các object của
        // OpenH264 (nếu đứng trước, ld bỏ qua và ký hiệu vẫn thiếu). Gom nhóm
        // với CRT để các ký hiệu `realloc`, `sprintf`... được giải quyết.
        println!("cargo:rustc-link-arg=-static-libgcc");
        println!("cargo:rustc-link-arg=-Wl,--start-group");
        println!("cargo:rustc-link-arg=-Wl,-Bstatic");
        println!("cargo:rustc-link-arg=-lstdc++");
        println!("cargo:rustc-link-arg=-lgcc");
        println!("cargo:rustc-link-arg=-lgcc_eh");
        println!("cargo:rustc-link-arg=-lwinpthread");
        println!("cargo:rustc-link-arg=-Wl,-Bdynamic");
        println!("cargo:rustc-link-arg=-lmingwex");
        println!("cargo:rustc-link-arg=-lmsvcrt");
        println!("cargo:rustc-link-arg=-lkernel32");
        println!("cargo:rustc-link-arg=-Wl,--end-group");
    }

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let rc = PathBuf::from(&manifest_dir).join("app.rc");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    let res = out_dir.join("app.res");
    let lib = out_dir.join("libappres.a");

    // Try windres (mingw). If not found, skip icon embedding.
    let windres = "C:/mingw64/bin/windres.exe";
    let windres = if std::path::Path::new(windres).exists() {
        windres.to_string()
    } else {
        "windres".to_string()
    };

    let status = Command::new(&windres)
        .args(["-i"])
        .arg(&rc)
        .args(["-O", "coff", "-o"])
        .arg(&res)
        .status();

    let Ok(status) = status else {
        println!("cargo:warning=Không chạy được windres, bỏ qua nhúng icon.");
        return;
    };
    if !status.success() {
        println!("cargo:warning=windres thất bại, bỏ qua nhúng icon.");
        return;
    }

    // For GNU target, link the .res directly.
    println!("cargo:rustc-link-arg={}", res.display());

    let _ = lib;
}
