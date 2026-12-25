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

---

## D008 — Driver màn hình ảo: MttVDD (Virtual Display Driver)

**Bối cảnh:** Cần driver IDD mã nguồn mở, Windows thấy như màn hình thật, điều khiển được từ app,
gỡ sạch được. Khảo sát đầy đủ ở `spikes/S1-driver-khao-sat.md`.

**Quyết định:** Dùng **Virtual Display Driver** (`VirtualDrivers/Virtual-Display-Driver`, driver
`MttVDD`), giấy phép MIT, bản phát hành ký chính thức, gói driver-only ~400 KB. Đóng gói lại trong
`driver/` của bộ phát hành kèm giấy phép gốc và ghi công.

**Hệ quả:**
- Cài/gỡ driver cần Admin một lần (`pnputil`), khớp yêu cầu mục 8.
- Điều khiển màn hình qua named pipe `\\.\pipe\MTTVirtualDisplayPipe` (lệnh `SETDISPLAYCOUNT`),
  đổi độ phân giải qua Windows DisplayConfig.
- Không tự viết driver. Nếu MttVDD đổi định dạng lệnh ở bản mới thì phải ghim phiên bản
  (`26.12.3`) và ghi lại khi nâng.
- F12 (app chết thì màn hình biến mất) giải quyết bằng tiến trình watchdog giữ handle app, xem
  D009.

---

## D009 — Dọn dẹp khi app chết: tiến trình watchdog

**Quyết định:** App chính khởi động `TwinScreenWatchdog.exe` (cùng thư mục). Watchdog mở handle
`SYNCHRONIZE` của app chính và `WaitForSingleObject`; khi app thoát (kể cả bị kill) watchdog gửi
`SETDISPLAYCOUNT 0` rồi thoát. Không dùng service, không dùng scheduled task.

**Hệ quả:** Thêm một tiến trình nhẹ (~vài MB) khi đang truyền. Chưa đo thời gian dọn thực tế —
phải đo trong S1-b, mục tiêu ≤ 5 giây. Nếu pipe chặn tiến trình không Admin thì phải nâng quyền
watchdog, ghi lại quyết định mới.

---

## D010 — Đặt độ phân giải màn hình ảo

**Bối cảnh:** MttVDD sinh danh sách mode từ `vdd_settings.xml` (mục `<resolutions>` +
`g_refresh_rate`); Windows chọn mode trong danh sách đó qua DisplayConfig. Sửa XML phải nạp lại
driver, làm mất phiên Desktop Duplication.

**Quyết định (mặc định, sẽ kiểm chứng ở S1-b):**
1. Lúc cài đặt (một lần, có Admin): ghi sẵn danh sách mode thường dùng vào XML
   (1280x720, 1920x1080, 2560x1440, 3840x2160 × 30/60 Hz).
2. Lúc chạy (không cần Admin): đổi độ phân giải/tần số bằng Windows DisplayConfig, **không** nạp
   lại driver.
3. Nếu người dùng chọn độ phân giải ngoài danh sách: báo rõ cần chạy lại bước cài đặt một lần.

**Hệ quả:** Đổi độ phân giải không làm gián đoạn luồng hình. Cần kiểm chứng DisplayConfig có chạy
được khi không Admin hay không; nếu không, ghi quyết định mới.

---

## D011 — Đường nén H.264: MFT bất đồng bộ, dự phòng phần mềm

**Bối cảnh (đo ở spike S2):** Máy phát triển có 2 MFT mã hoá H.264 phần cứng + 1 phần mềm. MFT phần
cứng **chỉ chạy bất đồng bộ**; gọi trực tiếp đồng bộ bị từ chối `0xC00D6D77`. SinkWriter (tự lo bất
đồng bộ) mã hoá 1080p H.264 thành công trên 200 khung/s. Chi tiết: `spikes/S2-bao-cao.md`.

**Quyết định:**
1. Đường nén chính dùng **MFT H.264 qua giao diện bất đồng bộ** (`IMFMediaEventGenerator`,
   `METransformNeedInput`/`METransformHaveOutput`), ưu tiên MFT phần cứng
   (`MFT_ENUM_FLAG_HARDWARE`). Đầu vào **NV12**, giữ texture/khoá GPU, không hạ ảnh về CPU.
2. Nếu máy không có MFT phần cứng hoặc khởi tạo bất đồng bộ lỗi: **lùi về MFT phần mềm của Windows**
   (đã kiểm chứng sinh được luồng `.h264` thô hợp lệ).
3. Không dùng SinkWriter trong sản phẩm (nó đóng gói container và che độ trễ); chỉ dùng trong spike.
4. Chuyển màu BGRA→NV12 bằng **Video Processor MFT** (GPU), màu BT.709, không viết bộ chuyển CPU
   trong đường chạy thật.
5. Đo độ trễ mã hoá thật bằng mốc thời gian khi nhận `METransformHaveOutput`; chưa có số này ở
   giai đoạn 0.

**Hệ quả:** Crate `platform` phải có lớp bọc MFT bất đồng bộ kèm hàng đợi sự kiện; phức tạp hơn gọi
đồng bộ nhưng là điều kiện để dùng QuickSync/NVENC/AMF. Ghi lại khi có số đo độ trễ thật ở giai đoạn 2.

---

## D012 — Đường giải nén tối ưu cho giai đoạn 0: decoder MFT đồng bộ + tách access unit

**Bối cảnh (đo ở spike S3):** Source Reader không mở được tệp `.h264` thô (không có container),
nên spike dùng decoder MFT trực tiếp. Chọn decoder **đồng bộ** (`MFT_ENUM_FLAG_SYNCMFT`) =
decoder phần mềm của Windows. Tái cấu trúc input thành access unit theo mốc AUD (NAL loại 9)
rồi đẩy từng AU qua `ProcessInput`/`ProcessOutput`; decoder xuất NV12; chuyển NV12→BGRA bằng
CPU để spike khép kín. Đo: `spikes/S3-bao-cao.md`.

**Quyết định (mặc định, sẽ kiểm chứng ở giai đoạn 2):**
1. Đường giải nén chính cho đường chạy thật (nhận NAL thô qua UDP): decoder MFT H.264 **đồng bộ**
   (phần mềm) với input H.264, output NV12, tách access unit theo AUD.
2. DXVA (decoder phần cứng) cần D3D manager và giao diện bất đồng bộ — chờ giai đoạn 2, khi
   cần thiết mới dùng.
3. Chuyển NV12→BGRA: spike dùng CPU; bản thật dùng Video Processor MFT (GPU).
4. Không dùng Source Reader để mở `.h264` thô (không hỗ trợ); chỉ dùng với container.

**Hệ quả:** Crate `platform` cần lớp bọc decoder MFT đồng bộ + parser access unit (AUD). Ghi lại
khi có số đo DXVA + chuyển NV12→BGRA trên GPU.

---

## D013 — UI: chọn phương án tối giản (Win32 thuần) thay vì slint

**Bối cảnh (điều kiện ưu tiên của người dùng):** app phải "free" và "không tốn quá nhiều VRAM/CPU",
nhưng phải "chạy mượt" và "nhìn được hình ảnh sắc nét, không quá mờ, không khó nhìn". Hai yêu cầu
này là hai lớp khác nhau:

- Yêu cầu "không tốn VRAM/CPU" (UI): quyết định bằng footprint của framework.
- Yêu cầu "chạy mượt, nhìn rõ" (pipeline hình): quyết định bằng cách vẽ, do S3 đã cho thấy
  chuyển NV12→BGRA bằng CPU tốn TB 10,39 ms/khung (quá nặng, làm chậm pipeline) nên phải chuyển
  sang GPU (Video Processor MFT); thời gian đưa lên swap chain chỉ TB 1,49 ms (cao nhất 2,80 ms).

**Quyết định (mặc định, sẽ kiểm chứng khi có số liệu RAM ở S4):**
1. Giao diện (tray + cửa sổ cài đặt): **Win32 thuần** — không dùng slint, không dependency ngoài
   crate `windows`; đáp ứng ưu tiên "free" và "không tốn VRAM/CPU".
2. Pipeline hình giữ D3D11 flip swap chain + MFT H.264 qua giao interface bất đồng bộ (D011/D012)
   + chuyển NV12→BGRA bằng GPU (Video Processor MFT); không copy frame về CPU.
3. Chọn theo thứ tự ưu tiên: (1) footprint thấp, (2) frame mượt + sắc nét.

**Hệ quả:** Crate `ui` viết bằng Win32 thuần (Windows API trực tiếp qua crate `windows`);
khi S4 chạy thực tế và có số liệu RAM cả hai phương án, có thể thay đổi nếu người dùng quyết định.

---

## D014 — Tiêu chuẩn hiệu năng cho máy yếu: 60 fps ổn định, không chậ/delay

**Bối cảnh:** yêu cầu app chạy mượt trên máy không quá mạnh, kéo thả qua lại mượt, không bị chậ
hay delay; đây là yêu cầu hiệu năng, không phải chọn driver hay UI.

**Quyết định (mặc định):**
1. Mục tiêu: **60 fps ổn định** (16,67 ms/frame), không frame drop; chia frame budget theo stage
   (chụp → mã hoá → truyền → giải nén → vẽ) và tổng các stage phải < 16,67 ms.
2. Nguyên tắc pipeline: giữ frame trên GPU, **không copy frame về CPU**; MFT encode/decode qua
   giao interface **bất đồng bộ** (D011/D012); chỉ CPU làm trích xuất NAL, cấu hình; UI tách
   thread, không block luồng hình.
3. Kéo thả/zoom: UI thuần Win32 (D013) với message loop ổn định; render qua swap chain flip
   (có phép tearing ở chế độ độ trễ thấp); không modal/blocking.
4. Không tự claim "tất cả máy Windows chạy mượt" — việc đó là **[CẦN NGƯỜI TEST]** trên máy yếu.

**Hệ quả:** Crate `platform` phải có hàng đợi sự kiện cho từng stage (như MFT async) và không
cho phép stage nào block thread hình; cần đo trên máy yếu để xác nhận 60 fps.

---

## D015 — Dependencies của crate `proto`

**Bối cảnh:** crate `proto` cần mã hóa FEC (Reed-Solomon) và bộ sinh test ngẫu nhiên
(proptest). Cả hai đã nằm trong danh sách thư viện được phép (mục 2 của AGENTS.md).

**Quyết định:** dùng `reed-solomon-erasure = "1"` (FEC, qua crate `reed_solomon_erasure`) và
`proptest = "1"` (dev-dependency cho test parser). Không thêm dependency nào ngoài danh sách.

---

## D016 — Dependencies của crate `secure`

**Bối cảnh:** crate `secure` cần SPAKE2, HKDF-SHA256, AES-256-GCM theo mục 2 của AGENTS.md/SPEC.

**Quyết định:** dùng `spake2 = "0.4"` (Ed25519 group, API `start_a/start_b` + `finish`),
`hkdf = "0.13"`, `sha2 = "0.11"`, `aes-gcm = "0.11"`, `thiserror = "2"`. Tất cả đều nằm trong
danh sách cho phép; không thêm dependency ngoài danh sách. Nonce 12 byte: `session_id(4) ||
frame_id(4) || frag_index(2) || reserved(2)` (little-endian).

---

## D017 — Tự cập nhật qua mạng LAN (không cần chép file exe)

**Bối cảnh:** người dùng không muốn mỗi lần có bản mới lại chép file exe sang máy còn lại (kể cả khi hai máy ở xa nhau trên cùng mạng). Chưa có hạ tầng máy chủ internet/GitHub Releases và không được thêm dependency ngoài danh sách cho phép.

**Quyết định:** mỗi tiến trình TwinScreen phát manifest phiên bản (phiên bản + dung lượng exe) và chính file exe đang chạy qua cổng TCP LAN cố định 17890, chỉ gồm hai đường GET `/api/version` và `/api/download-exe` (kèm CORS `*` để giao diện đọc được). Giao diện tự kiểm tra máy còn lại theo IP đã nhập; nếu phiên bản kia mới hơn thì hiện banner kèm nút **Cập nhật ngay**. Bấm cập nhật: backend nội bộ tải exe từ máy kia, ghi file tạm + một file .bat cập nhật, khởi động lại app bằng bản mới. Chưa ký số bản cập nhật. [CẦN NGƯỜI TEST] trên hai máy thật qua WiFi/LAN.

**Mở rộng (0.2.1):** máy giữ mã nguồn chỉ cần chạy bản mới; mọi tiến trình phát sóng UDP `TSUPDATE:<version>` tới 255.255.255.255:17891 mỗi 5 giây và lắng nghe cổng đó, tự hiện banner cập nhật khi thấy phiên bản mới hơn — không cần nhập IP của máy còn lại.

---

## D018 — Cập nhật qua Internet bằng GitHub Releases

**Bối cảnh:** người dùng ở mạng khác (không cùng LAN) vẫn phải nhận được bản mới từ máy giữ mã nguồn; cơ chế LAN (D017 và phần mở rộng beacon) không tới được qua Internet.

**Quyết định:** phát hành mỗi phiên bản kèm file `TwinScreen.exe` trên GitHub Releases (repo public, đặt tên tại hằng `UPDATE_REPO` trong `crates/app/src/server.rs`). Nút Kiểm tra phiên bản hỏi `api.github.com/repos/<repo>/releases/latest` trước; tải file bằng `curl.exe` có sẵn của Windows, đối chiếu SHA256 theo digest của asset khi có, rồi cài bằng cùng kịch bản thay-file như luồng LAN. Chưa ký số code (giới hạn đã biết). Kiểm tra qua LAN giữ nguyên làm dự phòng.

---

## D019 — Giao diện chạy trong cửa sổ native (WebView2 nhúng), không qua trình duyệt

**Bối cảnh:** giao diện HTML trước đây mở bằng cửa sổ Edge app-mode; người dùng yêu cầu app chạy trực tiếp trên máy, chuột phải hiện menu tải lại giao diện thay vì menu trình duyệt, và coi Edge là trình duyệt không mong muốn.

**Quyết định:** nhúng WebView2 bằng crate `wry` (runtime WebView2 dùng chung của Windows, không đóng gói Chromium vào app) trong cửa sổ tao của chính tiến trình TwinScreen. Chuột phải dùng menu tùy chỉnh trong giao diện (Tải lại giao diện / Kiểm tra phiên bản / Đóng ứng dụng) và chặn menu mặc định. Nếu không tạo được cửa sổ native (thiếu runtime), dự phòng về cửa sổ Edge app-mode như trước. Đánh đổi: RAM khi mở giao diện cao hơn giao diện Win32 thuần, đổi lại đúng yêu cầu người dùng và giữ nguyên toàn bộ giao diện hiện tại; đóng cửa sổ là tiến trình thoát hẳn. Cửa sổ hiển thị được tạo dạng popup toàn màn hình ngay từ đầu để tránh lệch cỡ đệm trình chiếu khi đổi style sau khi tạo; trình chiếu dùng nhịp dọc (Present 1) và chặn xóa nền (WM_ERASEBKGND) để giảm nháy đen/trắng ở máy nhận.

**Ghi chú triển khai:** toolchain GNU liên kết động tới `WebView2Loader.dll` nên file này phát kèm cạnh exe (cả qua LAN lẫn GitHub Releases) và bộ cập nhật tải cả hai file về trước khi thay thế.

---

## D020 — Liên kết tĩnh WebView2Loader để exe chạy độc lập một file duy nhất

**Bối cảnh:** toolchain GNU liên kết động tới `WebView2Loader.dll` (xem ghi chú D019) khiến người dùng phải gửi kèm DLL cạnh exe; sender/điểm phát hành muốn chỉ gửi một file exe duy nhất.

**Quyết định:** vá cục bộ crate `webview2-com-sys` tại `third_party/webview2-com-sys` (chỉ giữ thư viện tĩnh x64 trong build script và luôn `link(name = "WebView2LoaderStatic", kind = "static")`) qua `[patch.crates-io]` ở workspace root; exe không còn import DLL rời. Asset `WebView2Loader.dll` vẫn đăng kèm trong các bản phát hành để tương thích ngược với bộ cập nhật cũ (0.2.6), nhưng exe từ 0.2.7 chạy độc lập.

## D021 — Độ trễ thấp: MF_LOW_LATENCY + kênh con trỏ/điều khiển riêng

**Quyết định:** đặt `MF_LOW_LATENCY=1` lên activate và transform của bộ nén, lên activate/media type của bộ giải mã, **trước** khi đặt input/output type; con trỏ chuột được gửi bằng luồng riêng ~60 lần/giây (độc lập nhịp hình) và vẽ mũi tên lên khung hình ở máy nhận; di chuyển chuột ở máy nhận dùng `SetCursorPos` (vì `SendInput` tuyệt đối bị máy thử nghiệm bỏ qua dù trả về 1), còn bấm/lăn/phím dùng `SendInput` và ghi log khi thất bại. Các thay đổi này nhằm giảm trễ thao tác tiến tới tiệm cận cảm giác cắm màn hình; độ trễ đệm còn lại của đường giải+nén phần mềm vẫn tồn tại và được ghi rõ trong báo cáo đo đạc.

---

## D022 — Giới hạn độ trễ đo được của decoder Media Foundation phần mềm

**Bối cảnh:** chạy `diag_codec_delay` và `diag_synthetic_roundtrip` trên máy phát triển (Windows 11 build 26300, i5-1135G7, Iris Xe, nhưng chỉ có `H264 Encoder MFT` và `Microsoft H264 Video Decoder MFT` đồng bộ/phần mềm). Sau khi đặt cờ low-latency sớm: encoder phát gói đầu tiên ngay tại input thứ 0, decoder chỉ trả ảnh đầu tiên sau input thứ 17–19, độ trễ ổn định **18 frame** (~300 ms ở 60fps); synthetic 1080p nén 90 khung chỉ giải được 72 khung cần drain.

**Đã thử và đo lại (không giảm được):** đổi Main → Baseline (SPS đọc được profile 66, POC type 2, 1 reference frame), đặt `MF_MT_ALL_SAMPLES_INDEPENDENT` trên output, gọi `CODECAPI_AVEncVideoForceKeyFrame` với `VT_EMPTY` lẫn `VT_UI4`, đặt `MF_LOW_LATENCY` trên activate decoder, gắn `MFSampleExtension_Discontinuity` cho khung đầu, và `MFT_MESSAGE_COMMAND_DRAIN` sau mỗi gói kèm `START_OF_STREAM`/discontinuity theo tài liệu MF. DRAIN chỉ trả đúng 1 khung rồi không tiếp tục được; các cách còn lại vẫn cho `lags=18`.

**Quyết định:** giữ đường H.264 MF đồng bộ hiện tại cho bản 0.2.28/0.2.29, không báo đã đạt HDMI-like, không tự ý đổi sang API chưa biên dịch được. Tiếp tục dùng kênh con trỏ riêng, input ngược riêng, swap-chain tearing để giảm trễ cảm nhận; ghi số đo thật vào báo cáo và đánh dấu **[CẦN NGƯỜI TEST]** việc đo trên hai laptop có decoder DXVA/async. Chỉ thay đường giải mã khi có MFT async/GPU được xác nhận bằng compile và đo lại.

---

## D023 — Con trỏ thật của máy chính + giảm đường nóng input

**Bối cảnh:** người dùng yêu cầu con trỏ trên màn hình phụ giống máy chính (không phải mũi tên tự vẽ), kéo/click mượt hơn và giảm delay. Đường cũ vẽ đa giác mũi tên cố định, sao chép khung hình 1080p cho mỗi lần chuột nhúc nhích, và ghi log file cho từng gói chuột.

**Quyết định:** máy gửi trích hình con trỏ hệ thống thật bằng `GetCursorInfo` + `GetIconInfo`/`GetDIBits` và gửi gói `TSC2` (id, kích thước, hotspot, BGRA). Máy nhận vẽ ảnh con trỏ alpha-blend tại hotspot, ẩn con trỏ native (`WM_SETCURSOR`) để tránh hai con trỏ. Bỏ clone frame 1080p trên đường con trỏ (`render_bgra` trực tiếp), bỏ ghi log file cho gói di chuyển/click thành công, giảm nhịp vòng con trỏ 4ms/2ms và gửi vị trí khi đổi ≥1px. Bộ giải mã vẫn là MF software; không hứa “0% delay”.

**Hệ quả:** hình dạng con trỏ (mũi tên/I-beam/tay) theo máy chính khi `TSC2` tới; nếu mất gói hình thì tạm dùng mũi tên dự phòng. Độ trễ codec 18 frame trên máy chỉ có MFT software vẫn còn; cần GPU/decoder async hoặc đường capture/render khác để tiến gần HDMI hơn. [CẦN NGƯỜI TEST] hai laptop thật.

---

## D024 — Sửa hỏng mã hoá giao diện, bỏ nhịp chờ 60fps, GOP dài hơn

**Bối cảnh:** bản 0.2.29 hiển thị chữ kiểu "Thiáº¿t bá»‹" vì `crates/app/ui/index.html` bị
`Get-Content`/`Set-Content` của PowerShell 5.1 đọc UTF-8 không BOM thành ANSI rồi ghi lại
UTF-8 (đúng cảnh báo trong AGENTS.md). Ngoài ra vòng gửi hình chờ theo nhịp 60fps cố định,
cộng thêm 0–16 ms độ trễ trước mỗi khung dù `AcquireNextFrame` đã chờ khung kế tiếp.

**Quyết định:**
1. Khôi phục `index.html` từ commit 9124406 (bản chưa hỏng), chỉ đổi nhãn phiên bản bằng Python
   UTF-8; không dùng `Get-Content`/`Set-Content` cho tệp có tiếng Việt nữa. Kiểm tra lại exe:
   có chuỗi `Thiết bị này` UTF-8, không có `Thiáº¿t`.
2. Bỏ hẳn `next_tick`/`frame_interval`: gửi ngay khi capture trả khung, vì capture đã tự chờ
   tối đa 16 ms. Không tăng tải vì bộ nén đồng bộ chặn vòng lặp.
3. GOP 90 → 300 khung (5 giây @60fps) để bộ nén phần mềm ít khựng do keyframe lớn.
4. Thử thêm `CODECAPI_AVLowLatencyMode` qua `ICodecAPI` trên decoder trước `SetInputType`
   (bổ sung cho `MF_LOW_LATENCY` trên activate/transform). Đo lại `diag_codec_delay`:
   vẫn `lags=18`, `DECDELAY first_out_at=Some(18)`; giữ lại vì đúng chuẩn và không gây hại.

**Hệ quả:** giao diện tiếng Việt hiển thị đúng trở lại. Độ trễ thêm do lập lịch gửi giảm
0–16 ms; độ trễ codec phần mềm 18 frame vẫn là giới hạn của MFT software trên máy dev.
[CẦN NGƯỜI TEST] đo lại cảm giác kéo thả trên hai máy thật.

---

## D025 — Chia mảnh gói hình con trỏ, đệm nhận 64 KB, không sập phiên vì gói lớn

**Bối cảnh:** bản 0.2.29/0.2.30 gửi toàn bộ ảnh con trỏ thật (32×32×4 ≈ 4 KB, có thể tới 16 KB)
trong một datagram UDP, còn máy nhận chỉ có đệm 1.264 byte. Windows trả
`WSAEMSGSIZE (10040)` và phiên nhận dừng ngay với thông báo
"recv UDP: A message sent on a datagram socket was larger than the internal message buffer...".

**Quyết định:**
1. Gói `TSC2` chia mảnh ≤1000 byte: `id(4) w(2) h(2) hx(2) hy(2) mảnh(2) tổng(2) + dữ liệu`;
   máy nhận ghép lại theo `shape_id`, chỉ nhận ảnh ≤256×256.
2. Đệm `recv_from` của máy nhận tăng lên 65.536 byte (tối đa datagram UDP) để tương thích
   cả bản gửi cũ chưa chia mảnh.
3. Lỗi `WSAEMSGSIZE (10040)` chỉ bỏ gói và nghe tiếp, không kết thúc phiên.

**Hệ quả:** hết lỗi 10040 ở máy phụ. Hai máy nên cùng cập nhật v0.2.31; máy nhận 0.2.31 vẫn
chịu được máy gửi cũ, nhưng máy nhận 0.2.30 thì không.

---

## D026 — Con trỏ phản hồi tức thì ở máy nhận, chỉ tải vùng nhỏ lên GPU, đồng hồ 1 ms

**Bối cảnh:** độ trễ cảm nhận khi kéo thả gồm ba phần: (1) con trỏ vẽ ở máy nhận chỉ nhích khi
gói `TSC1` của máy gửi tới, mà gói đó nằm sau ~18 khung giải mã (~300 ms); (2) mỗi lần vẽ lại con
trỏ, máy nhận tải lại toàn bộ ảnh 1920×1080 (~8 MB) lên GPU; (3) `thread::sleep(2ms)` thực tế ngủ
~15,5 ms vì đồng hồ hệ thống 15,6 ms, nên gói chuột và lần vẽ con trỏ trễ thêm 0–15 ms.

**Quyết định:**
1. **Local echo:** máy nhận vẽ con trỏ ngay tại vị trí chuột thật của chính nó rồi mới gửi `TSIN`.
   Khi local echo bật, `TSC1` chỉ cập nhật hình con trỏ và trạng thái hiện/ẩn, không ghi đè vị trí
   (tránh con trỏ nhảy lùi về vị trí cũ). Rời khỏi cửa sổ thì tắt local echo.
2. **Cập nhật vùng:** renderer giữ một texture nội bộ; khung mới tải toàn bộ vào texture rồi
   `CopyResource` sang backbuffer (GPU). Khi chỉ con trỏ/dải THOÁT đổi, chỉ `UpdateSubresource`
   đúng hình chữ nhật bao vùng bẩn (hợp của rect cũ và rect mới). Vùng bẩn lớn hơn nửa khung thì
   quay lại tải toàn khung. Đã kiểm chứng bằng ảnh chụp màn hình: con trỏ vẽ đúng chỗ qua cả hai
   đường (vùng và toàn khung).
3. **Đồng hồ 1 ms:** gọi `timeBeginPeriod(1)` khi mở cửa sổ hiển thị và `timeEndPeriod(1)` khi
   đóng; vòng lặp ngủ 1 ms. Đo trên máy phát triển: `Thread.Sleep(2)` ngủ trung bình 15,48 ms
   (min 5,07, max 16,68) trước khi đổi.

**Hệ quả:** con trỏ ở máy nhận bám chuột thật gần như tức thì thay vì trễ theo bộ giải mã; mỗi lần
nhích chuột chỉ tải vài KB thay vì 8 MB; gói chuột rời máy nhanh hơn tới ~14 ms. Chất lượng hình
và độ trễ codec (18 khung, MFT phần mềm) không đổi.
[CẦN NGƯỜI TEST] đo lại cảm giác trên hai máy thật, đặc biệt khi mạng yếu (local echo vẫn mượt,
hình có thể trễ hơn).

---

## D027 — Bấm chuột ở máy nhận hoạt động, con trỏ không còn biến mất/nhấp nháy

**Bối cảnh:** 0.2.32 vẽ con trỏ tức thì nhưng người dùng báo (1) không bấm được, (2) con trỏ
toàn bị mất và nhấp nháy.

**Nguyên nhân:**
1. Nút chuột chỉ được gửi khi cửa sổ hiển thị nhận `WM_LBUTTONDOWN`. Cửa sổ toàn màn hình
   thường không được kích hoạt nên Windows không gửi thông điệp chuột tới, vì vậy cú bấm
   không bao giờ tới máy gửi.
2. Trạng thái hiện/ẩn của con trỏ lấy từ `CURSOR_SHOWING` của máy gửi hay chập chờn; khi
   `vis=false` thì máy nhận không vẽ con trỏ nào, cộng với con trỏ native đã bị ẩn toàn cục
   nên thành "mất chuột". Ra khỏi vùng hình (thanh tiêu đề, mép cửa sổ, màn hình riêng) cũng
   không có con trỏ native để dùng.

**Quyết định:**
1. Đọc trạng thái nút chuột vật lý bằng `GetAsyncKeyState(VK_LBUTTON/RBUTTON/MBUTTON)` trong
   vòng lặp hiển thị 1 ms thay vì dựa vào thông điệp cửa sổ; bấm ở đâu cũng gửi `TSIN` kèm
   toạ độ hiện tại. Khi bấm còn gọi `SetForegroundWindow` để bàn phím và lăn chuột hoạt động.
2. Máy gửi khi nhận cú bấm sẽ gửi `SendInput` gồm **một sự kiện MOVE tuyệt đối** rồi mới tới
   sự kiện nút (thiếu cờ MOVE, Windows bỏ qua toạ độ), kèm dự phòng `mouse_event` nếu
   `SendInput` trả 0.
3. Khi đang local echo, luôn đặt `vis=true` ở cả luồng nhận (`TSC1`) lẫn luồng vẽ, để trạng
   thái `CURSOR_SHOWING` chập chờn của máy gửi không làm con trỏ biến mất.
4. `WM_SETCURSOR` chỉ ẩn con trỏ native khi con trỏ đang ở trong vùng hình (`HTCLIENT`); ra
   ngoài vùng hình thì trả lại mũi tên native.

**Hệ quả:** bấm/phải/bấm giữa/lăn chuột hoạt động ở máy nhận; con trỏ luôn hiện khi đang điều
khiển và không còn nhấp nháy do trạng thái ẩn/hiện; ra khỏi cửa sổ vẫn thấy chuột.
[CẦN NGƯỜI TEST] bấm chuột ở nhiều cửa sổ khác nhau trên hai máy thật.

---

## D028 — Bộ giải mã độ trễ thấp OpenH264 làm mặc định, MFT Windows là dự phòng

**Bối cảnh:** người dùng yêu cầu hình sang máy phụ phải mượt như cắm HDMI. Spike DXVA (D026)
và spike giải mã phần cứng đều không đi được trên máy phát triển, nên phải xử lý ở tầng phần
mềm. Đo trước khi làm (0.2.33): `diag_codec_delay` cho `first_out_at=18` khung, tức bộ giải mã
H.264 phần mềm của Windows luôn giữ ~18 khung (~300 ms ở 60 fps) trong bộ đệm tái thứ tự. Đó
là nguyên nhân chính khiến thao tác "trễ như chơi game qua mạng" chứ không phải HDMI.

**Khảo sát:** bộ giải mã phần cứng QuickSync không tồn tại trên máy này (`MFT_ENUM_FLAG_HARDWARE`
trả `count=0`), DXVA qua D3D manager chỉ cải thiện ~25% (10–17 khung) — không đủ. Vì vậy thử
OpenH264 (Cisco, BSD-2) — bộ giải mã phần mềm **đồng bộ**, không có hàng đợi tái thứ tự.

**Số đo (máy LENOVO 82FG, i5-1135G7, `cargo test --release -- --ignored --nocapture`):**

| Phép đo | MFT Windows | OpenH264 |
| --- | --- | --- |
| 720p: khung đầu ra ở gói số | 17 | **0** |
| 1080p: khung đầu ra ở gói số | 17–18 | **0** |
| 1080p: giải mã trung bình/khung (gồm đổi YUV420P→NV12) | 5,1–6,6 ms | 6,0–6,3 ms |
| Loopback đầy đủ: giải mã được / 120 gói | **102** | **120** |

Loopback `decoded=102/120` chính là 18 khung bị kẹt trong bộ đệm của MFT — trong phiên trực
tiếp, 18 khung đó là độ trễ thường trực. OpenH264 ra đủ 120/120 nên độ trễ codec về 0 khung.

**Quyết định:**
1. Thêm `OpenH264Decoder` (crates/platform/src/decode.rs) bọc sau `DecodeBackend`, và enum
   `H264Decoder` chọn bộ giải mã; nếu khởi tạo OpenH264 lỗi thì tự lùi về MFT Windows.
2. Giao diện có mục **Bộ giải mã ở máy nhận**: "Độ trễ thấp (khuyên dùng)" / "Bộ giải mã của
   Windows (dự phòng)". Mặc định là độ trễ thấp. Tham số `decoder=lowlatency|windows` đi qua
   `/api/listen`.
3. Thêm phụ thuộc `openh264 = "0.9.10"` (build kèm mã C qua `cc`) — ngoài danh sách thư viện
   ban đầu ở AGENTS.md mục 2, thêm vì lý do độ trễ nêu trên; đã cập nhật lại AGENTS.md.
4. Giữ nguyên toàn bộ đường MFT (không xoá) để còn dự phòng và so sánh.

**Hệ quả:** độ trễ codec từ ~18 khung xuống 0; CPU giải mã 1080p tương đương (chênh ≤1 ms/khung
do phải đổi YUV420P→NV12). OpenH264 là phần mềm thuần nên không dùng GPU — chấp nhận được vì
máy nhận vốn không có đường giải mã phần cứng.
[CẦN NGƯỜI TEST] mất gói UDP trên WiFi thật: OpenH264 có thể báo lỗi cho tới keyframe kế tiếp;
cần xác nhận hình tự hồi phục nhanh.

---

## D029 — Tối ưu CPU máy nhận: SIMD đổi màu, cắt thay vì co giãn, dùng lại bộ đệm

**Bối cảnh:** đo CPU đường hiển thị ở máy nhận cho thấy `nv12_to_bgra` tốn **~25 ms/khung
1080p** (bản vô hướng), tức hơn 100% một nhân ở 60 fps. Đây là chi phí lớn nhất, lớn hơn cả
giải mã.

**Đã thử và loại:**
- Bảng tra (LUT) 256 phần tử: 6,4 ms/khung — chậm hơn vì phá vector hóa.
- Ghi 2 điểm ảnh mỗi cặp U,V bằng vòng lặp vô hướng: 7,8 ms/khung — vẫn chậm.
- Nhận `&mut Vec<u8>` thay vì `&mut [u8]`: 24 ms — mất `noalias` nên không vector hóa được.

**Quyết định:**
1. Viết `nv12_to_bgra_sse2` bằng SSE2 (`_mm_madd_epi16` để nhân hệ số BT.601 trong 32 bit,
   `_mm_packs_epi32` + kẹp 0..255, ghép BGRA bằng `slli`+`or`): **~3 ms/khung 1080p**, nhanh
   hơn ~8 lần, tương đương tốc độ memcpy 8 MB trên máy này. Kết quả từng byte khớp công thức
   tham chiếu (`tests::nv12_to_bgra_matches_reference`, chạy cho 16×8, 12×6, 1920×1088, 8×2).
   SSE2 luôn có trên x64 nên không cần dò CPU; đường vô hướng vẫn giữ cho chiều rộng lẻ.
2. `fit_bgra`: khung giải mã ra 1088 hàng (bội số 16 của macroblock) trong khi cửa sổ 1080
   hàng — trước đây chạy `scale_pixels` toàn khung mỗi khung. Nay chỉ `truncate()` bỏ 8 hàng
   đệm; OpenH264 vốn trả đúng 1080 nên không cần bước nào.
3. Dùng lại bộ đệm `shown_frame` thay vì `clone()` 8 MB mỗi khung.
4. `scale_pixels` (chỉ dùng khi cửa sổ khác cỡ hình) tính trước bảng chỉ số cột, bỏ phép
   nhân/chia trong vòng lặp điểm ảnh.

**Hệ quả:** CPU đổi màu mỗi khung 1080p giảm từ ~25 ms xuống ~3 ms; bớt một lần cấp phát 8 MB
và một lần quét toàn khung mỗi khung hình.
[CẦN NGƯỜI TEST] đo CPU tổng của tiến trình trên hai máy thật khi xem video/hình động.

---

## D030 — `.exe` không còn phụ thuộc `libstdc++-6.dll` (sửa lỗi khởi động 0xC000007B)

**Bối cảnh:** bản 0.2.34 mở ra thì Windows báo lỗi khởi động `0xC000007B`. Nguyên nhân: bộ giải
mã OpenH264 trong crate `openh264-sys2` được biên dịch bằng C++ qua `cc`, và `cc` mặc định khai
báo **link động** `libstdc++`. Kết quả là `TwinScreen.exe` nhập `libstdc++-6.dll`, một DLL chỉ có
trên máy cài MinGW — máy người dùng không có nên Windows từ chối nạp.

**Đã thử và loại:**
- `cargo:rustc-link-arg=-static-libstdc++`: không tác dụng, vì `cc` vẫn phát `-lstdc++` tường
  minh; `-l` tường minh vẫn chọn `libstdc++.dll.a`.
- `CXXSTDLIB_STATIC=true`: `cc` phát `-l static:-bundle=stdc++` **bốn lần** (crate này gọi
  `compile()` cho 4 thư viện con) và rustc báo "overriding linking modifiers from command line is
  not supported".
- `cargo:rustc-link-lib=static=stdc++` trong build script của app: thư viện được đặt trước các
  object OpenH264 nên ld bỏ qua, ký hiệu `operator new` vẫn thiếu.

