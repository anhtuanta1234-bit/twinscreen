# TwinScreen

Biến laptop thứ hai thành màn hình phụ không dây của laptop thứ nhất, qua WiFi trong cùng mạng.
Cùng một app cài trên cả hai máy; máy nào tích "Dùng máy này làm màn hình phụ" thì thành máy nhận,
máy kia tự tạo màn hình ảo và truyền hình.

Trạng thái hiện tại: **giai đoạn 0 (spike)** — chưa có tính năng nào dùng được.

## Tài liệu

| Tệp | Nội dung |
| --- | --- |
| `AGENTS.md` | Quy tắc bắt buộc, quyết định kỹ thuật đã chốt, trạng thái môi trường |
| `SPEC.md` | Đặc tả đầy đủ (giao thức, chức năng, ngân sách tài nguyên, kế hoạch) |
| `TASKS.md` | Danh sách task theo giai đoạn |
| `DECISIONS.md` | Nhật ký quyết định, gồm quyết định tạm thời về toolchain |

## Build

Máy phát triển hiện tại thiếu MSVC + Windows SDK nên dùng toolchain GNU và mingw-w64 (xem
`DECISIONS.md` D003). Trước mọi lệnh cargo:

```powershell
. .\tools\env.ps1
```

Kiểm tra xanh cho một task:

```powershell
.\tools\build.ps1            # fmt + clippy + test
.\tools\build.ps1 -Release   # thêm build release
```

Nếu sau này cài workload "Desktop development with C++" của Visual Studio thì đổi
`rust-toolchain.toml` sang `stable-x86_64-pc-windows-msvc` và xoá `.cargo/config.toml`, mã nguồn
không phải sửa.

## Cấu trúc

```
crates/proto      giao thức thuần: header, ráp mảnh, FEC
crates/netcore    UDP/TCP, jitter buffer, rate control, máy trạng thái
crates/secure     PAKE, khoá phiên, AEAD
crates/discovery  mDNS
crates/platform   Windows: chụp, mã hoá, giải mã, vẽ, màn hình ảo
crates/app        tiến trình lõi + tray
crates/ui         cửa sổ cài đặt, chỉ chạy khi mở
spikes/           báo cáo spike giai đoạn 0
tools/            env.ps1, build.ps1, measure.ps1, pack.ps1
```

## Chưa kiểm chứng được trên máy này

Máy phát triển chỉ có một màn hình vật lý, không có driver màn hình ảo riêng của TwinScreen và
không có laptop thứ hai. Mọi mục liên quan được đánh dấu **[CẦN NGƯỜI TEST]** trong `TASKS.md` và
`spikes/`.
