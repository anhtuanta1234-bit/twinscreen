//! Tiến trình lõi của TwinScreen: tray icon, vòng đời, điều phối hai vai trò.

use twinscreen_platform::run_local_loop_baseline;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--local-loop") {
        // Baseline đo trên 1 máy: capture -> readback CPU -> NV12 -> encode -> decode.
        // KHÔNG phải đường sản phẩm D014. [CẦN NGƯỜI TEST]
        match run_local_loop_baseline(120) {
            Ok(r) => {
                println!("captured={}", r.captured);
                println!("encoded={}", r.encoded);
                println!("decoded={}", r.decoded);
                if r.captured > 0 {
                    println!(
                        "capture_avg_ms={:.3}",
                        r.capture_ms_total / r.captured as f64
                    );
                    println!(
                        "convert_avg_ms={:.3}",
                        r.convert_ms_total / r.captured as f64
                    );
                }
                if r.encoded > 0 {
                    println!("encode_avg_ms={:.3}", r.encode_ms_total / r.encoded as f64);
                }
                if r.decoded > 0 {
                    println!("decode_avg_ms={:.3}", r.decode_ms_total / r.decoded as f64);
                }
            }
            Err(e) => {
                eprintln!("Lỗi local-loop: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    println!(
        "TwinScreen đã khởi động (chưa có giao diện/khay hệ thống). Dùng --local-loop để đo baseline."
    );
}