**Quyết định:**
1. `.cargo/config.toml`: đặt `CXXSTDLIB = ""` để `cc` **không** khai báo stdlib động nữa.
2. `crates/app/build.rs` và `crates/platform/build.rs`: trên target `windows-gnu`, tự thêm vào cuối
   dòng lệnh link một nhóm `--start-group` gồm `-Bstatic -lstdc++ -lgcc -lgcc_eh -lwinpthread
   -Bdynamic -lmingwex -lmsvcrt -lkernel32`. Đặt ở cuối để thư viện C++ đứng sau object OpenH264;
   gom nhóm để các ký hiệu CRT (`realloc`, `sprintf`, `__emutls_get_address`, `pthread_mutex_*`,
   `__imp_GetProcessAffinityMask`...) được giải quyết. Cần ở **cả hai** crate vì
   `cargo:rustc-link-arg` chỉ áp dụng cho target của chính crate đó — binary test của `platform`
   cũng link OpenH264.
3. Thêm `tools/check-exe.ps1`: đọc bảng import của PE, thất bại nếu còn DLL bắt đầu bằng `lib`
   hoặc `msys`. `tools/build.ps1 -Release` gọi bước này sau khi build, để lỗi không tái diễn mà
   không ai biết.

**Hệ quả:** `.exe` chỉ nhập DLL của Windows (`KERNEL32`, `USER32`, `d3d11`, `mfplat`, các
`api-ms-win-crt-*`...). Đã chạy thử: tiến trình sống, tạo cửa sổ, và loopback vẫn giải mã
**120/120** khung bằng OpenH264 (MFT Windows: 102/120). Kích thước `.exe` tăng nhẹ do nhúng
libstdc++/libwinpthread tĩnh — đổi lại đúng cam kết "một file .exe".
[CẦN NGƯỜI TEST] mở app trên máy **không cài MinGW/Visual Studio** để xác nhận không còn
`0xC000007B`.

---

## D031 — Con trỏ ở máy nhận dùng con trỏ THẬT của Windows, không vẽ vào khung hình

**Bối cảnh:** người dùng báo con trỏ ở máy phụ nháy, nhảy lung tung, bấm không ăn. Đo thật trên
máy phát triển bằng `capture::diag_tests::diag_cursor_baked_into_frame`: khung DDA của màn hình ảo
`\\.\DISPLAY16` **không** chứa con trỏ (`cursor_visible=false`, ảnh crop quanh vị trí con trỏ chỉ
có nội dung Chrome). Vậy con trỏ nhìn thấy ở máy nhận là do app tự vẽ.

**Nguyên nhân tìm được trong mã cũ:**
1. `LOCAL_ECHO` được bật khi con trỏ máy nhận nhích >0 px và **chỉ tắt khi `x<0 || y<0`** — điều
   kiện không bao giờ xảy ra trong cửa sổ toàn màn hình. Sau một lần chạm touchpad, mọi gói vị trí
   `TSC1` từ máy chính bị bỏ qua **vĩnh viễn**: con trỏ đứng yên, thỉnh thoảng nhảy, bấm lệch chỗ.
2. Vẽ con trỏ vào khung hình nghĩa là mỗi lần nhích chuột lại phải `Present(0)` cả khung 1080p
   (tới ~1000 lần/giây) → tearing, nháy, và con trỏ luôn trễ hơn tay người dùng.
3. Khi gói `TSC2` (hình con trỏ) bị mất, app vẽ mũi tên dự phòng khác hình/khác cỡ với con trỏ
   thật của máy chính.

**Quyết định:**
- Không vẽ con trỏ vào khung hình nữa. Khung hình chỉ còn nội dung màn hình.
- Dựng `HCURSOR` từ đúng ảnh BGRA trong `TSC2` bằng `CreateDIBSection` + `CreateBitmap` (mặt nạ) +
  `CreateIconIndirect`; cache theo `(shape_id, tỉ lệ)`, tối đa 48 hình.
- `WM_SETCURSOR` trả `LRESULT(1)` sau khi `SetCursor` hình đang dùng, nên Windows không tự đổi sang
  mũi tên/thanh chữ. Mỗi vòng lặp cũng `SetCursor` lại (đề phòng không có `WM_SETCURSOR`).
- Vị trí do `SetCursorPos` đặt theo `TSC1` (`góc cửa sổ + tỉ lệ * kích thước client`), nên DWM ghép
  con trỏ ở lớp riêng: không nháy, không cần tải lại khung hình khi rê chuột.
- Máy chính ẩn con trỏ (`CURSOR_SHOWING` tắt) thì máy nhận cũng `SetCursor(NULL)`, và khôi phục
  đúng hình cũ khi con trỏ hiện lại.
- Chống "giành chuột" bằng trễ 300 ms: chỉ coi là người dùng máy nhận tự rê khi con trỏ **vừa đổi
  vị trí** so với lần đọc trước **và** không nằm đúng chỗ vừa `SetCursorPos` (lệch >2 px). Khi đó
  tạm nhường quyền, gửi `TSIN` về máy chính; hết 300 ms không rê nữa thì tự bám lại máy chính.
  Bỏ hẳn `LOCAL_ECHO` khỏi `main.rs`: `TSC1` luôn được ghi vào `cursor_state`.
- Mọi toạ độ chuột (vị trí gửi đi, vị trí bấm) trừ gốc `ClientToScreen`, đúng cả khi cửa sổ nằm ở
  màn hình phụ có toạ độ gốc khác 0.

**Hệ quả:** con trỏ ở máy nhận là con trỏ hệ thống thật, đúng hình, đúng điểm nóng, không nháy;
rê chuột không còn kéo theo một lần vẽ khung hình.
[CẦN NGƯỜI TEST] hai máy thật: rê nhanh/chậm, bấm nhiều cửa sổ, kéo thả, touchpad máy nhận rồi
quay lại chuột máy chính, con trỏ ẩn khi gõ phím/xem video.

---

## D032 — Bỏ nút THOÁT (chỉ Esc), hết nháy lúc mở cửa sổ, nút Kết nối có trạng thái rõ

**Bối cảnh:** cửa sổ hình nháy lúc mở và nháy ở dải trên khi rê chuột lên mép; người dùng muốn bỏ
chữ THOÁT và chỉ dùng `Esc`; nút Kết nối đổi trạng thái không rõ (bấm xong quay lại "Kết nối",
máy nhận không báo thành công), kết nối chậm.

**Nguyên nhân nháy:**
1. `client_w/client_h` khởi tạo 0 nên vòng lặp đầu **luôn** thấy kích thước "đổi" và tạo lại
   `D3D11Renderer` → một khung đen.
2. Nút THOÁT native bị `ShowWindow(SW_SHOW)` + `SetWindowPos(HWND_TOPMOST, SWP_SHOWWINDOW)`
   **mỗi 1 ms** khi con trỏ rê lên mép trên → nháy đúng vùng đó; dải cam còn bị vẽ đè vào khung.
3. Class cửa sổ có `CS_HREDRAW | CS_VREDRAW` nên mỗi thay đổi kích thước buộc vẽ lại toàn bộ.
4. `set_fullscreen` gọi `SetWindowPos(SWP_FRAMECHANGED)` và `ShowWindow` nhiều lần lúc mở.

**Quyết định:**
- Xoá hẳn nút THOÁT, dải cam, `hover_top`, `WM_COMMAND`, `InitCommonControlsEx`. Thoát chỉ bằng
  `Esc` (bắt cả `WM_KEYDOWN` và polling `GetAsyncKeyState`, vì cửa sổ có thể chưa được kích hoạt).
- Tạo cửa sổ **một lần** đúng kích thước màn hình, `WS_POPUP | WS_VISIBLE`, `WS_EX_TOPMOST` đặt
  một lần lúc tạo (không `SetWindowPos` mỗi khung). Bỏ `CS_HREDRAW | CS_VREDRAW`.
- Đọc `GetClientRect` **trước** khi tạo renderer để vòng lặp không phải tạo lại.
- Rút ngắn chờ lúc kết nối: sau `SETDISPLAYCOUNT` chờ 1500 ms → 700 ms; thử mở đầu ra 10×500 ms →
  20×150 ms (tối đa 3 giây); thời gian tự dừng khi không thấy gói ở chế độ giao diện 45 s → 12 s.
- Trạng thái nút: thêm `SEND_CONNECTED` (đã gửi được khung đầu) và `DISPLAY_CONNECTED` (đã hiện
  được khung đầu). `/api/send-status` và `/api/listen-status` trả thêm trường `state`:
  `idle | connecting | connected | stopped | error`. Giao diện hiện "Đang kết nối…" khi bấm, đổi
  thành "Kết nối thành công" + nút "Dừng kết nối" khi `connected` và **giữ nguyên**; máy nhận cũng
  hiện "Kết nối thành công". Bỏ khối `finally` từng reset nút; hỏi trạng thái 350 ms/lần thay vì
  2000/2500 ms.

**Hệ quả:** cửa sổ mở một lần, không còn khung đen/tạo lại renderer; không còn vùng nháy ở mép
trên; trạng thái kết nối phản ánh đúng và không tự quay về "Kết nối".
[CẦN NGƯỜI TEST] mở cửa sổ nhiều lần xem còn nháy; Esc đóng đúng; nút đổi trạng thái ở cả hai
máy; thời gian từ bấm Kết nối tới khi thấy hình.

## D033 — Sửa "khung ô màu đen nhỏ" ở con trỏ khi đưa vào ô nhập chữ

**Bối cảnh:** người dùng báo khi đưa con trỏ vào ô nhập chữ, quanh con trỏ hiện một khung ô màu
đen nhỏ. Đo thật bằng test chẩn đoán mới `diag_cursor_alpha_stats` (trích con trỏ hệ thống qua
`GetCursorInfo`/`CopyIcon`/`GetIconInfo`/`GetDIBits`):

| Con trỏ | alpha = 0 | alpha = 255 | alpha trung gian | điểm ảnh khác 0 |
| --- | --- | --- | --- | --- |
| ARROW | 919 | 0 | 105 | 72 |
| **IBEAM (ô nhập chữ)** | **1024 (toàn bộ)** | **0** | **0** | **22** |
| HAND | 785 | 0 | 239 | 176 |
| SIZEWE | 944 | 0 | 80 | 38 |

**Nguyên nhân:** con trỏ I-beam của ô nhập chữ là cursor 32bpp **không có kênh alpha** (toàn bộ
alpha = 0) và mặt nạ AND cũng toàn 1 (trong suốt). Ảnh gửi sang máy nhận vì thế là một khối
alpha = 0; khi dựng `HCURSOR` rồi Windows vẽ, vùng "trong suốt" bị hiển thị thành hình chữ nhật
đen bao quanh con trỏ. Các con trỏ khác (mũi tên, bàn tay) có alpha nên không bị.

**Quyết định:**
- `extract_cursor_image` (`crates/app/src/main.rs`): khi ảnh không có alpha nào, tự dựng alpha
  từ dữ liệu còn lại — ưu tiên mặt nạ AND (bit 0 = vẽ); nếu mặt nạ rỗng/toàn trong suốt thì lấy
  các điểm ảnh có RGB khác 0 làm hình, và đổi độ sáng cực trị sang màu tương phản (đen/trắng) để
  nhìn rõ trên cả nền sáng lẫn nền tối. Mọi điểm còn lại đặt alpha = 0.
- `build_cursor` (`crates/app/src/display.rs`): mặt nạ AND đi kèm `HCURSOR` được dựng từ alpha
  (bit 1 ở điểm alpha = 0), nên kể cả đường vẽ bỏ qua kênh alpha vẫn không lộ hình chữ nhật đen.
- Test chạy trong gate: `ibeam_cursor_has_visible_glyph` (I-beam phải có điểm hiển thị nhưng
  không được đục kín cả khung) và `cursor_icon_keeps_transparency` (vẽ `HCURSOR` lên nền trắng,
  góc ngoài phải vẫn trắng).

**Kết quả đo trên máy phát triển:** I-beam sau khi sửa: 1024 điểm, 22 điểm hiển thị (đúng phần
nét chữ), 1002 điểm trong suốt; trước khi sửa là 1024 điểm alpha 0 (khối đen). Test vẽ lên nền
trắng cho góc (0,0) = 255 (không bị tô đè).
[CẦN NGƯỜI TEST] hai máy: đưa chuột vào ô nhập chữ (Chrome, Notepad, Explorer), xem còn khung đen
không; kiểm tra cả I-beam dọc và I-beam ngang.

## D034 — Tối ưu CPU/RAM máy chính: đọc texture nhanh hơn và nén bằng phần cứng

**Bối cảnh:** khi mở rộng màn hình, máy chính vừa chụp vừa nén H.264. Đo thật trên máy phát triển
(i5-1135G7, Iris Xe, 1920x1080, Windows 11) bằng các bench mới trong repo:

| Đường | Trước | Sau |
| --- | --- | --- |
| `read_texture_nv12` 1080p (GPU → NV12) | **9,78 ms/khung** | **4,83 ms/khung** (dùng lại texture staging) |
| Nén phần mềm MFT 1080p | 8,51 ms tường, **32,81 ms CPU/khung** (~3,9 luồng) | — |
| Nén phần cứng QuickSync 1080p60 | không dùng | **3,47 ms CPU/khung**, giữ 60 khung/giây (180/180 gói) |
| Tổng CPU chụp + nén mỗi khung | ~37,6 ms | **~8,3 ms** (giảm khoảng 4,5 lần) |

Điều kiện đo: ảnh tổng hợp (texture D3D tự tạo / NV12 tự tạo), cùng một lần chạy, `--release`;
CPU là thời gian CPU của cả tiến trình qua `GetProcessTimes`, không phải %CPU của Task Manager.
Chưa đo được với DDA thật trong phiên này (`DuplicateOutput: Access is denied`).

**Quyết định:**
1. `pipeline::Nv12Reader`: giữ lại texture staging D3D11 và bộ đệm đích giữa các khung, không tạo
   texture staging mới mỗi khung; `DxgiCapture::read_nv12_into` dùng nó. Chuyển BGRA → NV12 bằng
   SSE2 cho mặt phẳng Y (`pmaddwd`, 4 điểm ảnh mỗi vòng, không tràn 16 bit), U/V giữ nguyên cách
   lấy mẫu cũ để màu không đổi. Có test đối chiếu từng byte với bản scalar tham chiếu, kể cả khi
   hàng có `pitch` lớn hơn chiều rộng.
2. `encode::HwH264Encoder`: MFT mã hoá **phần cứng bất đồng bộ** (QuickSync/NVENC/AMF), mở khoá
   `MF_TRANSFORM_ASYNC_UNLOCK`, đặt `CODECAPI_AVEncCommonLowLatency`, 0 B-frame, 1 khung tham
   chiếu, GlobalLowDelayVBR. Điều khiển bằng sự kiện `METransformNeedInput`/`METransformHaveOutput`
   qua `GetEvent(MF_EVENT_FLAG_NO_WAIT)` (không bao giờ chặn vô hạn), xử lý
   `MF_E_TRANSFORM_STREAM_CHANGE`.
3. `encode::HwEncodeWorker`: bộ nén phần cứng chạy ở luồng riêng; luồng gửi chỉ đẩy khung mới nhất
   (hàng đợi 2 khung, khung cũ bị bỏ) và lấy gói đã nén, nên **không cộng độ trễ nén vào luồng
   gửi**. Có bể đệm NV12 tái sử dụng (không cấp phát 3 MB mỗi khung).
4. Nếu không có bộ nén phần cứng hoặc khởi tạo quá 5 giây: quay lại `MfH264Encoder` phần mềm như
   trước. Lý do chọn bộ nén được ghi vào `%TEMP%\TwinScreen-encoder.log`.
5. `send_encoded_packet` dùng chung cho hai đường; giảm cấp phát header bằng `Vec::with_capacity`.

**Kiểm chứng:** `hw_encode_worker_encodes_synthetic_frames` chạy trong gate: 40/40 gói do QuickSync
tạo ra được bộ giải mã độ trễ thấp OpenH264 của máy nhận giải mã thành công (dòng bit có SPS/PPS
kèm IDR), và không có gói nào bị chặn.
[CẦN NGƯỜI TEST] hai máy: CPU/RAM thật trong Task Manager khi xem video 1080p60 ở máy phụ; nhiệt
độ/quạt máy chính; hình có bị giật khi mạng yếu không; log `%TEMP%\TwinScreen-encoder.log` xem có
dòng "khong dung bo nen phan cung" không.

## D035 — Sửa lỗi "kết nối lại báo thành công mà máy phụ trống"

**Bối cảnh:** người dùng thoát ra vào lại nhiều lần thì máy chính báo "kết nối thành công" nhưng
màn hình máy phụ không có hình. Truy trong mã, có bốn nguyên nhân chồng lên nhau:

1. Mỗi phiên dùng chung một cờ huỷ `SEND_CANCEL`/`LISTEN_CANCEL`. Phiên mới bật lại cờ cũ trong khi
   luồng phiên trước chưa thoát hẳn, nên hai phiên cùng chạy và cùng bind cổng UDP.
2. `/api/listen` trả "Đã bắt đầu nghe" ngay cả khi `UdpSocket::bind` thất bại (cổng còn bị phiên cũ
   giữ) — lỗi bị nuốt, giao diện vẫn báo thành công.
3. Cờ "đã kết nối" chỉ được đặt khi máy chính **gửi xong một gói**, không liên quan tới việc máy
   phụ có vẽ được khung nào hay không.
4. Cổng điều khiển chuột 9998 bị phiên trước giữ vài trăm mili giây; phiên mới bind một lần rồi bỏ,
   nên mất luôn điều khiển chuột dù hình vẫn lên.

**Quyết định:**
- Mỗi phiên có `Arc<AtomicBool>` huỷ **riêng**, lưu trong `Mutex<Option<Arc<AtomicBool>>>`; cờ
  `SEND_RUNNING`/`LISTEN_RUNNING` hạ bằng `RunningGuard` (hạ cả khi luồng panic).
- `stop_and_wait()`: bật cờ của phiên cũ, chờ luồng thoát hẳn (tối đa 1,5 giây) rồi mới cho phiên
  mới chạy. Có test cho trường hợp rảnh (trả về ngay) và đang chạy (huỷ đúng phiên).
- `/api/listen` **bind cổng UDP ngay trong handler HTTP** rồi mới trả kết quả, nên cổng bận là báo
  lỗi thật. Cờ `DISPLAY_CONNECTED`/`SEND_CONNECTED` được reset trước khi phiên mới chạy.
- "Kết nối thành công" chỉ khi máy nhận **đã vẽ khung đầu tiên** (`DisplayHandle.rendered`) và gửi
  `TSAK` về máy chính; máy chính chỉ đặt `SEND_CONNECTED` khi nhận `TSAK`. Trạng thái này được giữ
  nguyên, không tự rơi về "đang kết nối".
- `spawn_input_listener` thử bind 9998 tối đa 40 lần × 50 ms thay vì bỏ ngay.
- Bỏ `WSAECONNRESET (10054)` khỏi danh sách lỗi làm sập phiên (giống `WSAEMSGSIZE`).

**Kiểm chứng (máy phát triển, loopback hai chiều trong một tiến trình, 127.0.0.1):**
`python test_cycle.py` chạy 3 chu kỳ nghe → gửi → dừng hẳn → nghe lại: cả 3 chu kỳ máy gửi và máy
nhận đều báo `connected`, các khung đầu đều ra hình, `decoded == reassembled`
(78/78, 88/88, 88/88). Trước khi sửa, chu kỳ 2 trở đi báo thành công nhưng `decoded` chỉ 7/134.
[CẦN NGƯỜI TEST] hai laptop thật: bấm Kết nối → Dừng → Kết nối 5 lần liên tiếp trên WiFi; rút mạng
rồi cắm lại; xem log `%TEMP%\TwinScreen-decode.log` không có dòng "loi giai ma".

## D036 — Khử giật: bỏ nhịp ngủ, giải mã ở luồng riêng, giữ đúng thứ tự khung

**Bối cảnh:** người dùng vẫn thấy giật khi kéo cửa sổ và độ trễ khi di chuyển chuột.

**Quyết định:**
1. Bỏ `sleep(1 ms)` sau mỗi 16 gói UDP ở máy chính: ở bitrate cao (keyframe) nó cộng ~90 ms mỗi
   giây và tạo jitter đúng lúc cần mượt nhất.
2. `timeBeginPeriod(1)` cho luồng gửi/giải mã/nhận để `sleep` ngắn thật sự ngắn (mặc định Windows
   ~15,6 ms).
3. Luồng nhận chỉ tháo gói, mã hoá và ráp mảnh; **giải mã H.264 chạy ở luồng riêng**, nên gói vị trí
   và hình con trỏ (`TSC1`/`TSC2`) không phải xếp hàng sau một lần giải mã 3–10 ms.
4. Hàng đợi access unit **giữ đúng thứ tự phát**, tối đa 8 khung (~133 ms). Bản thử đầu tiên dùng
   "khe khung mới nhất" (thay khung chưa giải mã) và đo được hậu quả ngay: OpenH264 trả lỗi che lỗi
   (`Native: 18`) ở gần như mọi khung vì mất khung tham chiếu — chỉ 7/134 khung ra hình. Đã thay bằng
   hàng đợi thứ tự: 78/78 và 88/88 khung giải mã thành công, không còn lỗi.
5. Hàng đợi tràn (máy phụ giải mã không kịp) thì xoá hàng đợi, bỏ qua P-frame và **xin IDR** qua gói
   `TKRQ` (tối đa 4 lần/giây); máy chính nhận `TKRQ` và phát IDR ngay. Cờ IDR không bị mất khi bộ nén
   phần cứng đang bận: `HwEncodeWorker` chuyển cờ keyframe sang khung thay thế (`pending_keyframe`).
6. GOP 300 → 120 khung (2 giây): mất gói chỉ hỏng hình ~2 giây thay vì 5 giây.
7. Máy chính tự hạ nhịp gửi khi không theo kịp (thống kê 2 giây/lần: gửi dưới 85% nhịp mục tiêu thì
   hạ 25%, hồi thì nâng lại 10 fps), thay vì dồn hàng đợi làm độ trễ tăng dần.

**Số đo (máy phát triển, loopback 127.0.0.1, 1920x1080, ảnh màn hình tĩnh nên ít khung):**
`packets=1041, reassembled=78, decoded=78, displayed=76`; `packets=1129, reassembled=88,
decoded=88, displayed=87`. Độ trễ đầu-cuối trên WiFi thật và cảm giác "mượt như HDMI" chưa đo được
trong phiên này: **[CẦN NGƯỜI TEST]**.

## D037 — Chia tải sang máy phụ

**Yêu cầu:** "khi gửi máy chính chịu quá nhiều thì nên để cho máy phụ 1 chút CPU, RAM ăn của máy
phụ, vì máy phụ chỉ nhận share màn hình thôi".

**Quyết định:** máy phụ đảm nhận toàn bộ phần việc sau khi nhận gói: giải mã H.264 (luồng riêng),
chuyển NV12 → BGRA và vẽ (luồng cửa sổ riêng), dựng hình con trỏ từ bitmap nhận được (cache theo
`shape_id` + tỉ lệ). Máy chính chỉ còn: chụp DDA + đọc texture sang NV12 (4,83 ms/khung) + nén phần
cứng (3,47 ms CPU/khung), phần nén chạy ở luồng riêng nên không cộng vào độ trễ gửi (D034).
Bộ đệm NV12/GOP/khung tĩnh được tái sử dụng để không cấp phát 3 MB mỗi khung ở cả hai máy.
RAM thật của hai tiến trình trên hai laptop: **[CẦN NGƯỜI TEST]** (xem checklist cuối bài).

## D038 — Kích thước con trỏ máy phụ khớp máy chính

**Yêu cầu:** "kích thước trỏ chuột màn chính như nào thì màn phụ kích thước như vậy".

**Quyết định:** máy chính gửi kèm hệ số phóng con trỏ trong gói `TSC1` (21 byte:
`fx(4) fy(4) hiện(1) shape(4) scale(4)`) — `scale = GetDpiForSystem()/96`. Gói 17 byte cũ vẫn đọc
được, mặc định 1.0 (tương thích ngược, có test). Máy phụ đặt hệ số này qua
`display::set_remote_cursor_scale` (bỏ giá trị ≤ 0 hoặc > 4 để con trỏ không biến mất), rồi khi dựng
`HCURSOR` phóng theo `scale = (client_w / frame_w) * (dpi_máy_chính / dpi_máy_phụ)`, trong đó DPI
máy phụ lấy bằng `GetDpiForWindow`. Nhờ vậy con trỏ to nhỏ đúng như máy chính kể cả khi cửa sổ máy phụ
được thu nhỏ hoặc hai máy đặt tỉ lệ hiển thị khác nhau (100% vs 125%/150%).
**Kiểm chứng:** test `cursor_packet_carries_remote_scale`, `cursor_packet_without_scale_defaults_to_one`,
`remote_scale_ignores_invalid_values` chạy trong gate.
[CẦN NGƯỜI TEST] hai laptop: đặt máy chính 125% và máy phụ 100% (và ngược lại), so kích thước con
trỏ ở hai màn; thu nhỏ cửa sổ máy phụ còn một nửa rồi so lại.

## D039 — Cửa sổ hình không tự nhảy màn hình, không cướp tiêu điểm

**Yêu cầu:** "ở giao diện trình duyệt màn hình phụ tự động nhảy ra màn hình desktop sau đó lại nhảy
màn hình trình duyệt, fix cho tôi lỗi tự động nhảy màn hình".

**Nguyên nhân (đọc mã, không phải phỏng đoán):** trong `run_display_loop`, vòng lặp gọi
`SetForegroundWindow(hwnd)` mỗi khi phát hiện **bất kỳ** nút chuột nào vừa nhấn — kể cả khi người
dùng bấm ở cửa sổ khác, vì trạng thái nút được đọc toàn cục bằng `GetAsyncKeyState`. Cửa sổ hình
lại là `WS_EX_TOPMOST` toàn màn hình, nên mỗi cú bấm ở giao diện TwinScreen hay trình duyệt sẽ kéo
nó lên trên, đẩy cửa sổ đang dùng ra sau; thêm `ShowWindow(hwnd, SW_SHOW)` lặp lại khi
`!IsWindowVisible` và `SW_SHOW` + `SetForegroundWindow` ngay lúc tạo cửa sổ.

**Quyết định:**
1. Hiện cửa sổ bằng `SW_SHOWNOACTIVATE`, không gọi `SetForegroundWindow` khi tạo. Cửa sổ vẫn nhận
   tiêu điểm khi người dùng thật sự bấm vào nó (Windows tự kích hoạt) — đủ để nhận bàn phím.
2. Bỏ hẳn `SetForegroundWindow` trong xử lý nút.
3. Chỉ đọc/ gửi trạng thái nút chuột và chỉ điều khiển con trỏ khi con trỏ đang nằm trong cửa sổ
   hình **và** `WindowFromPoint` trả đúng `hwnd`. Bấm ở cửa sổ khác không còn bị gửi sang máy chính
   (trước đây bấm nút "Dừng kết nối" ở máy phụ cũng tạo một cú bấm trên màn hình máy chính).
4. Rời cửa sổ hình thì xoá trạng thái nút đã nhớ, để lần vào lại không gửi một cú "nhả" giả.
5. Cửa sổ đổi cỡ/đổi độ phân giải khung hình thì nhận cỡ mới (`frame_w/frame_h` thành `mut`) thay vì
   bỏ mọi khung (trước đây hình đứng im nếu máy chính đổi độ phân giải giữa phiên).

**Kiểm chứng:** gate xanh (`cargo fmt`, clippy `-D warnings`, test, release, `check-exe`).
Hành vi "không nhảy màn hình" phải nhìn bằng mắt trên hai máy: **[CẦN NGƯỜI TEST]**.

## D040 — Cổng UDP riêng cho con trỏ (`port+1`), thay một phần D038

**Yêu cầu:** "con trỏ chuột không được mượt lắm hơi trễ", "chuột không bám vào màn hình phụ lắm nó
hơi bị trượt trượt".

**Nguyên nhân:** gói con trỏ `TSC1`/`TSC2` đi chung cổng UDP với hình. Đệm nhận của cổng hình được
đặt rất lớn (hàng MB) nên một gói con trỏ 21 byte phải xếp sau hàng nghìn gói hình: khi màn hình
đang thay đổi nhiều, con trỏ tới muộn và "trượt" so với tay người dùng. Ngoài ra vị trí con trỏ trước
đây chỉ được áp sau mỗi vòng vẽ (đổi NV12 → BGRA + Present), cộng thêm vài ms.

**Quyết định:**
1. Máy nhận mở thêm UDP `port+1` (`spawn_cursor_receiver`) chỉ để nhận con trỏ; máy chính gửi mỗi
   gói con trỏ tới **cả** `port+1` và cổng hình (gửi kép 21 byte, không đáng kể) để bản cũ hoặc máy
   chặn cổng mới vẫn có con trỏ, chỉ chậm hơn. Không mở được `port+1` thì ghi log và dùng đường cũ.
2. Bộ xử lý gói con trỏ tách thành `consume_cursor_datagram`, dùng chung cho cả hai cổng (không có
   hai bản logic lệch nhau).
3. Vị trí con trỏ được áp ở **luồng riêng** (`spawn_cursor_thread`, chu kỳ ~1 ms), không phụ thuộc
   vòng vẽ; máy chính lấy mẫu vị trí mỗi 1 ms (trước là 4 ms).
4. Luồng con trỏ chỉ điều khiển khi con trỏ nằm trên cửa sổ hình (`WindowFromPoint`), và vẫn nhường
   quyền 300 ms khi người dùng máy nhận tự rê chuột.
5. Gói `TSC1` vẫn giữ trường `scale` 4 byte để tương thích giao thức, nhưng **không dùng** để phóng
   con trỏ nữa (xem D041).

**Kiểm chứng (đo thật trên máy phát triển):** test `dedicated_cursor_port_delivers_to_state` mở
socket UDP thật ở `127.0.0.1`, chạy `spawn_cursor_receiver`, gửi một `TSC1` rồi kiểm tra trạng thái
con trỏ nhận đúng `shape=42` — chạy qua trong gate. Loopback mã hoá/giải mã sau thay đổi:
`captured=101, encoded=101, packets=1156, reassembled=101, decoded=101` (101/101 khung, không mất
khung). Độ mượt/độ trễ trên WiFi thật: **[CẦN NGƯỜI TEST]**.

## D041 — Cỡ con trỏ theo tỉ lệ điểm ảnh, bỏ hệ số DPI (thay D038)

**Yêu cầu:** "kích thước chuột không đồng nhất với màn hình chính".

**Nguyên nhân:** D038 phóng con trỏ theo
`(client_w / frame_w) * (dpi_máy_chính / dpi_máy_phụ)`. Công thức này sai hai lần: (a) hình con trỏ
lấy từ `GetCursorInfo`/`GetDIBits` **đã** là điểm ảnh vật lý đúng cỡ hệ thống của máy chính, nhân
thêm `dpi_máy_chính/96` là phóng hai lần; (b) chia cho DPI máy phụ làm con trỏ nhỏ đi khi máy phụ để
125%/150%. Cửa sổ hình cũng là điểm ảnh vật lý vì tao đặt tiến trình per-monitor DPI aware v2.

**Quyết định:** cỡ con trỏ chỉ còn `scale = client_w / frame_w` (tỉ lệ điểm ảnh giữa cửa sổ và khung
hình). Bỏ hẳn `REMOTE_CURSOR_SCALE_BITS`, `set_remote_cursor_scale`, `remote_cursor_scale`,
`window_dpi_scale`; gọi `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` ngay đầu
`run_display_loop` để chắc chắn aware kể cả khi chạy không giao diện. Cache `HCURSOR` đổi khoá từ
`shape_id` sang `(shape_id, tỉ lệ)` nên khi cửa sổ đổi cỡ hoặc khung hình đổi độ phân giải, con trỏ
được dựng lại đúng cỡ thay vì dùng hình cũ.

**Kiểm chứng:** gate xanh; test `build_cursor_from_shape` (dựng `HCURSOR` ở tỉ lệ 1 và 2) chạy trong
gate. So cỡ con trỏ bằng mắt ở 100%/125%/150% trên hai máy: **[CẦN NGƯỜI TEST]**.

## D042 — Phiên không tự hết giờ và không tự dừng vì im lặng

**Yêu cầu:** "cứ 1 khoảng thời gian không thao tác gì trên màn hình máy phụ là tự thoát app, không
được tự thoát trừ khi người dùng bấm Esc hoặc Dừng kết nối ở máy chính".

**Nguyên nhân (đọc mã, đo bằng test):** `/api/listen` và `/api/send` đều mặc định `seconds=600`, và
`/api/listen` còn truyền `idle_seconds=12` vào `run_net_recv_on_socket`. Nghĩa là phiên thật trong
giao diện **tự dừng sau 10 phút** ("hết thời gian nghe") và **tự dừng sau 12 giây không thấy gói**
("không thấy gói nào lâu, tự dừng nghe"). Khi luồng nhận dừng, kênh hình đóng và cửa sổ màn hình phụ
biến mất — đúng hiện tượng người dùng mô tả.

**Quyết định:**
1. `second == 0` nghĩa là KHÔNG giới hạn. Giao diện luôn gọi với `seconds=0`; tham số `seconds` chỉ
   còn dùng cho chế độ dòng lệnh/kiểm thử.
2. `idle_seconds == 0` nghĩa là không bao giờ tự dừng vì im lặng. Giao diện truyền 0.
3. Tách hai quy tắc thành `session_deadline()` và `idle_expired()` để test được mà không cần socket.
4. Phiên chỉ kết thúc khi: người dùng bấm Esc ở cửa sổ hình, bấm Dừng kết nối ở máy chính, hoặc đóng
   ứng dụng.
5. `max_frames` của phiên gửi đổi từ 3 600 000 (16,6 giờ) sang `u32::MAX` để không có hạn ẩn.

**Kiểm chứng:** test `gui_session_has_no_timeout_and_no_idle_stop` (0 = không hạn, 0 = không idle;
30 giây vẫn cắt khi cấu hình 30) chạy trong gate. Test `recv_session_can_restart_and_ends_by_idle`
vẫn dùng `idle_seconds=1` nên vẫn kiểm tra được đường cắt chủ động. Chạy 10+ phút trên hai máy:
**[CẦN NGƯỜI TEST]**.

## D043 — Kích thước con trỏ riêng của màn hình phụ (1,0–3,0×)

**Yêu cầu:** "con trỏ chuột màn hình phụ vẫn còn bé, muốn có chỗ tăng kích thước, bấm + thì to lên
dần, chỉ ảnh hưởng con trỏ màn hình phụ, con trỏ máy chính giữ nguyên".

**Quyết định:**
1. Thêm hệ số phóng riêng `CURSOR_ZOOM_PCT` trong `display.rs`, mặc định **1,50×**, kẹp trong
   **1,00–3,00**, bước chỉnh 0,25.
2. Cỡ con trỏ cuối cùng = `(client_w / frame_w) * zoom`. Phần `client_w / frame_w` là tỉ lệ điểm ảnh
   (D041); `zoom` là thiết lập người dùng nên không đụng gì tới máy chính: máy chính chỉ gửi hình
   con trỏ gốc, máy phụ tự dựng `HCURSOR` ở cỡ mình muốn.
3. Khoá cache `HCURSOR` là `(shape_id, tỉ lệ)` nên đổi `zoom` là con trỏ được dựng lại ngay, không
   phải chờ đổi hình con trỏ.
4. API nội bộ `/api/cursor-zoom?value=1.75` (GET trả hệ số hiện tại) để nút − / + trong Cài đặt áp
   dụng tức thì, kể cả khi cửa sổ hình đang mở. Thiết lập được lưu trong `localStorage` của máy nhận.
5. `set_cursor_zoom` bỏ qua giá trị không hữu hạn và kẹp biên, nên không thể làm hỏng cỡ con trỏ.

**Kiểm chứng:** test `cursor_zoom_is_clamped_and_default_is_larger` (mặc định ≥ 1,0; 0,1 → 1,0;
9,0 → 3,0; 1,75 giữ nguyên; NaN bị bỏ qua). So cỡ con trỏ bằng mắt ở các mức 1,0/1,5/2,0/3,0:
**[CẦN NGƯỜI TEST]**.

## D044 — Danh sách IP ưa thích có mũi tên xổ xuống

**Yêu cầu:** "ở ô nhập địa chỉ máy còn lại sẽ có mũi tên nhỏ xổ xuống là những IP yêu thích để tiện
dùng cho lần sau".

**Nguyên nhân:** giao diện đã có nút ngôi sao nhưng `toggleStar` chỉ đổi màu biểu tượng, **không lưu
gì** và không có danh sách để chọn lại.

