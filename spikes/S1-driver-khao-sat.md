# S1-a — Khảo sát driver màn hình ảo (giai đoạn 0)

**Báo cáo 5 dòng (go / no-go):**

1. **GO** với **Virtual Display Driver (MttVDD)** của `VirtualDrivers/Virtual-Display-Driver`:
   giấy phép MIT, bản phát hành đã được ký chính thức (SignPath), chỉ 4 tệp ~400 KB.
2. Driver dùng IddCx 1.11, hỗ trợ x64 + ARM64, HDR, tần số quét lẻ; Windows thấy như màn hình
   thật nên Win + P và Settings > Display hoạt động (đúng yêu cầu F4).
3. Điều khiển bằng named pipe `\\.\pipe\MTTVirtualDisplayPipe` với lệnh chữ (`SETDISPLAYCOUNT n`,
   `RELOAD_DRIVER`, `GETSETTINGS`, `SETGPU`…). Đổi độ phân giải thì đi qua Windows DisplayConfig,
   không qua pipe.
4. **Rủi ro chính (F12):** màn hình ảo thuộc driver, không thuộc tiến trình app. App crash thì màn
   hình vẫn còn. Phải dùng **tiến trình watchdog** giữ handle của app và gửi `SETDISPLAYCOUNT 0`
   khi app chết — **chưa kiểm chứng được trên máy này**, cần người test.
5. **Cần người test:** cài driver cần quyền Admin (máy phát triển không nâng quyền được), và phải
   kiểm tra pipe có cho phép tiến trình không phải Admin ghi hay không.

---

## Đã kiểm chứng bằng nguồn thật (không suy đoán)

| Hạng mục | Kết quả | Cách kiểm chứng |
| --- | --- | --- |
| Giấy phép | MIT, "Copyright (c) 2024 Virtual Display" | Tệp `LICENSE` của repo |
| Bản phát hành | `26.12.3`, tệp `VirtualDisplayDriver-x64.Driver.Only.zip` 0.2 MB | GitHub Releases API |
| Nội dung gói | `MttVDD.cat` 13 KB, `MttVDD.dll` 379 KB, `MttVDD.inf` 4 KB, `vdd_settings.xml` 8 KB | Đã tải và liệt kê zip |
| Ký số | Bản phát hành được ký (SignPath Free code signing), không phải test cert | README mục Credits and license |
| Kiến trúc driver | IddCx 1.11, Indirect Display, UMDF | README bảng so sánh |
| Kênh điều khiển | Named pipe `\\.\pipe\MTTVirtualDisplayPipe`, lệnh dạng chuỗi rộng | `Driver.cpp` dòng 52, 2180–2400 |
| Lệnh có thật | `SETDISPLAYCOUNT <n>`, `RELOAD_DRIVER`, `GETSETTINGS`, `SETGPU`, `GETALLGPUS`, `LOG_DEBUG` | `Driver.cpp` dòng 2180–2360 |
| Ai được dùng lệnh | Chỉ `SETREENCODECOUNT` kiểm tra Admin (`IsPipeClientAdministrator`) | `Driver.cpp` dòng ~2380 |
| Tên thiết bị để tìm | Friendly name `Virtual Display Driver` (hoặc `IddSampleDriver Device HDR` bản cũ); InstanceName chứa `MTT1337` | `Community Scripts/toggle-VDD.ps1`, `get_disp_num.ps1` |
| Cấu hình | `C:\VirtualDisplayDriver\vdd_settings.xml` (số màn hình, danh sách mode, GPU) | README + `Driver.cpp` |
| Đổi độ phân giải | Windows DisplayConfig (`Set-DisplayResolution` trong script cộng đồng) | `changeres-VDD.ps1` |

## So sánh các lựa chọn

