# SPEC.md — Đặc tả TwinScreen

Bản đặc tả gốc do người dùng cung cấp. Mọi thay đổi so với bản này phải ghi vào `DECISIONS.md`.

## 1. Mục tiêu

Phần mềm Windows cực nhẹ biến laptop thứ hai thành màn hình phụ không dây của laptop thứ nhất,
hoạt động như cắm HDMI ở chế độ Extend: kéo cửa sổ qua lại, dùng được Win + P và Settings >
Display. Chạy qua WiFi cùng mạng, độ trễ thấp, hình mượt.

Cùng một app cài trên cả hai máy. Máy nào tích "Dùng máy này làm màn hình phụ" thì thành máy nhận.
Máy kia tự thành máy chính và tạo màn hình ảo. Đổi vai trò bất cứ lúc nào.

Người dùng: một người, hai laptop Windows 10 (1903 trở lên) hoặc Windows 11, WiFi 5GHz. GPU có thể
chỉ là Intel tích hợp, có thể có NVIDIA hoặc AMD: app tự nhận và chọn bộ mã hóa phù hợp. App sẽ
được mang sang máy khác nên việc cài đặt phải đơn giản.

## 3. Giao thức mạng (phải đúng từng byte)

Quy ước: little-endian, số nguyên không dấu.

### Kênh TCP điều khiển

Khung `[len u32][type u8][payload]`. Thông điệp: `Hello`, `PairRequest`, `PairResponse`,
`StartStream` (rộng, cao, fps, codec, bitrate), `StopStream`, `Settings`, `RequestKeyframe`,
`NetStats` (mất gói, RTT, jitter), `Ping`, `Pong`, `Bye`. Ping mỗi 1 giây; không có Pong trong
5 giây thì coi là đứt kết nối.

### Gói UDP hình

Header cố định 27 byte:

| Trường | Kiểu | Ý nghĩa |
| --- | --- | --- |
| magic | u16 | 0x5453 |
| version | u8 | 1 |
| type | u8 | 1 = video, 2 = FEC |
| flags | u8 | bit0 = keyframe, bit1 = mảnh cuối của khung |
| session_id | u32 | định danh phiên |
| frame_id | u32 | tăng dần theo khung |
| frag_index | u16 | thứ tự mảnh trong khung |
| frag_count | u16 | tổng số mảnh của khung |
| send_ts_us | u64 | đồng hồ đơn điệu của máy gửi, micro giây |
| payload_len | u16 | độ dài dữ liệu |

Sau header là payload đã mã hóa AEAD kèm tag 16 byte. Tổng gói tối đa 1200 byte để không bị phân
mảnh IP. Nonce 12 byte lấy từ `session_id`, `frame_id`, `frag_index`; không bao giờ dùng lại một
nonce với cùng một khóa.

### Quy tắc nhận

- Bỏ gói sai magic, version hoặc độ dài. Parser không được panic với dữ liệu bất kỳ.
- Ráp khung theo `frame_id`. Khung thiếu mảnh sau 2 chu kỳ khung (khoảng 33 ms ở 60 fps) thì bỏ;
  nếu khung bị bỏ là keyframe hoặc đã bỏ nhiều khung liên tiếp thì gửi `RequestKeyframe`.
- Luôn hiển thị khung mới nhất, bỏ khung cũ. Bộ đệm nhận tối đa 2 khung.

### FEC

Thêm mảnh chẵn lẻ Reed-Solomon theo nhóm; tỉ lệ tự điều theo tỉ lệ mất gói quan sát được.

### Điều khiển bitrate

Bên nhận gửi `NetStats` mỗi 500 ms. Bên gửi giảm bitrate 20% khi mất gói trên 2% hoặc trễ tăng
liên tục, tăng 5% mỗi 2 giây khi mất gói dưới 0.5%. Giới hạn trong khoảng 2 đến 40 Mbps và không
vượt mức người dùng đặt.

## 4. Chức năng bắt buộc

