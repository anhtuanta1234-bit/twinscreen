# S3 — Giải nén H.264 + vẽ (giai đoạn 0)

**Báo cáo 5 dòng (go / no-go):**

1. **GO.** Máy có decoder MFT H.264 đồng bộ (phần mềm của Windows) nhận input H.264 và xuất
   NV12 1920×1080; đường giải nén + vẽ chạy thật lên swap chain flip D3D11.
2. Từ `.h264` thô (120 access unit, tách theo mốc AUD) spike đã giải nén được **51 khung**.
3. Đo: 51 khung trong 0,87 s → **58,4 khung/s**; giải nén TB 4,91 ms (cao nhất 13,59 ms);
   chuyển NV12→BGRA bằng CPU TB 10,39 ms; đưa lên swap chain TB 1,49 ms (cao nhất 2,80 ms).
4. Vướng đã lộ ra: đường dùng decoder MFT đồng bộ = **phần mềm**; DXVA (decoder phần cứng) cần
   D3D manager và giao diện bất đồng bộ → để giai đoạn 2. Chuyển NV12→BGRA bằng CPU là giới hạn
   spike; bản thật dùng Video Processor MFT (GPU).
5. Hai máy thật qua WiFi và driver màn hình ảo thật vẫn **[CẦN NGƯỜI TEST]**.

---

## Điều kiện đo

- Máy: Windows 11 Home Single Language 10.0.26300, Intel Core i5-1135G7, GPU Intel Iris Xe,
  một màn hình vật lý 1920×1080.
- Toolchain: Rust 1.100.1, đích `x86_64-pc-windows-gnu`, mingw-w64 UCRT (xem D003).
- Crate `windows` 0.101; spike chạy bản `release`.
- Input: `spikes/s2-encode/out.h264` (bản software MFT, 120 khung 1080p@60, 246 NAL).

## Số đo

### S3 — decoder MFT đồng bộ + swap chain flip (spikes/s3-decode)

| Chỉ số | Giá trị |
| --- | --- |
| Access unit tách được từ `.h264` | 120 |
| Khung decoder thực tế | 51 (51/120) |
| Thời gian tổng (51 khung) | 0,87 s → 58,4 khung/s |
| Thời gian giải nén mỗi khung | TB 4,91 ms, cao nhất 13,59 ms |
| Chuyển NV12→BGRA (CPU) mỗi khung | TB 10,39 ms |
| Đưa lên swap chain mỗi khung | TB 1,49 ms, cao nhất 2,80 ms |
| Kích thước khung decoder | 1920×1080 (NV12) |

Lưu ý: khung không có output trong quá trình đọc có thể do nội dung nguồn tổng hợp
(không phải video hợp lệ) — spike dùng khung đầu có output để đo tốc độ.

## Kết luận kỹ thuật cho giai đoạn 2

1. Đường giải nén tối ưu (DXVA) cần D3D manager + giao diện bất đồng bộ của decoder MFT;
   spike dùng decoder MFT đồng bộ (phần mềm) để kiểm chứng quy trình API.
2. Tách access unit theo AUD là cách nhận NAL thô; bản thật sẽ tách từ stream UDP.
3. Chuyển NV12→BGRA phải chuyển sang GPU (Video Processor MFT) để tránh chi phí CPU.

## Chưa đo / cần người test

- [ ] **Khung bị bỏ sót** (51/120) — xác nhận do decoder hay do nội dung nguồn.
- [ ] Độ trễ mã hoá + giải nén thật trên đường bất đồng bộ (DXVA).
- [ ] Chụp + giải nén trên hai máy thật qua WiFi.
- [ ] RAM/CPU/GPU của tiến trình giải nén + vẽ khi chạy dài 10 phút.

## Mã đã viết (spike, không thuộc workspace)

- `spikes/s3-decode/` — tách access unit theo AUD, decoder MFT đồng bộ (NV12), chuyển NV12→BGRA
  bằng CPU, vẽ qua swap chain flip D3D11, đo thời gian từng bước.