| Driver | Giấy phép | Ký | Điều khiển | Kết luận |
| --- | --- | --- | --- | --- |
| **Virtual-Display-Driver (MttVDD)** | MIT | **Ký chính thức** | Pipe + XML, DisplayConfig | **Chọn** |
| RustDeskIddDriver | MS-PL | Test cert | IOCTL | Loại: cần bật test signing trên máy người dùng |
| SudoVDA (Apollo) | — | Project cert | IOCTL/Registry | Loại: chứng chỉ tự ký |
| virtual-display-rs | MIT | Project cert | JSON qua pipe | Loại: chứng chỉ tự ký |
| parsec-vdd | MIT (vỏ) | Ký | IOCTL/Registry | Loại: driver đóng, không có mã nguồn driver |
| usbmmidd_v2 | Không mở | Ký | CLI/Registry | Loại: không mã nguồn, không được phân phối lại |
| IddSampleDriver (mẫu Microsoft) | MS-PL | — | `option.txt` | Loại: không có kênh điều khiển động |

## Thiết kế đề xuất cho S1-b và F12

- Cài đặt: `pnputil /add-driver MttVDD.inf /install` (một lần, cần Admin; `CaiDriver.bat` tự xin
  quyền). Gỡ: `pnputil /delete-driver oemNN.inf /uninstall /force` + xóa `C:\VirtualDisplayDriver`.
- Bật màn hình: mở pipe, gửi `SETDISPLAYCOUNT 1`, chờ driver reload, rồi dùng DisplayConfig đặt
  độ phân giải/tần số/vị trí.
- Tắt màn hình: `SETDISPLAYCOUNT 0`.
- **Watchdog (F12):** tiến trình `TwinScreenWatchdog.exe` do app chính khởi động, mở handle
  `SYNCHRONIZE` của app chính và `WaitForSingleObject`. App thoát bình thường thì watchdog thoát
  theo; app bị kill/crash thì watchdog gửi `SETDISPLAYCOUNT 0` rồi thoát. Mục tiêu ≤ 5 giây.

## Câu hỏi còn mở (phải trả lời trong S1-b)

1. Pipe có cho tiến trình **không Admin** mở/ghi không? Nếu không, watchdog phải chạy elevated,
   hoặc phải dùng Scheduled Task chạy với quyền cao nhất — ảnh hưởng thiết kế cài đặt.
2. `SETDISPLAYCOUNT 0` mất bao lâu để Windows gỡ màn hình khỏi Desktop?
3. Đổi độ phân giải bằng DisplayConfig có cần Admin không?
4. Driver reload có làm mất phiên Desktop Duplication đang chạy không (ảnh hưởng F5)?
5. Trên máy đã cài driver của hãng khác (ví dụ MuMuPlayer IDD đang có trên máy phát triển), có
   xung đột tên/instance không?

## [CẦN NGƯỜI TEST] — checklist S1-b

- [ ] Cài gói `VirtualDisplayDriver-x64.Driver.Only.zip` trên máy Win11, xác nhận Device Manager
      có "Virtual Display Driver", không có cảnh báo chữ ký.
- [ ] Chạy `spikes/s1-driver` (sau khi build) khi chưa cài driver → báo lỗi rõ ràng, không panic.
- [ ] Chạy khi đã cài → in ra được settings và danh sách màn hình, `SETDISPLAYCOUNT 1` làm xuất
      hiện màn hình thứ hai trong Settings > Display.
- [ ] Win + P hiện đủ 4 chế độ; chọn Extend thấy màn hình ảo.
- [ ] Đặt 1920x1080@60 qua DisplayConfig, xác nhận trong Settings.
- [ ] `SETDISPLAYCOUNT 0` → màn hình biến mất trong bao nhiêu giây (ghi số đo).
- [ ] Kill tiến trình test bằng Task Manager → watchdog đưa số màn hình về 0 trong ≤ 5 giây.
- [ ] Gỡ driver bằng `pnputil` → không còn thiết bị mồ côi trong Device Manager.