| ID | Chức năng |
| --- | --- |
| F1 | Tự tìm máy kia trong LAN (mDNS) |
| F2 | Ghép cặp một lần bằng PIN 6 số, nhớ thiết bị, quên thiết bị được |
| F3 | Ô tích "Dùng máy này làm màn hình phụ"; đổi vai trò bất cứ lúc nào |
| F4 | Tạo và gỡ màn hình ảo, đặt độ phân giải và tần số quét; Windows thấy như màn hình thật (Win + P hoạt động) |
| F5 | Chụp màn hình ảo bằng Desktop Duplication, chỉ xử lý khi có thay đổi |
| F6 | Nén H.264 phần cứng, low-latency, bitrate điều chỉnh được |
| F7 | Truyền UDP, ráp mảnh, FEC, xin keyframe, bù mất gói |
| F8 | Máy phụ giải nén bằng GPU và vẽ fullscreen |
| F9 | Phím thoát Ctrl + Alt + Esc trên máy phụ; tự nối lại khi mất mạng ngắn |
| F10 | Chẩn đoán: độ trễ từng chặng, FPS, bitrate, mất gói; overlay Ctrl + Alt + D; nút Kiểm tra mạng |
| F11 | Khi màn hình ảo bị tắt (ví dụ Win + P chọn PC screen only): máy phụ hiện thông báo, không treo |
| F12 | Dọn dẹp: thoát app hoặc app bị crash thì màn hình ảo phải biến mất trong tối đa 5 giây (cách làm chốt ở S1) |
| F13 | Máy trạng thái rõ ràng, xem bên dưới |

Máy trạng thái (F13): `Idle`, `Discovering`, `Pairing` (lần đầu), `Connecting`, `Streaming`,
`Reconnecting`, `Error`. `Idle` chuyển sang `Discovering` rồi `Connecting`; `Streaming` và
`Reconnecting` chuyển qua lại; `Error` có mã lỗi rồi quay về `Idle`. Mỗi lần chuyển trạng thái ghi
log và cập nhật tray icon. Viết dưới dạng enum và hàm chuyển thuần, có test cho mọi cạnh.

## 5. Ngân sách tài nguyên và hiệu năng

Đây là ưu tiên số 1. Phải đo và báo cáo bằng số thực khi nghiệm thu.

| Trạng thái | RAM | CPU | GPU |
| --- | --- | --- | --- |
| Chạy nền, chưa kết nối | dưới 40 MB | gần 0% | 0% |
| Máy chính, truyền 1080p60 | dưới 150 MB | dưới 8% | chỉ bộ mã hóa phần cứng |
| Máy phụ, đang nhận | dưới 120 MB | dưới 6% | chỉ bộ giải mã và vẽ khung |

Mục tiêu: độ trễ tổng 30 đến 60 ms trên WiFi 5GHz tốt; 60 FPS ổn định ở 1080p; từ lúc tích chọn
đến lúc hiện hình dưới 3 giây; tự hạ chất lượng thay vì giật khi mạng yếu.

Chế độ chất lượng: Tiết kiệm (30 fps, khoảng 6 Mbps), Cân bằng (60 fps, khoảng 15 Mbps),
Mượt nhất (độ phân giải gốc, bitrate cao), Tùy chỉnh.

Quy tắc để đạt:

- Cửa sổ giao diện chỉ tạo khi mở và giải phóng hoàn toàn khi đóng; lúc nền chỉ còn tiến trình lõi
  và tray icon.
- Không polling liên tục: dùng sự kiện, ngủ khi rảnh. Màn hình không đổi thì không chụp, không nén,
  không gửi.
- Tái sử dụng bộ đệm (buffer pool), không cấp phát trong vòng lặp video.
- Chạy pin thì giảm tải tự động, không giữ GPU ở mức cao khi không truyền.
- Log mặc định ở mức thấp, không ghi nặng ra đĩa.

## 6. Giao diện

Giao diện tham chiếu: 5 màn hình (cửa sổ chính, màn hình máy phụ khi chờ, cài đặt, hướng dẫn lần
đầu, chẩn đoán) tại https://claude.ai/artifact/DA3Lz8MTkEvbdGpJAkehW6

Phong cách: nền tối, một màu nhấn xanh `#4C9AFF`, ít chữ, nút lớn. Tray icon có 3 trạng thái:
xám (nghỉ), xanh (đang kết nối), cam (mạng yếu).

Cài đặt bắt buộc có: độ phân giải, tần số quét (30 hoặc 60 Hz), tỷ lệ phóng to, vị trí màn phụ,
chế độ chất lượng, ưu tiên độ trễ thấp hay hình đẹp, codec, bộ mã hóa, bitrate, tự điều chỉnh theo
mạng, thiết bị đã ghép cặp, đổi PIN, khởi động cùng Windows, tự nối lại, phím tắt, sáng hoặc tối,
khôi phục mặc định.

Hướng dẫn trong app: màn chào 3 bước (cài driver, ghép cặp, thử kết nối); kiểm tra tự động trước khi
dùng (WiFi 2.4GHz, driver, GPU không hỗ trợ mã hóa, chế độ tiết kiệm pin) kèm cách sửa; trang khắc
phục sự cố theo triệu chứng (không thấy máy kia, giật, hình mờ, màn đen); bảng phím tắt.

Toàn bộ chữ hiển thị trong phần mềm là tiếng Việt có dấu, không có tiếng Anh và không có lựa chọn
ngôn ngữ. Chuỗi nằm trong `assets/lang/vi.json`, không viết cứng trong code.

