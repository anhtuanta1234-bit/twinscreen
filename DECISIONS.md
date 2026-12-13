# DECISIONS.md — Nhật ký quyết định

Mỗi mục: bối cảnh → quyết định → hệ quả. Chỉ thêm, không xoá; sai thì ghi đè bằng mục mới.

---

## D001 — Tên ứng dụng

**Quyết định:** Tên app là **TwinScreen**. Tên file chạy `TwinScreen.exe`, installer
`TwinScreen-Setup.exe`, thư mục phát hành `TwinScreen/`.

---

## D002 — Gốc repo

**Bối cảnh:** Ổ `E:\` tình cờ là một git repo rỗng (chưa có commit) chứa toàn bộ ổ đĩa, không dùng
được làm gốc dự án.

**Quyết định:** Dự án nằm ở `E:\TwinScreen`, có `.git` riêng. Không commit gì vào repo của ổ `E:\`.

**Hệ quả:** Mọi lệnh git phải chạy trong `E:\TwinScreen`.

---

## D003 — Toolchain build trên máy phát triển (quan trọng)

**Bối cảnh:** Máy này có Visual Studio 2022 Community nhưng **thiếu workload C++**: không có
`link.exe`, không có Windows SDK (`C:\Program Files (x86)\Windows Kits\10\Lib` rỗng). Vì vậy host
`x86_64-pc-windows-msvc` không link được (`cargo build` báo `linker link.exe not found`).
Đã thử và loại: (a) rust-lld + import lib của crate `windows-targets` → thiếu `msvcrt.lib`;
(b) import lib thật từ NuGet `Microsoft.Windows.SDK.CPP.x64` → vẫn thiếu CRT của MSVC
(`mainCRTStartup`, `memcpy`, `__CxxFrameHandler3`, `_tls_used`…). Cả hai đều là hack, không dùng.

**Quyết định:** Dùng toolchain **GNU** (`stable-x86_64-pc-windows-gnu`) + mingw-w64 UCRT 14.0
(winlibs 16.2.0) đặt ở `C:\mingw64`, và một **RUSTUP_HOME/CARGO_HOME riêng, không có dấu cách**
(`C:\twinscreen-rust\...`). Lý do phải không dấu cách: linker mingw tách tham số theo dấu cách nên
mọi đường dẫn có dấu cách (`C:\Users\TA ANH TUAN\...`) làm hỏng lệnh link.

Cách dùng: chạy `. .\tools\env.ps1` trước mọi lệnh cargo (hoặc dùng `tools\build.ps1`).

**Hệ quả:**
- Build ra `.exe` phụ thuộc UCRT của Windows 10+ (có sẵn trên mọi máy đích Win10 1903+/Win11).
- **Bản phát hành chính thức nên build bằng MSVC** để chuẩn Windows và dễ ký số. Khi người dùng cài
  workload "Desktop development with C++" thì chỉ cần đổi `rust-toolchain.toml` sang msvc và bỏ
  `.cargo/config.toml`; mã nguồn không phải sửa.
- Đây là **quyết định tạm thời về môi trường**, không phải lựa chọn kiến trúc. Ghi vào mục rủi ro.

**Cần người dùng quyết định (không chặn giai đoạn 0):** có muốn cài workload C++ (~3–6 GB, cần
quyền Admin) để build bằng MSVC ngay từ đầu hay tiếp tục bằng GNU rồi chuyển ở giai đoạn 6.

---

## D004 — Ngôn ngữ

**Quyết định:** Toàn bộ chuỗi hiển thị và tài liệu dùng tiếng Việt có dấu. Mã định danh trong code
(tên biến, hàm, crate, cột log) dùng tiếng Anh. Không làm đa ngôn ngữ. Chuỗi UI nằm trong
`assets/lang/vi.json`, không viết cứng trong code.

---

## D005 — Cổng mặc định

**Quyết định:** TCP điều khiển **47800**, UDP hình **47801**. Người dùng đổi được trong cài đặt.
Cả hai đều nằm ngoài dải cổng hệ thống, dễ mở firewall cho mạng riêng.

---

## D006 — Vị trí cấu hình

**Quyết định:** Bản cài dùng `%APPDATA%\TwinScreen\config.json`. Bản portable (ZIP) dùng
`config.json` cạnh `TwinScreen.exe` nếu thư mục đó ghi được. Log mặc định tắt ghi file; chỉ bật
khi người dùng chọn "Ghi log chẩn đoán", ghi vào `%LOCALAPPDATA%\TwinScreen\logs`.

---

## D007 — Mức log mặc định

**Quyết định:** `tracing` mặc định mức `INFO` cho vòng đời (kết nối, trạng thái, lỗi) và **tắt**
cho luồng video. Không log mỗi khung hình. Tuân theo mục 5 (log nhẹ, không ghi nặng ra đĩa).