**Quyết định:**
1. Lưu tối đa 12 IP trong `localStorage` (`ts-favs`), gần nhất lên đầu, chỉ lưu phần host (bỏ cổng).
2. Nút ngôi sao thêm/bỏ IP đang nhập; trạng thái sao vàng phản ánh đúng IP trong ô.
3. Nút mũi tên mở danh sách ngay dưới ô nhập; bấm một dòng là điền vào ô, mỗi dòng có nút ✕ để xoá.
4. Bấm ra ngoài hoặc chọn xong thì danh sách tự đóng.
5. Không thêm thư viện ngoài: chỉ dùng DOM và `localStorage`.

**Kiểm chứng:** kiểm tra bằng mắt + console trình duyệt trên giao diện thật của app; hành vi lưu qua
lần mở app sau: **[CẦN NGƯỜI TEST]** (máy phát triển kiểm tra được trong một phiên).

## D045 — Giảm độ trễ hiển thị và giữ 60 fps khi kéo cửa sổ

**Yêu cầu:** "tốc độ mở trình duyệt, ứng dụng nhanh, không trễ, không giật lag, kéo qua kéo lại mượt
hơn, độ trễ xuống thấp nhất".

**Nguyên nhân (từng chỗ, không phải phỏng đoán):**
1. `IDXGISwapChain1` chưa đặt `SetMaximumFrameLatency`, nên DXGI có thể giữ tới 3 khung chờ — thêm
   tới ~2 khung (33 ms ở 60 fps) trước khi hình ra màn hình.
2. `Present(0, 0)` không kèm `DXGI_PRESENT_ALLOW_TEARING` dù swap chain đã bật cờ tearing.
3. `HwEncodeWorker` chờ `poll(2)` mỗi vòng: mỗi khung có thể cộng thêm tới 2 ms vô ích.
4. Hàng đợi giải mã 8 khung ≈ 133 ms đệm: khi máy phụ đuối thì độ trễ phình ra.
5. Khi máy chính không theo kịp, nhịp gửi bị hạ thẳng xuống 30 fps (giảm 25% mỗi lần), nên kéo cửa
   sổ trông giật.
6. Bitrate 12/16/25 Mbps ở 1080p60 làm bộ nén bỏ chi tiết khi cả màn hình đổi liên tục (mở trình
   duyệt, kéo cửa sổ), nhìn như hình "đuổi" theo chuột.
7. Luồng con trỏ chỉ áp vị trí sau mỗi chu kỳ ngủ 1 ms, không được đánh thức khi gói mới tới.

**Quyết định:**
1. Gọi `IDXGIDevice1::SetMaximumFrameLatency(1)` khi tạo bộ hiển thị.
2. `Present(0, DXGI_PRESENT_ALLOW_TEARING)`; nếu driver từ chối thì Present lại không cờ. Giữ cờ
   tearing khi `ResizeBuffers`.
3. `HwEncodeWorker` chờ `poll(1)`.
4. Hàng đợi giải mã 8 → 4 khung (≈ 66 ms).
5. Ngưỡng hạ nhịp: chỉ hạ khi dưới 85% nhịp mục tiêu, mỗi lần hạ 15%, **không xuống dưới 45 fps**;
   hồi lên từng 5 fps.
6. Bitrate 16/24/36 Mbps cho mượt/cân bằng/nét (vẫn dưới 40 Mbps).
7. Kênh đánh thức `CURSOR_WAKE_TX`: gói `TSC1` vừa tới là `nudge_cursor()` đánh thức luồng con trỏ
   ngay (`recv_timeout`), nên độ trễ áp vị trí không còn phụ thuộc chu kỳ 1 ms.
8. Giữ nguyên độ phân giải/giao thức UDP 1200 byte: tăng kích thước gói có nguy cơ bị phân mảnh IP
   trên WiFi và mất gói, đổi lấy lợi ích không chắc chắn.

**Kiểm chứng:** gate xanh (fmt, clippy `-D warnings`, toàn bộ test, release, `check-exe`); loopback
mã hoá → chia mảnh → ráp mảnh → giải mã trên máy phát triển ghi trong báo cáo bản 0.2.40. Độ trễ
glass-to-glass thật và cảm giác "kéo mượt như máy chính" chỉ đo được trên hai laptop WiFi:
**[CẦN NGƯỜI TEST]**.

## D046 — Đổi màu và scale NV12 -> BGRA trên GPU máy nhận

**Yêu cầu:** "phản hồi màn hình hơi chậm", "video tốc độ bị hơi chậm lại" — giảm tải máy phụ, tận
dụng GPU/RAM của máy phụ, bớt độ trễ.

**Số đo trên máy phát triển (i5-1135G7, Iris Xe, bản release, 1080p):**
1. `nv12_to_bgra` CPU: **4,87 ms/khung**, cộng thêm cấp phát mới 8,3 MB và ghi kín 8,3 MB mỗi khung
   (khoảng 500 MB/s cấp phát ở 60 fps).
2. Tải toàn khung BGRA 8,3 MB lên GPU bằng `UpdateSubresource`: ~1–2 ms nữa.
3. Đường GPU mới (`UpdateSubresource` 3,1 MB NV12 + `ID3D11VideoProcessor::VideoProcessorBlt`):
   **2,91 ms/khung**, đo offscreen ở 1920x1080. Không cấp phát buffer BGRA, không vòng lặp điểm ảnh.
4. Tổng đường hiển thị cũ ~7–9 ms/khung chỉ cho đổi màu + tải lên; đường mới ~2,9 ms.

**Quyết định:**
1. Thêm `D3D11Renderer::render_nv12`: tạo texture NV12 (cờ `D3D11_BIND_RENDER_TARGET`), tải NV12 lên
   bằng `UpdateSubresource`, rồi `ID3D11VideoProcessorBlt` đổi màu và scale thẳng sang cỡ cửa sổ.
2. Giữ nguyên ma trận màu của đường CPU cũ: NV12 dải giới hạn BT.601 (`_bitfield = 0` cho cả stream
   và output). Có test khẳng định Y=235/UV=128 ra trắng và Y=81/U=90/V=240 ra đỏ, nên không lệch màu
   và không hoán vị U/V.
3. Texture NV12, enumerator, processor và hai view được giữ lại; chỉ dựng lại khi đổi cỡ khung/cửa sổ.
4. `create_frame_texture` thêm cờ `D3D11_BIND_RENDER_TARGET` để làm output view; nội dung vẫn dùng
   `CopyResource` sang backbuffer như trước, nên đường vẽ lại vùng con trỏ không đổi.
5. Driver không có video processor, cỡ lẻ, hoặc `VideoProcessorBlt` lỗi thì đánh dấu hỏng và quay về
   đường CPU cũ (`nv12_to_bgra` + `fit_bgra`) — không bao giờ trình chiếu khung rác, không panic.
6. Hàng đợi khung từ máy giải mã sang cửa sổ hình: 4 → **2 khung**, bớt 33–50 ms đệm.

**Kiểm chứng:** gate xanh (fmt, clippy `-D warnings`, toàn bộ test, release, `check-exe`). Test
`gpu_nv12_convert_produces_expected_colors` chạy thật trên Iris Xe và qua. Test
`display_renders_synthetic_frames` mở cửa sổ thật, vẽ khung NV12 64x64 scale lên 1920x1080 bằng GPU,
`rendered=true`, log không có dòng quay về CPU. Cảm giác mượt và độ trễ trên hai laptop WiFi vẫn là
**[CẦN NGƯỜI TEST]**.

## D047 — Con trỏ mượt hơn, cửa sổ hình không tụt/nổi lại

**Yêu cầu:** "độ trễ chuột vẫn còn, thao tác chuột chưa được mượt, đôi lúc còn lag"; "kéo cửa sổ
sang bên máy phụ thì còn bị ẩn nhẹ xuống dưới màn hình sau đó lại nổi lên".

**Nguyên nhân tìm thấy trong mã:**
1. Máy chính trích hình con trỏ bằng GDI (`CopyIcon`/`GetIconInfo`/`GetDIBits`) **ngay trong vòng
   lấy mẫu vị trí 1 ms**. Mỗi lần con trỏ đổi hình (mũi tên ↔ I-beam ↔ mũi tên kéo cửa sổ) vòng
   đó đứng vài ms; cứ 800 ms vòng đó còn gửi lại tới 17 mảnh `TSC2` × 2 đích, tạo nhịp giật đều.
2. `GetCursorInfo` chập chờn mất cờ `CURSOR_SHOWING` trong vài ms (đã ghi ở D027). Trước đây mỗi
   lần như vậy là phát `vis=false` → máy nhận ẩn rồi hiện lại con trỏ, đồng thời vòng con trỏ
   đứng yên cho tới gói kế tiếp.
3. Gói vị trí `TSC1` chỉ gửi khi vị trí đổi, không gửi lại: mất đúng gói cuối trên WiFi là con
   trỏ máy nhận nằm ở vị trí cũ cho tới lần nhích sau.
4. Mục tiêu `fx = 1.0` cho ra `ox + cw` (1 điểm ảnh ngoài mép); Windows tự kẹp lại, còn mã cũ
   lưu đích chưa kẹp và dùng ngưỡng "người dùng máy nhận đang tự rê" chỉ 2 px — dễ kích hoạt nhầm,
   khiến máy nhận gửi `TSIN` ngược về và giành chuột với máy chính.
5. Cửa sổ hình tạo với `WS_VISIBLE` + `ShowWindow` không tắt hiệu ứng chuyển cảnh DWM (cửa sổ
   trượt lên từ đáy), kích thước lấy một lần theo màn hình chính luc tạo và không cập nhật khi
   topology/độ phân giải đổi (`WM_DISPLAYCHANGE`).
6. `Present(0, ALLOW_TEARING)` hiện khung giữa lúc màn hình đang quét: khi kéo cửa sổ, phần trên
   và phần dưới của cửa sổ hiện ở hai vị trí khác nhau (rách hình) trong một nhịp — trông như cửa
   sổ bị chìm xuống rồi nổi lên.

**Quyết định:**
1. Máy chính: chuyển việc trích + chia mảnh + gửi `TSC2` sang luồng riêng (`spawn_cursor_shape_worker`);
   vòng lấy mẫu chỉ `CopyIcon` (rẻ) rồi gửi `(shape_id, handle)`. Luồng hình gửi lại mỗi 250 ms
   phòng mất mảnh. Máy nhận vẫn giữ hình cũ tới khi đủ mảnh mới (không nháy).
2. Máy chính: chỉ báo ẩn khi `CURSOR_SHOWING` vắng mặt liên tục ≥ 60 ms; hiện lại thì báo ngay.
3. Máy chính: gửi `TSC1` khi vị trí đổi quá 0,0001 (≈ 0,2 điểm ảnh ở 1920) — mọi bước 1 điểm ảnh
   đều tới máy nhận; gửi thêm một bản dự phòng tới cổng con trỏ riêng khi đổi; và gửi lại vị trí
   hiện tại mỗi 40 ms khi đứng yên (63 byte/lần, không đáng kể).
4. Máy nhận: `clamp_cursor_target` làm tròn và kẹp đích trong `[ox, ox+cw-1] × [oy, oy+ch-1]`;
   ngưỡng nhận quyền chuột của người dùng máy nhận nâng 2 → 3 px (sai số DPI/SetCursorPos ≤ 2 px
   không còn bị hiểu nhầm).
5. Cửa sổ hình: tạo ẩn (`WS_POPUP`), tắt chuyển cảnh DWM riêng cửa sổ này
   (`DWMWA_TRANSITIONS_FORCEDISABLED`), đặt cửa sổ phủ đúng hình chữ nhật màn hình chứa nó
   (`fit_window_to_monitor`) rồi mới hiện không kích hoạt; xử lý `WM_DISPLAYCHANGE` để phủ lại
   khi màn hình đổi độ phân giải/tỉ lệ.
6. Hiển thị: `Present(1, 0)` (đồng bộ nhịp quét) trước, chỉ khi driver từ chối mới quay lại
   `Present(0, DXGI_PRESENT_ALLOW_TEARING)`. Vẫn giữ `SetMaximumFrameLatency(1)` và GPU NV12 của
   D046.

**Kiểm chứng trên máy phát triển (i5-1135G7, Iris Xe):**
- Đo thật bằng Python `ctypes` gọi `SetCursorPos` 2000 lần: trung bình **14,7 µs/lần**, vị trí cuối
  đúng đích — lời gọi không chặn, nên không thêm hàng đợi; nút thắt nằm ở các mục 1–4 trên.
- `cargo test --workspace` xanh; test mới `cursor_target_is_clamped_inside_view` kiểm kẹp mép và
  ngưỡng 3 px. Test cửa sổ thật `display_renders_synthetic_frames` (ignored, chạy tay) qua, log
  có `fit window 0,0 1920x1080`, vẽ khung NV12 64×64 bằng GPU, `rendered=true`.
- Cảm giác mượt/độ trễ con trỏ, việc kéo cửa sổ sang máy phụ trên hai laptop WiFi thật:
  **[CẦN NGƯỜI TEST]**.

## D048 — Hết lỗi TS-CAP-008 kết thúc phiên, đường chụp nhẹ hơn một nửa

**Yêu cầu:** "XONG (lỗi): lỗi backend: TS-CAP-008 access lost: The keyed mutex was abandoned.
(0x887A0026)" — fix triệt để sạch lỗi; cải thiện lần cuối thật mượt, phản hồi màn hình cực nhạy;
fix từng ít một, test đi test lại.

**Nguyên nhân tìm thấy trong mã:**
1. `run_net_send_capture` chỉ thử tạo lại capture tối đa 6 lần rồi **kết thúc cả phiên** khi gặp
   `TS-CAP-008` (lỗi này là trạng thái bình thường của Desktop Duplication khi driver màn hình ảo
   nạp lại, đổi độ phân giải/topology, hoặc keyed mutex bị bỏ — không phải lỗi chí mạng).
2. Khi tạo lại, đối tượng `DxgiCapture` cũ vẫn còn sống tới khi phép gán xong (`capture = c` gán
   sau khi tạo mới xong): hai đối tượng cùng giữ quyền duplication trên một đầu ra có thể khiến
   cái mới cũng lỗi `ACCESS_LOST` ngay.
3. Sau hết 6 lần thử, mã cũ tự tạo khung nền tối và coi như "có hình" — che mất lỗi thật.
4. `ReleaseFrame()` lỗi (kể cả mất quyền lúc nhả) bị báo mã khác và làm chết vòng gửi.
5. Mỗi khung, `copy_to_owned_texture` lại gọi `CreateTexture2D` mới trên GPU rồi mới copy —
   cấp phát GPU liên tục mỗi khung.
6. Nếu kích thước màn hình ảo đổi sau khi mất quyền, bộ nén vẫn giữ kích thước cũ (khung bị
   cắt/sai tỉ lệ hoặc đứng hình).
7. Bộ nén phần cứng: lỗi `poll` chỉ ngủ 5 ms rồi lặp lại trên cùng đối tượng MFT đã chết —
   hình đứng im lặng; luồng nén chết (panic) cũng không ai phát hiện.
8. Đường đổi màu BGRA→NV12 trên CPU tốn ~5,9 ms/khung 1080p (UV scalar + Y SSE2 4 điểm/vòng),
   chiếm hơn 1/3 ngân sách 16,7 ms của 60 fps — đo breakdown bằng test mới trước khi sửa.

**Quyết định:**
1. Capture thành `Option<DxgiCapture>`: gặp `TS-CAP-008` (kể cả `DEVICE_REMOVED`/`DEVICE_RESET`)
   thì **nhả ngay đối tượng cũ**, thử tạo lại không giới hạn số lần với nhịp lùi tăng dần
   (50→1000 ms khi hỏng liên tiếp trong 1 giây đầu, tránh quay CPU); phiên chỉ dừng khi người
   dùng bấm dừng/Esc. Trong lúc chờ tạo lại vẫn phát khung tĩnh cuối để hình không nháy đen.
2. `ReleaseFrame()` lỗi mất quyền cũng quy về `TS-CAP-008` để đi cùng đường phục hồi.
3. Texture đích để copy khung dùng lại giữa các khung cùng kích thước/định dạng.
4. Capture mới có kích thước khác: tính lại kích thước gửi, khởi tạo lại bộ nén cho đúng cỡ,
   xoá khung tĩnh cũ, ép IDR cho khung đầu.
5. Khung nền tối chỉ tự tạo sau 8 giây không có khung nào (một lần duy nhất), không còn dùng
   để che lỗi lặp lại.
6. Bộ nén phần cứng (`HwEncodeWorker`): vòng ngoài tự tạo lại MFT khi `poll` lỗi, ép IDR cho
   khung đầu qua bộ nén mới; thêm cờ `alive()` để vòng gửi khởi tạo lại nếu luồng chết.
7. Tối ưu đổi màu: UV bằng SSE2 (8 điểm ảnh/vòng), Y bằng AVX2 khi CPU hỗ trợ (16 điểm/vòng,
   rơi về SSE2/scalar) — cả hai trùng từng byte với bản tham chiếu scalar (test hiện có).
   `bgra_to_nv12` (đường dự phòng CPU) dùng chung đường SSE2/AVX2 này thay vì vòng scalar riêng.

**Kiểm chứng trên máy phát triển (i5-1135G7, Iris Xe, release):**
- Breakdown trước khi tối ưu UV/Y: chuyển đổi 5,89 ms (Y 3,86 + UV 1,28), toàn bộ đọc
  texture→NV12 7,79–7,90 ms/khung.
- Sau tối ưu: chuyển đổi **1,87 ms**, toàn bộ đọc texture→NV12 **3,77 ms/khung** (đo 3 lần,
  copy+map GPU/CPU còn ~2,0–2,6 ms là phần không tránh được của đường đọc về RAM).
- Bench bộ nén phần cứng 1080p: 178 gói / 2,99 s (~60 fps), 3,82 ms CPU/khung.
- Test cửa sổ thật `display_renders_synthetic_frames` qua; log `fit window 0,0 1920x1080`,
  `rendered=true`.
- Toàn bộ test + clippy + fmt + release + kiểm `.exe` một file: xanh.
- Chạy thật hai laptop WiFi khi driver màn hình ảo nạp lại/đổi độ phân giải giữa phiên
  (đúng kịch bản gây TS-CAP-008): **[CẦN NGƯỜI TEST]** — máy dev bị phiên desktop từ chối
  DuplicateOutput nên không tự đo được vòng tạo-lại-capture thật.

## D049 — Con trỏ hết nhảy lùi/nhấp nháy, IDR thật qua TKRQ, không tự tắt cửa sổ hình

**Yêu cầu:** "kiểm tra lại app cho tôi hiện tượng tự mất chuột nhảy lưng tung chuột, nhấp nháy,
chuột tự chạy lung tung khắp màn, vẫn còn hiện tượng tự tắt mở app sau đó lại bật lại" (trên
v0.2.43).

**Nguyên nhân tìm thấy trong mã và đo thật:**
1. **Bão `TKRQ` do xin IDR không có tác dụng:** cả `MfH264Encoder::force_keyframe` lẫn
   `HwH264Encoder::force_keyframe` truyền `VARIANT::default()` (`VT_EMPTY`) vào
   `CODECAPI_AVEncVideoForceKeyFrame`; MFT trả `E_INVALIDARG` (0x80070057), máy chính không bao
   giờ phát IDR theo yêu cầu. Hệ quả: máy nhận tràn hàng đợi một lần là `need_keyframe` kẹt mãi,
   bỏ mọi P-frame, xin `TKRQ` 4 lần/giây suốt phiên (log đo được 1968 lần), hình đứng và mạng bị
   bão gói. Đo thật trên QuickSync (Iris Xe, Win11): `VT_BOOL = 1` trả `Ok` nhưng **không** phát
   IDR; `VT_UI4 = 1` mới phát IDR ở gói kế tiếp (`nals=[9,7,8,6,5]`).
2. **Gói `TSC1` không có số thứ tự, gửi kép:** máy chính gửi cùng một gói tới cả cổng con trỏ
   riêng (`port+1`) lẫn cổng hình (còn gửi thêm bản dự phòng khi đổi), không có thứ tự. Gói đi
   cổng hình (đệm lớn, xếp sau hàng loạt gói video) tới muộn hơn gói mới ở cổng con trỏ rồi ghi
   đè vị trí/hình/ẩn-hiện cũ → con trỏ **nhảy lùi, nhấp nháy, chạy lung tung**.
3. **`origin_state` khởi tạo (0,0):** màn hình ảo nằm ở `(1920,0)` nhưng `origin_state` (dùng cho
   cả gửi con trỏ, ánh xạ `in_bounds`, và `inject_input`) khởi tạo `(0,0)` tới khi có khung đầu;
   đầu phiên mọi gói con trỏ bị coi là ngoài vùng → ẩn con trỏ, cú bấm rơi lệch. Khi capture được
   tạo lại với gốc mới thì `origin_state` không cập nhật ngay.
4. **Vòng nhường chuột gây giật/snap-back:** hết 220–300 ms nhường quyền, luồng con trỏ lập tức
   kéo con trỏ về đích cũ của máy chính dù máy chính chưa nhận được vị trí vừa gửi (`TSIN`), và
   gói `TSC1` báo ẩn vài chục ms giữa lúc đang rê làm con trỏ nhấp nháy/mất.
5. **Esc đọc toàn cục:** `GetAsyncKeyState(VK_ESCAPE)` trong `run_display_loop` đóng cửa sổ hình
   khi bấm Esc ở **bất kỳ ứng dụng nào** trên máy nhận → màn hình mở rộng tự tắt.
6. **HTTP nội bộ tự dừng:** `serve_http_loop` sau 30 giây không thấy cửa sổ tên `TwinScreen` thì
   `break` (mất hết API nội bộ, giao diện như chết) và ngủ 400 ms mỗi vòng khi chờ kết nối (API
   chậm tới 0,4 s).
7. **Cửa sổ hình thoát sớm không đặt cờ `closed`/không log:** các nhánh lỗi tạo cửa sổ/bộ hiển
   thị hoặc kênh hình đóng trước khung đầu làm luồng hiển thị biến mất lặng lẽ, phiên phía nhận
   vẫn tưởng đang chạy.

**Quyết định:**
1. `force_keyframe` ở cả hai bộ nén dùng `VARIANT::from(1u32)` (`VT_UI4 = 1`), kèm giải thích và
   số đo; bỏ test chẩn đoán tạm khỏi mã.
2. `TSC1` nới lên **25 byte** thêm `seq: u32` (bắt đầu từ mili-giây đồng hồ hệ thống), tăng mỗi
   gói. Máy nhận dùng chung một `CursorSeqGate` cho cả hai đường nhận (cổng con trỏ và cổng
   hình): chỉ nhận `seq` mới hơn theo hiệu 32-bit (`wrapping_sub` dạng `i32`, chịu được quay
   vòng); gói cũ/trùng bị bỏ hẳn. Gói 21 byte cũ (không có `seq`) vẫn được nhận như trước để
   tương thích ngược. Bỏ lần gửi trùng: mỗi đích nhận đúng một bản mỗi lần gửi.
3. `DxgiCapture::origin()` công khai; `origin_state` khởi tạo bằng gốc thật của capture đầu tiên
   và cập nhật ngay khi tạo lại capture (cùng `cap_w/cap_h` mới).
4. Luồng con trỏ máy nhận: nhường quyền 220 ms chỉ khi chưa ở chế độ nhường; neo đích cũ; khi
   máy chính bám tới vị trí đang giữ (≤3 px) thì trả quyền ngay không nhảy; hết hạn mà máy chính
   vẫn ở đích cũ thì giữ tại chỗ và bỏ qua đích cũ đó tới khi máy chính đổi đích thật sự (không
   snap-back); khi gói `TSC1` báo ẩn tạm thời thì không xoá ngay quyền nhường (để tự hết hạn),
   và trong lúc nhường quyền con trỏ luôn hiện (`cvis || local_control_active()`).
5. Esc chỉ đóng cửa sổ hình khi cửa sổ đó đang foreground hoặc con trỏ đang nằm trên nó; Esc ở
   ứng dụng khác không còn tác dụng.
6. `serve_http_loop` không tự dừng nữa; vòng chờ kết nối ngủ 5 ms thay vì 400 ms.
7. Mọi nhánh kết thúc sớm của `run_display_loop` đặt `closed = true` và ghi lý do vào
   `TwinScreen-display.log`.
8. Thêm `TwinScreen-app.log` (trong `%TEMP%`) ghi: khởi động (kèm PID), thoát do đã có tiến trình
   khác giữ mutex, không tạo được cửa sổ native (dùng Edge dự phòng), nhận `CloseRequested`, cửa
   sổ native đóng → tiến trình thoát. Đây là bằng chứng để lần sau xác định hiện tượng "app tự
   tắt/mở lại" là do cửa sổ bị đóng, tiến trình khởi động lại hay tiến trình thứ hai.

**Kiểm chứng trong gate:** thêm test `cursor_packet_seq_is_parsed_and_stale_packets_are_dropped`
(gói 25 byte đọc đúng `seq`; lọc gói trùng/cũ; gói cũ không `seq` vẫn nhận; quay vòng u32
`0xFFFF_FFFF → 0`); các test `TSC1` cũ vẫn qua. Test chẩn đoán `force_keyframe` trên QuickSync
chạy tay (`--ignored --nocapture`): `VT_EMPTY` → `E_INVALIDARG`, `VT_BOOL=1` → `Ok` nhưng không
IDR, `VT_UI4=1` → `idr=true` ở gói kế tiếp. `cargo fmt`, clippy `-D warnings`, toàn bộ test,
release và kiểm `.exe` một file: xanh.

**[CẦN NGƯỜI TEST] trên hai laptop WiFi/LAN thật:** con trỏ không mất/nhảy lùi/nhấp nháy/chạy
lung tung khi rê nhanh, kéo cửa sổ, gõ phím; hình không đứng và log máy chính không còn bão
`TKRQ`; bấm Esc ở ứng dụng khác trên máy nhận không làm cửa sổ hình tắt; app không còn tự
tắt/mở lại (nếu có, gửi `%TEMP%\TwinScreen-app.log`, `TwinScreen-display.log`,
`TwinScreen-capture.log`); không tự thoát 10–30 phút.

## D050 - Giải mã GPU (DXVA), luồng nhập riêng, nút chuột chắc chắn, khung mới nhất (v0.2.45)

**Yêu cầu:** sau v0.2.44 người dùng báo máy phụ "hơi giật lag chưa được mượt", "chuột không
bấm và chậm, thường bị chậm so với thao tác bấm di chuyển", "kéo qua lại hơi chậm", "mở lên hơi
giật"; yêu cầu sửa triệt để và phải test kỹ độ trễ/độ mượt/cú bấm trước khi trả kết quả.

**Nguyên nhân tìm thấy trong mã và đo thật trên máy phát triển (i5-1135G7, Iris Xe, Win11):**
1. **Giải mã phần mềm quá chậm:** `H264Decoder::new(low_latency = true)` (mặc định giao diện)
   chọn OpenH264 phần mềm; đo thật 1080p ~**30,56 ms/khung**, sát ngân sách 33,3 ms của 60 fps
   nên chỉ cần một nhịp mạng/CPU chậm là rớt khung, máy phụ giật và trễ. Đo bộ giải mã GPU qua
   Media Foundation + D3D11 (DXVA) trên cùng dòng bit của bộ nén QuickSync: **90/90 gói ra
   hình**, xuất ngay gói đầu (0 khung đệm), trung bình **5,98 ms/khung** (p95 8,09 ms, max
   8,44 ms; đo lại lần cuối trên debug build kèm tải NV12 về CPU). Nguyên nhân chính của
   giật/trễ đã rõ.
2. **Gửi chuột/phím nằm chung vòng vẽ:** toàn bộ phát hiện nút chuột, gửi `TSIN`, phím/lăn
   `INPUT_QUEUE` nằm trong `run_display_loop`, xếp hàng sau `UpdateSubresource` + `Present(1)`
   (chờ một nhịp quét ~16,7 ms) nên cú bấm/kéo bị trễ và đôi khi lỡ trọn cú bấm nhanh.
3. **Mất cú bấm nhanh/nút kẹt:** chỉ nhìn bit cao `GetAsyncKeyState` (`< 0`), bỏ qua bit thấp
   ("đã nhấn từ lần lấy mẫu trước") nên cú nhấn+nhả giữa hai lần mẫu bị mất; khi con trỏ rời
   cửa sổ thì `prev_buttons` bị reset về `false`, có thể mất gói nhả làm kẹt nút ở máy chính.
4. **Nhường chuột máy nhận còn giành nhau:** phát hiện người dùng máy nhận rê bằng ngưỡng lệch
   > 3 px so với `last_applied` riêng trong luồng con trỏ, còn luồng nhập dùng `LOCAL_UNTIL`
   riêng; hai luồng không khoá chung nên `SetCursorPos` của máy chính có thể chạy chen giữa lúc
   người dùng vừa nhích chuột (trễ/cảm giác khựng khi kéo qua lại), và một lần nhích < 3 px
   không được nhận là người dùng.
5. **Hàng đợi khung bỏ khung mới:** kênh `sync_channel(2)` với `try_send` bỏ khung đang tới khi
   đầy (bỏ khung MỚI thay vì khung cũ chưa vẽ), cộng thêm chờ `Present(1)` làm hình trễ thêm.

**Quyết định:**
1. Thêm `MfDxvaDecoder` trong `crates/platform/src/decode.rs`: MFT H.264 của Windows gắn
   `IMFDXGIDeviceManager` (`MFCreateDXGIDeviceManager` + `ResetDevice`, thiết bị D3D11 có
   `BGRA_SUPPORT | VIDEO_SUPPORT`), đặt `MFT_MESSAGE_SET_D3D_MANAGER` trước kiểu vào/ra, bật
   `CODECAPI_AVLowLatencyMode` bằng `VARIANT::from(1u32)` (`VT_UI4`) và `MF_LOW_LATENCY = 1`,
   ra `NV12` kèm `MF_MT_MINIMUM_DISPLAY_APERTURE` (1920x1088 → 1920x1080), tải tex NV12 qua
   staging texture về đúng bố cục NV12 cắt theo aperture. `H264Decoder::new` ưu tiên DXVA →
   OpenH264 → MFT phần mềm; lỗi DXVA liên tục (≥ 20 gói) trong luồng giải mã thì tự chuyển
   sang bộ giải mã phần mềm và xin IDR (`new_software`, `is_hardware`). Ghi tên bộ giải mã đã
   chọn vào `TwinScreen-decode.log`.
2. `FrameSlot`/`FramePublisher` thay `sync_channel(2)`: khung mới **luôn ghi đè** khung cũ
   chưa vẽ (không bao giờ bỏ khung mới), cửa sổ luôn vẽ khung mới nhất; `Drop` của bản sao cuối
   báo phiên kết thúc để cửa sổ tự đóng. `FramePublisher::send` trả `bool`.
3. Tách `spawn_input_thread` (chu kỳ ~1 ms, `timeBeginPeriod(1)`) khỏi `run_display_loop`:
   tự mở socket tới `INPUT_TARGET` (địa chỉ `ip:9998` do luồng chuyển địa chỉ cập nhật), gửi
   `TSIN` vị trí/nút và phím/lăn ngay, không chờ vẽ/Present.
4. `ButtonTracker` đọc cả bit cao `0x8000` và bit thấp `0x0001`: cú bấm cực nhanh giữa hai lần
   mẫu phát nhấn rồi nhả ngay; chỉ bắt đầu nhấn khi con trỏ trên cửa sổ hình (`WindowFromPoint`
   + trong vùng); đã gửi nhấn thì luôn gửi nhả kể cả khi con trỏ rời cửa sổ; khi cửa sổ đóng
   giữa lúc đang giữ nút thì gửi gói nhả trước khi thoát (không kẹt nút ở máy chính).
5. Một `CursorMode` duy nhất khoá chung cho hai luồng: luồng con trỏ đọc `GetCursorPos` + gọi
   `SetCursorPos` **trong cùng khoá** với `local_sample` của luồng nhập (luồng nhập đọc lại
   `GetCursorPos` sau khi lấy khoá) nên không có chuyện nhận nhầm sau mỗi lần máy chính di
   chuyển; người dùng máy nhận nhích 1 px so với vị trí đã đặt là nhận quyền (gửi `TSIN` ngay),
   trong lúc nhường quyền luồng con trỏ không gọi `SetCursorPos`; trả quyền khi gói `TSC1` khớp
   vị trí đã gửi (≤ 1 px, bỏ qua gói trùng đích cũ để không giật lùi) hoặc hết lease 150 ms;
   đang giữ nút thì giữ quyền tới khi nhả; `buttons_down`/`stale` chống snap-back.
6. `run_display_loop` bỏ hẳn socket nhập/phím/nút; Esc chỉ đóng khi cửa sổ foreground hoặc con
   trỏ trên cửa sổ; `input_thread` được join khi thoát; `local_control_active` dùng chung
   `CURSOR_MODE`.

**Kiểm chứng trong gate:** thêm test `button_tracker_never_loses_click_or_release` (bấm ngoài
cửa sổ bỏ qua, cú bấm nhanh ra đúng nhấn+nhả, đã nhấn thì nhả kể cả khi rời cửa sổ) và
`cursor_mode_yields_to_local_user_and_holds_drag` (nhích 1 px nhận quyền, máy chính không kéo
lùi trong lúc nhường, khớp thì trả quyền, giữ nút thì giữ quyền tới khi nhả). Chạy tay
`display_renders_synthetic_frames` (cửa sổ thật vẽ khung và tự đóng khi ngắt kênh) và
`bench_mf_dxva_decode_1080p` (90/90 khung, 0 khung đệm, kích thước 1920x1080, ~6,7 ms/khung)
cùng `diag_selected_decoder_backend` (chọn DXVA). `cargo fmt`, clippy `-D warnings`, toàn bộ
test, release và kiểm `.exe` một file: xanh.

**[CẦN NGƯỜI TEST] trên hai laptop WiFi/LAN thật:** cảm giác mượt khi rê/kéo cửa sổ/cuộn trang;
cú bấm trái/phải/giữa ăn ngay kể cả bấm cực nhanh; kéo thả không kẹt nút; mở lên không giật;
không tự thoát 10–30 phút; log `TwinScreen-decode.log` ghi `bo giai ma: DXVA...`. Độ trễ bằng 0
là không thể về vật lý; đây là giảm các nguyên nhân đo được trong mã.

## D051 - Chẩn đoán "không kết nối được" giữa máy chính và máy phụ: PIN bị bỏ qua, lỗi giải mã im lặng (v0.2.46)

**Yêu cầu:** người dùng báo không kết nối được giữa máy chính và máy phụ; cần kiểm tra lý do từ
log thật, không đoán.

**Bằng chứng từ log thật trên máy chính (LENOVO 82FG, i5-1135G7, Iris Xe, Win11):**
- `%TEMP%\TwinScreen-encoder.log` (18:18:38-21:09:50, 2310 dòng) có **2220 dòng**
  `may nhan xin IDR (TKRQ)`, 74 dòng `may chinh qua tai: gui 15-23 fps, ha nhip 45-51`, và
  nhiều lần mất quyền chụp rồi tạo lại capture; `TwinScreen-capture.log` (11:49-21:09, 8717
  dòng) có các chu kỳ `acquire access lost ... 0x887A0026` / `new_inner mode=2`. Tức là có lúc
  gói UDP đã đi tới máy phụ (máy phụ xin IDR được) nhưng máy phụ giải mã/trả hình kém, còn
  máy chính không có dòng nào báo đã nhận `TSAK`.
- `%TEMP%\TwinScreen-app.log`: sau 21:09 app đóng/mở lại (pid 18344), không có thêm hoạt
  động gửi nào; `TwinScreen-decode.log` (12:30) chỉ có `bo giai ma: DXVA...` và các dòng
  `luong giai ma ket thuc: decoded=0`. Không có log của máy phụ (Dell Vostro 3520) trên máy
  này nên không thể khẳng định riêng nguyên nhân phía máy phụ.
- Rà mã đường kết nối (UI + `server.rs` + `main.rs`) thấy lỗi im lặng chắc chắn: giao diện
  sinh PIN ngẫu nhiên mỗi lần mở (`currentPin = genPin()`), máy nhận nghe bằng PIN đó; nhưng
  ở máy gửi, ô "Mã PIN của máy còn lại" **chỉ được dùng khi tick checkbox "Cần xác nhận đúng
  mã PIN..."** (mặc định không tick). Không tick (hoặc để trống PIN) thì UI gửi `pin=` rỗng,
  `server.rs` lặng lẽ thay bằng khóa mặc định `twinscreen-loopback-test-secret` -> hai bên
  lệch khóa; vòng nhận UDP của máy phụ gặp `cipher.decrypt` lỗi thì `continue` không log,
  không đổi trạng thái; máy gửi chỉ bật "đã kết nối" khi nhận `TSAK` nên giao diện đứng ở
  "Đang kết nối..." mãi và không nói vì sao. Thêm nữa, log không ghi số gói nhận/giải mã lỗi
  nên không phân biệt được chưa tới gói với sai PIN.