## 7. Cấu trúc thư mục mã nguồn

```
twinscreen/
  AGENTS.md  SPEC.md  TASKS.md  DECISIONS.md  README.md
  rust-toolchain.toml  Cargo.toml (workspace)
  crates/
    proto/       header, tuần tự hóa, ráp mảnh, FEC (thuần, test được)
    netcore/     UDP/TCP, jitter buffer, điều khiển bitrate, máy trạng thái
    secure/      PAKE, khóa phiên, AEAD
    discovery/   mDNS
    platform/    capture, encode, decode, render, virtual_display (chỉ Windows, sau trait)
    app/         tiến trình lõi và tray
    ui/          cửa sổ cài đặt, chạy khi mở
  spikes/        báo cáo và mã thử nghiệm giai đoạn 0
  driver/        driver màn hình ảo (bản build, giấy phép, script cài)
  assets/
    icons/       app.ico, tray_idle.ico, tray_active.ico, tray_warn.ico
    lang/        vi.json (chỉ tiếng Việt)
  installer/     script đóng gói (Inno Setup hoặc WiX)
  tests/         test tích hợp, harness giả lập mạng
  tools/         build.ps1, pack.ps1, measure.ps1
```

## 8. Đóng gói và icon

Icon: hai màn hình chồng lệch nhau, nét xanh `#4C9AFF` trên nền tối bo góc. File `.ico` đủ các cỡ
16, 24, 32, 48, 64, 128, 256 px, gắn vào file `.exe` và installer. Tray icon có 3 biến thể trạng thái.

Hai dạng phát hành, ra từ một lệnh `tools/pack.ps1`:

1. **Bản cài:** `TwinScreen-Setup.exe`. Cài vào Program Files, cài driver (xin quyền Admin một lần),
   tạo shortcut Start Menu, tùy chọn khởi động cùng Windows, mở sẵn luật firewall chỉ cho mạng riêng.
   Gỡ cài đặt xóa sạch app, driver, luật firewall, shortcut. Mục tiêu dưới 30 MB.
2. **Bản giải nén (ZIP):** giải nén ở đâu cũng được, chạy file cài driver một lần rồi dùng ngay.
   Cấu hình lưu cạnh app ở chế độ portable.

Thư mục bản phát hành:

```
TwinScreen/
  TwinScreen.exe      file chạy chính (đã gắn icon)
  driver/             inf, cat, dll của màn hình ảo
  lang/               vi.json (chỉ tiếng Việt)
  config/default.json cấu hình mặc định
  CaiDriver.bat       cài driver, tự xin quyền Admin
  GoDriver.bat        gỡ driver
  HUONG_DAN.txt       hướng dẫn 1 trang
```

Build tự động tạo cả installer và ZIP kèm mã băm SHA256. Ghi rõ phương án ký driver trong
`DECISIONS.md`: test signing cho dùng cá nhân, hoặc ký chính thức nếu phát hành rộng.

## 9. Kế hoạch theo giai đoạn

Mỗi giai đoạn chia thành task nhỏ trong `TASKS.md`, mỗi task thay đổi khoảng 300 dòng trở xuống.
Làm theo thứ tự, không nhảy cóc.

| Giai đoạn | Việc | Nghiệm thu tự động | Cần người test |
| --- | --- | --- | --- |
| 0. Spike | S1 điều khiển màn hình ảo. S2 chụp và nén H.264 phần cứng ra file, đo thời gian mỗi khung. S3 giải nén và vẽ từ file. S4 so RAM cửa sổ cài đặt giữa slint và phương án tối giản | Mỗi spike có báo cáo 5 dòng go hoặc no-go trong `spikes/` | S1 cần máy thật |
| 1. Lõi thuần | Crate `proto`, `secure`, `netcore`: header, ráp mảnh, FEC, jitter buffer, rate control, máy trạng thái, AEAD | Test đơn vị, proptest, fuzz parser, harness giả lập mất gói | Không |
| 2. Luồng hình một máy | Chụp, nén, UDP qua localhost, giải nén, vẽ; đo từng chặng | Test tích hợp loopback; số đo ghi vào báo cáo | Nhìn hình có đúng và mượt |
| 3. Hai máy qua WiFi | Chạy luồng ở giai đoạn 2 giữa hai laptop thật, có màn hình ảo | Đo độ trễ và ghi ra file | Checklist mục 11, phần A |
| 4. Tìm máy, ghép cặp, mã hóa | F1, F2, mã hóa toàn bộ gói | Sai PIN bị từ chối, nonce không trùng | Ghép cặp thật trên hai máy |
| 5. Vai trò, tray, giao diện | F3, F9, F10, F11, F12, cài đặt, hướng dẫn, chuỗi tiếng Việt | Test máy trạng thái, lưu và nạp cài đặt | Checklist mục 11, phần B |
| 6. Đóng gói | Icon, installer, ZIP, gỡ cài, script driver | Một lệnh ra cả hai bản, kiểm tra hash | Cài và gỡ trên máy sạch, phần C |

