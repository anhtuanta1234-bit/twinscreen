# AGENTS.md — Quy tắc bắt buộc cho agent làm TwinScreen

Tệp này chép lại mục 0 và mục 2 của bản đặc tả, cộng thêm phần trạng thái môi trường.
Mọi quyết định mới phải được ghi vào `DECISIONS.md` và cập nhật lại tệp này nếu quyết định đó
thay đổi cách làm việc.

## 0. Quy tắc bắt buộc

1. **Không bịa API.** Mọi lời gọi Windows API, crate và hàm phải được xác nhận bằng cách biên dịch
   được. Không chắc thì viết spike nhỏ (giai đoạn 0) thay vì đoán.
2. **Xanh mới được đi tiếp.** Sau mỗi task chạy `cargo fmt --check`, `cargo clippy -- -D warnings`,
   `cargo test`, `cargo build --release`. Có lỗi thì sửa trước, không chuyển task. Mỗi task một
   commit nhỏ, thông điệp rõ ràng.
3. **Đúng phạm vi.** Chỉ làm tính năng trong mục 4. Không thêm tính năng. Không thêm dependency
   ngoài danh sách ở mục 2; cần thêm thì ghi lý do vào `DECISIONS.md` rồi mới thêm.
4. **Không nuốt lỗi.** Cấm `unwrap()` và `expect()` trong code chạy thật, cấm panic ở luồng video.
   Lỗi trả về bằng kiểu lỗi có mã (`thiserror`), có log, có đường phục hồi.
5. **Việc không tự kiểm chứng được thì nói thẳng.** Agent thường chỉ có một máy, không thử được
   hai laptop, driver màn hình ảo thật hay WiFi thật. Những việc đó đánh dấu **[CẦN NGƯỜI TEST]**
   kèm checklist ở mục 11. Không được báo đã hoạt động khi chưa chạy.
6. **Số liệu chỉ từ phép đo.** Độ trễ, RAM, CPU, GPU chỉ báo cáo khi đo bằng `tools/measure.ps1`
   hoặc bộ đếm trong app, ghi rõ máy và điều kiện đo. Chưa đo thì ghi chưa đo.
7. **Thiếu thông tin thì chọn mặc định** trong tài liệu, ghi vào `DECISIONS.md` và làm tiếp. Chỉ
   dừng để hỏi ở các điểm dừng bắt buộc (mục 9).
8. **Tách logic khỏi Windows.** Mã đặc thù Windows (chụp, nén, giải nén, vẽ, driver) nằm trong
   crate `platform` sau các trait. Giao thức, ráp mảnh, bộ đệm nhận, điều khiển bitrate, mã hóa
   viết thuần để test được mà không cần phần cứng.
9. **Việc đầu tiên:** tạo `AGENTS.md` ở gốc repo, chép mục 0 và mục 2 vào, cập nhật mỗi khi có
   quyết định mới.
10. **Ngôn ngữ.** Toàn bộ phần mềm dùng tiếng Việt có dấu: giao diện, thông báo, thông báo lỗi,
    trình cài đặt, `HUONG_DAN.txt` và `README`. Tên biến, hàm, crate trong code vẫn đặt bằng
    tiếng Anh. Không làm tính năng đa ngôn ngữ.

## 2. Quyết định kỹ thuật đã chốt