**Quyết định:**
1. UI (`crates/app/ui/index.html`): bỏ checkbox tùy chọn PIN; máy gửi **bắt buộc** nhập PIN
   đang hiện ở ô "Mã PIN của máy này" trên máy nhận (có nhắc PIN đổi mỗi lần mở app) mới cho
   bấm Kết nối; luôn gửi `pin=pinOther`. Xóa `onConfirmPin`.
2. `server.rs`: thêm `ui_pin()` bắt PIN không rỗng cho cả `/api/send` lẫn `/api/listen`, trả
   lỗi rõ ràng thay vì rơi về khóa mặc định; thêm test `ui_pin_requires_explicit_pin`.
3. Chẩn đoán `main.rs`: máy nhận ghi `TwinScreen-decode.log` khi bắt đầu nghe, gói đầu tiên,
   gói không giải mã được (sai PIN/khác khóa, giới hạn tần suất), khung đầu tiên giải mã được
   và tổng kết `raw/hop_le/sai_khoa/sai_dinh_dang/ghep/giai_ma/da_ve`. Khi chưa có hình sau
   5 giây, dòng trạng thái `/api/listen-status` nói rõ: chưa nhận gói nào (kiểm tra IP, mạng,
   tường lửa UDP 9999 + 10000) hoặc có gói nhưng sai PIN. Máy gửi ghi `TSAK` vào
   `TwinScreen-encoder.log` khi máy nhận xác nhận; sau 8 giây chưa có `TSAK` thì ghi chú và
   đổi `/api/send-status` thành lời nhắc kiểm tra IP/cổng/PIN/tường lửa.
4. Không thay đổi giao thức UDP/TSC1/TSC2/TSIN/TSAK/TKRQ; vẫn giữ các đường chuẩn đoán hiện
   có. Phiên bản 0.2.46.

**Kiểm chứng trong gate:** `ui_pin_requires_explicit_pin` pass; toàn bộ test cũ pass; fmt,
clippy `-D warnings`, release và `check-exe` xanh. Chưa tự tái hiện được hai máy (máy phát
triển chỉ một màn hình, phiên desktop dev từ chối DDA) và không có log máy phụ.

**[CẦN NGƯỜI TEST]** trên hai laptop WiFi/LAN thật (bản 0.2.46 cả hai máy):
1. Máy phụ bấm Kết nối (nghe), bấm con mắt xem PIN; máy chính nhập đúng PIN đó rồi bấm Kết nối.
   Kiểm tra kết nối được và có hình.
2. Cố ý nhập sai PIN để xem máy phụ báo "có gói tới nhưng không giải mã được: sai mã PIN"
   trong vòng ~5-6 giây, và `%TEMP%\TwinScreen-decode.log` có dòng `khong giai ma duoc goi`.
3. Chưa bấm Kết nối ở máy phụ (hoặc chặn UDP) để xem máy chính báo "chưa nhận xác nhận..."
   và máy phụ báo "chưa nhận gói nào...".
4. Gửi lại log `%TEMP%\TwinScreen-*.log` từ **cả hai máy** nếu vẫn lỗi (đặc biệt log máy phụ)
   để xác định nốt phía máy nhận (DXVA, TKRQ, tải WiFi).

## D052 - Báo đúng chỗ tắc khi máy phụ đã nhận gói (TKRQ) nhưng chưa xác nhận vẽ hình; chẩn đoán phía máy nhận (v0.2.47)

**Yêu cầu:** sau v0.2.46 người dùng nhập đủ PIN và IP cả hai máy nhưng vẫn báo không kết nối được.

**Bằng chứng mới từ log thật máy chính (21:26-21:45, phiên gửi tới 192.168.1.170:9999):**
- `%TEMP%\\TwinScreen-encoder.log` có thêm 34 dòng sau v0.2.46, trong đó nhiều dòng mới
  `may nhan xin IDR (TKRQ)` từ máy phụ `192.168.1.170` (trước đây không ghi địa chỉ), vài dòng
  `chua nhan xac nhan TSAK sau 8s...`, nhiều dòng `mat quyen chup - tao lai` (0x887A0026) và
  `may chinh qua tai: gui 13-20 fps`. Không có dòng nào `may nhan ... da xac nhan (TSAK)`.
- `TwinScreen-decode.log` trên máy chính chỉ được ghi lúc 21:24:51 bởi **test tự động**
  (`run_net_recv_on_socket` trong `cargo test`) với cổng ngẫu nhiên 52840/52843, không phải
  phiên nghe thật của người dùng. Nghĩa là trong phiên này máy chính chỉ gửi, không nghe.
- Vì máy phụ gửi được `TKRQ` về máy chính nên: UDP hai chiều thông, PIN đúng (giải mã AES-GCM
  thành công), khung được ghép lại và máy phụ xin IDR. Không còn là lỗi IP/PIN/tường lửa. Chỗ
  tắc còn lại nằm ở máy phụ: chưa vẽ được khung đầu ra cửa sổ hình nên không gửi `TSAK`.
- Không có log của máy phụ (Dell Vostro 3520) trên máy phát triển và hiện máy phụ không ping
  được/TCP 17890 không mở; không tự tái hiện được hai máy. Ngoài ra dòng trạng thái cũ vẫn
  hướng dẫn "kiểm tra IP/cổng/PIN/tường lửa" dù đã nhận TKRQ, gây hiểu nhầm.

**Quyết định:**
1. Máy gửi: nhớ địa chỉ nguồn của `TKRQ`; log kèm địa chỉ ở cả `TSAK`/`TKRQ`. Khi đã nhận
   `TKRQ` mà chưa có `TSAK`, `/api/send-status` báo rõ: máy phụ đã nhận gói và xin IDR nhưng
   chưa xác nhận vẽ được hình — kiểm tra cửa sổ hình/bộ giải mã trên máy phụ, hai máy nên dùng
   cùng phiên bản, kèm tên file log cần xem. Chỉ khi chưa từng nhận gói nào mới hướng dẫn kiểm
   tra IP/cổng/PIN/tường lửa.
2. Máy nhận: khi chưa vẽ được hình sau 5 giây, `/api/listen-status` báo theo đúng nấc: chưa
   nhận gói / sai PIN / đã nhận gói nhưng chưa giải mã được khung nào (kèm tên bộ giải mã, số
   lỗi giải mã, gợi ý đổi bộ giải mã) / đã giải mã N khung nhưng chưa vẽ ra cửa sổ (kèm số
   khung đã gửi tới cửa sổ và file log cần xem). Cứ 5 giây ghi một dòng `chan doan:` vào
   `TwinScreen-decode.log` với raw/hop_le/sai_khoa/sai_dinh_dang/ghep/giai_ma/da_ve/hang_doi/
   loi_giai_ma/decoder.
3. Ghi log rõ khi không tạo được bộ giải mã phần mềm dự phòng và cập nhật tên bộ giải mã đang
   dùng. Không đổi giao thức, không hạ điều kiện "kết nối thành công" (vẫn phải có TSAK).
4. Phiên bản 0.2.47.

**Kiểm chứng trong gate:** fmt, clippy `-D warnings`, toàn bộ test, release, `check-exe` xanh.
Chưa có log máy phụ nên chưa xác nhận được bộ giải mã/cửa sổ hình phía máy phụ.

**[CẦN NGƯỜI TEST]** trên hai laptop thật, **cả hai máy dùng v0.2.47** (máy phụ phải tự cập
nhật/cài lại bản mới, không chỉ máy chính):
1. Máy phụ chọn "Máy nhận", bấm Kết nối, xem PIN hiện tại; máy chính nhập IP máy phụ + PIN đó.
2. Nếu máy chính báo "máy phụ ... đã nhận gói và xin IDR nhưng chưa xác nhận vẽ được hình":
   đọc dòng trạng thái trên chính giao diện máy phụ; thử đổi "Bộ giải mã ở máy nhận" sang lựa
   chọn còn lại rồi kết nối lại.
3. Gửi `%TEMP%\\TwinScreen-*.log` từ **máy phụ** (decode.log, display.log, encoder.log) và
   từ máy chính để xác định chính xác bộ giải mã/cửa sổ hình.

## D053 - Hết cảnh "Đang lấy IP..." rất lâu (HTTP nội bộ bị kết nối rỗng chặn) và cho Dừng khi đang kết nối (v0.2.48)

**Yêu cầu:** người dùng gửi ảnh giao diện máy chính kẹt ở "Đang lấy IP..." rất lâu, và ảnh thứ
hai cho thấy máy chính báo "máy phụ 192.168.1.170:9999 đã nhận gói và xin IDR nhưng chưa xác
nhận vẽ được hình".

**Nguyên nhân "Đang lấy IP...":** `serve_http_loop` chạy **một luồng duy nhất**, mỗi kết nối
TCP được `stream.read` **không có hạn chờ**. WebView2 có thể mở kết nối trước (preconnect) mà
không gửi byte nào; server đứng chờ mãi ở kết nối đó nên mọi lệnh API phía sau (kể cả
`/api/local-ip`) bị xếp hàng — giao diện giữ nguyên "Đang lấy IP..." cho tới khi kết nối rỗng
kia bị đóng. Đo trực tiếp `/api/local-ip` khi server rảnh chỉ mất 48 ms (máy phát triển), nên
đây là lỗi nghẽn hàng đợi chứ không phải tính IP chậm. Cùng cơ chế đó cũng làm `/api/send`/
`/api/stop-*` có thể bị treo bất chợt.

**Bằng chứng mới cho lỗi kết nối (log máy chính v0.2.47):** dòng mới
`may nhan 192.168.1.170:9999 xin IDR (TKRQ)` xác nhận nguồn TKRQ đúng là máy phụ cổng 9999:
gói đã tới, PIN đúng, máy phụ xin IDR nhưng vẫn không gửi `TSAK`. Máy chính không thể ping/TCP
17890 tới 192.168.1.170 nên không đọc được log/trạng thái máy phụ từ xa; chưa xác nhận được
máy phụ đã dùng v0.2.47 hay chưa.

**Quyết định:**
1. `server.rs`: đặt hạn đọc 500 ms và hạn ghi 2 giây cho mọi kết nối TCP nội bộ; kết nối không
   gửi dữ liệu bị bỏ sau 500 ms thay vì chặn cả HTTP server. Không đổi cấu trúc xử lý.
2. UI: nút "Dừng kết nối" hiện cả khi đang ở trạng thái "Đang kết nối..." (trước đây bị ẩn,
   kẹt ở "Đang kết nối..." là không dừng được, phải tắt app).
3. Không hạ điều kiện thành công: vẫn cần `TSAK` = máy nhận đã vẽ được khung đầu. Không đổi
   giao thức. Phiên bản 0.2.48.

**Kiểm chứng trong gate:** fmt, clippy `-D warnings`, toàn bộ test, release, `check-exe` xanh.
Chưa tự đo được bằng WebView2 thật trên hai máy; chưa có log máy phụ.

**[CẦN NGƯỜI TEST]**
1. Mở app, xem ô "Địa chỉ IP của máy này" hiện IP trong vòng ~1 giây (không còn kẹt
   "Đang lấy IP...").
2. Khi máy chính đang "Đang kết nối...", nút "Dừng kết nối" hiện để dừng ngay.
3. Cập nhật máy phụ (Dell) lên **v0.2.48** (bấm "Kiểm tra phiên bản" trên máy phụ hoặc tải
   release v0.2.48), rồi thử lại. Xem dòng trạng thái trên **giao diện máy phụ** báo nấc nào;
   gửi `%TEMP%\\TwinScreen-decode.log`, `TwinScreen-display.log`, `TwinScreen-encoder.log`
   từ **máy phụ** nếu vẫn chưa lên hình.

## D054 - Máy phụ nhận gói nhưng DXVA trả 0 khung, 0 lỗi: bỏ âm thầm khung sai cỡ + tự lùi phần mềm (v0.2.49)

**Yêu cầu:** người dùng gửi ảnh giao diện máy phụ (Dell, 192.168.1.170) báo: "ĐANG NGHE cổng
9999... đã nhận 1031 gói, ghép được 26 khung nhưng chưa giải mã được khung nào (bộ giải mã:
DXVA (Media Foundation + D3D11); lỗi giải mã: 0)".

**Nguyên nhân tìm thấy trong mã (`crates/platform/src/decode.rs`, `MfDxvaDecoder`):**
- Sau khi `ProcessOutput` trả mẫu, `download_nv12` cắt ảnh theo `self.width/self.height`
  (đọc từ `MF_MT_MINIMUM_DISPLAY_APERTURE`) và theo kích thước texture thật, nhưng `decode()`
  lại **âm thầm trả `Ok(None)`** nếu `nv12.len() != self.width * self.height * 3 / 2` —
  không tăng `decode_error_count`, không log, không đổi bộ giải mã. Nếu texture/ảnh hiển thị
  của driver (Dell i5-1235U, Iris Xe) lệch cỡ so với thuộc tính aperture (ví dụ 1920x1088 so
  với 1920x1080) thì mọi khung đều bị bỏ: `ghép=26, giải mã=0, lỗi=0`. Trên máy phát triển
  (i5-1135G7) bench 1080p vẫn ra 90/90 khung (6,5 ms/khung, 1920x1080), nên lỗi phụ thuộc
  driver/kích thước texture thực tế của máy phụ.
- Ngoài ra vòng giải mã chỉ tự chuyển sang bộ giải mã phần mềm khi có **20 lỗi liên tiếp**;
  trường hợp bộ giải mã GPU trả `Ok(None)` mãi (không lỗi) thì kẹt vĩnh viễn, dù đã xin IDR
  và gửi `TKRQ` (đúng như log máy chính: TKRQ từ 192.168.1.170:9999 nhưng không có `TSAK`).

**Quyết định:**
1. `MfDxvaDecoder::download_nv12` trả kèm kích thước THẬT đã cắt `(nv12, vw, vh)`;
   `decode()` dùng đúng `(fw, fh)` đó cho `FrameMeta` thay vì so với kích thước ảo và bỏ khung.
   Nếu vẫn sai cỡ (không nên xảy ra) thì trả lỗi `TS-DEC-146` để lộ ra thay vì im lặng.
2. Vòng giải mã phía máy nhận (`main.rs`): đếm `silent_no_output` — số gói liên tiếp bộ giải mã
   GPU nhận vào mà không trả khung nào; đủ 30 gói thì ghi log
   `bo giai ma GPU khong xuat khung nao sau 30 goi, chuyen sang phan mem`, đổi sang bộ giải mã
   phần mềm dự phòng và bật `need_keyframe` để xin IDR (giống đường 20 lỗi).
3. Log khung giải mã đầu tiên kèm kích thước (`da giai ma khung dau tien WxH`).
4. Giữ nguyên giao thức và điều kiện `TSAK`. Phiên bản 0.2.49.

**Kiểm chứng:** bench DXVA 1080p trên máy phát triển sau sửa: `packets=90 out=90
first_out_packet=Some(0) avg=6.50ms p95=9.04ms max=10.79ms dims=(1920,1080) nv12=3110400`.
Gate `build.ps1 -Release`: fmt, clippy `-D warnings`, toàn bộ test, release, `check-exe` xanh.
Chưa tái hiện được driver/kích thước texture của Dell; chưa có log máy phụ.

**[CẦN NGƯỜI TEST]** cập nhật **cả hai máy lên v0.2.49**:
1. Máy phụ chọn Máy nhận → Kết nối; máy chính nhập IP máy phụ + PIN → Kết nối.
2. Máy chính phải nhận `TSAK` và hiện "Kết nối thành công"; trên máy phụ hình phải hiện, không
   còn kẹt "chưa giải mã được khung nào (lỗi giải mã: 0)".
3. Nếu vẫn chưa có hình: gửi `%TEMP%\\TwinScreen-decode.log` của **máy phụ** (tìm dòng
   `da giai ma khung dau tien`, `bo giai ma GPU khong xuat khung nao`, `loi giai ma`,
   `TS-DEC-146`) và `TwinScreen-display.log` của máy phụ.

## D055 - Máy phụ DXVA trả 0 khung, 0 lỗi: tự lùi phần mềm theo thời gian + cho chọn bỏ hẳn DXVA; ghi rõ sai PIN (v0.2.50)

**Yêu cầu:** người dùng dán log `%TEMP%\TwinScreen-decode.log` từ máy phụ (Dell, 192.168.1.170).

**Bằng chứng từ log máy phụ:**
- Phiên DXVA dài (từ `192.168.1.94:61808`): `raw=67451; hop_le=66525; sai_khoa=0;
  sai_dinh_dang=0; ghep=1131; giai_ma=0; da_ve=0; loi_giai_ma=0; decoder=DXVA` — bộ giải mã
  DXVA nhận hơn 1131 khung nhưng không trả khung nào, cũng không báo lỗi.
- Trong phiên đó **không có** các dòng chỉ bản v0.2.49 mới có (`bo giai ma GPU khong xuat khung
  nao sau 30 goi...`, `chuyen sang bo giai ma phan mem du phong`, `bo giai ma du phong: ...`),
  chứng tỏ lúc chạy phiên đó máy phụ chưa phải v0.2.49 (dù đã có dòng `chan doan:` của v0.2.47+).
  Nếu đúng v0.2.49 thì sau 30 gói không ra khung đã tự chuyển phần mềm.
- Các phiên OpenH264 phần mềm trước đó giải mã được hàng nghìn khung (`decoded=10939`, `21272`,
  ...) kèm lỗi `Native:18` rải rác — lỗi này xuất hiện khi bị bỏ khung giữa chuỗi tham chiếu do
  hàng đợi tràn liên tục (`hang doi giai ma day: bo khung, xin IDR` lặp hàng trăm lần).
- Phiên mới nhất (`192.168.1.94:63330`): `sai_khoa=4483` — mọi gói đều không giải mã được vì
  **sai PIN**. PIN được tạo mới mỗi lần mở app ở máy nhận (`currentPin = genPin()` khi tải
  trang), nên mở lại app trên máy phụ mà vẫn nhập PIN cũ ở máy chính sẽ ra đúng lỗi này.

**Quyết định:**
1. Máy nhận: tự lùi sang bộ giải mã phần mềm nếu bộ giải mã GPU không trả khung nào sau
   **12 gói liên tiếp hoặc 1,5 giây** (trước là 30 gói, chỉ đếm số gói), có log rõ số gói/thời
   gian; sau khi lùi thì xin IDR như cũ. Lỗi `Ok(None)` không còn kẹt vĩnh viễn.
2. Cài đặt "Bộ giải mã ở máy nhận" — chọn "Bộ giải mã của Windows (phần mềm, không dùng GPU)"
   giờ **bỏ qua hẳn DXVA**, dùng thẳng MFT phần mềm của Windows (trước đây vẫn thử DXVA trước
   nên đổi lựa chọn không có tác dụng với lỗi DXVA).
3. Giảm nhiễu: khi đang chờ IDR thì bỏ ngay khung P (không nhồi hàng đợi) và chỉ log
   `hang doi giai ma day` một lần cho mỗi lần chuyển sang chờ IDR — hết cảnh hàng trăm dòng
   log tràn và xin IDR dồn dập.
4. Ghi phiên bản app vào dòng đầu `bat dau nghe UDP ... (TwinScreen vX.Y.Z)` để lần sau đọc log
   biết ngay máy phụ chạy bản nào.
5. Không đổi giao thức, không hạ điều kiện `TSAK`. Phiên bản 0.2.50.

**Kiểm chứng trong gate:** fmt, clippy `-D warnings`, toàn bộ test, release, `check-exe` xanh.
Chưa có log phiên DXVA của v0.2.50 trên máy phụ.

**[CẦN NGƯỜI TEST]** trên máy phụ (Dell) và máy chính:
1. **Cập nhật máy phụ lên v0.2.50** rồi mở lại app; xem cuối giao diện máy phụ có `v0.2.50`.
2. Trên máy phụ chọn "Máy nhận" → bấm **Kết nối** → nhập **đúng PIN đang hiện lúc đó** vào máy
   chính (không mở lại app máy phụ sau khi đã đọc PIN, vì PIN đổi mỗi lần mở).
3. Nếu vẫn chưa lên hình, thử đổi "Bộ giải mã ở máy nhận" sang **"Bộ giải mã của Windows
   (phần mềm, không dùng GPU)"** rồi kết nối lại; gửi lại `%TEMP%\TwinScreen-decode.log` từ máy
   phụ (dòng đầu sẽ ghi rõ phiên bản).

## D056 — Giảm độ trễ tối đa: gửi gói ngay ở luồng mạng riêng, bỏ chép NV12 thừa, hàng đợi giải mã 2 khung, chế độ hiển thị "độ trễ thấp nhất" (v0.2.51)

**Yêu cầu:** người dùng báo hình chậm/lag, phản hồi màn hình bị trễ; muốn tiến gần "99% như dây
HDMI", giảm cực đại độ trễ.

**Nguyên tắc:** độ trễ bằng 0 hay "99% như HDMI" là bất khả thi vật lý (chuỗi chụp 60 Hz + nén +
mạng + giải mã + vẽ luôn cộng ít nhất vài nhịp 16,7 ms, cộng độ trễ mạng Wi-Fi thật). Vì vậy đợt
này cắt các chặng cộng dồn chắc chắn trong mã, không hứa số đo chưa có.

**Các nguồn trễ tìm thấy trong mã (trước v0.2.51):**
1. **Gói đã nén nằm chờ vòng chụp:** `HwEncodeWorker` đẩy gói vào hàng đợi nội bộ (`pkt_tx`),
   vòng chụp chỉ lấy ra sau khi `AcquireNextFrame` của khung kế tiếp trở về — cộng 0–16 ms
   (trung bình ~8 ms) cho mọi khung, lâu hơn nữa khi màn hình đứng yên.
2. **Chép NV12 3,1 MB hai lần mỗi khung:** `read_nv12_into` (GPU→CPU) rồi `HwEncodeWorker::submit`
   chép thêm 3,1 MB vào bộ đệm chủ, rồi `make_nv12_sample` mới chép vào mẫu MFT.
3. **Hàng đợi access unit 4 khung (~66 ms):** khi máy phụ giải mã chậm hơn nhịp gửi, độ trễ đệm
   có thể phình tới ~66 ms trước khi tràn hàng đợi.
4. **Gói vị trí con trỏ `TSC1` dùng chung socket với video cho cổng `port+1`:** dù nghe ở cổng
   riêng, gói vẫn đi qua cùng đệm gửi UDP với hàng trăm gói hình mỗi giây (nhất là cụm keyframe).
5. **Present(1) khóa nhịp quét:** khung vẽ xong có thể phải chờ tới ~16,7 ms mới hiện. D049 cố
   ý chọn Present(1) để không rách hình; muốn giảm nữa phải cho người dùng chọn, không đổi ngầm.

**Quyết định:**
1. **Luồng gửi mạng riêng `ts-send` + kênh gói đã nén:** `HwEncodeWorker::start_with_sink` đẩy
   thẳng gói đã nén vào kênh `sync_channel(4)` của luồng gửi; luồng gửi mã hoá từng mảnh và
   `send_to` ngay, không chờ vòng chụp. Đường nén phần mềm cũng đưa gói qua kênh này. Vòng chụp
   chỉ còn chụp + đẩy khung; kênh đầy thì luồng nén chậm lại (giữ độ trễ phẳng, không dồn gói).
2. **`HwEncodeWorker::submit_owned` + `take_buffer`:** chuyển quyền sở hữu bộ đệm NV12 cho luồng
   nén, luồng nén trả lại bộ đệm qua kênh `recycle`; bỏ hẳn một lần chép 3,1 MB mỗi khung.
3. **Hàng đợi access unit 4 → 2 khung (~33 ms tối đa):** giảm độ trễ đệm khi máy phụ đuối; tràn
   vẫn bỏ cả hàng đợi và xin IDR như cũ.
4. **Socket riêng cho cổng con trỏ `port+1`:** `spawn_cursor_sender` tự bind một `UdpSocket`
   riêng (đệm gửi 4 MB) để gửi `TSC1` tới `ip:port+1`; bản dự phòng tới cổng hình vẫn đi socket
   cũ để tương thích. Gói con trỏ không còn chung đệm gửi với cụm gói hình.
5. **Chế độ hiển thị ở máy nhận (Cài đặt):** thêm `presentMode` — mặc định "Chống rách hình"
   (`Present(1)` như cũ); chọn "Độ trễ thấp nhất" thì `blit_and_present` dùng
   `Present(0, ALLOW_TEARING)` hiện khung ngay, bớt tới ~16,7 ms chờ nhịp quét, đánh đổi có thể
   rách hình khi chuyển động nhanh. API `/api/present-mode?value=immediate|vsync`; lưu vào
   `ts-settings` như các cài đặt khác. Không đổi mặc định để không tái diễn lỗi D049.
6. **Đo độ trễ phía máy nhận:** mỗi access unit mang mốc `Instant` lúc ghép đủ gói; luồng giải mã
   cộng dồn thời gian tới lúc giải mã xong và ghi log `do tre may nhan (ghep du goi -> giai ma
   xong): trung binh ... ms, gan nhat ... ms` mỗi 120 khung vào `TwinScreen-decode.log`. Số này
   chỉ đo hàng đợi + giải mã ở máy nhận, **không** gồm mạng và chưa gồm thời gian chờ vẽ
   (Present) — chưa phải độ trễ đầu-cuối.
7. Không đổi giao thức UDP (TSC1 25 byte, khung video giữ nguyên), không đổi điều kiện `TSAK`.
   Phiên bản 0.2.51.

**Kiểm chứng trong gate:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, toàn bộ test, `cargo build --release`, `check-exe` xanh (`TẤT CẢ XANH`). Chưa đo được
độ trễ thật giữa hai máy (không chạy được DDA/không truy cập được máy phụ từ máy dev).

**[CẦN NGƯỜI TEST]** trên máy chính + máy phụ (cả hai dùng v0.2.51):
1. Cập nhật cả hai máy lên v0.2.51; nhập đúng PIN đang hiện trên máy phụ (PIN đổi mỗi lần mở app).
2. Cảm nhận độ trễ con trỏ/phản hồi khi rê chuột, gõ phím, kéo cửa sổ so với v0.2.50; hình không
   giật/nháy/đứng, không tự nhảy cửa sổ.
3. Ở Cài đặt máy phụ, thử đổi "Chế độ hiển thị ở máy nhận" sang **"Độ trễ thấp nhất"** rồi bấm
   Lưu cài đặt: so độ trễ và xem có chấp nhận được rách hình khi cuộn/kéo nhanh không; nếu rách
   khó chịu thì quay lại "Chống rách hình".
4. Chọn "Chất lượng hình ảnh" = "Mượt hơn" (16 Mbps) nếu Wi-Fi yếu; nên dùng băng tần 5 GHz, tắt
   tiết kiệm điện cho card Wi-Fi, hoặc dây LAN nếu có.
5. Gửi lại `%TEMP%\TwinScreen-decode.log` ở máy phụ (tìm dòng `do tre may nhan ...`) và
   `%TEMP%\TwinScreen-encoder.log` ở máy chính để biết chặng nào còn chậm.

## D057 — Kết thúc phiên dứt khoát cả hai máy: sửa luồng gửi mạng treo khi Dừng, gửi tín hiệu `TSST` báo dừng, chống chồng phiên (v0.2.52)

**Hiện tượng người dùng báo:** các lượt kết nối bị đè lên nhau; bấm X (đóng cửa sổ) hoặc
"Dừng kết nối" ở một máy thì máy kia vẫn ở trạng thái đã kết nối / cửa sổ hình đứng im, phải tắt
hẳn cả hai ứng dụng mới kết nối lại được.

**Nguyên nhân tìm thấy trong mã:**
1. **Luồng gửi mạng treo vĩnh viễn khi dừng (máy chính):** sau vòng chụp, `run_net_send_capture`
   bỏ `pkt_q_tx` rồi `join` luồng `ts-send`, nhưng bản sao `pkt_tx_for_hw` (dùng trong closure
   `start_encoders`) vẫn còn sống nên kênh gói không bao giờ đóng; luồng `ts-send` đang chờ
   `for pkt in pkt_q_rx` mãi mãi (cờ huỷ chỉ được kiểm tra khi có gói mới). Kết quả: bấm Dừng ở
   máy chính thì luồng phiên không thoát, `SEND_RUNNING` vẫn bật, giao diện kẹt "Đang dừng…",
   phiên sau gọi `/api/send` bị `stop_and_wait` hết 5 giây và báo "Phiên gửi trước chưa dừng
   xong" → các lượt kết nối chồng lên nhau, buộc phải tắt ứng dụng.
2. **Không có tín hiệu báo dừng giữa hai máy:** máy phụ đóng cửa sổ hình (X/Esc) hay bấm Dừng chỉ
   dừng luồng nghe của nó; máy chính không hề biết, vẫn chụp/nén/gửi và báo "đã kết nối". Ngược
   lại máy chính bấm Dừng/đóng ứng dụng thì máy phụ không nhận được gì (`idle_seconds = 0`, không
   tự dừng), cửa sổ hình đứng im mãi.
3. **Giao diện có thể có nhiều vòng `pollSession` cùng chạy:** bấm Dừng không huỷ vòng theo dõi
   cũ; `stopSend` chỉ gửi lệnh dừng rồi trông chờ vòng cũ tự thấy trạng thái `stopped`. Nếu
   trạng thái không đổi (do nguyên nhân 1), nút kẹt và mọi lần bấm Kết nối bị chặn bởi
   `sessionActive/sessionBusy`.
4. **Trạng thái chỉ suy từ chữ:** `state_of` chỉ nhìn chuỗi `"ĐANG ..."`; luồng phiên chết bất
   thường (panic) để lại chuỗi cũ nên giao diện kẹt "Đang kết nối...".

**Quyết định:**
1. **Sửa luồng `ts-send`:** dùng `recv_timeout(50 ms)` và kiểm tra cờ huỷ mỗi vòng để thoát ngay
   cả khi không còn gói; lúc kết thúc phiên đặt `cancel = true`, bỏ hết bản sao `pkt_q_tx` /
   `pkt_tx_for_hw` trước khi `drop(hw_encoder)` và `join` luồng gửi. Bấm Dừng giờ thoát trong
   dưới ~0,2 giây.
2. **Tín hiệu dừng `TSST` (4 byte, UDP, cùng cổng hình):**
   - Máy nhận gửi `TSST` tới địa chỉ máy chính (nguồn gói hình) khi phiên nghe kết thúc vì bất kỳ
     lý do gì (bấm Dừng, đóng cửa sổ hình bằng X/Esc, lỗi). Máy chính nhận `TSST` ở luồng lắng
     nghe cổng điều khiển → bật cờ huỷ, dừng phiên gửi, báo "Máy nhận đã dừng kết nối...".
   - Máy chính gửi `TSST` (lặp 3 lần qua `StopNotice` tự Drop, kể cả đường lỗi `?`) khi phiên
     gửi kết thúc. Máy nhận nhận `TSST` trong vòng nhận UDP → kết thúc phiên, thả kênh hình để
     cửa sổ tự đóng, về trạng thái rảnh. Chỉ nhận `TSST` từ đúng IP máy chính đã gửi hình.
   - Không đổi giao thức gói hình/TSC1/TSC2/TSAK/TKRQ; `TSST` là gói điều khiển 4 byte tương tự
     `TSAK`/`TKRQ`.
3. **Thoát ứng dụng dứt khoát:** thêm `shutdown_sessions()` (bật cờ huỷ cả phiên gửi và phiên
   nghe, chờ tối đa 1,5 s mỗi phiên để kịp gửi `TSST`) và gọi khi cửa sổ native nhận
   `CloseRequested`, ở `/api/quit`, sau khi cửa sổ native đóng, và trước khi tiến trình cập nhật
   tự thoát. Đóng một máy giờ báo máy kia dừng theo, không còn treo "đã kết nối".
4. **Chống chồng phiên ở backend và giao diện:**
   - `state_of(text, connected, running)` dùng thêm cờ `SEND_RUNNING`/`LISTEN_RUNNING`: luồng
     phiên đã thoát thì trạng thái là `stopped` (kèm câu "Phiên gửi/nghe đã dừng.") dù chuỗi cũ
     còn "ĐANG ...".
   - Luồng phiên bọc `catch_unwind`, panic được đổi thành "XONG (lỗi): ..." và luôn cập nhật
     trạng thái.
   - Giao diện thêm `pollToken`: mỗi lượt kết nối có mã riêng, vòng theo dõi cũ tự thoát khi
     bấm Dừng hoặc lượt mới bắt đầu. `stopSend()` huỷ vòng cũ, giữ `sessionBusy` (không cho bấm
     Kết nối chồng), chờ backend về `idle/stopped/error` tối đa 8 giây rồi luôn đưa nút về
     "Kết nối" và báo trạng thái; nếu quá hạn mới báo chưa dừng hẳn.
5. Phiên bản 0.2.52. Không đổi mặc định hiển thị/con trỏ/giao thức video.

**Kiểm chứng trong gate:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, toàn bộ test (có thêm test `state_of_reports_stopped_when_session_not_running`),
`cargo build --release`, `check-exe` xanh (`TẤT CẢ XANH`). Chưa chạy được hai máy thật để kiểm
chứng `TSST`/Dừng hai phía.

**[CẦN NGƯỜI TEST]** trên máy chính + máy phụ (cả hai dùng v0.2.52):
1. Cập nhật cả hai máy lên v0.2.52; kết nối, nhập đúng PIN đang hiện trên máy phụ.
2. Bấm **Dừng kết nối** ở máy chính: nút phải trở lại "Kết nối" trong ~1 giây; cửa sổ hình ở
   máy phụ tự đóng, máy phụ báo đã dừng; bấm Kết nối lại ngay được, không cần tắt app.
3. Bấm **Dừng kết nối** ở máy phụ (hoặc nhấn Esc / đóng cửa sổ hình): máy chính tự dừng, báo
   "Máy nhận đã dừng kết nối...", nút về "Kết nối"; kết nối lại ngay được.
4. Kết nối rồi **đóng ứng dụng TwinScreen (nút X cửa sổ chính)** ở một máy: máy kia tự dừng phiên
   và về trạng thái rảnh, không treo "đã kết nối"/cửa sổ hình đứng im.
5. Thử bấm Kết nối → Dừng → Kết nối liên tiếp 3–5 lần ở cả hai phía: không có thông báo "Phiên
   gửi/nghe trước chưa dừng xong", không chồng hai phiên, không phải tắt app.
6. Nếu còn lỗi, gửi `%TEMP%\TwinScreen-encoder.log` (máy chính) và
   `%TEMP%\TwinScreen-decode.log` + `TwinScreen-display.log` (máy phụ), tìm các dòng `TSST`,
   `da dung ket noi`, `ket thuc nghe`.

## D058 — Không bao giờ lặng lẽ gửi màn hình chính khi màn hình ảo chập chờn; chọn chụp chặt + log phiên (v0.2.53)

**Hiện tượng người dùng báo:** "không gửi qua máy phụ, màn nó tự gửi ở chính máy chính
luôn, không kết nối được".

**Bằng chứng từ log thật trên máy chính (`%TEMP%\TwinScreen-capture.log`):**
- Hàm `DxgiCapture::new_inner(2)` (chế độ chụp màn hình ảo) ghi `default adapter outputs=2`
  (có màn hình ảo ở 1920,0) chỉ 211 lần, nhưng ghi `default adapter outputs=1` (chỉ còn màn
  hình chính 0,0) tới 1327 lần, kèm 26 lần `acquire access lost: The keyed mutex was
  abandoned (0x887A0026)` và nhiều lần `new_inner mode=0` (fallback `DxgiCapture::new()`).
- Nguyên nhân trong mã: `new_virtual_output()` tìm output có tọa độ khác (0,0); không thấy
  thì **lặng lẽ rơi về `outputs[0]` — màn hình chính**. Vòng thiết lập phiên gửi cũng coi
  kết quả rơi-về đó là thành công ngay lần đầu (không chờ màn hình ảo), và nhánh tạo lại
  capture giữa phiên dùng `new_virtual_output().or_else(|_| DxgiCapture::new())`. Vì vậy mỗi
  khi màn hình ảo MttVDD tạm ngắt (topology đổi do driver/màn hình ảo nạp lại), máy chính
  chụp và gửi chính màn hình của nó sang máy phụ thay vì màn hình mở rộng.

**Quyết định:**
1. `DxgiCapture::new_virtual_output()` (mode 2) **không còn fallback về màn hình chính**:
   không có output phụ đang gắn (tọa độ khác 0,0) thì trả lỗi `TS-CAP-003 chưa thấy màn
   hình ảo đang mở rộng`. Tách điều kiện thành hàm thuần `is_virtual_output_coords` có test
   `virtual_output_selection_never_picks_primary`.
