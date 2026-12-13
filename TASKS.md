# TASKS.md — Kế hoạch task

Quy ước: một task ≤ ~300 dòng thay đổi, một commit, phải xanh đủ 4 lệnh ở `AGENTS.md`.
Giai đoạn sau chỉ được chia nhỏ chi tiết khi tới giai đoạn đó (không nhảy cóc).

Trạng thái: `[ ]` chưa làm · `[~]` đang làm · `[x]` xong · `[!]` bị chặn

## Giai đoạn 0 — Spike (điểm dừng bắt buộc sau khi xong)

- [x] **0.0 Khung repo**: `AGENTS.md`, `SPEC.md`, `TASKS.md`, `DECISIONS.md`, `README.md`,
      workspace Cargo rỗng, `rust-toolchain.toml`, `.gitignore`, `tools/env.ps1`, `tools/build.ps1`.
      Xanh: fmt + clippy + test + build release.
- [!] **0.1 Chốt toolchain build** — đang bị chặn: máy phát triển thiếu MSVC linker + Windows SDK.
      Xem `DECISIONS.md` D003. Cần người dùng quyết định cách cài.
- [x] **0.2 S1-a Khảo sát driver màn hình ảo**: so 6 driver IDD, ghi giấy phép, cách điều khiển
      (pipe/IOCTL/XML), cách đặt độ phân giải, cách tự gỡ khi tiến trình chết.
      Đầu ra: `spikes/S1-driver-khao-sat.md`. Kết quả: **GO** với MttVDD (MIT, ký chính thức).
- [~] **0.3 S1-b Spike điều khiển driver**: mã `spikes/s1-driver/` đã xanh và chạy được (kể cả
      watchdog). **Chờ người test** phần driver thật + đo thời gian. Đầu ra: `spikes/S1-bao-cao.md`.
- [x] **0.4 S2 Chụp + nén H.264**: chụp Desktop Duplication đo 81,3 khung/s; máy có 2 MFT H.264 phần
      cứng nhưng chỉ chạy bất đồng bộ; MFT phần mềm ghi được `.h264` thô hợp lệ (246 NAL); SinkWriter
      mã hoá phần cứng 235,5 khung/s. Đầu ra: `spikes/S2-bao-cao.md`. Độ trễ mã hoá thật để giai đoạn 2.
- [~] **0.5 S3 Giải nén + vẽ từ file**: spike dùng decoder MFT đồng bộ (phần mềm, không DXVA) và
      chuyển NV12→BGRA bằng CPU; chạy thật qua swap chain flip D3D11, đo được 58,4 khung/s
      (51/120 khung có output). **Chờ người test** DXVA + khung bị bỏ sót. Đầu ra:
      `spikes/S3-bao-cao.md`.
- [~] **0.6 S4 So RAM giao diện**: đã chọn phương án tối giản (Win32 thuần) vì ưu tiên không tốn
      VRAM/CPU; ghi quyết định D013. Số liệu RAM của cả hai phương án còn chờ để xác nhận.
      Đầu ra: `spikes/S4-bao-cao.md` + đề xuất.
- [ ] **0.7 Nộp 4 báo cáo, DỪNG** chờ duyệt driver + quyết định giao diện.

## Giai đoạn 1 — Lõi thuần (chưa chia nhỏ; sẽ chia khi tới)

- [x] `proto`: header 27 byte, tuần tự hóa TCP, ráp mảnh, FEC (Reed-Solomon), proptest. Đầu
      ra: `crates/proto/` (src: `udp.rs`, `control.rs`, `reassembly.rs`, `fec.rs`).
- [x] `secure`: SPAKE2 (PIN 6 số), HKDF-SHA256, AES-256-GCM, nonce từ (session_id, frame_id, frag_index).
      Đầu ra: `crates/secure/` (`pake.rs`, `crypto.rs`).
- [x] `netcore-1`: máy trạng thái F13 (enum + chuyển trạng thái thuần) + test.
- [x] `netcore-2`: jitter buffer (tối đa 2 khung) + điều khiển bitrate + test.
- [x] `netcore-3`: UDP/TCP khung điều khiển, harness mạng giả lập (mất gói/trễ/jitter).

## Giai đoạn 2 — Luồng hình một máy

- [x] `platform-1`: trait + kiểu dữ liệu cho capture/encode/decode/render (test bằng fake).
- [x] `platform-2`: capture Desktop Duplication (Windows) theo spike S2 (`crates/platform/src/capture.rs`). **[CẦN NGƯỜI TEST]** smoke chạy thật trên máy đích.
- [~] `platform-3`: encoder H.264 MFT (đã có đường đồng bộ phần mềm, NV12 CPU, theo spike S2). Còn thiếu: async + phần cứng + input GPU (D011). **[CẦN NGƯỜI TEST]**.
- [~] `platform-4`: decoder H.264 MFT đồng bộ (NV12 CPU) + renderer D3D11 flip swap chain (BGRA upload) baseline. Còn thiếu: DXVA/GPU NV12->BGRA (D012/D014). **[CẦN NGƯỜI TEST]**.
- [~] `platform-5`: có vòng lặp local baseline 1 máy (`TwinScreen --local-loop`, capture DXGI -> readback CPU -> NV12 CPU -> encode MFT sync -> decode MFT sync) + bộ đếm từng chặng. **Đo thực tế trên máy này (1 lần, 2026-05-13, máy dev hiện tại, 1 màn hình, GNU release build, đường CPU/sync baseline)**: captured=120, encoded=111, decoded=46; capture_avg=3.136 ms, convert_avg=3.186 ms, encode_avg=1.744 ms, decode_avg=5.391 ms. Hạn chế: không render, không GPU-only, decode chỉ ra 46/111 frame (cần điều tra), chưa đo p95/2 máy/WiFi. **[CẦN NGƯỜI TEST]** xác nhận trên máy đích.
- [ ] `platform-5`: vòng lặp cục bộ một máy (capture->encode->decode->render) + đo độ trễ từng chặng.

## Giai đoạn 3 — Hai máy qua WiFi (điểm dừng bắt buộc)

## Giai đoạn 4 — Tìm máy, ghép cặp, mã hóa

## Giai đoạn 5 — Vai trò, tray, giao diện

## Giai đoạn 6 — Đóng gói (hỏi cách ký driver trước khi làm)
