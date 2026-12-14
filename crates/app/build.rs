use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.ico");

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