2. Phiên gửi có cờ `capturing_virtual`:
   - Khi driver MttVDD mở được (`driver_ready`), chỉ chấp nhận capture màn hình ảo; chờ tối
     đa 40 × 150 ms = 6 giây (giữa chừng thử `apply_extend_topology` lại nếu mới có 1 màn
     hình). Hết thời gian mà vẫn không thấy màn hình ảo thì kết thúc phiên với lỗi rõ ràng
     ("Không thấy màn hình ảo sau khi bật driver...") thay vì gửi nhầm màn hình chính.
   - Chỉ khi driver không mở được pipe (chưa cài/không có driver) mới chấp nhận gửi màn
     hình chính, và ghi rõ trong log.
   - Khi mất quyền chụp giữa phiên (`TS-CAP-008`) mà phiên đang chụp màn hình ảo: chỉ thử
     lại `new_virtual_output()`, chờ màn hình ảo trở lại (backoff tối đa 400 ms, thử bật lại
     Extend nếu số màn hình gắn < 2), **không rơi về `DxgiCapture::new()`**; log
     `man hinh ao chua san sang ... - cho, khong chup man hinh chinh`.
3. Ghi log chẩn đoán phiên rõ ràng (log đang được ghi nối nhiều ngày nên trước đây khó biết
   dòng nào của phiên nào): đầu phiên `=== bat dau phien gui toi <target> (TwinScreen vX) ===`,
   dòng `chup man hinh ao/man hinh chinh tai (x,y) WxH`, dòng tạo lại capture kèm tọa độ
   `(nox,noy)`, cuối phiên `=== ket thuc phien gui ... sent_frames=... ===`.
4. Phiên bản 0.2.53. Không đổi giao thức UDP/PIN/con trỏ/giải mã.

**Kiểm chứng trong gate:** thêm test `virtual_output_selection_never_picks_primary`; `cargo
fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`,
`cargo build --release`, `check-exe` đều xanh (`TẤT CẢ XANH`). Chưa tự kiểm chứng được hai máy.

**[CẦN NGƯỜI TEST]** trên máy chính + máy phụ (cả hai dùng v0.2.53):
1. Cập nhật cả hai máy lên v0.2.53, trên máy phụ bấm Kết nối (vai trò Máy phụ) trước, rồi trên
   máy chính nhập đúng IP máy phụ và đúng PIN đang hiện ở máy phụ, bấm Kết nối.
2. Kéo một cửa sổ sang màn hình mở rộng (màn hình ảo trên máy chính); cửa sổ hình ở máy phụ phải
   thấy đúng màn hình mở rộng đó, không phải màn hình chính của máy chính.
3. Nếu báo lỗi "Không thấy màn hình ảo sau khi bật driver": kiểm tra driver MttVDD còn hoạt động
   không, nhấn Win+P chọn Extend rồi thử lại; gửi `%TEMP%\TwinScreen-capture.log` (máy chính) và
   `%TEMP%\TwinScreen-encoder.log` (máy chính, tìm dòng `=== bat dau phien gui`).
4. Nếu máy chính báo "đã nhận gói và xin IDR nhưng chưa xác nhận vẽ được hình" hoặc "chưa nhận
   xác nhận từ máy phụ": gửi `%TEMP%\TwinScreen-decode.log`, `TwinScreen-display.log` và
   `TwinScreen-app.log` từ máy phụ (quan trọng nhất là các dòng `bat dau nghe UDP`, `bo giai ma`,
   `chan doan:`, `ket thuc nghe`) và kiểm tra trên máy phụ đã bấm Kết nối vai trò Máy phụ chưa,
   cổng hai máy cùng 9999, tường hồ sơ cho phép UDP 9999+10000.

## D059 — Nhận diện IDR từ bitstream thay vì tin `CleanPoint` của MFT: sửa kẹt TKRQ vô hạn, máy phụ không vẽ được hình (v0.2.54)

**Hiện tượng người dùng báo (ảnh chụp UI máy chính v0.2.53):** "ĐANG GỬI tới
192.168.1.170:9999... máy phụ 192.168.1.170:9999 đã nhận gói và xin IDR nhưng chưa xác nhận
vẽ được hình" — vẫn không kết nối được.

**Bằng chứng từ log thật:**
- `TwinScreen-encoder.log` (v0.2.53) ghi đúng `chup man hinh ao tai (1920,0) 1920x1080` (lỗi
  chụp nhầm màn hình chính ở D058 đã hết), nhưng sau `=== bat dau phien gui` chỉ có các dòng
  `may nhan 192.168.1.170:9999 xin IDR (TKRQ)` lặp lại mỗi ~250 ms và
  `... da gui TKRQ nhung chua co TSAK sau 8s`, không có `da xac nhan (TSAK)`.
- `TKRQ` được máy nhận gửi khi cờ `need_keyframe` bật (hàng đợi giải mã tràn) và lặp lại mỗi
  250 ms cho tới khi nhận được khung có cờ `keyframe`. Cờ này lấy từ `UDP_FLAG_KEYFRAME` mà
  máy chính đặt theo `pkt.meta.keyframe`.
- Trong `HwH264Encoder::take_output_from_transform`, `meta.keyframe` bị **ghi đè** bằng
  `MFSampleExtension_CleanPoint` của mẫu đầu ra (`meta.keyframe = clean != 0`) mà không kiểm
  tra NAL trong bitstream. Driver QuickSync/NVENC có thể không gắn `CleanPoint` (hoặc bằng 0),
  nên khung IDR thật bị gắn cờ `keyframe = false` và máy nhận đang chờ IDR bỏ qua mọi khung,
  kẹt TKRQ vô hạn, không giải mã → không vẽ khung đầu → không gửi `TSAK`.
- `MfH264Encoder` phần mềm cũng chỉ dựa vào `frame.meta.keyframe`, không tự nhận IDR từ
  bitstream.

**Quyết định:**
1. Thêm hàm thuần `h264_contains_idr(bytes)` trong `crates/platform/src/encode.rs` (re-export
   từ `twinscreen_platform`): quét NAL type 5 trong bitstream Annex B (`00 00 01` /
   `00 00 00 01`), dự phòng AVCC (độ dài 4 byte). Có 2 unit test: `detects_annex_b_idr_and_ignores_non_idr`,
   `detects_avcc_idr`.
2. `HwH264Encoder::take_output_from_transform`: giữ `CleanPoint` nhưng nếu `h264_contains_idr`
   thấy IDR thì đặt `meta.keyframe = true`. `MfH264Encoder::encode`: nếu bitstream có IDR thì
   đặt `keyframe = true` cho gói trả ra.
3. Máy nhận tự phòng vệ: trong vòng nhận chính, `keyframe = f.keyframe || h264_contains_idr(&f.payload)`
   — kể cả máy chính chạy bản cũ đánh dấu thiếu thì máy phụ vẫn thoát khỏi chờ IDR và giải mã
   tiếp.
4. Không đổi giao thức UDP/PIN/định dạng gói; không tăng độ trễ (chỉ quét vài chục byte NAL
   đầu khung khi có gói, rất nhẹ).

**Kiểm chứng trong gate:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo test --workspace`, `cargo build --release`, `check-exe` đều xanh (`TẤT CẢ
XANH`). Chưa tự kiểm chứng được hai máy.

**[CẦN NGƯỜI TEST]** trên máy chính + máy phụ (cả hai dùng v0.2.54):
1. Cập nhật cả hai máy lên v0.2.54, máy phụ bấm Kết nối (Máy phụ) trước, máy chính nhập đúng
   IP + PIN đang hiện ở máy phụ, cùng cổng 9999.
2. Cửa sổ hình ở máy phụ phải hiện màn hình mở rộng (không phải màn hình chính), máy chính báo
   Kết nối thành công (nhận TSAK) trong vài giây.
3. Nếu vẫn lỗi, gửi `%TEMP%\TwinScreen-encoder.log` (máy chính) và
   `%TEMP%\TwinScreen-decode.log` + `TwinScreen-display.log` (máy phụ).

## D060 — Sửa mốc mặt UV trong `download_nv12` lấy nhầm `DepthPitch`: tiến trình nhận DXVA sập access violation ở khung đầu (v0.2.55)

**Hiện tượng người dùng báo (v0.2.54):** "vẫn không nhận được ở máy phụ và khi bấm kết nối
ở máy chính thì tự máy chính nhận luôn, máy phụ không thấy". Log máy chính xác nhận phiên
gửi tới `192.168.1.170:9999` đúng màn hình ảo `(1920,0)`, nhận `TKRQ` nhưng không có `TSAK`;
không có phiên nghe (cổng 9999) thật nào trên máy chính trong `TwinScreen-decode.log`, và
đường gửi/nghe trong UI + backend tách bạch theo radio vai trò — không có bằng chứng máy
chính tự mở phiên nhận khi bấm Kết nối ở vai trò máy gửi.

**Bằng chứng đo thật trên máy phát triển (loopback một máy, `--net-recv --low-latency` +
`--net-send 127.0.0.1:19999` bằng exe v0.2.54):**
- Tiến trình nhận DXVA chết với mã `0xC0000005` (access violation) ngay sau gói đầu;
  bằng bộ giải mã phần mềm của Windows thì cùng phiên loopback giải mã/vẽ được 102 khung
  và có `TSAK`.
- Cắm mốc ghi log tạm vào `MfDxvaDecoder` xác định điểm sập: sau `download Map done`
  (texture 1920x1088, row_pitch 1920, DepthPitch 3133440), chết trong vòng chép mặt UV.
- Nguyên nhân: `download_nv12` đặt `uv_offset = DepthPitch` khi đủ điều kiện. Nhưng
  `DepthPitch` là tổng kích thước cả mặt Y lẫn UV của cấp mip
  (1920*1088*3/2 = 3133440), không phải điểm bắt đầu mặt UV (phải là
  `row_pitch * chiều cao texture` = 1920*1088). Vòng chép UV đọc từ offset 3133440
  tới ~4,17 MB, tràn ra ngoài vùng bộ nhớ đã `Map` (~3,13 MB) → sập tiến trình.
  Test bench cũ không bắt được vì tiến trình test đọc tràn nhưng chưa chạm trang
  không hợp lệ (đã kiểm chứng bộ giải mã DXVA giải mã đúng 60/60 gói nhiễu 400 KB
  khi đọc trực tiếp — crash chỉ lộ khi chép UV trong tiến trình app).
- Hệ quả ở máy phụ: tiến trình nhận có thể chết/sập ngay khung đầu khi tải khung DXVA
  về RAM → không vẽ được hình, không gửi `TSAK`, máy chính kẹt ở "đã nhận gói, xin IDR
  nhưng chưa xác nhận vẽ được hình". Tuỳ driver/máy, vùng nhớ sau bản đồ có thể đọc
  được rác thay vì sập, nên biểu hiện có thể khác nhau giữa hai máy.

**Quyết định:**
1. Tách hàm thuần `nv12_uv_offset(row_pitch, texture_height) = row_pitch * texture_height`
   trong `crates/platform/src/decode.rs`, dùng làm mốc mặt UV; xoá nhánh rẽ `DepthPitch`.
   Thêm unit test `uv_offset_is_right_after_y_plane`.
2. `HwEncodeWorker`: khi `enc.submit` trả `Err`, nếu khung bị từ chối có
   `keyframe = true` thì giữ `force_idr_next = true` cho khung kế tiếp (trước đây
   `let _ = submit_keyframe;` làm mất yêu cầu IDR từ `TKRQ`).
3. Không đổi giao thức/PIN/cấu hình mặc định (DXVA vẫn mặc định, tự lùi phần mềm khi
   không ra khung như D055).

**Kiểm chứng:** loopback DXVA trên máy phát triển sau sửa: nhận 120 khung, giải mã 120,
đã vẽ 120, có `TSAK`, cả hai tiến trình thoát mã 0 (trước sửa: sập `0xC0000005`).
Loopback bằng bộ giải mã phần mềm vẫn chạy như trước. Gate
`tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`). Chưa tự kiểm chứng được hai máy thật.

**[CẦN NGƯỜI TEST]** trên máy chính + máy phụ (cả hai dùng v0.2.55):
1. Cập nhật cả hai máy lên v0.2.55. Máy phụ: chọn "Máy nhận (màn hình mở rộng)", bấm
   Kết nối trước, nhớ PIN đang hiện ở ô "Mã PIN của máy này" (đổi mỗi lần mở app).
2. Máy chính: chọn "Máy gửi (màn hình chính)" (radio nằm NGAY DƯỚI nút Kết nối — nếu
   đang chọn "Máy nhận" thì bấm Kết nối sẽ mở phiên nghe ngay trên máy chính, đúng
   hiện tượng "máy chính tự nhận"), nhập IP máy phụ + PIN của máy phụ, cổng 9999,
   tường lửa cho phép UDP 9999 và 10000 ở cả hai máy.
3. Cửa sổ hình ở máy phụ phải hiện màn hình mở rộng trong vài giây và máy chính báo
   "Kết nối thành công".
4. Nếu vẫn lỗi, gửi `%TEMP%\TwinScreen-decode.log` + `TwinScreen-display.log` +
   `TwinScreen-app.log` (máy phụ) và `TwinScreen-encoder.log` (máy chính).

## D061 — Phòng vệ đọc tràn trong `download_nv12`: texture lạ thì báo lỗi để tự lùi phần mềm, không đọc rác thành hình xanh (v0.2.56)

**Hiện tượng người dùng báo sau v0.2.55 (kèm ảnh chụp máy phụ):** máy phụ báo "kết nối
thành công" nhưng toàn màn hình xanh lá, không thấy hình. Tức là khung đã giải mã và vẽ
ra cửa sổ (có `TSAK`), nhưng màu sai ở mức toàn khung.

**Bằng chứng đo thật trên máy phát triển:**
- Test vòng màu đã biết trước: nén khung màu thuần (Y/U/V cố định) bằng bộ nén phần
  cứng, giải mã DXVA, đọc lại Y/U/V tại điểm ảnh giữa — đúng tuyệt đối cả 3 mẫu
  (80/90/200, 200/160/60, 128/128/128).
- Loopback đầy đủ ngay trên máy phát triển (gửi từ màn hình ảo → DXVA → vẽ GPU),
  chụp trực tiếp nội dung cửa sổ hình bằng `PrintWindow`: hình nền Windows hiện đúng
  sắc xanh dương chuẩn, không xanh lá. Tức chuỗi gửi→giải mã→vẽ đúng trên máy này.
- Test GPU đổi màu NV12→BGRA trong gate (`gpu_nv12_convert_produces_expected_colors`)
  xanh trên máy này.
- Máy phụ (Dell Vostro 3520) không truy cập được từ máy phát triển (HTTP 17890
  timeout, ping không hồi lúc kiểm tra), nên chưa xác định được nó đang chạy bản nào
  và layout texture/DXVA của nó ra sao. Khả năng còn lại: (a) máy phụ chưa lên
  v0.2.55 — bản cũ đọc UV từ `DepthPitch` ra vùng nhớ rác vẫn "vẽ" được và báo thành
  công nhưng hình xanh; (b) driver DXVA ở máy phụ trả texture/pitch khác chuẩn.

**Quyết định:**
1. `download_nv12` (`crates/platform/src/decode.rs`): nếu texture không phải
   `DXGI_FORMAT_NV12` thì báo lỗi `TS-DEC-136` thay vì chép bậy theo NV12.
2. Trước vòng chép, kiểm tra byte cuối định đọc của mặt UV
   (`uv_offset + (vh/2 - 1) * row_pitch + vw`) phải `<= DepthPitch` (vùng đã `Map`);
   vượt thì `Unmap` và báo lỗi `TS-DEC-135`. Luồng nhận tự lùi về bộ giải mã phần mềm
   sau 20 lỗi liên tiếp (D055), thay vì hiển thị hình sai màu/sập tiến trình trên
   driver lạ.
3. Không đổi hành vi trên driver chuẩn (đã kiểm chứng loopback cho màu đúng).

**Kiểm chứng:** gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`); loopback DXVA
trên máy phát triển vẫn cho hình đúng màu. Chưa tự kiểm chứng được máy phụ.

**[CẦN NGƯỜI TEST]** (quan trọng — kiểm tra phiên bản trước):
1. Nhìn số phiên bản ở góc trên-trái cửa sổ TwinScreen trên máy phụ: phải là
   **v0.2.56**. Chưa phải thì cập nhật máy phụ trước khi kết luận (bản cũ hơn 0.2.55
   sẽ cho hình xanh đúng như ảnh đã gửi).
2. Cả hai máy v0.2.56, kết nối lại như D060. Nếu hình đúng màu thì xong.
3. Nếu máy phụ là v0.2.56 mà vẫn xanh: ở máy phụ đổi "Bộ giải mã ở máy nhận" sang
   "Bộ giải mã của Windows (phần mềm...)" rồi kết nối lại và cho biết màu đúng hay
   vẫn xanh (để tách lỗi DXVA-tải-texture khỏi lỗi vẽ GPU), kèm gửi
   `%TEMP%\TwinScreen-decode.log`, `TwinScreen-display.log`, `TwinScreen-app.log`
   từ máy phụ.

## D062 — `download_nv12` chép texture bằng `CopyResource` cả texture mảng của DXVA: staging toàn số 0 → màn hình xanh lá dù máy phụ đã v0.2.56 (v0.2.57)

**Hiện tượng người dùng báo sau v0.2.56 (ảnh chụp máy phụ):** máy phụ vẫn xanh toàn màn
dù đã báo "kết nối thành công".

**Bằng chứng đo thật (không phải suy đoán):**
- Máy phụ đang chạy **đúng v0.2.56**: `GET http://192.168.1.170:17890/api/version` trả
  `{"version":"0.2.56","exe_size":6037125}` trong lúc kiểm tra.
- Trạng thái phiên nghe của máy phụ (`GET /api/peer-status` trên cổng LAN 17890, ngay sau
  phiên vừa rồi): `XONG: Nghe UDP cổng 9999: packets=16076, reassembled=353, decoded=141,
  displayed=141, kết thúc: đã đóng cửa sổ hình`. Tức là máy phụ **giải mã và vẽ được 141
  khung** (không phải chưa giải mã được), nhưng nội dung khung sai màu. Vì thế thông báo
  "kết nối thành công" là đúng theo nghĩa đã vẽ khung, còn hình là xanh.
- Log máy chính (`TwinScreen-encoder.log`, phiên tới 192.168.1.170:9999): có
  `da xac nhan (TSAK) - ket noi thanh cong` lúc đầu, sau đó `TKRQ` lặp lại mỗi ~250 ms tới
  hết phiên (hàng đợi giải mã tràn vì máy phụ xử lý không kịp), kết thúc `sent_frames=626`.
- NV12 toàn số 0 (Y=0, U=0, V=0) khi đổi sang RGB cho đúng **màu xanh lá** (xanh lục), đúng
  ảnh người dùng gửi. Bộ giải mã DXVA (Media Foundation) cấp khung ra dưới dạng
  `Texture2DArray` (nhiều lát cho DPB) và ghi rõ lát chứa ảnh qua
  `IMFDXGIBuffer::GetSubresourceIndex`, nhưng `download_nv12` lại gọi
  `CopyResource(staging_2D, tex_mang)` — không hợp lệ khi ArraySize > 1: driver bỏ qua,
  staging giữ nguyên toàn 0. Giải mã vẫn trả `Ok` nên "decoded=141, displayed=141" mà hình
  xanh; không kích hoạt đường lùi phần mềm (chỉ lùi khi có lỗi hoặc không có khung ra).
- **Tái hiện đúng cơ chế ngay trên máy phát triển** bằng D3D11 thật: tạo texture NV12 mảng
  2 lát (lát 0 Y=40/U=V=16, lát 1 Y=200/U=64/V=240), chép bằng `CopyResource` sang texture
  staging 2D mới → đọc lại được **Y=0, UV=0** (toàn số 0). Cùng dữ liệu đó, chép lát 1 bằng
  `CopySubresourceRegion` → đọc đúng **Y=200, UV=(64,240)**. Test này nằm trong gate.
- Vì sao loopback trên máy này trước đây vẫn đúng màu: texture ra của bộ giải mã DXVA trên
  máy này chỉ có 1 lát (ArraySize=1) nên `CopyResource` tình cờ hợp lệ; driver máy phụ trả
  nhiều lát nên lỗi lộ ra.

**Quyết định:**
1. `MfDxvaDecoder::download_nv12(&mut self, tex, subresource)`: thay `CopyResource` bằng
   `CopySubresourceRegion(staging, 0, 0, 0, 0, tex, subresource, None)`.
2. `drain_outputs`: lấy `subresource = IMFDXGIBuffer::GetSubresourceIndex()` của mẫu ra và
   truyền vào `download_nv12` (mặc định 0 nếu driver không có chỉ số).
3. Phòng vệ `TS-DEC-138`: sau khi chép, nếu toàn bộ NV12 (lấy mẫu cách 4096 byte) đều bằng 0
   thì coi là chép/giải mã hỏng, trả lỗi (kèm cỡ texture, ArraySize, subresource) để luồng
   nhận tự lùi về bộ giải mã phần mềm sau 20 lỗi liên tiếp — thay vì báo thành công với màn
   hình xanh. Ảnh thật không thể toàn 0 (kể cả đen dải giới hạn cũng có Y=16, UV=128).
4. Thêm test `copy_subresource_from_nv12_array_reads_selected_slice` chạy D3D11 thật, khẳng
   định đọc đúng lát được chỉ định của texture NV12 mảng (bỏ qua nếu máy không tạo được
   texture mảng NV12).
5. Không đổi giao thức UDP, PIN, cách chọn bộ giải mã hay đường vẽ GPU.

**Kiểm chứng:** gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, gồm test D3D11 mới); loopback
trên máy phát triển vẫn cho màu đúng. Chưa tự kiểm chứng được trên máy phụ.

**[CẦN NGƯỜI TEST]** (bắt buộc — máy phụ phải chạy v0.2.57):
1. Cập nhật **máy phụ** lên v0.2.57 (trong app bấm "Kiểm tra phiên bản" / cập nhật từ máy
   chính, hoặc tải `TwinScreen.exe` của release v0.2.57 rồi thay file đang chạy và mở lại app).
   Số phiên bản góc trên-trái cửa sổ TwinScreen ở máy phụ phải hiện **v0.2.57**.
2. Kết nối lại như trước (máy phụ chọn "Máy nhận" bấm Kết nối trước, máy chính chọn "Máy gửi"
   nhập IP + PIN đang hiện, cổng 9999). Hình ở máy phụ phải hiện đúng màn hình mở rộng
   (hình nền/cửa sổ), không còn xanh toàn màn.
3. Nếu vẫn xanh: gửi `%TEMP%\TwinScreen-decode.log` + `TwinScreen-display.log` từ máy phụ —
   log sẽ ghi rõ `loi giai ma #n: TS-DEC-138 ...` nếu vẫn chép ra khung toàn 0, hoặc
   `chuyen sang bo giai ma phan mem du phong` nếu đã tự lùi.

## D063 — Chống nghẽn hàng đợi/IDR, phản hồi thích nghi bitrate–fps, con trỏ trắng & to hơn, giữ máy thức khi im chuột (v0.2.58)

**Yêu cầu người dùng (sau v0.2.57):** làm mục 1 + 2 đã bàn (bỏ cơ chế xoá sạch hàng đợi
+ xin IDR liên tục; máy nhận báo ngược tình trạng để máy chính tự hạ/nâng bitrate, fps),
cùng: để im chuột thì màn hình không tự nhảy ra khỏi desktop; con trỏ to hơn chút nữa;
con trỏ chữ (I-beam) màu trắng không phải đen; tất cả con trỏ đều màu trắng.

**Nguyên nhân đo được trong log thật:** `TwinScreen-encoder.log` phiên thật có hàng trăm
dòng `may nhan ... xin IDR (TKRQ)` — do phía nhận mỗi lần hàng đợi giải mã đầy (2 khung) đã
`q.clear()` sạch rồi bật `need_keyframe`, vòng nhận xin IDR mỗi 250 ms (4 lần/giây); máy gửi
cũng không giới hạn TKRQ. `TwinScreen-capture.log` còn nhiều lần `TS-CAP-008` keyed mutex
bị bỏ, tạo lại capture `mode=2`.

**Quyết định:**
1. **Hàng đợi giải mã phía nhận:** thêm `push_bounded_au` — hàng đợi đầy 2 access unit thì
   bỏ **khung cũ nhất** (`pop_front`) rồi vẫn nhận/giải mã tiếp, KHÔNG xoá cả hàng đợi và
   không dừng giải mã chờ IDR. Khi có khung bị bỏ thì đặt `need_keyframe` để sớm lành chuỗi
   tham chiếu H.264.
2. **Giới hạn `TKRQ`:** phía nhận chỉ gửi `TKRQ` tối đa **1 lần/giây**; phía gửi cũng chỉ
   nhận và ép IDR tối đa **1 lần/giây** (kể cả khi máy nhận bản cũ gửi dồn dập). Nhờ vậy
   không còn bão IDR làm nghẽn thêm.
3. **Phản hồi máy nhận (`TSFB`):** gói UDP 28 byte nhị phân nhỏ-endian do `twinscreen-netcore`
   định nghĩa (`crates/netcore/src/feedback.rs`, không gọi Windows API, có test): magic
   `TSFB`, phiên bản, mất gói (‰), số khung đang chờ giải mã, số access unit bị bỏ trong cửa
   sổ, số khung ghép được/giải mã được/vẽ được, fps vẽ ×10. Máy nhận gửi mỗi ~0,5 giây kể từ
   khi có video. Mất gói đo bằng `PacketLossWindow` dựa trên `frame_id/frag_index/frag_count`
   của từng gói video: bỏ gói trùng, khung còn bay ngang mép cửa sổ được giữ cho cửa sổ sau
   (không tính thiếu mảnh oan — phát hiện khi test loopback thấy mất gói giả 35–52‰).
4. **Điều tiết phía máy gửi:** `AdaptiveController` (thuần, test được): mất gói ≥ 20‰ hoặc
   có khung bị bỏ thì hạ bitrate 15% và fps 10% (sàn 45 fps, bitrate sàn 25% mức người dùng
   chọn, tối thiểu 1 Mbps); mất gói ≤ 5‰, không khung bỏ, hàng đợi ≤ 1 liên tục 1,5 giây
   thì nâng bitrate 10% và fps +5, không vượt mức cấu hình. Nhịp chụp thật = min(fps thích
   nghi, giới hạn quá tải máy chính 45 fps như cũ).
5. **Đổi bitrate lúc chạy không dựng lại bộ nén:** `set_mft_bitrate` dùng
   `ICodecAPI::SetValue(CODECAPI_AVEncCommonMeanBitRate)`; `MfH264Encoder::set_bitrate`,
   `HwH264Encoder::set_bitrate`; `HwEncodeWorker` mang `Arc<AtomicU32>` bitrate và vòng nén
   phần cứng áp khi giá trị đổi (không tạo IDR/nháy thêm). Khi `set_bitrate` lỗi thì bỏ qua,
   phiên vẫn chạy.
6. **Con trỏ trắng:** thêm `whiten_cursor_bgra` — mọi điểm ảnh có alpha > 0 được tô RGB
   trắng (255,255,255), giữ nguyên alpha (mép mượt), điểm trong suốt đặt RGB 0. Áp sau khi
   `extract_cursor_image` dựng xong alpha (cả con trỏ có alpha lẫn con trỏ dựng từ mặt nạ
   AND), nên I-beam và mọi shape đều trắng, không còn hình chữ nhật đen. Hàm `luminance` cũ
   bỏ. Có test đơn vị `cursor_white_keeps_alpha_and_transparent_pixels_clear`.
7. **Con trỏ to hơn:** mặc định `CURSOR_ZOOM_PCT` 150 → **175** (1,75×, vẫn giới hạn
   1,0–3,0×); giao diện `index.html` mặc định `cursorZoomPct = 175` và hiển thị `1,75×`;
   test `cursor_zoom_is_clamped_and_default_is_larger` kiểm tra mặc định ≥ 1,7.
8. **Im chuột không tự nhảy khỏi desktop:** thêm `SessionAwakeGuard` gọi
   `SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)` suốt
   phiên gửi và phiên nhận, thả về `ES_CONTINUOUS` khi kết thúc — ngăn Windows tắt màn
   hình/khoá máy/screensaver khi để im chuột (nguyên nhân khả dĩ làm cửa sổ hình nổi ra khỏi
   desktop). Đây là **suy luận theo mã + API**, chưa tái hiện được hiện tượng gốc trên máy
   thật nên được đánh dấu cần người test; nếu hiện tượng vẫn còn, cần mô tả chính xác hơn
   (cửa sổ hình biến mất, bị đẩy xuống sau cửa sổ khác, hay nội dung đổi).
9. Thêm test: `bounded_au_queue_drops_oldest_and_never_clears_all`,
   `feedback_roundtrip_and_rejects_bad_packets`, `loss_window_counts_missing_and_ignores_duplicates`,
   `loss_window_keeps_boundary_frame_for_next_window`, `adaptive_lowers_on_loss_or_queue_drop_and_raises_when_calm`,
   `adaptive_never_goes_below_floor`.
10. Không đổi PIN, cổng, cách chọn bộ giải mã hay đường vẽ.

**Kiểm chứng:** gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, v0.2.58); loopback
`--net-recv --port 19999 --low-latency` + `--net-send --target 127.0.0.1:19999`: gửi 120
khung/915 gói, máy nhận `raw=1058; hop_le=915; ghep=120; giai_ma=119; da_ve=119`, log mới
có dòng `phan hoi may nhan ... mat_goi=0‰ ...` và `dieu tiet theo may nhan` đúng khi có
khung bị bỏ ban đầu rồi tự nâng lại. Chưa tự kiểm chứng được trên hai máy vật lý, chưa đo
độ trễ/fps thật, chưa xác nhận trực quan màu/cỡ con trỏ hay hiện tượng im chuột.

**[CẦN NGƯỜI TEST]** (bắt buộc — cập nhật **cả hai máy** lên v0.2.58, máy phụ trước đó có
thể còn 0.2.56):
1. Máy phụ: cập nhật lên v0.2.58 (kiểm tra số phiên bản trong app); máy chính cũng lên v0.2.58.
2. Kết nối lại, xác nhận hình không còn xanh, chạy vài phút: xem có còn bão `TKRQ`/đứng hình
   không; để im chuột một lúc (ít nhất bằng thời gian tắt màn hình đang cài) xem cửa sổ hình
   có còn nguyên trên desktop không.
3. Xem con trỏ mũi tên, con trỏ chữ (ô nhập liệu), bàn tay... đều trắng và to hơn mức cũ
   (mặc định 1,75×; có thể chỉnh trong Cài đặt).
4. Nếu còn lỗi: gửi `%TEMP%\TwinScreen-decode.log`, `TwinScreen-display.log`,
   `TwinScreen-encoder.log` (cả hai máy) để đối chiếu `mat_goi`, `hang_doi`, `bo`, `bitrate`.

## D064 — Con trỏ trắng có viền đen, hết giành quyền chuột giả, giảm tải polling, điều tiết theo khung mất sạch (v0.2.59)

**Bối cảnh:** người dùng test v0.2.58 phản hồi: con trỏ chỉ trắng không viền đen nên khó
nhìn trên nền sáng; con trỏ chữ I mất chân; hình giật lag nặng; trỏ chuột chạy lung tung,
không bám màn hình, phản hồi toàn trượt; thao tác chuột/phím ở chính máy chính cũng chậm
giật. Log thật máy chính (`TwinScreen-encoder.log`) tới 192.168.1.170 cho thấy `ghep` chỉ
17–29 khung/0,5 s (~35 fps) trong khi máy gửi gửi nhiều hơn, `dieu tiet` 106 lần (fps nâng
45→60 rồi hạ liên tục), có lúc `mat_goi` 73–377‰; `TwinScreen-capture.log` có 40 lần mất
quyền chụp và màn hình ảo đổi mode liên tục. Không có log máy phụ thật nên không phân biệt
được nút thắt giải mã/vẽ hay mất khung trên mạng.

**Thay đổi:**
1. **Viền đen con trỏ (máy nhận):** thay việc phóng BGRA nguyên bản bằng
   `render_cursor_white_outline(shape, scale)`: dựng mặt nạ alpha đã phóng, ruột trắng cho
   mọi pixel alpha>0, giãn nở alpha bán kính ~1 px gốc (1–3 px sau phóng) làm **viền đen**
   bao quanh (kể cả chân chữ I/mũi tên), nới ảnh thêm `r` mỗi phía và dời điểm nóng theo
   `r`; alpha mép được trộn đúng (trắng phủ trên đen). `build_cursor` dùng ảnh này.
2. **Con trỏ đơn sắc (I-beam kiểu AND/XOR):** `extract_cursor_image` thêm nhánh khi
   `hbmColor` rỗng: đọc `hbmMask` cao gấp đôi (nửa trên AND, nửa dưới XOR), dựng alpha từ
   cả hai nửa thay vì trả None — trước đây các con trỏ này bị mất hình. Vẫn tô trắng qua
   `whiten_cursor_bgra` rồi thêm viền đen ở máy nhận.
3. **Hết giành quyền chuột giả:** `CursorMode` thêm ngưỡng `CURSOR_JITTER_PX = 3`
   (Manhattan): `local_sample` chỉ nhường quyền khi con trỏ thật lệch >3 px khỏi vị trí
   ta đặt; `remote_target` so khớp `pending` với dung sai 3 px khi trả quyền, còn đích mới
   từ máy chính vẫn áp ngay để trượt mượt (chỉ bỏ qua khi trùng đúng vị trí cũ). Trước
   đây lệch 1 px do `SetCursorPos`/DPI làm tròn cũng kích hoạt nhường quyền → `TSIN` về
   máy chính → `SetCursorPos`+`SendInput` → `TSC1` trở lại, vòng phản hồi hai máy làm con
   trỏ chạy lung tung và nhiễu cả bàn phím/chuột máy chính.
4. **Giảm tải polling/đường nóng:** máy chính `spawn_cursor_sender` và máy nhận
   `spawn_input_thread`/`spawn_cursor_thread` lấy mẫu mỗi 2 ms (500 Hz) thay 1 ms, vẫn đủ
   cho màn 60–144 Hz; máy chính khi con trỏ ra ngoài vùng chia sẻ gửi cố định
   `(0,0,vis=false)` thay toạ độ kẹp mép (không đẻ gói TSC1 theo cử động chuột ở màn hình
   chính); vẫn gửi cả cổng con trỏ riêng lẫn cổng hình để tương thích bản cũ.
5. **Điều tiết ổn định hơn:** `AdaptiveController::on_feedback_rate` nhận thêm tốc độ gửi
   thật (`sent_fps`): nếu gửi > nhận ×1,2 + 2 (mất cả khung dù `loss_permille` = 0‰) thì
   coi như mất gói và hạ; thời gian êm trước khi nâng 1,5 s → **2 s**; sàn fps 45 → **30**
   để máy nhận giải mã ~35 fps không bị tràn hàng đợi/xin IDR liên tục; nâng fps +3 thay vì
   +5. Máy gửi truyền `sent_fps` đo từ `sent_frames` mỗi khoảng phản hồi và ghi `gui=..fps
   nhan=.. khung` vào log `dieu tiet`.
6. **Log chẩn đoán máy nhận:** đo riêng thời gian `decode()` (kể cả tải khung GPU về CPU)
   và ghi `do tre may nhan (...): giai ma trung binh ... cao nhat ...` mỗi 120 khung để
   lần sau có log máy phụ là biết ngay nút thắt giải mã hay vẽ.
7. Test thêm/cập nhật: `cursor_mode_ignores_jitter_and_hands_control_only_on_real_move`,
   `cursor_render_has_white_fill_black_outline_and_shifted_hotspot`,
   `whole_frame_loss_lowers_even_when_fragment_loss_is_zero`; cập nhật
   `cursor_mode_yields_to_local_user_and_holds_drag`, `cursor_icon_keeps_transparency`
   (nền xám, kiểm cả ruột trắng lẫn viền đen), `adaptive_lowers_on_loss_or_queue_drop_and_raises_when_calm`.
8. Không đổi giao thức (TSC1/TSC2/TSIN/TSFB/TKRQ/TSAK giữ nguyên định dạng), không đổi PIN,
   cổng, bộ giải mã hay đường vẽ.