| Hạng mục | Quyết định |
| --- | --- |
| Hệ điều hành | Windows 10 1903 trở lên và Windows 11, x64 |
| Ngôn ngữ | Rust stable, ghim bằng `rust-toolchain.toml`, một Cargo workspace |
| Gọi Windows API | crate `windows` (windows-rs), chỉ bật các feature cần dùng |
| Chụp hình | Desktop Duplication API (`IDXGIOutputDuplication`), lấy khung dạng texture D3D11, không chép về RAM CPU |
| Nén | Media Foundation, H.264, ưu tiên MFT mã hóa phần cứng (NVENC, QuickSync, AMF), dự phòng bộ mã hóa H.264 phần mềm của Windows. Low-latency: không B-frame, keyframe theo yêu cầu, bitrate bám sát mục tiêu |
| Giải nén | Ưu tiên giải mã GPU qua Media Foundation + D3D11 (DXVA, v0.2.45, D050); dự phòng OpenH264 phần mềm độ trễ thấp (không đệm tái thứ tự, độ trễ codec 0 khung), rồi Media Foundation H.264 decoder phần mềm của Windows (D028) |
| Hiển thị | D3D11 swap chain kiểu flip, cho phép tearing ở chế độ độ trễ thấp |
| Màn hình ảo | Indirect Display Driver mã nguồn mở có sẵn, KHÔNG tự viết driver. Cách điều khiển chốt ở Spike S1 |
| Mạng | TCP cho điều khiển (ghép cặp, cài đặt, giữ kết nối, xin keyframe), UDP cho hình. Cổng mặc định cấu hình được |
| Bảo mật | Ghép cặp bằng PIN 6 số với PAKE (`spake2`), khóa phiên bằng `hkdf` + `sha2`, mã hóa gói bằng AEAD (`aes-gcm`) |
| Tìm máy | mDNS (`mdns-sd`) |
| Giao diện | Tray (`tray-icon`) và cửa sổ cài đặt nhẹ (`slint`, bộ vẽ phần mềm), chốt ở Spike S4 theo RAM đo được. Tiến trình giao diện tách khỏi tiến trình lõi và chỉ chạy khi mở |
| Thư viện khác được phép | `serde`, `serde_json`, `thiserror`, `tracing`, `crossbeam-channel`, `reed-solomon-erasure` (FEC), `proptest` (test), `openh264` (bộ giải mã H.264 phần mềm độ trễ thấp, xem D028) |

Không dùng Electron, .NET nặng, hay runtime web trong tiến trình lõi.

## Trạng thái môi trường build (máy phát triển hiện tại)

- Windows 11 Home Single Language, build 10.0.26300, x64. CPU Intel Core i5-1135G7,
  GPU Intel Iris Xe (QuickSync), RAM dùng chung.
- `rustc`/`cargo` 1.100.1, host mặc định `x86_64-pc-windows-msvc`.
- **Chưa có MSVC linker và Windows SDK** (Visual Studio 2022 Community cài thiếu workload
  "Desktop development with C++"). Xem `DECISIONS.md` mục D003.
- Máy này **chỉ có một màn hình vật lý**. Mọi việc liên quan tới hai laptop, driver màn hình ảo
  thật và WiFi thật đều là **[CẦN NGƯỜI TEST]**.

## Quy trình bắt buộc cho mỗi task

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\tools\build.ps1 -Release
```

Tương đương:

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
powershell -NoProfile -ExecutionPolicy Bypass -File .\tools\check-exe.ps1
```

Bước cuối kiểm tra `.exe` không phụ thuộc DLL ngoài Windows (bài học 0xC000007B ở D030).

Lưu ý máy này: script `.ps1` có tiếng Việt **phải lưu UTF-8 kèm BOM**, nếu không PowerShell 5.1 đọc
theo bảng mã ANSI và chữ bị lỗi. Máy cũng chặn chạy script nên phải gọi bằng
`powershell -ExecutionPolicy Bypass -File`, hoặc trong shell hiện tại:
`Set-ExecutionPolicy -Scope Process Bypass -Force; . .\tools\env.ps1`.

**Cấm dùng `Get-Content`/`Set-Content` của PowerShell để sửa tệp có tiếng Việt**: PowerShell 5.1
đọc tệp UTF-8 không BOM thành ANSI và ghi lại thành UTF-8, làm hỏng toàn bộ dấu. Dùng công cụ sửa
tệp của agent, hoặc nếu buộc phải dùng PowerShell thì đọc/ghi bằng
`[IO.File]::ReadAllText($p,[Text.Encoding]::UTF8)` và
`[IO.File]::WriteAllText($p,$s,(New-Object Text.UTF8Encoding($false)))`.
Sau mỗi lần sửa, kiểm tra ký tự điều khiển C1 (U+0080–U+009F) — nếu có là dấu hiệu hỏng mã hoá.

Sau đó commit một lần với thông điệp dạng `phase0(S2): nén H.264 phần cứng ra file`.

## Điểm dừng bắt buộc

1. Sau giai đoạn 0: nộp 4 báo cáo spike, chờ duyệt driver màn hình ảo và quyết định giao diện.
2. Sau giai đoạn 3: nộp số đo thật, chờ người dùng xác nhận hai máy chạy được.
3. Trước giai đoạn 6: hỏi cách ký driver.
