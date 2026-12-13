# S2 — Chụp màn hình + nén H.264 (giai đoạn 0)

**Báo cáo 5 dòng (go / no-go):**

1. **GO.** Chụp bằng Desktop Duplication chạy thật trên máy phát triển: **40/40 khung, 81,3 khung/s**,
   chờ khung 4,21 ms + chép về staging 6,61 ms → **10,82 ms/khung**.
2. **GO.** Máy có **2 MFT mã hoá H.264 phần cứng** (QuickSync của Iris Xe) và **1 MFT phần mềm**.
3. **Vướng đã lộ ra:** MFT phần cứng **chỉ chạy ở chế độ bất đồng bộ**; gọi trực tiếp kiểu đồng bộ
   bị từ chối bằng `0xC00D6D77` ("caller does not appear to support asynchronous capabilities").
   Đường đồng bộ chỉ dùng được MFT phần mềm.
4. Qua **SinkWriter** (tự lo giao diện bất đồng bộ) máy mã hoá 1080p H.264 thật: **235,5 khung/s**
   khi bật phần cứng, **197,8 khung/s** khi tắt — cả hai ra `.mp4` hợp lệ. Luồng `.h264` thô do MFT
   phần mềm sinh ra hợp lệ: 246 NAL, có SPS/PPS/IDR.
5. **Chưa đo chính xác độ trễ mã hoá từng khung** (MFT đệm nội bộ nên thời gian `ProcessOutput`
   không phản ánh công việc thật). Đo độ trễ cần dùng giao diện bất đồng bộ + mốc thời gian
   `METransformHaveOutput` — để giai đoạn 2. Chụp + nén trên **hai máy thật** vẫn **[CẦN NGƯỜI TEST]**.

---

## Điều kiện đo

- Máy: Windows 11 Home Single Language 10.0.26300, Intel Core i5-1135G7, GPU Intel Iris Xe
  (QuickSync), một màn hình vật lý 1920×1080.
- Toolchain: Rust 1.100.1, đích `x86_64-pc-windows-gnu`, mingw-w64 UCRT (xem D003).
- Crate `windows` 0.101. Build `--release` cho số liệu tốc độ; phần chụp chạy bản `debug`.
- Khung nén được **sinh tổng hợp** (NV12 chuyển động), không phải ảnh desktop, để tách riêng phép
  đo mã hoá. Chụp desktop đo ở spike S2-a (`spikes/s2-capture`).

## Số đo

### S2-a — chụp Desktop Duplication (`spikes/s2-capture`)

| Chỉ số | Giá trị |
| --- | --- |
| Khung chụp được | 40 (timeout 0) |
| Thời gian tổng | 0,49 s → 81,3 khung/s |
| Chờ khung (`AcquireNextFrame`) | TB 4,21 ms, cao nhất 14,43 ms |
| Chép sang staging (`CopyResource` + `Map`) | TB 6,61 ms, cao nhất 9,20 ms |
| Tổng mỗi khung | **10,82 ms** |
| Tệp kiểm chứng | `frame.bmp` 1920×1080 (đã mở được) |

Lưu ý: chép về staging là để lấy pixel ra CPU cho spike. Bản thật sẽ **giữ khung trên GPU** (texture
D3D11) và đưa thẳng vào bộ nén, nên bỏ được 6,61 ms này — đúng yêu cầu mục 2 ("không chép về RAM CPU").

### S2-b — MFT H.264 đồng bộ, ghi `.h264` thô (`spikes/s2-encode`)

| Chỉ số | Giá trị |
| --- | --- |
| MFT H.264 nhận NV12 | phần cứng **2**, tổng (đã lọc) **1** |
| MFT phần cứng khi gọi đồng bộ | **từ chối**, `0xC00D6D77` (bất đồng bộ) |
| MFT dùng được (đồng bộ) | phần mềm |
| 300 khung 1080p@60 | 1,78 s → **169,0 khung/s** (gồm cả vẽ NV12) |
| Dung lượng `.h264` | 5.314,8 KB → **8,71 Mbit/s** (đặt 8 Mbit/s) |
| Kiểm tra cấu trúc `.h264` | 246 NAL: SPS=2, PPS=2, IDR=2, SEI=2, AUD=120, non-IDR=118 |

Thời gian `ProcessInput`+`ProcessOutput` trung bình 1,52 ms, cao nhất 47,88 ms — **không dùng số này
làm độ trễ thật** vì MFT đệm nội bộ (xem dòng 5 phần đầu).

### S2-c — SinkWriter, chứng minh mã hoá phần cứng (`spikes/s2-hwprobe`)

| Cấu hình | 300 khung 1080p@60 | Tệp |
| --- | --- | --- |
| Bật `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS=1` | 1,27 s → **235,5 khung/s** | `twinscreen-hw.mp4` ~6,0 MB |
| Tắt (=0) | 1,52 s → **197,8 khung/s** | `twinscreen-sw.mp4` ~5,9 MB |

Hai mức tốc độ gần nhau; chênh lệch cho thấy phần cứng có tham gia nhưng **chưa đủ để khẳng định
định lượng** "nhanh hơn bao nhiêu lần" (SinkWriter có thể vẫn chọn MFT phần cứng ở cả hai lần). Điều
chắc chắn: SinkWriter mã hoá 1080p H.264 **thành công, ra tệp hợp lệ, trên 200 khung/s**.

## Kết luận kỹ thuật cho giai đoạn 2

1. **Chụp:** Desktop Duplication là đường đúng; giữ texture trên GPU, không hạ về CPU.
2. **Nén phần cứng:** phải dùng **giao diện bất đồng bộ** của MFT (`IMFMediaEventGenerator`,
   `METransformNeedInput` / `METransformHaveOutput`) hoặc để **SinkWriter** lo. Không thể gọi đồng bộ.
3. **Luồng thô để gửi UDP:** MFT phần mềm cho ra NAL trực tiếp (đã kiểm chứng). Với phần cứng, cần
   lấy NAL qua giao diện bất đồng bộ (hoặc đọc lại từ byte stream của SinkWriter).
4. **Màu:** spike dùng BT.601 CPU để đơn giản; bản thật nên để Video Processor MFT (GPU) chuyển
   BGRA→NV12 và dùng màu BT.709.

## Chưa đo / cần người test

- [ ] **Độ trễ mã hoá từng khung** trên đường bất đồng bộ (mốc `METransformHaveOutput`).
- [ ] **Chụp + nén trên hai máy thật** qua WiFi: chỉ số đầu-cuối (FPS, độ trễ, mất gói).
- [ ] Xác nhận chỉ số khung phần cứng so với phần mềm bằng cách đọc tên MFT được chọn
      (`MFT_FRIENDLY_NAME_Attribute`) và đo riêng thời gian `ProcessOutput` bất đồng bộ.
- [ ] RAM/CPU/GPU của tiến trình chụp+nén khi chạy dài 10 phút (mục 5 của đặc tả).

## Mã đã viết (spike, không thuộc workspace)

- `spikes/s2-capture/` — Desktop Duplication → staging → BMP, đo thời gian chờ/chép.
- `spikes/s2-encode/` — MFT H.264 trực tiếp, ưu tiên phần cứng rồi lùi phần mềm, ghi `.h264` thô.
- `spikes/s2-hwprobe/` — SinkWriter bật/tắt phần cứng, đo tốc độ, ra `.mp4`.