**Kiểm chứng:** gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, v0.2.59);
`cargo test -p twinscreen-netcore`: 27 passed; `cargo test -p twinscreen-app`: 26 passed
(8 ignored). Loopback `--net-recv --port 19999 --low-latency` + `--net-send --target
127.0.0.1:19999` (1920×1080, DXVA): máy gửi `sent_frames=120, sent_packets=1735`; máy nhận
`raw=1866; hop_le=1735; sai_khoa=0; sai_dinh_dang=0; ghep=120; giai_ma=119; da_ve=119`;
phản hồi ổn định `mat_goi=0‰ hang_doi=0 bo=0 ghep=22 giai_ma=22 ve=22 fps=42.0`. Đây là
loopback một máy, **không** thay thế đo hai máy vật lý/WiFi; chưa tự kiểm chứng được con
trỏ viền đen/I-beam trên máy phụ, hiện tượng chạy lung tung, độ mượt hay tải máy chính.

**[CẦN NGƯỜI TEST]** (bắt buộc — cập nhật **cả hai máy** lên v0.2.59, kiểm tra số phiên
bản trong app):
1. Con trỏ trên máy phụ: mũi tên/bàn tay/chữ I đều trắng có **viền đen rõ**; chữ I trong
   ô nhập liệu thấy đủ chân; kiểm tra cả trên nền trắng và nền đen.
2. Rê chuột từ máy chính sang màn hình phụ: con trỏ có bám đúng chỗ, còn chạy lung tung
   hay không; thao tác chuột/phím tại máy chính còn chậm/giật không.
3. Độ mượt: xem còn giật lag nặng như trước không; nếu còn, gửi log **cả hai máy**:
   `%TEMP%\TwinScreen-decode.log`, `TwinScreen-display.log`, `TwinScreen-capture.log`,
   `TwinScreen-encoder.log`, `TwinScreen-input.log` (máy phụ lấy ở user Windows đang chạy
   app) và mô tả rõ đang rê chuột ở máy nào, vào vùng nào.

## D065 — Một con trỏ gốc của Windows (bỏ dựng lại/zoom/tô viền), giảm trễ hiển thị, điều tiết không tụt oan, giao diện mới (v0.2.60)

1. **Nguyên nhân “2 con trỏ” (theo ảnh người dùng gửi và mã v0.2.59):** máy nhận tự dựng
   `HCURSOR` từ ảnh `TSC2` (`render_cursor_white_outline` phóng 175% + tô trắng + viền đen)
   rồi `SetCursor` hình đó; cạnh đó Windows vẫn vẽ con trỏ gốc của chính nó (hình chuẩn,
   đúng cỡ). Hai hình lệch nhau/hình dạng khác nhau lộ thành hai con trỏ, con tự dựng lại
   xấu và to hơn. Đã đo lại bằng test chẩn đoán DDA (màn hình ảo và màn hình chính, con
   trỏ thật nằm trong vùng chụp, nền trắng đổi màu liên tục): **khung DDA không chứa sẵn
   con trỏ** (vùng quanh con trỏ đúng một màu nền), nên nguồn lỗi nằm ở phía máy nhận tự vẽ.
2. **Quyết định dứt khoát:** máy nhận KHÔNG dựng lại `HCURSOR` từ `TSC2`, không tô trắng,
   không phóng to, không cache `NativeCursor` (bỏ `render_cursor_scaled`/`build_cursor`/
   `NativeCursor`, `CURRENT_CURSOR`, `whiten_cursor_bgra`). Lớp cửa sổ hình dùng con trỏ
   mặc định của Windows (`IDC_ARROW`), `WM_SETCURSOR` để `DefWindowProc` xử lý; máy chính
   báo ẩn con trỏ (`TSC1 vis=false`) thì `SetCursor(NULL)`, hiện lại thì `SetCursor(arrow)`.
   Vị trí vẫn do luồng con trỏ riêng `SetCursorPos` theo `TSC1`; `CursorMode` giữ nguyên cơ
   chế nhường quyền cho chuột máy nhận (đã debounce 2 mẫu lệch >3 px từ v0.2.59).
   Gói `TSC2` vẫn nhận/ghép để tương thích bản cũ nhưng không dùng để vẽ; `/api/cursor-zoom`
   vẫn nhận giá trị để tương thích nhưng không còn tác dụng (UI ghi rõ dùng con trỏ gốc).
3. **Sửa toạ độ con trỏ DDA:** `DXGI_OUTDUPL_POINTER_POSITION.Position` là toạ độ tương đối
   so với output; bỏ phép trừ `origin_x/origin_y` (trước đây ra số âm trên màn hình ảo).
4. **Giảm trễ hiển thị:** chế độ trình chiếu mặc định chuyển sang `immediate`
   (`Present(0, ALLOW_TEARING)`, bớt tới ~16,7 ms chờ nhịp quét) — vẫn đổi lại được
   “Chống rách hình” trong Cài đặt; UI mặc định chọn ô “Độ trễ thấp nhất”. `AU_QUEUE_MAX`
   tăng 2 → 3 để khung mới không bị bỏ khi giải mã bận một nhịp ngắn.
5. **Điều tiết không kéo tụt oan:** sàn bitrate 50% mức gốc theo chất lượng (smooth 8 Mbps,
   balanced 12 Mbps, sharp 18 Mbps); hạ do mất gói nhẹ yêu cầu 2 phản hồi liên tiếp
   (`high_streak`), chỉ hạ ngay khi nặng (`loss ≥80‰` hoặc `queue_drops ≥ 3`), dung sai
   `sent > recv_fps*1.35 + 3`; nhánh tăng yêu cầu mẫu không xấu. Không còn bị một lần tràn
   hàng đợi khởi động kéo tụt từ 24 Mbps xuống ~6,4 Mbps.
6. **Tối ưu nhỏ:** luồng nhập máy nhận gộp còn một lần `GetCursorPos`/`WindowFromPoint` và
   đọc 3 nút trong cùng khoá `CURSOR_MODE`; luồng gửi `TSC1` bỏ `sleep(2ms)` ở đầu vòng
   (ngủ cuối vòng, nhánh lỗi vẫn tự ngủ); `extract_cursor_image` giữ nguyên RGB/alpha gốc
   (không tô trắng), nhánh đơn sắc AND/XOR dựng đúng đen/trắng/trong suốt.
7. **Giao diện (`ui/index.html`):** làm mới bảng màu/nền, sidebar gradient + viền phải,
   thẻ trắng bo 16 px có viền + bóng mềm, nút chính gradient, focus ring thống nhất, log
   nền tối, chuyển panel có hiệu ứng nhẹ; cập nhật version hiển thị v0.2.60; mục con trỏ
   thay nút zoom bằng ghi chú “dùng con trỏ gốc của Windows”; mặc định hiển thị “Độ trễ
   thấp nhất”. Giữ nguyên ID/JS, tiếng Việt có dấu, grid 2 cột, không banner/hamburger.
8. **Đo thật (loopback một máy, 1920×1080, DXVA, `--low-latency`):** máy gửi
   `sent_frames=120, sent_packets=1781`; máy nhận `raw=1875; hop_le=1781; sai_khoa=0;
   sai_dinh_dang=0; ghep=120; giai_ma=120; da_ve=120`; “do tre may nhan” trung bình 5,7 ms,
   gần nhất 4,0 ms; giải mã trung bình 5,3 ms, cao nhất 21,4 ms; phản hồi đầu phiên
   `mat_goi=0‰ hang_doi=0 bo=0`; **không có log `dieu tiet`** (không tụt bitrate oan),
   không có log bỏ khung/đòi IDR. Số packet cao hơn v0.2.59 (1781 so với 1449) phù hợp
   việc giữ bitrate cao thay vì bị kéo xuống.
9. Gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, v0.2.60); `cargo test --workspace`
   xanh (app 20 passed/8 ignored, netcore 28 passed, platform 11 passed/17 ignored).
   Giới hạn vật lý: không thể “độ trễ bằng 0” hay “100% giống máy chính” (luôn có thời gian
   chụp + nén + truyền WiFi + giải mã + quét màn hình, ước lượng tối thiểu vài chục ms).

**[CẦN NGƯỜI TEST]** (chưa tự kiểm chứng được hai máy/WiFi thật) — cập nhật **cả hai máy**
lên v0.2.60 (xem version trong app):
1. Máy phụ: chỉ còn **một** con trỏ, đúng cỡ gốc, không tô viền, không bị hai con lệch
   nhau (thử mũi tên/chữ I/bàn tay trên Chrome, ô nhập liệu, taskbar).
2. Rê chuột từ máy chính sang màn hình phụ: con trỏ bám đúng chỗ, không giật/nhảy; bấm,
   kéo cửa sổ, cuộn trang, gõ phím phản hồi đúng; con trỏ máy nhận tự rê vẫn nhường quyền
   và không giật về.
3. Độ mượt/độ nét khi xem video, cuộn trang, kéo cửa sổ; thử cả “Độ trễ thấp nhất” (mặc
   định) và “Chống rách hình”; nếu còn giật, gửi log **cả hai máy**:
   `%TEMP%\TwinScreen-decode.log`, `TwinScreen-display.log`, `TwinScreen-capture.log`,
   `TwinScreen-encoder.log`, `TwinScreen-input.log` (máy phụ lấy ở user Windows đang chạy
   app), kèm mô tả đang làm gì và máy phụ đang chạy bản nào.

## D066 — Máy phụ hiển thị đúng kiểu con trỏ của máy chính (bàn tay/chữ I/mũi tên), nguyên màu, đúng cỡ, chỉ một con trỏ (v0.2.61)

1. **Bối cảnh:** v0.2.60 bỏ hẳn việc dựng `HCURSOR` từ ảnh `TSC2` nên máy phụ luôn chỉ
   hiện mũi tên chuẩn của Windows, không còn khớp kiểu con trỏ bên máy chính (bàn tay khi
   di chuột qua liên kết, chữ I trong ô nhập...).
2. **Cách làm:** dựng lại `HCURSOR` ở máy nhận từ ảnh con trỏ THẬT máy chính gửi qua
   `TSC2`, nhưng **nguyên màu/alpha gốc, đúng cỡ** (`scale = client_w / frame_w`, không
   nhân hệ số zoom, không tô trắng, không thêm viền, không giãn nét). Đây là đúng một
   `SetCursor` + `WM_SETCURSOR` trả về `CURRENT_CURSOR` (lớp đặt `hCursor = NULL` để
   Windows không vẽ thêm mũi tên mặc định đè lên). Máy chính ẩn con trỏ thì đặt
   `CURRENT_CURSOR = 0` / `SetCursor(NULL)`, hiện lại thì khôi phục hình đang dùng.
3. **Sửa hai lỗi làm con trỏ dựng lại bị sai hình:**
   - `extract_cursor_image` (máy chính): mặt nạ AND đọc bằng `GetDIBits` chiều cao dương
     (hàng dưới lên) nhưng lại duyệt theo hàng trên xuống khi dựng alpha cho con trỏ màu
     thiếu alpha (I-beam, một số con trỏ hệ thống) → mặt nạ bị lật dọc, hiện sai/cắt
     hình con trỏ. Đã lật hàng `h - 1 - y` cho cả vòng đếm và vòng dựng alpha.
   - `build_cursor` (máy nhận): mặt nạ AND trước đây tạo bằng `CreateBitmap` từ bộ đệm
     top-down (dễ lật hàng); nay tạo bằng `CreateDIBSection` 1bpp chiều cao âm (top-down,
     cùng thứ tự hàng với ảnh màu 32bpp) để khớp từng điểm ảnh.
4. **Kiểm chứng cục bộ:** test mới `cursor_render_keeps_original_colors_and_scales_hotspot`
   (hệ số 1,0 giống từng điểm ảnh, giữ màu/alpha, điểm nóng dời theo tỉ lệ) và
   `cursor_icon_keeps_transparency_and_original_color` (vùng trên/dưới con trỏ trong suốt,
   ruột giữ màu đỏ gốc — chứng minh mặt nạ không lật và không tô đè). Đã trích và dựng thử
   bằng GDI các con trỏ hệ thống thật `IDC_ARROW`, `IDC_HAND`, `IDC_IBEAM` rồi vẽ ra BMP
   xem bằng mắt: mũi tên/hand/chữ I hiện đúng hình, nền trong suốt, không có viền/không bị
   lật. Đây là kiểm chứng trên máy dev, **chưa** kiểm chứng qua hai máy/WiFi thật.
5. **Giao diện:** ghi chú mục con trỏ đổi thành “Máy phụ hiển thị đúng hình con trỏ đang
   ở máy chính (mũi tên, bàn tay, chữ I...), nguyên màu và đúng cỡ, chỉ một con trỏ duy
   nhất”; version v0.2.61. API `/api/cursor-zoom` vẫn nhận để tương thích nhưng không còn
   tác dụng (zoom luôn 100%).
6. **Đo thật (loopback một máy 1920×1080, DXVA, `--low-latency`):** máy gửi
   `sent_frames=120, sent_packets=1756`; máy nhận `raw=2078; hop_le=1756; sai_khoa=0;
   sai_dinh_dang=0; ghep=120; giai_ma=120; da_ve=120`; độ trễ máy nhận trung bình 7,5 ms,
   gần nhất 6,6 ms; giải mã trung bình 6,7 ms, cao nhất 29,3 ms; phản hồi
   `mat_goi=0‰ hang_doi=0 bo=0`; không có log `dieu tiet`, không bỏ khung/đòi IDR.
7. Gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, v0.2.61); `cargo test --workspace`
   xanh (app 22 passed/8 ignored, netcore 28, platform 11/17 ignored).

**[CẦN NGƯỜI TEST]** (chưa tự kiểm chứng hai máy thật) — cập nhật **cả hai máy** lên
v0.2.61 rồi kiểm:
1. Đưa chuột qua liên kết (bàn tay), ô nhập chữ (chữ I), nút/vùng thường (mũi tên) trên
   máy chính → máy phụ đổi đúng cùng kiểu, không còn luôn là mũi tên; chỉ có MỘT con trỏ,
   không chồng/lệch, không bị ô đen bao quanh.
2. Kích thước con trỏ ở máy phụ đúng cỡ gốc (không còn to 1,75×).
3. Khi máy chính ẩn con trỏ (gõ phím, xem video toàn màn hình) thì máy phụ ẩn theo; hiện
   lại khi máy chính hiện.
4. Rê chuột/bấm/kéo/cuộn/gõ phím vẫn phản hồi đúng, con trỏ không giật/nhảy. Nếu lỗi gửi
   log cả hai máy ở `%TEMP%` (`TwinScreen-capture.log`, `TwinScreen-encoder.log`,
   `TwinScreen-decode.log`, `TwinScreen-display.log`, `TwinScreen-input.log`) kèm mô tả
   đang làm gì và version hai máy.

## D067 — v0.2.62: con trỏ máy phụ đúng kích thước hiển thị và đúng màu như máy chính

1. **Đính chính D041 (nguyên nhân gốc):** `GetCursorInfo`/`CopyIcon`/`GetIconInfo` +
   `GetDIBits` chỉ trả bitmap gốc 32×32 không màu (ví dụ `aero_arrow.cur`). Trên máy
   chính đang bật con trỏ lớn (`HKCU\Control Panel\Cursors\CursorBaseSize = 80`,
   `Accessibility\CursorSize = 4`, DPI 96 → hiển thị thật 80 px) và màu con trỏ tùy chỉnh
   (`Accessibility\CursorColor = 0x0000BFFF`, dạng COLORREF `0x00BBGGRR`). Windows tự
   phóng và tô màu lúc hiển thị, nên ảnh 32×32 gửi sang máy phụ bị nhỏ và mất màu.
2. **Đo lại trên máy dev:** DXGI Desktop Duplication `GetFramePointerShape` trả shape
   80×80 (nội dung 32×48) và `DrawIconEx` với handle hệ thống ở `cx=cy=80` cũng ra
   đúng vùng 32×48 — khớp cỡ hiển thị thật. Ảnh chụp màn hình bằng
   Windows.Graphics.Capture (diag tạm, đã gỡ) xác nhận bbox con trỏ 32×48 tại cỡ 80.
   Con trỏ tùy chỉnh 48×48 do app tạo được DDA trả lại đúng 48×48 (Windows không tự
   phóng thêm HCURSOR của app), nên máy nhận chỉ cần dựng đúng ảnh đã phóng.
3. **Cách làm mới (`crates/app/src/main.rs`):**
   - `cursor_display_size()`: đọc `CursorBaseSize` (8..=512, thiếu thì `SM_CXCURSOR`)
     nhân DPI/96 → cỡ pixel thật đang hiển thị.
   - `render_cursor_on_color()`: vẽ `HCURSOR` bằng `DrawIconEx(DI_NORMAL)` ở cỡ thật lên
     hai nền đen và trắng; `derive_cursor_bgra()` suy alpha + màu thẳng BGRA chính xác
     (`A = 255 - (O_trang - O_den)`, `C = O_den * 255 / A`) — giữ khử răng cưa, viền,
     bóng đổ như Windows đang vẽ.
   - `cursor_custom_color()` + `apply_cursor_color()`: đọc `CursorColor` (bỏ qua
     0/trắng), tô phần sáng theo màu COLORREF, giữ viền tối và alpha.
   - Hotspot đổi theo tỉ lệ `scale_hotspot()`; ảnh 80×80 gửi qua `TSC2` (chia mảnh như
     cũ, không đổi giao thức). Máy nhận vẫn nhân `client_w / frame_w` như mọi hình khác
     nên con trỏ có cùng tỉ lệ với màn hình máy chính.
4. **Test:** thêm `cursor_color_tests` (suy màu/alpha từ hai nền, tô màu COLORREF giữ
   alpha, đổi hotspot); các test `cursor_render_*`/`cursor_icon_*` cũ vẫn xanh.
5. **Giao diện:** ghi chú mục con trỏ cập nhật đúng cỡ/màu; version v0.2.62.
6. **Chưa tự kiểm chứng được:** hình con trỏ thật trên máy phụ, cách Windows áp
   `CursorColor` lên HCURSOR app tạo và màu thực tế người dùng chọn (đang đọc theo
   COLORREF) — đánh dấu **[CẦN NGƯỜI TEST]**; nếu màu sai chỉ cần đổi cách giải mã
   `CursorColor` trong `apply_cursor_color`.

