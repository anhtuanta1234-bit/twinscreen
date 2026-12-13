# S1-b — Spike điều khiển màn hình ảo (giai đoạn 0)

**Báo cáo 5 dòng (go / no-go):**

1. **GO một phần.** Mã điều khiển MttVDD qua named pipe đã **biên dịch và chạy được** trên máy
   phát triển (Windows 11 26300, toolchain GNU). Chưa có driver MttVDD trên máy nên chưa kiểm
   chứng được hành vi thật của màn hình ảo.
2. Khi **chưa cài driver**, cả 3 lệnh `probe`, `count`, `watch` đều trả lỗi có mã `TS-S1-001` và
   thoát với mã 1, **không panic** — đúng yêu cầu "không nuốt lỗi".
3. Cơ chế **watchdog của F12 chạy đúng**: tiến trình thử sống 3 giây, watchdog chờ 2,9 giây rồi
   mới gọi dọn dẹp. Phần "dọn dẹp" chưa chạy được vì thiếu driver.
4. **Chưa đo được** thời gian màn hình ảo biến mất, quyền ghi pipe của tiến trình không Admin, và
   việc đặt 1920x1080@60 — đều cần driver thật + quyền Admin.
5. **Cần người test** theo checklist cuối tệp; kết quả quyết định GO/NO-GO cuối cùng cho S1.

---

## Đã chạy thật trên máy này

Máy: Windows 11 Home Single Language 10.0.26300, Intel i5-1135G7 / Iris Xe, **chưa cài driver
MttVDD** (máy chỉ có driver IDD của MuMuPlayer, không liên quan).

| Lệnh | Kết quả | Nhận xét |
| --- | --- | --- |
| `cargo build` trong `spikes/s1-driver` | Xanh | `windows` 0.101, `thiserror` 2, toolchain GNU |
| `s1-driver probe` | Lỗi `TS-S1-001` (0x80070002), exit 1 | Pipe không tồn tại vì chưa cài driver |
| `s1-driver count 1` | Lỗi `TS-S1-001`, exit 1 | Như trên, thông báo rõ ràng |
| `s1-driver badcmd` | Lỗi `TS-S1-004`, exit 1 | Kiểm tra đối số hoạt động |
| `s1-driver watch <pid>` (pid sống 3 s) | Chờ 2,9 s rồi gọi dọn dẹp, sau đó `TS-S1-001` | Logic chờ tiến trình đúng |

**Chưa đo:** mọi số liệu về thời gian hiện/gỡ màn hình, vì chưa có driver.

## Mã đã viết

`spikes/s1-driver/` — crate độc lập (không thuộc workspace):

- Mở `\\.\pipe\MTTVirtualDisplayPipe` bằng `CreateFileW`, gửi lệnh UTF-16, đọc phản hồi.
- `probe`: `GETSETTINGS`, `GETIDDCXFEATURES`, `GETALLGPUS`.
- `count <n>`: `SETDISPLAYCOUNT n` (0 = gỡ màn hình).
- `reload`: `RELOAD_DRIVER` (áp dụng `vdd_settings.xml`).
- `watch <pid>`: `OpenProcess(SYNCHRONIZE)` + `WaitForSingleObject`, xong thì `SETDISPLAYCOUNT 0`.

Ghi chú API: crate `windows` 0.101 **không** xuất hằng `SYNCHRONIZE`; mã khai báo
`PROCESS_ACCESS_RIGHTS(0x0010_0000)` kèm chú thích nguồn. `CreateFileW` cần feature
`Win32_Security`, `ReadFile`/`WriteFile` cần `Win32_System_IO` — đã bật đúng.

## Đề xuất đặt độ phân giải (chờ kiểm chứng)

`vdd_settings.xml` khai báo danh sách mode (ví dụ 1280x720, 1920x1080, 2560x1440, 3840x2160 ở
30/60 Hz) và `g_refresh_rate`. Cách làm đề xuất:

1. Lúc cài đặt (một lần, có Admin): ghi danh sách mode cần dùng vào `vdd_settings.xml`.
2. Lúc chạy (không cần Admin): đổi mode bằng Windows DisplayConfig, không nạp lại driver.

Nếu DisplayConfig đòi quyền Admin hoặc không đổi được, phương án dự phòng là sửa XML +
`RELOAD_DRIVER` (mất phiên chụp hình, phải khởi động lại luồng).

## [CẦN NGƯỜI TEST] — checklist S1-b

Chuẩn bị: tải `VirtualDisplayDriver-x64.Driver.Only.zip` bản `26.12.3`, giải nén, cài bằng
`pnputil /add-driver MttVDD.inf /install` trong PowerShell **Run as Administrator**.

- [ ] Device Manager > Display adapters có "Virtual Display Driver", không có dấu chấm than.
- [ ] `s1-driver probe` in ra `GETSETTINGS …` và `IDDCX_FEATURES …` (chụp lại màn hình console).
- [ ] `s1-driver count 1` → Settings > Display xuất hiện màn hình mới. **Ghi thời gian** từ lúc
      gõ lệnh đến lúc thấy màn hình.
- [ ] `s1-driver count 0` → màn hình biến mất. **Ghi thời gian.**
- [ ] Chạy `s1-driver count 1`, mở app bất kỳ, rồi chạy `s1-driver watch <pid của app đó>`, kill
      app đó bằng Task Manager → màn hình ảo phải biến mất trong ≤ 5 giây. **Ghi thời gian.**
- [ ] Chạy `s1-driver count 1` từ cửa sổ PowerShell **không** Admin → ghi rõ thành công hay
      "Access denied". Đây là câu trả lời cho câu hỏi số 1 ở báo cáo S1-a.
- [ ] Trong Settings > Display, đặt màn hình ảo 1920x1080@60, chọn Extend, kéo một cửa sổ sang →
      chụp ảnh màn hình.
- [ ] Win + P hiện đủ 4 chế độ; chọn "PC screen only" rồi quay lại Extend, màn hình ảo có trở lại
      không.
- [ ] Gỡ: `pnputil /delete-driver <oemXX.inf> /uninstall /force` → Device Manager sạch, không còn
      màn hình mồ côi trong Settings.

Ghi kết quả vào cuối tệp này (hoặc tệp mới `S1-ket-qua-nguoi-test.md`).
