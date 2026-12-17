// Link tĩnh runtime C++ cho OpenH264 trên target `windows-gnu`.
//
// Bộ giải mã OpenH264 viết bằng C++ nên cần `libstdc++`/`libgcc`/`libwinpthread`.
// Nếu để mặc định, `.exe` sẽ đòi `libstdc++-6.dll` và báo `0xC000007B` trên máy
// không cài MinGW (xem DECISIONS.md D030). Cờ này cũng cần cho binary test của
// crate này, vì `cargo:rustc-link-arg` của crate `app` không áp dụng sang đây.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        // Đặt ở cuối dòng lệnh link để thư viện C++ đứng sau các object của
        // OpenH264; gom nhóm với CRT để giải quyết `realloc`, `sprintf`,
        // `__emutls_get_address`, `pthread_mutex_*`, `__imp_GetProcessAffinityMask`.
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
}