7. **Đo thật (loopback một máy 1920×1080, DXVA, `--low-latency`):** máy gửi
   `sent_frames=120, sent_packets=1757`; máy nhận `raw=2448; hop_le=1757; sai_khoa=0;
   sai_dinh_dang=0; ghep=120; giai_ma=120; da_ve=120`; độ trễ máy nhận trung bình
   5,8 ms, gần nhất 5,4 ms; giải mã trung bình 5,5 ms, cao nhất 22,7 ms; phản hồi
   `mat_goi=0‰ hang_doi=0 bo=0`; không có log `dieu tiet`. Gate
   `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, v0.2.62).

**[CẦN NGƯỜI TEST]** — cập nhật **cả hai máy** lên v0.2.62 rồi kiểm:
1. Con trỏ mũi tên/bàn tay/chữ I trên máy phụ to đúng cỡ như máy chính (máy chính
   đang đặt cỡ lớn) và đúng màu con trỏ đang thấy trên máy chính.
2. Khi thu nhỏ/phóng to cửa sổ hình, con trỏ vẫn đúng tỉ lệ; chỉ một con trỏ; ẩn/hiện
   theo máy chính.
3. Rê/bấm/kéo/cuộn/gõ phím vẫn phản hồi đúng. Nếu còn lệch, gửi ảnh chụp màn hình hai
   bên + log `%TEMP%\TwinScreen-*.log` cả hai máy kèm version.

## D068 — v0.2.63: giảm giật/trễ ở máy gửi và máy nhận, giảm tải polling vô ích

1. **Không hạ nhịp gửi oan khi chính màn hình đổi ít (`crates/app/src/main.rs`):**
   trước đây mỗi 2 giây, hễ `win_captured >= 20` mà nhịp gửi thực < 85% nhịp mục
   tiêu là hạ `load_fps_cap` 15% (sàn 45). Màn hình đổi tự nhiên 50 fps (video,
   con lăn) trong khi mục tiêu 60 fps cũng bị hạ xuống 45 → hình đang mượt bỗng
   giật. Tách logic thành hàm thuần `load_cap_decision()`: chỉ hạ khi **nhịp
   chụp thật** đạt ≥ 90% nhịp mục tiêu (màn hình thật sự có đủ khung mới) mà
   nhịp gửi vẫn < 85%; chỉ nâng khi cả nhịp chụp lẫn nhịp gửi ≥ 98% và bộ điều
   tiết mạng không đang ghì trần. Sàn vẫn 45 fps với mức chọn ≥ 60.
2. **Luồng nén phần cứng không còn thức 1000 lần/giây khi màn hình đứng yên
   (`crates/platform/src/encode.rs`):** thêm `HwH264Encoder::has_pending_output()`;
   luồng `HwEncodeWorker` gom khung mới nhất vào `pending` ở mọi vòng (kể cả lúc
   bộ nén chưa sẵn sàng nhận, nên khung gửi đi luôn mới nhất), và khi không còn
   khung chờ lẫn gói chưa trả thì `recv_timeout(20 ms)` thay vì `poll(1)` lặp.
   Bớt tranh CPU với luồng chụp/con trỏ/vẽ lúc màn hình tĩnh; lúc có khung vẫn
   `poll(1)` như cũ để không thêm trễ.
3. **Luồng con trỏ máy nhận ngủ thưa khi không có gói (`crates/app/src/display.rs`):**
   vẫn thức NGAY khi gói `TSC1` tới (`nudge_cursor`), nhưng hết hạn chờ tăng từ
   1 ms lên 8 ms. Trước đây mỗi giây thức ~1000 lần, gọi `GetCursorPos` +
   `WindowFromPoint` và khoá trạng thái dù chuột đứng yên; giờ ~125 lần/giây lúc
   rảnh, nhường CPU cho luồng vẽ/giải mã. Luồng nhập (phát hiện tay người dùng
   máy nhận) giữ nguyên nhịp 2 ms.
4. **Test:** thêm `load_cap_only_lowers_when_source_is_busy_but_send_lags`,
   `load_cap_raises_to_base_and_never_below_floor` (app 27 passed/8 ignored).
5. **Đo loopback một máy (127.0.0.1:9999, 1920×1080, DXVA):** gửi
   `sent_frames=120, sent_packets=976`; nhận `ghep=120; giai_ma=120; da_ve=120;
   sai_khoa=0; sai_dinh_dang=0`; độ trễ máy nhận (ghép đủ gói → giải mã xong)
   trung bình 8,3 ms, gần nhất 4,8 ms; giải mã trung bình 6,9 ms, cao nhất
   39,2 ms (máy dev đang chạy thêm việc, màn hình gần như tĩnh nên số này chỉ để
   tham khảo, không so trực tiếp với D067); phản hồi `mat_goi=0‰ hang_doi=0 bo=0`;
   không có log `dieu tiet`/`qua tai`. Gate `tools\build.ps1 -Release` xanh
   (`TẤT CẢ XANH`, v0.2.63).

**[CẦN NGƯỜI TEST]** — trên **hai máy** thật, cập nhật cả hai lên v0.2.63:
1. Kéo cửa sổ/thanh cuộn liên tục trên máy chính: hình máy phụ mượt, không còn
   khựng nhịp hay tự tụt xuống 45 fps khi nội dung chỉ đổi ~50 fps; không thấy
   log `may chinh qua tai` trong `%TEMP%\TwinScreen-encoder.log` khi máy chính
   không thực sự quá tải.
2. Con trỏ máy phụ vẫn bám sát khi rê nhanh/chậm, dừng lại đúng chỗ, không giật
   lùi; màu/alpha/đúng cỡ như D067.
3. Để yên màn hình (không thao tác) vài phút: hình không đứng, CPU máy phụ thấp
   hơn (Task Manager), phiên không tự ngắt.
4. Rê chuột qua lại giữa hai máy (nhường quyền): không giật qua lại, bấm/kéo
   chuột và gõ phím vẫn phản hồi đúng. Có vấn đề gửi log `%TEMP%\TwinScreen-*.log`
   cả hai máy kèm version.

## D069 — v0.2.64: con trỏ luôn trắng viền đen như máy chính; giảm độ trễ chuột/nhập khi máy bận (mở trình duyệt)

**Bối cảnh / yêu cầu người dùng:** sau v0.2.63 vẫn thấy máy phụ hơi trễ khi mở ứng dụng trình
duyệt và khi kéo chuột bị delay nhẹ; con trỏ ở máy phụ phải lấy từ chính máy chính, hiển thị
đúng màu trắng viền đen như các con trỏ trên máy chính.

**Nguyên nhân tìm thấy trong mã:**
1. `extract_cursor_image` tô lại phần sáng của ảnh con trỏ theo khóa `CursorColor` của Windows
   (`HKCU\Software\Microsoft\Accessibility\CursorColor`, máy dev đang là `0xbfff` → RGB gần trắng
   ngà). Với `CursorColor` khác trắng tinh, con trỏ máy phụ bị ngả màu thay vì trắng viền đen gốc.
2. Ba luồng chuột/nhập (gửi vị trí `TSC1` ở máy chính, nhận `TSC1` ở máy phụ, gửi/nhận nhập
   `TSIN` hai phía) chạy ưu tiên mặc định; khi máy chính bận GPU/CPU vừa mở trình duyệt, chúng
   bị xếp sau luồng chụp/nén/vẽ. Luồng gửi con trỏ còn gọi `GetCursorInfo` mỗi 2 ms kể cả khi
   con trỏ đứng yên; luồng nhập máy phụ gọi `WindowFromPoint` mỗi 2 ms; luồng con trỏ máy phụ
   dậy 8 ms/lần và gọi `GetCursorPos`+`WindowFromPoint` dù đích `TSC1` không đổi; vòng vẽ gọi
   `SetCursor` mỗi khung hình.
3. Log thật phiên LAN v0.2.62 (`192.168.1.170`): nhịp gửi và vẽ thực tế ~35 fps, `ghep = giai_ma
   = da_ve` từng cửa sổ 0,5 s (không mất gói, không tràn hàng đợi), tức nghẽn nằm ở nhịp nguồn
   cập nhật màn hình ảo, không phải bỏ khung trong app; chỉ có 1 lần mất quyền chụp trong cả
   phiên. Vì vậy đợt này không hứa tăng fps nguồn, chỉ cắt việc thừa và ưu tiên luồng chuột/nhập.

**Quyết định:**
1. **Bỏ tô màu con trỏ:** xóa `cursor_custom_color`/`apply_cursor_color`; `extract_cursor_image`
   giữ nguyên màu gốc của Windows (ruột trắng, viền đen, khử răng cưa). Test
   `derive_cursor_bgra_keeps_white_fill_and_black_outline` khẳng định trong suốt/đen/trắng đúng
   sau khi suy alpha; giữ test cũ `derive_cursor_bgra_recovers_color_and_alpha`.
2. **Ưu tiên luồng chuột/nhập:** thêm `boost_input_priority()` dùng
   `SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST)` cho luồng gửi `TSC1`, luồng
   nhận `TSC1` (cổng `port+1`), luồng nhận `TSIN` (máy chính), luồng gửi `TSIN` và luồng áp vị
   trí con trỏ (máy phụ). Các luồng này gần như luôn ngủ nên không chiếm CPU; không áp dụng cho
   luồng chụp/nén/giải mã/vẽ.
3. **Bớt gọi API thừa trên đường nóng:**
   - Gửi `TSC1`: chỉ gọi `GetCursorInfo` (ẩn/hiện + đổi hình) khi con trỏ vừa di chuyển, khi
     đứng yên thì dò thưa mỗi 16 ms; vị trí vẫn lấy mẫu mỗi 2 ms. Gói 25 byte dùng mảng trên
     stack thay `Vec` (không cấp phát mỗi gói).
   - Nhận/áp vị trí con trỏ: gói `TSC1` trùng đích khi đã áp, không có đích chờ/đích cũ và
     không trong thời gian nhường chuột thì bỏ qua `GetCursorPos`+`WindowFromPoint`; hết hạn
     chờ rảnh 8 ms → 20 ms (vẫn thức ngay theo `nudge_cursor`).
   - Luồng nhập máy phụ: nhớ kết quả `WindowFromPoint` theo (vùng cửa sổ, toạ độ, 50 ms) để con
     trỏ đứng yên khỏi dò lại mỗi vòng; chỉ tính `frac_bits` khi thật sự gửi gói.
   - Vòng vẽ máy phụ: chỉ `SetCursor` khi hình/ẩn-hiện đổi, đồng bộ lại mỗi 500 ms thay vì mỗi
     khung hình.
4. **Không đổi giao thức** (`TSC1`/`TSC2`/`TSIN`/`TSFB`) và không đổi hành vi nhường chuột
   D064–D068; giữ `LOCAL_LEASE = 150 ms`, `CURSOR_JITTER_PX = 3`, `LOCAL_TAKEOVER_SAMPLES = 2`.
5. **Kiểm chứng:** gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, v0.2.64; app 27 passed/8
   ignored, netcore 28, platform 11 passed/17 ignored). Loopback một máy (127.0.0.1:9999,
   1920×1080, DXVA, `--low-latency`): máy gửi `sent_frames=120, sent_packets=1620`; máy nhận
   `ghep=120; giai_ma=120; da_ve=120; sai_khoa=0; sai_dinh_dang=0`; độ trễ máy nhận (ghép đủ
   gói → giải mã xong) trung bình 6,6 ms, gần nhất 5,3 ms; giải mã trung bình 5,9 ms, cao nhất
   28,5 ms. Chưa đo được trên hai máy/WiFi thật; không hứa delay bằng 0, việc giảm trễ thật khi
   mở trình duyệt trên máy chính và cảm giác kéo chuột ở máy phụ là **[CẦN NGƯỜI TEST]**.

**[CẦN NGƯỜI TEST]** — cập nhật **cả hai máy** lên v0.2.64 rồi kiểm:
1. Con trỏ mũi tên/bàn tay/chữ I ở máy phụ đúng **trắng ruột, viền đen**, cùng cỡ, cùng kiểu
   như con trỏ trên máy chính, kể cả khi máy chính đặt màu con trỏ tùy chỉnh khác.
2. Mở Chrome/Edge/Cốc Cốc trên máy chính (lần đầu, nhiều tab) và kéo cửa sổ liên tục: hình máy
   phụ hồi nhanh, không đứng lâu; kéo chuột trên máy phụ ít/không còn trễ.
3. Kéo chuột nhanh/chậm, dừng lại đúng chỗ, bấm/kéo/thả/gõ phím và lăn chuột vẫn phản hồi
   đúng; nhường quyền qua lại giữa hai máy không giật.
4. So sánh CPU máy chính/máy phụ khi để yên (Task Manager) và xem log
   `%TEMP%\TwinScreen-encoder.log`, `TwinScreen-display.log` nếu có bất thường; gửi kèm
   version hai máy.

## D070 — v0.2.65: chặn trần nhịp gửi theo `target_fps` (hết gửi 120 fps làm nghẽn WiFi) và không kéo lùi con trỏ khi lease nhường chuột hết hạn

**Bối cảnh / phản hồi người dùng thật (v0.2.64, hai máy):** chuột máy phụ nhảy lung tung,
không bám vào màn hình; phản hồi/độ mượt kém.

**Bằng chứng từ log thật** (`%TEMP%\TwinScreen-encoder.log` máy chính, `TwinScreen-display.log`
máy nhận):
- Máy chính gửi tới ~120,9 fps dù màn hình chọn 60 Hz, `bo=14`; máy nhận chỉ ghép được 3–45
  khung mỗi 0,5 s (có lúc 0–8 khung).
- `PacketLossWindow` báo `mat_goi=0%`, `hang_doi=0` vì mất cả khung chứ không mất mảnh, chỉ
  `whole_frame_loss` (so `sent_fps` với `frames_ok`) bắt được → controller hạ/nâng bitrate–fps
  liên tục (24000→19200→…→24000, fps 60→54→57→60), nhiều `TKRQ` (37 lần trong phiên ngắn).

**Nguyên nhân trong mã:**
1. `run_net_send_capture` chỉ áp pacing `if target_fps < fps`; khi controller ở đúng `fps` gốc (60)
   thì không giới hạn nhịp, `AcquireNextFrame` trả khung nhanh hơn 60 Hz (màn hình ảo/cập nhật con
   trỏ) → gửi ~120 fps. Encoder đặt rate control theo bitrate/fps mục tiêu nhưng bị nạp gấp đôi số
   khung → bitrate thực/phát gói vượt xa mục tiêu, nghẽn WiFi, rớt cả khung.
2. Khi `target_fps < fps`, kiểu ngủ-trước-rồi-`AcquireNextFrame(16 ms)` gây chờ kép: ngủ tới hạn
   rồi lỡ nhịp khung kế tiếp → thực tế chỉ ~30–40 fps, controller càng tưởng mất khung.
3. `CursorMode::remote_target` (máy nhận): hết `LOCAL_LEASE = 150 ms` mà RTT/congestion > 150 ms
   thì nhánh cũ áp đích cũ của máy chính (`stale`/`applied`) hoặc so nhầm `pending` cũ, kéo con trỏ
   lùi về chuỗi vị trí đang bay → nhảy lung tung. Ngoài ra, đếm khung bị chặn nhịp vào
   `win_captured` sẽ làm `load_cap_decision` tưởng máy chính quá tải và hạ fps oan.

**Sửa:**
- Thêm `twinscreen_netcore::pacer::FramePacer` (thuần, có test): sau mỗi khung chụp, chỉ cho gửi
  nếu tới hạn `next_due`; khung tới quá sớm bị bỏ NGAY trước khi đọc NV12/nén/gửi; `next_due +=
  1/target_fps` (kẹp lại khi tụt hậu lâu để không dồn loạt). Dung sai 12% để nguồn 60 Hz không bị
  bỏ oan khi mục tiêu 54–60 fps. Bỏ hẳn đoạn ngủ trước `AcquireNextFrame`.
- `run_net_send_capture`: dùng `FramePacer` với `target_fps` cho MỌI trường hợp (kể cả khi bằng
  `fps` gốc); `win_captured` chỉ đếm khung thật sự được xử lý.
- `display.rs` (`CursorMode`): `LOCAL_LEASE` 150 → 400 ms; khi lease hết hạn mà máy chính chưa bám
  tới vị trí cuối người dùng máy nhận đã gửi thì chờ (`awaiting`) và bỏ qua mọi đích cũ đang bay,
  chỉ nhận điều khiển lại khi đích tới đúng nơi đã gửi (dung sai 3 px); chờ tối đa
  `LOCAL_AWAIT_MAX = 600 ms` rồi trả quyền để chuột không bị kẹt (máy chính kẹp mép/người dùng máy
  chính tự rê). Khi đang nhường quyền, so đích máy chính với vị trí thật `pt` thay vì `pending` cũ.
- Không đổi giao thức (`TSC1`/`TSC2`/`TSIN`/`TSFB`), không thêm dependency.

**Kiểm chứng:** gate `tools\build.ps1 -Release` xanh (`TẤT CẢ XANH`, v0.2.65; app 29 passed/8
ignored, netcore 32, platform 11 passed/17 ignored, proto 14, secure 9). Test đơn vị mới: pacer
120 Hz → ~600/10 s không hở quá ~17,5 ms; nguồn 60 Hz ở 60 fps không đổi; mục tiêu 54 fps không
rơi hẳn xuống 30; không dồn khung sau nghỉ dài; chống snap-back khi lease hết hạn; `awaiting` có
timeout. Chưa đo được trên hai máy/WiFi thật; mọi cải thiện cảm giác chuột và độ ổn định fps là
**[CẦN NGƯỜI TEST]**.

**[CẦN NGƯỜI TEST]** — cập nhật **cả hai máy** lên v0.2.65 rồi kiểm:
1. Rê chuột trên máy phụ chậm/nhanh, dừng lại: con trỏ bám đúng chỗ, không nhảy lùi/lung tung;
   bấm/kéo/thả/gõ phím/lăn chuột đúng chỗ.
2. Sau khi máy phụ rê chuột rồi đứng yên, tiếp tục điều khiển từ máy chính: con trỏ vẫn nhận điều
   khiển bình thường (không bị kẹt), kể cả khi WiFi trễ.
3. Xem `%TEMP%\TwinScreen-encoder.log` trên máy chính: sau vài giây ổn định, các dòng `dieu tiet`
   không còn `gui=120fps`/`fps` nhảy liên tục, `bo` thấp, ít `TKRQ`; hình máy phụ mượt, không
   đứng/giật cục.
4. Gửi kèm log hai máy + version nếu còn bất thường.

## D071 — v0.2.66: bớt "kẹt/giật" con trỏ sau khi nhường quyền (awaiting ổn định, polling nhanh hơn)

**Bối cảnh / phản hồi người dùng thật (v0.2.65, hai máy):** kéo qua lại giữa hai màn vẫn giật/lag
trễ, chuột nhảy lung tung không bám vào màn hình, phản hồi người dùng lag.

**Nguyên nhân bổ sung trong mã (`display.rs`):**
- `CursorMode` khi hết `LOCAL_LEASE` mà máy chính chưa bám tới anchor: vào `awaiting` và đóng băng
  điều khiển máy chính tới `LOCAL_AWAIT_MAX = 600 ms` rồi mới áp đích → cảm giác kẹt rồi nhảy.
- Chuỗi echo (TSC1 đi dần về anchor) thay đổi từng gói nên không nên áp giữa chừng; nhưng đích
  máy chính đứng yên ở vị trí khác anchor là điều khiển thật và phải được nhả sớm.
- Luồng áp con trỏ ngủ 20 ms sau mỗi vòng kể cả khi vừa áp/đang chờ, cộng thêm độ trễ.

**Sửa:**
- `LOCAL_AWAIT_MAX` 600 → 250 ms (chặn cứng).
- Khi đang `awaiting`, nếu đích máy chính **ổn định** khác anchor trong `REMOTE_STABLE_TAKEOVER`
  = 80 ms thì nhả quyền sớm và áp đích đó; nếu đích liên tục đổi (chuỗi echo đang đi dần) thì giữ
  chờ tới hạn chặn cứng để tránh snap-back. Không áp đích "đang đi dần" về anchor.
- Luồng con trỏ: khi vừa áp đích hoặc đang `awaiting`/đang nhường quyền thì chờ 4 ms (thay 20 ms);
  khi đứng yên vẫn 20 ms. Bỏ qua vòng áp khi đang `awaiting` chỉ trong nhánh `same_target` cũ.
- Bump phiên bản 0.2.66.

**Kiểm chứng:** test `cursor_mode_releases_early_when_remote_target_is_stable` (đích ổn định
khác anchor được áp sau ~80 ms), các test snap-back/timeout/nhường quyền cũ vẫn xanh. Gate
`build.ps1 -Release` cần chạy xanh trước khi phát hành.

**[CẦN NGƯỜI TEST]** — cập nhật **cả hai máy** lên v0.2.66 rồi kiểm trên WiFi thật:
1. Kéo chuột qua lại giữa hai màn: con trỏ bám đúng, không nhảy lùi/lung tung, không kẹt nửa giây.
2. Máy phụ rê chuột rồi dừng: máy chính điều khiển lại được trong < ~0,3 s, không giật.
3. Kéo nhanh, bấm/kéo/thả, lăn chuột, gõ phím: phản hồi đúng.
4. Nếu còn lag/giật, gửi `%TEMP%\TwinScreen-encoder.log`, `TwinScreen-display.log`,
   `TwinScreen-input.log` của cả hai máy kèm version (không hứa 0 ms trên WiFi).

## D072 — v0.2.67: sửa lỗi font chữ tiếng Việt bị sai trong giao diện

**Bối cảnh:** người dùng báo "kiểu chữ sai hết rồi không phải font chữ tiếng việt".

**Nguyên nhân ban đầu (chưa đúng):** `crates/app/ui/index.html` nhúng font Inter dạng base64 WOFF2
(subset); đã bỏ font Inter nhúng và chuyển sang font hệ thống (`Segoe UI Variable Text`, `Segoe UI`,
`Be Vietnam Pro`, `system-ui`, sans-serif). Đây **không phải** nguyên nhân thật vì người dùng vẫn
báo lỗi sau v0.2.67.

**Kiểm chứng:** gate `build.ps1 -Release` xanh. **[CẦN NGƯỜI TEST]** — cập nhật máy lên v0.2.67 và
kiểm tra chữ tiếng Việt có dấu hiển thị đúng.

## D073 — v0.2.68: sửa gốc lỗi "kiểu chữ sai hết" — HTML bị mã hoá kép (mojibake) từ v0.2.66

**Nguyên nhân thật:** bước bump phiên bản v0.2.66 đã dùng `Get-Content`/`Set-Content -Encoding UTF8`
của Windows PowerShell 5.1 trên `crates/app/ui/index.html`. `Get-Content` đọc file UTF-8 theo bảng mã
ANSI hệ thống (cp1252/cp1258), rồi `Set-Content -Encoding UTF8` ghi lại các ký tự đã bị đọc sai thành
UTF-8 → toàn bộ chữ tiếng Việt có dấu trong giao diện bị mã hoá kép (mojibake kiểu `Ã¡Â»â€œi...`,
478 ký tự `Ã`, 435 `á»`, 273 `áº`), thêm BOM. v0.2.67 chỉ bỏ font Inter nên không sửa được mojibake;
người dùng nhìn chữ vỡ thành ký tự lạ và tưởng là lỗi font.

**Sửa:**
- Khôi phục `crates/app/ui/index.html` bằng cách đảo mã hoá kép (encode lại cp1252 rồi decode UTF-8),
  xác nhận 0 ký tự mojibake, 0 ký tự điều khiển C1, 0 U+FFFD, và đối chiếu với bản v0.2.65: chỉ khác
  các thay đổi chủ ý (bỏ `@font-face` Inter, font stack tiếng Việt, version, placeholder `inherit`).
- Ghi lại file UTF-8 không BOM bằng Python (không dùng `Get-Content`/`Set-Content` cho file có
  tiếng Việt); sửa nốt `.pin-input::placeholder` còn tham chiếu `"Inter"` thành `inherit`.
- Sửa lại nội dung D071/D072 trong `DECISIONS.md` từng bị mất dấu thành `?` do pipe PowerShell → Python
  dùng mã hoá ASCII (ghi bằng file UTF-8, không truyền tiếng Việt qua pipe).
- Bump phiên bản 0.2.68.

**Kiểm chứng:** gate `build.ps1 -Release` xanh trước khi phát hành. **[CẦN NGƯỜI TEST]** — cập nhật
lên v0.2.68, mở lại app và kiểm tra toàn bộ chữ tiếng Việt có dấu hiển thị đúng (không còn ký tự lạ).

## D074 — v0.2.69: giảm băng thông video để hết nghẽn WiFi/giật chuột, đếm đúng khung đã vẽ

**Bối cảnh (log máy gửi v0.2.68, phiên tới 192.168.1.170):** máy gửi 1925 khung / 82037 gói
(~49 KB/khung ≈ 12–19 Mbps). Dù bộ điều tiết đã hạ xuống sàn cũ 12 Mbps, máy nhận chỉ ghép/giải
mã được 9–32 khung mỗi 0,5 s (10–30 fps) trong khi máy gửi vẫn 30–49 fps; phản hồi ghi
`mat_goi=0‰` (không mất mảnh trong khung) nhưng mất cả khung → phần lớn khung bị rơi trọn gói
trên WiFi. Có 11 lần máy nhận xin IDR (TKRQ), 3 lần tràn hàng đợi (`bo=14/4/1`), 3 lần capture
mất quyền (`keyed mutex abandoned`), và máy gửi tự hạ nhịp vì "quá tải". Băng thông video quá
cao so với đường WiFi làm video trễ/giật, đồng thời gói chuột/phím nhỏ (TSIN/TSC1) phải xếp hàng
sau video → "chuột nhảy lung tung, không bấm được".

**Quyết định:**
1. Hạ hồ sơ bitrate người dùng chọn: `smooth` 4 Mbps, `balanced` (mặc định) 8 Mbps, `sharp`
   14 Mbps (trước là 16/24/36 Mbps); vẫn 60 fps mục tiêu.
2. Hạ sàn bộ điều tiết từ 50% (tối thiểu 4 Mbps, thực tế kẹt 12 Mbps khi base 24) xuống 25% mức
   chọn (tối thiểu 1,5 Mbps): smooth 1,5 / balanced 2 / sharp 3,5 Mbps. Mạng êm lại thì vẫn
   nâng +8% mỗi 2 giây về mức người dùng chọn. Mất cả khung nặng (nhận dưới 40% số khung đã gửi)
   hạ ngay trong một cửa sổ phản hồi thay vì chờ 2 cửa sổ.
3. Đếm "đã vẽ" (`displayed`, dùng cho TSFB `fps` và `da_ve`) tại lúc vòng hiển thị `Present`
   thành công, không đếm lúc giải mã xong đẩy vào khe chờ (khe có thể bị khung mới đè nên trước
   đây báo fps vẽ ảo cao hơn thực tế). `push_decoded_frame` không còn cộng bộ đếm này.
4. `Reassembler` dọn khung dở dang cũ hơn khung mới nhất quá 8 nhịp và không ghép fragment tới
   muộn của chúng; trước đây `pending` tăng vô hạn trên mạng mất mảnh (giữ hàng chục MB fragment
   chết trong phiên dài).
5. Bump phiên bản 0.2.69.

**Hệ quả:** ưu tiên độ trễ/mượt và chuột hơn độ nét khi đường truyền yếu; chữ/chi tiết có thể
mềm hơn trong lúc chuyển động nhanh nếu WiFi yếu, nhưng không còn chiếm 12–19 Mbps liên tục.

**Kiểm chứng:** test đơn vị cho sàn bitrate, hạ ngay khi mất khung nặng, dọn khung dở dang; gate
`build.ps1 -Release` xanh. **[CẦN NGƯỜI TEST]** — cài v0.2.69 trên CẢ HAI máy rồi thử trên WiFi
thật: (a) mở video/kéo cửa sổ xem có còn giật không; (b) rê chuột qua lại và bấm/kéo/thả xem con
trỏ có bám tay, bấm trúng không; (c) xem `%TEMP%\TwinScreen-encoder.log` trên máy gửi: phải thấy
`bitrate` hạ xuống 2000–8000 kbps thay vì kẹt 12000, `gui` và `nhan` gần nhau, ít TKRQ; gửi thêm
`TwinScreen-decode.log`, `TwinScreen-display.log`, `TwinScreen-input.log` của máy nhận nếu còn lỗi.
Lưu ý: máy phát triển chỉ có một màn hình và không ở cùng mạng với máy nhận nên chưa tự tái hiện được.

## D075 — v0.2.70: ép độ trễ thấp tối đa (Present dự phòng đúng, ưu tiên luồng video, phản hồi 0,25 s, hồ sơ 3/6/12 Mbps)

**Bối cảnh:** người dùng yêu cầu "không còn độ trễ, không giật lag 100% như cắm dây HDMI". Về vật lý
không thể hứa 0 ms trên WiFi: chặng chụp → nén → truyền WiFi → giải mã → vẽ luôn cộng dồn độ trễ
mạng và jitter; nhưng vẫn còn những chỗ cộng thẳng độ trễ/hao phí có thể bỏ được.

**Quyết định:**
1. `render.rs::blit_and_present`: trước đây nhánh dự phòng lặp lại đúng `Present(0, ALLOW_TEARING)`
   vừa lỗi, nên khi cửa sổ/driver không cho tearing thì mọi khung báo TS-REN-012. Nay thử đúng hai
   cách khác nhau: chế độ "độ trễ thấp nhất" thử `Present(0, ALLOW_TEARING)` rồi lùi
   `Present(1, 0)`; chế độ chống rách làm ngược lại. Hàm thuần `present_attempts` có test.
2. Ưu tiên luồng: thêm `boost_video_priority` (`ABOVE_NORMAL`, dưới chuột/nhập `HIGHEST`) cho luồng
   giải mã, luồng vẽ/Present, luồng gửi mạng video và luồng nén phần cứng (`HwEncodeWorker`); máy
   bận không đẩy lùi giải mã/vẽ/gửi vài ms mỗi khung.
3. Máy nhận gửi phản hồi `TSFB` mỗi **250 ms** (trước 500 ms): mất gói/cả khung nặng hạ bitrate
   ngay trong ~0,25 s thay vì chờ tới 1 s; bộ điều tiết vẫn giữ chống hạ oan (dấu hiệu nhẹ cần 2
   phản hồi) và nâng lại sau 2 s êm.
4. Hàng đợi giải mã máy nhận giảm từ 3 xuống **2 access unit** (~33 ms): bớt độ trễ hàng đợi tối đa
   17 ms; giải mã GPU 1080p ~1,5 ms/khung nên vẫn rút cạn ngay.
5. Hạ tiếp hồ sơ bitrate trần: Mượt 3 Mbps, Cân bằng (mặc định) 6 Mbps, Nét 12 Mbps (v0.2.69 là
   4/8/14, trước nữa 16/24/36); sàn bộ điều tiết vẫn 25% mức chọn, tối thiểu 1,5 Mbps.
6. `decode.rs::download_nv12` cấp phát đúng dung lượng rồi chép thẳng từ texture, bỏ lượt tô 0
   toàn bộ 3,1 MB NV12 mỗi khung trước khi ghi đè.
7. Bump phiên bản 0.2.70.

**Hệ quả:** độ trễ hiển thị/ưu tiên CPU và phản ứng khi nghẽn tốt hơn; hình có thể mềm hơn một
chút ở mức mặc định và khi mạng yếu. Không tuyên bố 0 ms/100% như HDMI — giới hạn WiFi là vật lý.

**Kiểm chứng:** test đơn vị cho `present_attempts`, sàn hồ sơ mới, phản hồi 250 ms; gate
`build.ps1 -Release` xanh. **[CẦN NGƯỜI TEST]** — cài v0.2.70 trên CẢ HAI máy, thử trên WiFi thật:
(a) rê chuột nhanh qua lại + bấm/kéo/thả: con trỏ bám tay, không nhảy, bấm ăn ngay;
(b) mở video/kéo cửa sổ: hình không giật khựng, không đứng vài trăm ms;
(c) trên máy gửi xem `%TEMP%\TwinScreen-encoder.log`: dòng `dieu tiet` phải thấy bitrate hạ
nhanh (250 ms) và ổn định 1500–6000 kbps, ít `TKRQ`, `gui` và `nhan` gần nhau; nếu còn giật gửi
thêm log máy nhận (`TwinScreen-decode.log`, `TwinScreen-display.log`, `TwinScreen-input.log`).

## D076 — v0.2.71: tăng độ rõ nét (High profile, ưu tiên chất lượng, trần QP theo bitrate, hồ sơ 4/8/16/28 Mbps)

**Bối cảnh:** người dùng yêu cầu cải thiện chất lượng hình ảnh cho rõ nét. Ở v0.2.70 bộ nén
phần cứng dùng H.264 Main profile, không đặt thuộc tính chất lượng, QP tối đa để mặc định 51 và
hồ sơ mặc định chỉ 6 Mbps nên chữ/chi tiết mịn dễ bị mờ, khối vuông.

**Đo trên QuickSync (Iris Xe, Win11):** gọi thẳng `ICodecAPI` của MFT phần cứng cho thấy
`AVEncCommonQualityVsSpeed` mặc định 50, đặt 70 đọc lại đúng 70; `AVEncVideoMaxQP` mặc định 51,
đặt 30 đọc lại đúng 30; `SetOutputType` với `eAVEncH264VProfile_High` trả `Ok`; `AVEncCommonQuality`
và `AVEncVideoEncodeQP` không đọc lại được (GetValue lỗi) nên không dựa vào chúng.

**Quyết định:**
1. `encode.rs::HwH264Encoder::new`: thử output type **High profile** trước (8x8 transform, nén
   tốt hơn ở cùng bitrate), driver không nhận thì lùi lại Main như cũ.
2. Thêm `apply_hw_quality`: đặt `QualityVsSpeed=70` và `AVEncVideoMaxQP` theo bitrate mục tiêu
   (`max_qp_for_bitrate`: ≥12 Mbps → 30; ≥6 Mbps → 34; ≥3 Mbps → 38; thấp hơn → 42). Khi bộ điều
   tiết đổi bitrate, `set_bitrate` cập nhật luôn trần QP để lúc WiFi yếu encoder được phép nới
   QP, không kẹt chất lượng cao gây vượt băng thông. Thuộc tính driver không hỗ trợ bị bỏ qua;
   đặt trần QP lỗi thì trả `MaxQP` về mặc định 51. Đường phần mềm dự phòng hạ QP từ 30 xuống 24.
3. Hồ sơ chất lượng (`server.rs`, `index.html`): Mượt 4 Mbps, Cân bằng (mặc định) 8 Mbps,
   Nét hơn 16 Mbps, thêm **Nét tối đa 28 Mbps** chụp tới cạnh dài 2560 (màn 2K/4K nét hơn). Sàn
   điều tiết vẫn 25% (tối thiểu 1,5 Mbps); hồ sơ Nét tối đa có sàn 7 Mbps nên chỉ nên chọn khi
   WiFi khỏe/LAN.
4. Bump phiên bản 0.2.71.

**Hệ quả:** hình rõ nét hơn rõ rệt ở cùng mức băng thông nhờ High profile + ưu tiên chất lượng
+ không để QP chạm 51; hồ sơ tuỳ chọn cho phép nét tối đa. Đổi lại CPU/GPU nén có thể tốn hơn
chút và hồ sơ cao tốn băng thông hơn; không tuyên bố nét y hệt HDMI.

**Kiểm chứng:** test `max_qp_tightens_with_bitrate`, sàn hồ sơ mới, test `hw_encode_worker_encodes_synthetic_frames`
(bộ nén QuickSync High profile -> bộ giải mã DXVA/OpenH264 giải mã được). Gate
`build.ps1 -Release` xanh. **[CẦN NGƯỜI TEST]** — cập nhật cả hai máy lên v0.2.71, thử lần lượt
Cân bằng / Nét hơn / Nét tối đa trên WiFi thật: xem chữ nhỏ trong Explorer/trình duyệt có sắc nét
hơn không; nếu chọn Nét/Nét tối đa mà hình giật hoặc truyền hình chậm, hạ về Cân bằng/Mượt và gửi
`%TEMP%\TwinScreen-encoder.log` (dòng `dieu tiet`) cùng log máy nhận.

## D077 — v0.2.72: sửa con trỏ chữ I (viền đen, đủ thanh ngang dưới) và làm mượt chuột khi WiFi dồn gói

**Bối cảnh:** người dùng báo con trỏ chữ I khi rê vào ô nhập chữ không có viền đen và mất gạch
ngang bên dưới; đồng thời chuột còn giật khi dùng qua WiFi.

**Đo trên máy phát triển (Windows 11, LoadCursorW IDC_IBEAM + DrawIconEx trên nền đen/trắng):**
con trỏ chữ I của Windows 11 là ảnh 32×32 32bpp nhưng toàn bộ điểm ảnh là kiểu XOR: trên nền đen
ra trắng, trên nền trắng ra đen. Công thức suy alpha cũ biến XOR thành trắng đục nên chữ I thành
vệt trắng trơn, không có viền đen; trên trang trắng thì thanh ngang dưới biến mất. Mũi tên và bàn
tay là ảnh màu/alpha thường, không dính lỗi này.

**Quyết định:**
1. `derive_cursor_bgra(black, white, w, h)` nhận diện điểm XOR (`white - black < -48`): vẽ lõi
   trắng đục rồi tô viền đen 1 điểm ảnh (8 hướng) quanh lõi, chỉ ghi vào ô trong suốt/đã đen, giữ
   nguyên màu các con trỏ khác. Nhờ vậy chữ I có ruột trắng + viền đen và giữ đủ thanh ngang
   trên/dưới trên mọi nền. Test mới `derive_cursor_bgra_ibeam_xor_gets_black_outline` và
   `ibeam_cursor_has_visible_glyph` kiểm cả viền đen, ruột trắng và thanh ngang dưới.
2. Chống mất gói vị trí chuột: mỗi gói `TSC1` gửi 2 bản liền nhau trên cổng con trỏ riêng
   (`port+1`); bản trùng cùng số thứ tự bị `CursorSeqGate` bỏ nên không nhảy lùi.
3. Làm mượt chuyển động ở máy nhận (`display.rs::cursor_follow_step` + `cursor_smooth_tau_ms`):
   khi đang điều khiển bình thường, vị trí con trỏ tiến dần về đích theo thời gian thực (hằng số
   mượt 2–10 ms tuỳ khoảng cách gói: gói đều 2 ms gần như bám tức thì, gói bị dồn 20 ms trải cú
   nhảy ra mượt hơn); nhảy xa >160 px hoặc sát đích ≤0,35 px thì bám thẳng; khi nhường quyền/chờ
   bám đích thì tắt làm mượt để không ảnh hưởng logic nhường chuột. Nếu con trỏ thật lệch khỏi vị
   trí mượt >4 px (cú bấm gọi `SetCursorPos` của luồng nhập, hoặc người dùng máy nhận tự rê) thì
   đồng bộ lại ngay, không kéo giật lùi. Luồng con trỏ thức mỗi 1 ms khi còn đang trượt.
4. Bump phiên bản 0.2.72.

**Hệ quả:** chữ I hiện đúng viền đen và đủ nét; chuột mượt hơn khi WiFi mất gói/dồn gói. Không
tuyên bố 0 ms hay 100% trên mọi WiFi — vẫn phụ thuộc mạng; cần đo hai máy thật.

**Kiểm chứng:** test `derive_cursor_bgra_ibeam_xor_gets_black_outline`,
`cursor_follow_step_smooths_bursts_and_snaps_far_jumps`, `derive_cursor_bgra_recovers_color_and_alpha`,
`derive_cursor_bgra_keeps_white_fill_and_black_outline`; gate `build.ps1 -Release` xanh.
**[CẦN NGƯỜI TEST]** hai máy: cập nhật v0.2.72, rê vào ô nhập chữ (Notepad/trình duyệt) xem chữ I
có viền đen và đủ thanh ngang dưới; rê chuột nhanh/chậm, bấm nút qua WiFi; nếu còn giật gửi log
`%TEMP%\\TwinScreen-encoder.log` và mô tả mạng (WiFi 2.4/5 GHz, khoảng cách).

## D078 — v0.2.73: trích con trỏ gốc từ bitmap, sửa đổi vai trò, lưu IP ưa thích bền vững, giảm trễ/giật

**Bối cảnh:** sau v0.2.72 người dùng báo con trỏ chữ I vẫn mất thanh ngang dưới, mọi con trỏ kém nét;
xem video bị trễ, hình chưa nét/hay nhiễu; RAM/CPU dồn một bên gây đơ; tắt/mở app hoặc cập nhật thì
mất IP ưa thích; nút gạt cạnh mã PIN của máy này là thừa; đổi vai trò máy chính ↔ máy phụ có lúc
không kết nối ngược lại được.

**Quyết định:**
1. **Con trỏ gốc (`extract_cursor_direct`, `compose_mono_cursor_bgra`, `read_bitmap_bgra`):**
   đọc thẳng bitmap từ `GetIconInfo` thay vì chỉ suy màu qua ảnh vẽ lại.
   - Con trỏ màu 32bpp có alpha thật (mũi tên, bàn tay...): chép nguyên BGRA `GetDIBits` top-down
     (32bpp, `biHeight` âm) để giữ độ sắc nét/khử răng cưa gốc.
   - Con trỏ đơn sắc (`hbmColor` rỗng, `hbmMask` cỡ w×2h): nửa trên là AND (1 = trong suốt), nửa
     dưới XOR. Mọi điểm thuộc hình (`AND=0` hoặc `XOR=1`) tô **trắng đục**; điểm trong suốt kề hình
     (8 hướng) tô **đen đục** làm viền 1 điểm ảnh; còn lại trong suốt. Test hồi quy
     `compose_mono_cursor_from_and_xor_mask_keeps_white_core_and_black_rim`,
     `system_ibeam_theme_cursor_has_both_white_crossbars` (tải `C:\Windows\Cursors\beam_r.cur`
     ở 80 px, đủ thanh ngang trên + dưới + viền đen).
   - Con trỏ "đảo" kiểu `IDC_IBEAM` tải bằng `LoadCursorW` có alpha toàn 0, mặt nạ AND toàn 1:
     nhánh màu/alpha và nhánh mặt nạ đều không tin cậy nên trả `None` để dùng lại
     `derive_cursor_bgra` (vẽ trên nền đen/trắng như D077); test `ibeam_cursor_has_visible_glyph`
     vẫn kiểm ruột trắng + viền đen + thanh dưới.
2. **Đổi vai trò máy chính/máy phụ (`stop_both_sessions`, `/api/send`, `/api/listen`, UI `stopSend`):**
   trước khi mở phiên mới, dừng **cả hai** loại phiên (đang gửi và đang nghe) chứ không chỉ phiên
   cùng loại; nút Dừng kết nối gọi cả `/api/stop-listen` lẫn `/api/send-stop` và chờ cả hai trạng
   thái về `idle/stopped`. Nhờ vậy phiên cũ không giữ cổng UDP/cửa sổ hình/`SEND_CONNECTED`/
   `DISPLAY_CONNECTED` làm chiều ngược lại không kết nối được. Test
   `stop_both_sessions_cancels_the_other_role_too`.
3. **Lưu tuỳ chọn bền vững ngoài `localStorage` (`prefs_file_path`, `pref_get_in`, `pref_set_in`,
   `/api/prefs`):** trang nội bộ chạy ở cổng `127.0.0.1:0` ngẫu nhiên mỗi lần mở nên origin đổi và
   `localStorage` mất sạch. Lưu `%LOCALAPPDATA%\TwinScreen\prefs.json` (ghi file tạm rồi đổi tên;
   khoá chỉ `[A-Za-z0-9_-]{1,64}`, giá trị ≤ 8000 ký tự; rỗng = xoá). UI dùng
   `loadPrefsFromServer/getPref/setPref` cho `ts-favs`, `ts-settings`, `ts-source-ip`, vẫn giữ
   `localStorage` làm dự phòng; ô IP máy còn lại được khôi phục lại sau khi mở app. Test
   `prefs_persist_and_reject_bad_keys`. Bỏ nút gạt `.switch#pinSwitch` trong ô “Mã PIN của máy
   này” (vẫn còn nút sao chép, hiện/ẩn bằng con mắt, đổi PIN).
4. **Giảm trễ/giật, ổn định giải mã, giảm cấp phát RAM:**
   - Giảm đệm socket UDP từ 4 MB xuống 1 MB (`SO_SNDBUF`/`SO_RCVBUF`) để gói không xếp hàng hàng
     trăm ms trong driver khi WiFi nghẽn.
   - Giảm khoảng cách keyframe định kỳ từ 2 s xuống 1 s (60 khung @60 fps) để mất gói/hình rác
     được thay bằng IDR sớm hơn.
   - Lỗi giải mã liên tiếp ≥ 3 khung: xin IDR gấp (`TKRQ`, tối đa 1 lần/giây); ≥ 5 khung: tạm
     ngừng giải mã P-frame (`skipping`) tới IDR kế tiếp để không hiển thị hình rác/nhiễu; ≥ 20 lỗi
     liên tiếp với DXVA vẫn lùi về phần mềm như trước.
   - Tái sử dụng bộ đệm NV12 giữa khung (`FrameSlot.spare`/`FramePublisher::take_spare`,
     `H264Decoder::recycle_buffer`, `MfDxvaDecoder.spare`): vòng hiển thị trả đệm ~3,1 MB cho bộ
     giải mã ghi khung sau, bớt cấp phát/ghi đè mỗi khung 60 fps.
   - Bump phiên bản 0.2.73.

**Hệ quả / giới hạn trung thực:** các thay đổi trên đều là cải thiện cơ chế và đã qua test đơn vị/gate
trên một máy; **không** tuyên bố 0 ms, 100% mượt hay giống HDMI tuyệt đối trên WiFi. **[CẦN NGƯỜI
TEST]** hai máy thật: (a) rê vào ô nhập chữ xem con trỏ chữ I trắng viền đen, đủ 2 thanh ngang, mũi
tên/bàn tay sắc nét; (b) xem video, kéo cửa sổ, phát video 1080p60 trên WiFi 5 GHz rồi 2,4 GHz — đo
trễ/giật/nhiễu; (c) tắt/mở app và cập nhật xem IP ưa thích/cài đặt còn không; (d) đổi vai trò máy
gửi ↔ nhận liên tiếp (cả bấm Dừng kết nối lẫn đóng cửa sổ hình) xem kết nối ngược lại được ngay;
(e) mở Task Manager hai máy xem RAM/CPU có còn dồn một bên gây đơ không. Nếu còn lỗi, gửi
`%TEMP%\TwinScreen-encoder.log`, `TwinScreen-decode.log`, `TwinScreen-display.log` của hai máy kèm
mô tả mạng.

## D079 — v0.2.74: giữ đủ nét con trỏ khi đổi cỡ, hết nhòe khi khung khác cỡ cửa sổ, dừng/đóng app trả máy chính về 1 màn hình

**Bối cảnh:**
1. Con trỏ truyền từ máy chính sang bị mất thanh ngang trên/dưới của con trỏ chữ I khi cửa sổ máy phụ
   có tỉ lệ khác 1: `render_cursor_scaled` lấy mẫu nearest `(x/scale, y/scale)` nên các hàng mảnh
   (một hàng pixel của thanh ngang) bị bỏ qua khi thu nhỏ/phóng to. Trước đó con trỏ còn bị vẽ thêm
   nền/viền mờ thay vì dùng chính hình con trỏ của máy chính.
2. Màn hình thỉnh thoảng nhòe, nhất là khi nhập chữ/đổi độ phân giải: khi khung nhận khác cỡ cửa sổ
   (vd khung 1920x1088 do bộ giải mã làm tròn, cửa sổ 1920x1080), `D3D11Renderer::render_nv12`
   dựng `ID3D11VideoProcessor` input=khung, output=cỡ cửa sổ nên GPU scale bilinear làm mờ chữ.
3. Bấm "Dừng kết nối" hoặc đóng app ở máy chính vẫn để lại màn hình ảo MttVDD ở chế độ mở rộng,
   máy chính không về lại 1 màn hình.

**Quyết định:**
1. **Con trỏ:** giữ nguyên ảnh BGRA gốc của máy chính (`render_cursor_on_color`/`derive_cursor_bgra`),
   không tô viền/không vẽ lại. Trong `render_cursor_scaled` thêm `cursor_row_has_ink`,
   `cursor_col_has_ink` và `scaled_source_index(out, src_len, dst_len, has_ink)`: mỗi hàng/cột đầu ra
   lấy từ khoảng nguồn tương ứng, ưu tiên hàng/cột có ink (byte khác 0), nếu khoảng không chứa chỉ số
   nguyên thì lấy chỉ số bên trái gần nhất. Hệ số 1,0 trả nguyên ảnh gốc; điểm nóng dời theo tỉ lệ.
2. **Chống nhòe:** thêm `nv12_gpu_size_ok(src_w, src_h, out_w, out_h)`; `render_nv12` trả `Ok(false)`
   ngay khi `(src_w, src_h) != (self.width, self.height)` hoặc cỡ lẻ, không tạo/thay đổi convert.
   `VideoConvert` chỉ còn nhớ cỡ output (`out_w`/`out_h`). Vòng hiển thị `crates/app/src/display.rs`
   đã xử lý `Ok(false)` bằng đường CPU: `nv12_to_bgra` → `fit_bgra`/`scale_pixels`
   (nearest-neighbor) → `render_bgra`. Khi khung đúng cỡ cửa sổ vẫn dùng đường GPU để giữ CPU thấp.
3. **Trả máy chính về 1 màn hình:** `driver::set_virtual_display_count` ghi cờ `VIRTUAL_DISPLAY_ENABLED`
   (bật khi lệnh 1 thành công, tắt khi lệnh 0). `driver::restore_single_display()` idempotent:
   chỉ làm khi cờ đang bật (có khoá `RESTORE_LOCK` để hai đường gọi không chồng nhau), gửi
   `SETDISPLAYCOUNT 0` qua pipe MttVDD, chờ tối đa ~1,5 giây tới khi `count_attached_displays() <= 1`;
   nếu vẫn còn hơn 1 màn hình thì gọi `SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_INTERNAL)`
   (chỉ màn hình nội bộ; KHÔNG dùng Clone/Duplicate, không đổi lựa chọn Win+P nên lần sau vẫn
   `SDC_TOPOLOGY_EXTEND` bình thường). Không `unwrap`/`expect`, thiếu pipe/driver vẫn trả lỗi an toàn.
   Gọi ở mọi đường dừng/đóng app:
   - `VirtualDisplaySessionGuard` đặt ở đầu `run_net_send_capture` (Drop gọi `restore_single_display`)
     nên mọi đường thoát của phiên gửi — nút "Dừng kết nối", máy nhận gửi TSST, lỗi — đều gỡ màn hình ảo;
   - `server::shutdown_sessions()` (đóng cửa sổ, `/api/quit`, tự cập nhật);
   - `server::stop_both_sessions()` (đổi vai trò/phiên mới; idempotent nên không tốn thêm khi flag đã tắt);
   - `WM_DESTROY` của cửa sổ native trong `main.rs`.
   Chỉ gọi khi app từng bật màn hình ảo, nên máy có 2 màn hình vật lý hoặc chưa từng bật không bị đụng.
4. Bump phiên bản 0.2.74 (`Cargo.toml`, `Cargo.lock`, `crates/app/ui/index.html`).

**Hệ quả / giới hạn trung thực:** máy phát triển chỉ có 1 màn hình vật lý và không có máy thứ hai
trong cùng mạng nên chưa kiểm chứng được con trỏ thật giữa hai máy, driver MttVDD thật, chế độ Win+P
thật hay độ sắc nét trên video hai máy. Các test tự động chỉ kiểm phần logic thuần (ánh xạ hàng/cột
có ink, nearest-neighbor, điều kiện cỡ GPU) và toàn bộ đường biên dịch/clippy/test.

**Kiểm chứng:** test `cursor_scaled_at_unit_scale_returns_original_image`,
`cursor_scaled_i_beam_keeps_top_and_bottom_bars` (chữ I 32x32 giữ thanh trên hàng 3 và thanh dưới
hàng 18 ở các hệ số 0,5/0,625/0,75/0,8/1,0/1,25/1,5, điểm nóng dời đúng tỉ lệ),
`scale_pixels_keeps_nearest_neighbor_when_frame_size_differs_from_client`,
`nv12_gpu_size_ok_requires_same_size_as_output` (crate `platform`). Gate
`tools/build.ps1 -Release` (fmt, clippy `-D warnings`, test, build release, check-exe) xanh trên máy
phát triển; kiểm mã hoá tiếng Việt C1/U+FFFD không lỗi.

**[CẦN NGƯỜI TEST]** trên hai máy thật (máy chính có driver MttVDD + máy phụ):
(a) Con trỏ: rê chuột trên cả vùng chữ (Notepad/trình duyệt) để thấy chữ I ở máy phụ — phải đúng
hình con trỏ của máy chính, đủ cả thanh ngang trên và dưới, không có viền/nền mờ, kể cả khi cửa sổ
máy phụ đổi cỡ; thử cả con trỏ mũi tên/bàn tay.
(b) Dừng kết nối: bấm "Dừng kết nối" ở máy chính → máy chính còn đúng 1 màn hình (Windows Settings >
Display chỉ còn màn hình chính), không còn màn hình ảo treo. Bấm Win+P vẫn thấy lựa chọn Mở rộng
(Extend) và kết nối lại tự chuyển Extend được. Đóng app bằng nút X, menu chuột phải "Đóng ứng dụng"
và tự cập nhật cũng phải về 1 màn hình; kiểm tra cả khi máy nhận chủ động dừng trước.
(c) Nhòe: chạy video ở độ phân giải khung khác cỡ cửa sổ (vd độ phân giải màn hình khác nhau giữa
hai máy, hoặc kéo thay đổi cỡ cửa sổ hình), mở Notepad gõ chữ trên máy chính — chữ ở máy phụ phải
sắc nét (nearest-neighbor), không bị nhòe mềm; so sánh trước/sau khi kéo cửa sổ.
Nếu còn lỗi, gửi `%TEMP%\TwinScreen-encoder.log`, `TwinScreen-decode.log`, `TwinScreen-display.log`
của hai máy kèm mô tả mạng, độ phân giải/tỉ lệ hiển thị của hai máy.

## D080 — v0.2.75: hết vỡ/nhiễu/nhòe do điều tiết sai, con trỏ đúng cỡ máy chính, dừng kết nối gỡ hẳn Extend, giảm bão IDR

**Bối cảnh / yêu cầu người dùng:** sau v0.2.74 vẫn còn 4 lỗi: (1) "vẫn bị vỡ màn hình bị nhiễu
màn chưa nét", mở trình duyệt full màn còn giật; (2) "kích thước chuột kh giống với kích thước
chuột ở máy chính, bắt buộc lấy đúng từ máy chính"; (3) "bấm tắt vẫn kh tắt mở rộng đi"; (4)
"kéo qua lại vẫn chưa được mượt". Yêu cầu đọc log thật trước khi sửa.

**Bằng chứng trong log thật (`%TEMP%\TwinScreen-encoder.log`, phiên v0.2.74):**
- Máy nhận phản hồi `mat_goi=0‰ hang_doi=0 bo=0-14 ghep=7-13 giai_ma=7-14 ve=7-15 fps~27-38`,
  nhưng bộ điều tiết vẫn hạ `bitrate=2000 kbps fps=30` rồi chỉ nâng nhẹ 2160/2332/2519 lại bị cắt
  về 2000: hình 1080p ở 2 Mbps là nguyên nhân trực tiếp của vỡ khối/nhiễu/nhòe.