Điểm dừng bắt buộc (dừng, nộp báo cáo, chờ người dùng):

1. Sau giai đoạn 0: nộp 4 báo cáo spike, chờ duyệt driver màn hình ảo và quyết định giao diện.
2. Sau giai đoạn 3: nộp số đo thật, chờ người dùng xác nhận hai máy chạy được.
3. Trước giai đoạn 6: hỏi cách ký driver.

## 10. Kiểm thử

- **Đơn vị:** header tuần tự hóa qua lại; ráp mảnh khi đảo thứ tự, trùng, thiếu; FEC khôi phục khi
  mất 1 mảnh; jitter buffer bỏ khung cũ; rate control tăng giảm đúng ngưỡng; AEAD từ chối khi sai
  khóa hoặc sửa 1 bit; PAKE thất bại khi sai PIN; mọi cạnh của máy trạng thái.
- **Thuộc tính và fuzz:** proptest cho parser và bộ ráp mảnh với dữ liệu ngẫu nhiên, không được panic.
- **Harness mạng giả lập:** chèn mất gói 0 đến 10%, trễ 5 đến 80 ms, jitter, đảo thứ tự, giới hạn
  băng thông; kiểm tra app tự hạ bitrate và không treo.
- **Ổn định:** chạy giả lập 30 phút, RAM tăng không quá 5%, số handle đầu và cuối bằng nhau.
- **Dọn dẹp:** kill tiến trình đột ngột thì màn hình ảo phải biến mất trong 5 giây
  ([CẦN NGƯỜI TEST] với driver thật).
- **Hiệu năng:** `tools/measure.ps1` ghi RAM, CPU, GPU, độ trễ ra CSV.

## 11. Checklist cho người test (hai máy thật)

### A. Luồng hình

- [ ] Màn hình ảo hiện trong Settings > Display, kéo cửa sổ qua lại được
- [ ] Win + P có đủ 4 chế độ, chọn Extend hoạt động
- [ ] Chữ nhỏ đọc rõ, chuột không giật, video 1080p không vỡ
- [ ] Độ trễ hiển thị trong overlay nằm trong 30 đến 60 ms

### B. Dùng hàng ngày

- [ ] Tích và bỏ tích vai trò nhiều lần, hai máy đổi vai đúng
- [ ] Tắt WiFi 10 giây rồi bật lại: tự nối lại, không treo
- [ ] Ctrl + Alt + Esc thoát đúng, màn hình ảo biến mất
- [ ] Win + P chọn PC screen only: máy phụ báo rõ, không treo
- [ ] RAM, CPU, GPU khớp bảng mục 5

### C. Cài đặt

- [ ] Cài bản installer trên máy sạch, driver cài được, gỡ ra không sót gì
- [ ] Giải nén ZIP sang máy khác, chạy `CaiDriver.bat` rồi dùng ngay
- [ ] Icon hiện đúng ở file `.exe`, Start Menu và khay hệ thống
- [ ] Mọi chữ hiển thị (menu, thông báo, lỗi, trình cài đặt) đều là tiếng Việt có dấu, không còn chữ tiếng Anh

## 12. Tiêu chí nghiệm thu

1. Trên hai laptop Windows thật, cài xong tích chọn là có màn hình mở rộng dùng được.
2. Có báo cáo đo thật về độ trễ, FPS, RAM, CPU, GPU ở từng trạng thái, so với mục 5.
3. Rút WiFi hoặc đưa máy xa router: app tự hạ chất lượng và tự nối lại, không treo.
4. Bỏ tích hoặc thoát app: màn hình ảo biến mất, không để lại tiến trình hay driver treo.
5. Gỡ cài đặt sạch hoàn toàn. ZIP giải nén sang máy khác dùng được ngay.
6. Mọi test tự động xanh. Phần chưa kiểm chứng được ghi rõ là cần người test.

## 13. Ngoài phạm vi bản đầu

Âm thanh, cảm ứng và bút, kết nối quá 2 máy, macOS và Linux, truyền qua Internet.

## 14. Mẫu báo cáo

Báo cáo cuối mỗi task, 3 đến 5 dòng: đã làm gì; file nào đổi; lệnh đã chạy và kết quả (xanh hoặc
đỏ); việc cần người test; rủi ro còn lại. Chưa chạy test thì nói thẳng là chưa chạy.