- Trong `AdaptiveController::on_feedback_rate`, `queue_drops > 0` và `whole_frame_loss` đều kích
  hoạt đường hạ bitrate dù mất gói 0‰. `whole_frame_loss` lại so `fb.frames_ok` (cửa sổ 250 ms của
  máy nhận) với `interval_ms` của máy gửi, trong khi inbox chỉ giữ phản hồi mới nhất nên khi vòng
  gửi bận thì cửa sổ bị lệch và báo mất cả khung oan.
- Máy nhận đặt `need_keyframe` mỗi lần tràn hàng đợi giải mã, gửi TKRQ tối đa 1 lần/giây, máy gửi
  lại phát IDR định kỳ mỗi 60 khung (~1 giây): IDR 1080p gần như mỗi giây tạo cụm gói lớn, gây
  tràn hàng đợi/nghẽn WiFi rồi lặp lại vòng tràn → xin IDR.
- Cursor: nhánh `extract_cursor_direct` trả thẳng bitmap gốc 32x32 của `HCURSOR` (có alpha) và bỏ
  qua `cursor_display_size()`. Máy dev đặt `CursorBaseSize=80` (cỡ lớn) nhưng máy phụ chỉ nhận
  32x32 nên con trỏ bé hơn hẳn máy chính.
- Restore: nhánh `count_attached_displays() >= 2` khi bắt đầu phiên không gọi
  `set_virtual_display_count(1)` nên cờ `VIRTUAL_DISPLAY_ENABLED` vẫn false; khi bấm Dừng,
  `restore_single_display()` thoát ngay ở `if !VIRTUAL_DISPLAY_ENABLED` nên không gỡ màn hình ảo
  và không trả topology về 1 màn hình.

**Quyết định:**
1. **Bộ điều tiết (`crates/netcore/src/feedback.rs`):**
   - Tách hẳn tràn hàng đợi giải mã khỏi mất gói mạng: `queue_drops`/`queue_len` chỉ hạ FPS (tối đa
     về sàn 30 fps), KHÔNG bao giờ hạ bitrate. Tràn đơn lẻ bị bỏ qua; lặp lại ≥2 phản hồi hoặc
     tràn nặng (≥4 khung/cửa sổ) mới hạ FPS.
   - Mất gói thật (mảnh ≥20‰ hoặc mất cả khung ≥ ~1/3 số khung gửi) mới hạ bitrate+fps; mất gói
     nặng (≥80‰ hoặc nhận dưới 50% khung) hạ ngay, nhẹ phải lặp lại ≥2 phản hồi.
   - Sàn thường nâng lên 55% mức người dùng chọn (tối thiểu 3,5 Mbps): 4→3,5 / 8→4,4 / 16→8,8 /
     28→15,4 Mbps để 1080p không nhòe; chỉ khi mất gói RẤT nặng thật sự mới được tụt xuống sàn khẩn
     cấp 25% (tối thiểu 1,5 Mbps) để giữ đường thoát cho chuột/phím.
   - Thêm test `decoder_queue_pressure_never_blurs_bitrate` và cập nhật test sàn/mất gói.
2. **Hàng đợi phản hồi (`crates/app/src/main.rs`):** `feedback_inbox` thành `VecDeque` các bộ
   `(RecvFeedback, thời điểm tới, số khung đã gửi lúc tới)`; ack thread chụp `sent_frames` khi gói
   TSFB tới, vòng gửi xử lý lần lượt từng phản hồi với đúng khoảng thời gian của nó — hết lệch
   cửa sổ do ghi đè.
3. **Giảm bão IDR:** IDR định kỳ đổi từ mỗi 60 khung sang mỗi 3 giây (theo thời gian, không phụ
   thuộc fps); TKRQ ở cả máy nhận và máy gửi giới hạn 1 lần/2 giây; `AU_QUEUE_MAX` 2→3 để hấp thụ
   cụm khung dồn ngắn trước khi phải bỏ khung và xin IDR. Cùng với bitrate không bị kéo về 2 Mbps,
   khung hình đều hơn và chuột kéo đỡ khựng.
4. **Cỡ con trỏ đúng máy chính (`crates/app/src/main.rs`):** `extract_cursor_image` luôn tính
   `cursor_display_size()`; ảnh `extract_cursor_direct` chỉ dùng khi kích thước đã đúng cỡ hiển
   thị, còn lại đi đường `DrawIconEx` vẽ đúng cỡ (giữ màu/alpha) với điểm nóng nhân theo tỉ lệ.
   `cursor_display_size` tách hàm thuần `cursor_size_from(base_reg, sm_cx, dpi)`: có
   `CursorBaseSize` thì nhân DPI/96, thiếu khoá thì dùng thẳng `SM_CXCURSOR` (không nhân DPI hai
   lần). Test `cursor_size_matches_main_display_size_settings` (80@96dpi→80, 80@144dpi→120,
   32@120dpi→40, thiếu khoá giữ nguyên, giá trị rác bị bỏ).
5. **Dừng kết nối gỡ hẳn Extend (`crates/app/src/driver.rs`, `main.rs`):**
   - Thêm `is_virtual_display_name` (khớp "MttVDD"/"Virtual Display Driver", không khớp adapter ảo
     của app khác như MuMu), `virtual_display_attached()` dò adapter MttVDD đang gắn desktop, và
     `mark_virtual_display_present()`.
   - `restore_single_display()` làm khi cờ bật HOẶC `virtual_display_attached()`: gửi
     `SETDISPLAYCOUNT 0`, chờ gỡ, nếu vẫn >1 màn hình thì ép topology Internal; nhánh "màn hình ảo
     đã có sẵn" khi bắt đầu phiên gọi `mark_virtual_display_present()`. Test
     `virtual_display_name_matches_mttvdd_not_other_virtual_adapters`.
6. Bump phiên bản 0.2.75 (`Cargo.toml`, `Cargo.lock`, `crates/app/ui/index.html`).

**Hệ quả / giới hạn trung thực:** máy phát triển chỉ có 1 màn hình vật lý, không có máy thứ hai
trong cùng mạng nên không đo được độ nét/độ mượt/cỡ con trỏ thật giữa hai máy; các test chỉ kiểm
logic thuần và toàn bộ đường biên dịch/clippy/test/gate.

**[CẦN NGƯỜI TEST]** trên hai máy thật (máy chính có driver MttVDD + máy phụ):
(a) Hình ảnh: mở trình duyệt full màn, xem chữ/nền — phải nét, không vỡ khối/nhiễu; xem
`TwinScreen-encoder.log` không còn tụt về 2000 kbps khi `mat_goi=0‰`.
(b) Cỡ con trỏ: đặt cỡ con trỏ Windows ở máy chính (mặc định và cỡ lớn 80px, thử 100%/150% DPI),
so cỡ con trỏ trên máy phụ — phải bằng đúng máy chính (log display ghi `shape WxH` đúng cỡ); thử
mũi tên/bàn tay/chữ I.
(c) Dừng kết nối và đóng app: máy chính phải về 1 màn hình, màn hình ảo MttVDD biến mất khỏi
Windows Settings, không còn treo Extend; thử cả khi màn hình ảo đã bật sẵn từ phiên trước.
(d) Kéo chuột qua lại/kéo cửa sổ: chuyển động phải mượt, không khựng; nếu còn, gửi log cả hai máy
(`TwinScreen-encoder.log`, `-decode.log`, `-display.log`) kèm cấu hình mạng/DPI/độ phân giải.

## D081 — v0.2.76: hết chuột cực kì giật/lag do bão gói hình con trỏ 80 px và gói vị trí nhân ba

**Bối cảnh / yêu cầu người dùng:** sau v0.2.75 người dùng báo "có vấn đề là chuột cực kì giật và
lag". Log thật phiên v0.2.75 (`%TEMP%\\TwinScreen-encoder.log`, mốc "TwinScreen v0.2.75") vẫn êm
`mat_goi=0‰`, không tràn hàng đợi ở phần lớn thời gian, nhưng chính **v0.2.75 mới đổi cỡ con trỏ từ
32×32 lên đúng cỡ máy chính (80×80)** — làm lộ ra lỗi đường truyền con trỏ có sẵn từ trước.

**Nguyên nhân gốc (đọc code đường gửi con trỏ `spawn_cursor_sender` /
`spawn_cursor_shape_worker` / `send_cursor_shape`):**
1. **Hình con trỏ gửi lại 4 lần/giây, mỗi lần qua HAI cổng.** `spawn_cursor_shape_worker` hết
   `recv_timeout(250 ms)` là gửi lại toàn bộ hình con trỏ dù không đổi. `refresh targets` gồm cả
   cổng con trỏ riêng (`port+1`) lẫn cổng hình (`port`). Ở 32×32 (4 KB) đây là ~8 mảnh × 2 cổng ×
   4/s ≈ 64 KB/s (còn chịu được); ở 80×80 (25,6 KB, 26 mảnh 1 KB) thành **~52 gói × 4/s ≈ 210 KB/s
   (≈1,7 Mbps gói 1 KB dồn cục) bắn vào đúng cổng con trỏ `port+1` và cổng hình mỗi 250 ms**. Cụm
   gói này làm đầy đệm nhận `port+1` (gói vị trí TSC1 25 byte bị xếp sau), đè lên gói video, và cứ
   250 ms lại gây một nhịp khựng — cảm giác chuột giật/lag.
2. **Gói vị trí TSC1 gửi 3 bản cho mỗi mẫu đổi vị trí:** 2 bản trùng trên `port+1` + 1 bản sang
   cổng hình, lấy mẫu 2 ms (500 Hz) khi rê nhanh → 1.500 gói nhỏ/giây. Bản trùng cùng số thứ tự bị
   máy nhận bỏ, còn bản sang cổng hình không cần cho bản nhận có `port+1` (từ v0.2.51) nhưng vẫn
   chiếm airtime WiFi/CPU nhận, làm gói con trỏ thật trễ hơn lúc video đang 45–55 fps.

**Quyết định:**
1. **Gửi hình con trỏ đúng kênh, thưa lại (`crates/app/src/main.rs`):**
   - Khi có cổng con trỏ riêng (`port+1`): `spawn_cursor_sender` dựng **socket riêng** cho luồng
     hình con trỏ và **chỉ gửi TSC2 tới `port+1`** (không gửi trùng sang cổng hình, không dùng
     chung socket với video). Chỉ còn fallback socket hình khi không có `port+1` (bản rất cũ).
   - Thời gian gửi lại hình con trỏ đổi từ **250 ms → 2000 ms** (chỉ còn ~0,1 Mbps trung bình, đủ
     phòng mất mảnh UDP); gửi ngay khi con trỏ đổi hình.
   - `send_cursor_shape` giãn **1 ms giữa các mảnh** khi hình > 8 mảnh (80×80 ≈ 26 mảnh ≈ 26 ms cho
     lần đổi hình) để không tạo cú sốc gói trên WiFi/cổng con trỏ.
   - Thêm test `cursor_shape_80px_reassembles_from_port_one_datagrams`: gửi hình 80×80 qua UDP
     localhost, ráp đủ 26 mảnh, kiểm nguyên byte BGRA + điểm nóng + cỡ.
2. **Giảm gói vị trí TSC1 thừa (`spawn_cursor_sender`):**
   - Trên cổng riêng chỉ gửi **1 bản** mỗi lần đổi vị trí/keepalive (mất 1 bản thì bản kế tiếp tới
     sau 2 ms, lúc đứng yên keepalive 40 ms bù) — không gửi 2 bản trùng.
   - Bản dự phòng sang cổng hình chỉ gửi lúc keepalive (40 ms) hoặc khi ẩn/hiện/đổi hình, không
     gửi mỗi mẫu 2 ms. Tổng gói con trỏ khi rê nhanh giảm từ ~1.500 xuống ~500 gói nhỏ/giây.
3. Bump phiên bản 0.2.76 (`Cargo.toml`, `Cargo.lock`, `crates/app/ui/index.html`).

**Hệ quả / giới hạn trung thực:** đây là sửa lỗi đường truyền con trỏ đọc trực tiếp từ code và log;
máy phát triển không có hai máy trong mạng thật nên không tự đo được cảm giác chuột. Nếu còn
giật/lag sau v0.2.76, cần log cả hai máy để phân biệt tiếp giữa WiFi trễ/CPU máy nhận và đường
điều khiển.

**[CẦN NGƯỜI TEST]** trên hai máy thật, cập nhật **cả hai máy** lên v0.2.76:
(a) Rê chuột qua lại liên tục ở máy chính (xem con trỏ máy phụ) và điều khiển từ máy phụ sang máy
chính — cảm giác phải đều, không còn khựng nhịp ~4 lần/giây.
(b) Con trỏ cỡ lớn 80 px/DPI 100–150%: đổi kiểu mũi tên/bàn tay/chữ I phải đúng cỡ, đúng hình.
(c) Máy phụ đang dùng bản cũ hơn v0.2.75 vẫn nên được cập nhật để nhận TSC2 qua `port+1` (bản rất
cũ chỉ nghe cổng hình vẫn có bản dự phòng 25 Hz + khi đổi hình).

## D082 — v0.2.77: hết "máy phụ thành trùng màn hình" và trả máy chính về chỉ màn hình PC không làm crash driver màn hình ảo

**Bối cảnh / yêu cầu người dùng:** sau v0.2.76 người dùng báo kết nối hai máy thì máy phụ
không hiện màn hình mở rộng mà thành trùng màn hình; ý người dùng là khi tắt app/dừng kết nối
thì máy chính còn đúng 1 màn hình ở chế độ chỉ màn hình PC, còn khi kết nối thành công thì máy
phụ là màn hình mở rộng (Extend).

**Bằng chứng thật trên máy chính (`%TEMP%\TwinScreen-encoder.log`, `TwinScreen-capture.log`,
Windows Event Log, `C:\VirtualDisplayDriver\vdd_settings.xml`):**
- Phiên v0.2.76 đầu tiên chụp màn hình ảo ở `(1920,0)` (Extend thật); từ phiên thứ hai trở đi log
  ghi `chup man hinh chinh (khong co driver man hinh ao)` — app rơi về chụp màn hình chính nên
  máy phụ nhận đúng ảnh máy chính (trùng màn hình).
- Event Log `Microsoft-Windows-DriverFrameworks-UserMode` cho thấy driver `mttvdd.dll` crash
  `c0000005` (WUDFUnhandledException) lặp lại gần như mỗi phiên, từ nhiều ngày trước; lần cuối
  Windows báo đã hết lượt khởi động lại (id 10112) và đưa thiết bị `Virtual Display Driver` sang
  lỗi 43 (offline), pipe `MTTVirtualDisplayPipe` biến mất.
- `vdd_settings.xml` có `<count>0</count>` được ghi lúc 08:25:44, crash xảy ra lúc 08:25:49 —
  đúng lúc `restore_single_display()` gửi `SETDISPLAYCOUNT 0`. Driver MttVDD 26.12.3 ghi XML rồi
  gọi `ReloadDriver()`/`InitAdapter()` để gỡ màn hình và crash ở đó. Windows tự bật lại thiết bị
  được vài lần nên lỗi bị che; quá 5 lần thì thiết bị tắt hẳn, từ đó app rơi về màn hình chính.
- Ngoài ra `apply_extend_topology()` cũ chỉ gọi `SetDisplayConfig(SDC_TOPOLOGY_EXTEND)` một lần
  rồi tin là xong, không kiểm chứng Windows đã thật sự ở Extend (>= 2 nguồn hình hoạt động) hay
  vẫn Clone/nhân bản.

**Quyết định:**
1. **Không gửi `SETDISPLAYCOUNT 0` khi dừng/đóng app (`crates/app/src/driver.rs`):**
   - `restore_single_display()` chỉ dùng `SetDisplayConfig(SDC_APPLY | SDC_TOPOLOGY_INTERNAL |
     SDC_SAVE_TO_DATABASE)` để đưa máy chính về chế độ chỉ màn hình PC (PC screen only), và kiểm
     chứng bằng `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` chỉ còn 1 nguồn hình hoạt động. Không
     gỡ màn hình khỏi driver nên không kích hoạt đường crash của MttVDD; lần kết nối sau chỉ cần
     bật lại Extend, không nạp lại driver. Nếu đã 1 nguồn hình thì không gọi gì thêm (idempotent).
   - Thêm `virtual_display_present()` dò adapter MttVDD trong danh sách màn hình kể cả khi đang
     tắt khỏi desktop (đang ở chế độ chỉ màn hình PC), để phiên sau biết driver đã bật sẵn
     (`count >= 1`) mà không gửi `SETDISPLAYCOUNT 1` lần nữa. Chỉ gửi `SETDISPLAYCOUNT 1` khi
     chưa từng thấy adapter MttVDD (lần đầu bật driver).
   - Thêm `active_display_source_count()` (đếm nguồn hình duy nhất đang hoạt động qua
     `QueryDisplayConfig`, kèm hàm thuần `distinct_source_count` để test) và
     `extend_topology_active()` (>= 2 nguồn). Test
     `active_source_count_distinguishes_extend_from_clone_or_single` và
     `display_config_active_sources_is_readable` (đọc DisplayConfig thật trên máy chạy).
2. **Kiểm chứng Extend thật (`apply_extend_topology`):** đặt `SDC_TOPOLOGY_EXTEND |
   SDC_SAVE_TO_DATABASE` rồi kiểm `extend_topology_active()`; chưa đủ 2 nguồn thì thử lại tối đa
   ~3 giây, không đạt trả lỗi rõ (mã SetDisplayConfig + số nguồn hiện tại) thay vì tiếp tục ở
   Clone/nhân bản.
3. **Không bao giờ lặng lẽ gửi màn hình chính (`crates/app/src/main.rs`):**
   - Nếu driver màn hình ảo không bật được (chưa cài/đang lỗi 43/không mở được pipe) → trả lỗi
     hướng dẫn bật lại `Virtual Display Driver` trong Device Manager hoặc khởi động lại máy, ghi
     log `khong bat duoc man hinh ao: ...`; không rơi về `DxgiCapture::new()` chụp màn hình chính.
   - Nếu không chuyển được Extend → gọi lại topology chỉ màn hình PC rồi trả lỗi hướng dẫn thử
     Win+P > Extend; không gửi hình máy chính.
   - Chỉ chụp màn hình ảo (`capturing_virtual = true`); vòng chụp và vòng thử lại kiểm
     `extend_topology_active()` thay vì `count_attached_displays()` (vì màn hình ảo vẫn gắn nhưng
     không hoạt động ở chế độ chỉ màn hình PC). Ghi log `man hinh ao: ...` đầu phiên.
4. Bump phiên bản 0.2.77 (`Cargo.toml`, `Cargo.lock`, `crates/app/ui/index.html`).

**Hệ quả / giới hạn trung thực:** máy phát triển chỉ có 1 màn hình vật lý và driver MttVDD hiện
đang offline do lỗi 43 (cần quyền Admin để bật lại, công cụ hiện tại không nâng quyền được), nên
không tự kiểm chứng được luồng Extend → chỉ màn hình PC → Extend trên hai máy/driver thật. Các
test tự động chỉ kiểm logic đếm nguồn hình, đọc DisplayConfig thật trên desktop hiện tại, các
test cũ và toàn bộ gate. Việc giữ màn hình ảo ở trạng thái gắn nhưng không hoạt động thay cho gỡ
hẳn là đánh đổi có chủ đích để tránh crash driver đã được chứng minh trong Event Log.

**Lưu ý cho máy đang bị lỗi 43:** một lần mở Device Manager → Display adapters → chuột phải
`Virtual Display Driver` → Enable device (hoặc Disable rồi Enable, hoặc khởi động lại máy) để
Windows bật lại thiết bị; sau đó bản v0.2.77 sẽ không gửi `SETDISPLAYCOUNT 0` nên không tái kích
hoạt crash nữa.

**[CẦN NGƯỜI TEST]** trên hai máy thật, cập nhật **cả hai máy** lên v0.2.77:
(a) Sau khi bật lại thiết bị MttVDD (hoặc khởi động lại máy), kết nối: trên máy chính Windows
Settings > Display phải thấy 2 màn hình ở chế độ **Extend** (màn hình ảo là màn hình mở rộng, không
phải Duplicate); máy phụ hiển thị màn hình ảo khác màn hình chính (kéo một cửa sổ sang màn hình ảo
thì chỉ thấy ở máy phụ).
(b) Bấm Dừng kết nối/đóng app: máy chính về đúng 1 màn hình ở chế độ **PC screen only**; log
encoder ghi `man hinh ao: ...`, không còn lỗi driver; kiểm Windows Event Log không còn crash
`mttvdd.dll` mới.
(c) Kết nối lại 3–5 lần liên tiếp: lần nào cũng vào Extend, không lần nào máy phụ thành trùng màn
hình, không phải bật lại driver; kiểm tra thiết bị vẫn OK trong Device Manager.
(d) Nếu lỗi: gửi `%TEMP%\TwinScreen-encoder.log` máy chính, log máy phụ và trạng thái
Device Manager của `Virtual Display Driver`.

## D083 — v0.2.78: bỏ `SDC_SAVE_TO_DATABASE` (Windows trả mã 87) và chờ topology ổn định; xác nhận gốc lỗi driver MttVDD

**Bối cảnh:** sau khi phát hành v0.2.77, người dùng báo lỗi máy chính:
`không mở được pipe driver MttVDD ... 0x80070002` — đúng trạng thái thiết bị
`ROOT\DISPLAY\0001` (Virtual Display Driver) đang lỗi 43/offline, không có pipe.

**Đã kiểm chứng thật trên máy dev (có dùng UAC để sửa thiết bị):**
- Nguyên nhân offline: driver MttVDD 26.12.3 crash khi nhận `SETDISPLAYCOUNT` (cả `0` lẫn `1`):
  gửi thử `SETDISPLAYCOUNT 1` qua pipe lúc 10:33:23 sinh đúng cặp event 10111/10120
  (`mttvdd.dll`, WUDFUnhandledException) như trước. Tức lỗi không riêng lệnh `0`; **mọi lần
  driver nạp lại (ReloadDriver/InitAdapter) đều crash** trên bản driver này, Windows tự bật lại
  tối đa 5 lần rồi tắt hẳn thiết bị. Vì vậy app tuyệt đối không được gửi `SETDISPLAYCOUNT` khi
  adapter MttVDD đã có (dù đang tắt khỏi desktop): chỉ cần `SetDisplayConfig` bật Extend/Internal.
- Đã khôi phục thiết bị bằng `pnputil /restart-device ROOT\DISPLAY\0001` (quyền Admin): trạng
  thái OK, pipe trở lại. Trong `vdd_settings.xml` đặt `<count>1</count>` rồi restart thiết bị
  (không qua pipe): driver dựng sẵn adapter `\\.\DISPLAY38` (Root\MttVDD) mà không crash,
  không có event lỗi mới. Đây là cách bật màn hình ảo an toàn cho bản driver 26.12.3.
- Thử thật các cờ `SetDisplayConfig` trên máy:
  - `SDC_APPLY | SDC_TOPOLOGY_EXTEND | SDC_SAVE_TO_DATABASE` (0x284) → **87
    ERROR_INVALID_PARAMETER**.
  - `SDC_APPLY | SDC_TOPOLOGY_INTERNAL | SDC_SAVE_TO_DATABASE` (0x281) → **87**.
  - `SDC_APPLY | SDC_TOPOLOGY_EXTEND` (0x84) → 0, cho 2 màn hình (`DISPLAY1` 1920x1080,
    `DISPLAY38` 1920,0 1920x1080) = Extend thật.
  - `SDC_APPLY | SDC_TOPOLOGY_INTERNAL` (0x81) → 0, sau ~2 giây còn 1 màn hình `DISPLAY1` =
    PC screen only.
  - Sau khi về Internal, gọi Extend một lần ngay có thể trả 0 nhưng Windows chưa kịp bật lại
    `DISPLAY38`; gọi lại sau ít giây thì lên đủ 2 màn hình. Vì vậy vòng kiểm chứng phải kiên
    nhẫn (20 lần × 250 ms ≈ 5 giây cho mỗi chiều) thay vì 3 giây.

**Quyết định:**
1. Bỏ hoàn toàn `SDC_SAVE_TO_DATABASE` trong `apply_extend_topology()` và
   `apply_internal_topology()`; chỉ dùng `SDC_APPLY | SDC_TOPOLOGY_EXTEND` /
   `SDC_APPLY | SDC_TOPOLOGY_INTERNAL`.
2. Tăng thời gian tự kiểm chứng topology lên tối đa ~5 giây mỗi chiều (20 × 250 ms), vẫn kiểm
   `QueryDisplayConfig` để chắc chắn Extend có >= 2 nguồn hình và Internal còn 1 nguồn.
3. Thêm test chẩn đoán `#[ignore]` `topology_roundtrip_internal_extend_on_real_desktop` để chạy
   thủ công trên máy có màn hình ảo (Internal → Extend → Internal kiểm bằng DisplayConfig thật).
4. Giữ nguyên chính sách v0.2.77: không bao giờ lặng lẽ chụp màn hình chính, không gửi
   `SETDISPLAYCOUNT 0`; chỉ gửi `SETDISPLAYCOUNT 1` khi hoàn toàn chưa thấy adapter MttVDD (máy
   mới cài chưa từng bật). Với bản driver 26.12.3, nếu thiếu adapter nên đặt `<count>1</count>`
   trong `C:\VirtualDisplayDriver\vdd_settings.xml` rồi restart `ROOT\DISPLAY\0001` trong
   Device Manager (hoặc `pnputil /restart-device ROOT\DISPLAY\0001` bằng Admin) thay vì gửi
   lệnh qua pipe.
5. Bump phiên bản 0.2.78.

**Hệ quả / giới hạn:** đã tự tay kiểm chứng Extend ↔ Internal bằng `SetDisplayConfig` thật trên
máy có `DISPLAY38`; chưa có hai máy để kiểm luồng truyền hình thật. Lệnh `SETDISPLAYCOUNT 1` chỉ
còn dùng cho máy chưa từng có adapter, và trên driver 26.12.3 có thể làm crash một lần trước khi
Windows tự nạp lại với `count=1`.

**[CẦN NGƯỜI TEST]** hai máy thật: cập nhật **cả hai máy** lên v0.2.78; máy chính cần
`Virtual Display Driver` trạng thái OK (như đã sửa) và `vdd_settings.xml` có `<count>1</count>`;
kết nối → máy chính Extend 2 màn hình, máy phụ là màn hình ảo; dừng/đóng app → chỉ 1 màn hình
PC screen only; không phát sinh event crash `mttvdd.dll` mới; kết nối lại nhiều lần vẫn Extend.


## D084 — v0.2.79: hết lỗi máy phụ tối/đen khi chuột rời màn hình mở rộng

**Bối cảnh / yêu cầu người dùng:** khi rê con trỏ chuột trên máy chính quay lại màn hình
chính thì màn hình mở rộng/máy phụ bị tối/đen; rê chuột vào lại màn hình mở rộng thì sáng lên.

**Nguyên nhân (tìm trong vòng gửi `run_net_send_capture`, `crates/app/src/main.rs`):**
- Bản sao khung tĩnh `last_nv12` dùng để phát lại khi desktop ảo đứng yên chỉ được cập nhật khi
  `last_nv12.is_none() || last_sent_at.elapsed() >= 2 giây`. Nhưng `last_sent_at` được đặt lại sau
  MỖI khung, nên lúc đang gửi liên tục (cách nhau ~16 ms) điều kiện `>= 2 giây` không bao giờ đúng:
  `last_nv12` bị đóng băng ở khung ĐẦU TIÊN của phiên.
- Khung đầu tiên đó thường là khung đen/trống ngay lúc màn hình ảo vừa bật Extend (hoặc khung nền
  tối tạm Y=32 nếu 8 giây đầu chưa có khung). Khi chuột ở màn hình chính, desktop ảo đứng yên nên
  Desktop Duplication không trả khung mới (`next_frame()` trả `Ok(None)`); vòng gửi phát lại
  `last_nv12` mỗi 2 giây → máy nhận nhận và vẽ đúng khung đen cũ đó. Chuột vào lại màn hình mở rộng
  làm desktop ảo đổi → có khung thật mới → máy phụ sáng lại. Đúng triệu chứng người dùng mô tả.
- `solid_sent` (cờ chỉ phát khung nền tối tạm một lần) cũng không được đặt lại khi đã có khung thật
  hay khi đổi kích thước.

**Quyết định:**
1. Thêm hàm thuần `remember_last_frame(&mut Option<Vec<u8>>, &[u8])`: cập nhật bản sao khung thật
   GẦN NHẤT ở MỌI khung được xử lý (kể cả khi khoảng cách giữa hai khung nhỏ hơn 2 giây), tái dùng
   dung lượng `Vec` cũ để không cấp phát lại, và là bản sao độc lập với bộ đệm nguồn. Thêm test
   `remember_last_frame_replaces_stale_frame_every_time`.
2. `solid_sent` được đặt lại `false` khi đọc được khung thật và khi đổi kích thước (reset
   `last_nv12`), để khung nền tạm chỉ dùng đúng lúc chưa có hình.
3. Giữ nguyên nhịp phát lại khung tĩnh 2 giây và các phần capture/encode/decode khác (không đổi
   hành vi mạng, topology hay driver).
4. Bump phiên bản 0.2.79 (`Cargo.toml`, `Cargo.lock`, `crates/app/ui/index.html`).

**Hệ quả / giới hạn trung thực:** đã kiểm test đơn vị của hàm lưu khung và toàn bộ gate; chưa tự
tái hiện được lỗi đen/sáng trên hai máy thật vì không có log máy phụ 192.168.1.170 và không truy
cập được máy phụ. Log máy chính vẫn ghi nhận vòng xin IDR (`TKRQ`) và bỏ khung khi hàng đợi giải mã
tràn trong lúc hình chuyển động mạnh — đó là vấn đề trơn/trễ riêng, không phải nguyên nhân màn hình
đen khi desktop tĩnh, chưa sửa trong bản này.

**[CẦN NGƯỜI TEST]** trên hai máy thật, cập nhật **cả hai máy** lên v0.2.79: kết nối để máy chính
Extend và máy phụ hiện màn hình mở rộng; rê chuột vào màn hình mở rộng rồi quay lại màn hình chính
và để yên vài giây — máy phụ phải giữ đúng hình màn hình mở rộng gần nhất (không tối/đen), rê vào
lại vẫn sáng bình thường; thử cả khi đang mở cửa sổ/video ở màn hình mở rộng rồi rời chuột. Nếu
còn đen, gửi `%TEMP%\TwinScreen-encoder.log` máy chính và `TwinScreen-decode.log`,
`TwinScreen-display.log` máy phụ.

## D085 — v0.2.80: giảm tải CPU/RAM máy chính khi vẫn mở rộng kiểu HDMI

**Yêu cầu người dùng:** giữ cách dùng như cắm dây HDMI (máy phụ hiện desktop mở rộng của
máy chính, chuột/phím hoạt động liền mạch), nhưng máy chính không bị quá tải CPU/RAM để còn chạy
nhiều tab/tác vụ nặng. Đã giải thích rõ trong hội thoại: không thể chuyển hẳn việc chụp + nén + gửi
sang máy phụ (muốn vậy phải gửi ảnh thô ~1,5 Gbps ở 1080p60), nên hướng làm là giảm thẳng chi phí
của máy chính.

**Đã làm:**
1. **Hồ sơ "Tiết kiệm máy chính" (`quality=eco`):** chụp/nén **1280×720 @ 30 fps, 4 Mbps**
   (`crates/app/src/server.rs`, thêm lựa chọn trong `crates/app/ui/index.html`). Ít điểm ảnh
   2,25 lần và ít khung 2 lần so với 1080p60 → giảm mạnh CPU/RAM đệm của máy chính lúc hình động.
2. **Đường GPU BGRA → NV12 (+ scale) trên máy chính:** `pipeline::BgraToNv12Gpu` dùng
   `ID3D11VideoProcessor` với texture chụp `owned` làm đầu vào trực tiếp (capture tạo texture này
   với cờ `D3D11_BIND_RENDER_TARGET`), màu RGB đầy đủ → NV12 BT.601 dải giới hạn giống công thức
   CPU, chỉ đọc NV12 (3,1 MB ở 1080p, 1,38 MB ở 720p) về CPU thay vì đọc BGRA 8,3 MB + scale +
   đổi màu trên CPU. `DxgiCapture::read_nv12_gpu_into` tự dựng lại khi đổi texture/cỡ; driver
   không nhận hoặc lỗi giữa chừng thì ghi chú vào `TwinScreen-capture.log` và quay về đường CPU cũ
   (`Nv12Reader` AVX2), không rớt khung.
   - **Đo trên máy phát triển** (i5-1135G7, Iris Xe, bản `--release`, ảnh tổng hợp, phiên v0.2.79
     đang chạy song song nên số tuyệt đối cao hơn D034; cùng điều kiện cho cả hai đường):
     - 1920×1080 cùng cỡ: CPU cũ **6,29 ms/khung**, GPU mới **7,30 ms/khung** → **GPU chậm hơn**,
       nên giữ đường CPU cho cùng cỡ.
     - 1280×720 (scale từ 1080p): GPU mới **4,49 ms/khung** (đường CPU cũ phải đọc đủ BGRA
       8,3 MB, scale bằng CPU và cấp phát lại 8,3 MB mỗi khung nên chậm hơn nhiều; chưa đo số cụ
       thể của đường cũ ở 720p) → dùng GPU cho mọi trường hợp phải scale.
   - Test `gpu_bgra_to_nv12_matches_cpu_reference`: màu GPU lệch CPU ≤ 2 đơn vị trên 6 mảng màu
     (đen/trắng/xanh/đỏ/xám) và scale 96×32 → 48×16 cho ô trắng ~235; máy không có video
     processor thì test bỏ qua (đường CPU là dự phòng).
3. **Tự điều tiết theo CPU toàn máy chính (`CpuPressureCap`):** đọc `GetSystemTimes` mỗi cửa sổ
   thống kê ~2 giây. Nếu CPU toàn máy bận ≥ 75% hai mẫu liên tiếp (mở nhiều tab, biên dịch...) thì
   hạ trần nhịp gửi 60 → 30 fps; nếu ≤ 50% ba mẫu liên tiếp thì nâng lại hồ sơ gốc. Hồ sơ vốn đã
   ≤ 30 fps (`eco`) không bị can thiệp; mất mẫu (`None`) không bị coi là bận; có ghi chú
   `may chinh ban ... ha tran gui` / `may chinh ranh ... nang tran gui` vào
   `TwinScreen-encoder.log`. Hàm thuần `system_busy_ratio` + `CpuPressureCap::observe` có test.
4. Bump phiên bản 0.2.80 (`Cargo.toml`, `Cargo.lock`, `crates/app/ui/index.html`).

**Chưa làm / giới hạn trung thực:**
- Chưa làm zero-copy texture GPU thẳng vào MFT mã hoá phần cứng (bỏ hẳn đọc NV12 về CPU); đó là
  bước tiếp theo nếu vẫn cần nhẹ hơn nữa, rủi ro phụ thuộc driver cao hơn.
- `remember_last_frame` vẫn chép 3,1 MB mỗi khung (ở 720p còn 1,38 MB) và MFT vẫn chép NV12 vào
  bộ đệm mẫu; chưa tối ưu trong bản này.
- Chưa đo lại mức tiết kiệm CPU/RAM thật của hai máy trong phiên dùng thật (chỉ đo bench đơn lẻ
  từng chặng và test đơn vị); chưa có log máy phụ 192.168.1.170 hiện tại.

**[CẦN NGƯỜI TEST]** hai máy thật, cập nhật **cả hai máy** lên v0.2.80:
1. Chọn hồ sơ "Tiết kiệm máy chính" → kết nối Extend → máy phụ vẫn hiện desktop mở rộng, chữ hơi
   mềm hơn nhưng đúng màu; xem `TwinScreen-capture.log` máy chính không có dòng
   `duong GPU BGRA->NV12 ...` lặp lại (lỗi) — nếu có thì app vẫn chạy bằng đường CPU.
2. Mở nhiều tab/tác vụ nặng trên máy chính đến khi CPU toàn máy ≥ 75% vài giây → log báo hạ
   60 → 30 fps, máy chính đỡ giật; tắt bớt tab, sau ~6 giây log báo nâng lại 60 fps.
3. So sánh CPU/RAM tiến trình TwinScreen và độ giật của máy chính giữa hồ sơ Cân bằng và Tiết kiệm
   máy chính khi mở cùng số tab; gửi log nếu màu bị lệch hoặc đường GPU lỗi.
