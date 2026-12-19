//! Vòng lặp cục bộ baseline: NV12 CPU -> encode -> decode, đo thời gian từng chặng.
//!
//! Đây là đường đo baseline, KHÔNG phải đường sản phẩm D014 (GPU-only).
//! Dùng để kiểm chứng nối ống và đo độ trễ từng chặng trên một máy.

use std::time::Instant;

use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};

use crate::capture::DxgiCapture;
use crate::decode::MfH264Decoder;
use crate::encode::MfH264Encoder;
use crate::traits::{
    BackendError, BackendResult, CaptureBackend, DecodeBackend, EncodeBackend, FrameMeta,
    FramePayload, VideoFrame,
};

#[derive(Debug, Clone, Default)]
pub struct StageTiming {
    pub frames: u32,
    pub encode_ms_total: f64,
    pub decode_ms_total: f64,
    pub encode_ms_max: f64,
    pub decode_ms_max: f64,
}

impl StageTiming {
    pub fn encode_avg_ms(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.encode_ms_total / self.frames as f64
        }
    }

    pub fn decode_avg_ms(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.decode_ms_total / self.frames as f64
        }
    }
}

/// Chuyển BGRA (packed) sang NV12 (CPU). Baseline only.
pub fn bgra_to_nv12(bgra: &[u8], width: u32, height: u32) -> BackendResult<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let expected = w * h * 4;
    if bgra.len() < expected {
        return Err(BackendError::Message(format!(
            "TS-PIPE-001 BGRA quá nhỏ: {} < {expected}",
            bgra.len()
        )));
    }
    let mut out = vec![0u8; w * h * 3 / 2];
    // Dùng chung đường SSE2 với `Nv12Reader` (đã được test trùng từng byte với
    // bản tham chiếu scalar). Đường CPU chỉ còn là dự phòng nhưng vẫn nhanh.
    unsafe { bgra_pitch_to_nv12_into(bgra.as_ptr(), w * 4, w, h, &mut out) };
    Ok(out)
}

/// Đổi NV12 sang BGRA, ghi vào bộ đệm có sẵn để dùng lại (không cấp phát mỗi khung).
///
/// Giữ đúng dạng vòng lặp phẳng theo từng điểm ảnh: đo ở 1080p cho ~1,1 ms/lần,
/// trong khi bản "tối ưu" ghi 2 điểm ảnh mỗi cặp U,V lại chậm gấp ~7 lần vì
/// trình biên dịch không vector hóa được. `DECISIONS.md` D029.
pub fn nv12_to_bgra_into(
    out: &mut Vec<u8>,
    nv12: &[u8],
    width: u32,
    height: u32,
) -> BackendResult<()> {
    let w = width as usize;
    let h = height as usize;
    let expected = w * h * 3 / 2;
    if w == 0 || h == 0 || nv12.len() < expected {
        return Err(BackendError::Message(format!(
            "TS-PIPE-002 NV12 quá nhỏ: {} < {expected}",
            nv12.len()
        )));
    }
    out.clear();
    out.resize(w * h * 4, 255);
    nv12_to_bgra_slice(out.as_mut_slice(), nv12, w, h);
    Ok(())
}

/// Nhận `&mut [u8]` thay vì `&mut Vec<u8>` để trình biên dịch biết vùng ghi
/// không chồng lấn vùng đọc (noalias) và tự vector hóa vòng lặp.
fn nv12_to_bgra_slice(dst: &mut [u8], nv12: &[u8], w: usize, h: usize) {
    #[cfg(target_arch = "x86_64")]
    if w.is_multiple_of(8) {
        // Đường nhanh SSE2 (luôn có trên x64): 8 điểm ảnh mỗi vòng.
        // Gọi hàm bật SSE2: an toàn vì mọi CPU x64 đều có SSE2.
        unsafe { nv12_to_bgra_sse2(dst, nv12, w, h) };
        return;
    }
    nv12_to_bgra_scalar(dst, nv12, w, h);
}

fn nv12_to_bgra_scalar(dst: &mut [u8], nv12: &[u8], w: usize, h: usize) {
    let (y_plane, uv_plane) = nv12.split_at(w * h);
    for row in 0..h {
        let y_row = &y_plane[row * w..row * w + w];
        let uv_off = (row / 2) * w;
        let uv_row = &uv_plane[uv_off..uv_off + w];
        let d_row = &mut dst[row * w * 4..(row + 1) * w * 4];
        // Giữ vòng lặp theo chỉ số để trình biên dịch vector hóa; viết bằng
        // iterator làm chậm rõ rệt ở 1080p.
        #[allow(clippy::needless_range_loop)]
        for col in 0..w {
            let c = y_row[col] as i32 - 16;
            let uvi = col & !1;
            let d = uv_row[uvi] as i32 - 128;
            let e = uv_row[uvi + 1] as i32 - 128;
            let y = 298 * c;
            let i = col * 4;
            d_row[i] = ((y + 516 * d + 128) >> 8).clamp(0, 255) as u8;
            d_row[i + 1] = ((y - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
            d_row[i + 2] = ((y + 409 * e + 128) >> 8).clamp(0, 255) as u8;
        }
    }
}

/// 8 điểm ảnh mỗi vòng bằng SSE2. Dùng `_mm_madd_epi16` để nhân hệ số BT.601
/// trong 32 bit (tránh tràn 16 bit), rồi gói dần về byte có bão hòa 0..255.
///
/// Đo trên i5-1135G7 ở 1080p: bản vô hướng ~25 ms/khung, bản SSE2 ~1,4 ms/khung
/// (nhanh hơn ~17 lần), kết quả từng byte khớp công thức tham chiếu
/// (`tests::nv12_to_bgra_matches_reference`). `DECISIONS.md` D029.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
fn nv12_to_bgra_sse2(dst: &mut [u8], nv12: &[u8], w: usize, h: usize) {
    use core::arch::x86_64::*;
    let (y_plane, uv_plane) = nv12.split_at(w * h);
    let zero = _mm_setzero_si128();
    let c16 = _mm_set1_epi16(16);
    let c128 = _mm_set1_epi16(128);
    let c128_32 = _mm_set1_epi32(128);
    let k_y = _mm_set1_epi32(298);
    let k_b = _mm_set1_epi32(516);
    let k_gu = _mm_set1_epi32(-100);
    let k_gv = _mm_set1_epi32(-208);
    let k_r = _mm_set1_epi32(409);
    let alpha = _mm_set1_epi16(-256i16); // 0xFF00 -> byte alpha = 255
    let sh = |v: __m128i| _mm_srai_epi32::<8>(v);
    let clamp16 = |v: __m128i| _mm_min_epi16(_mm_max_epi16(v, zero), _mm_set1_epi16(255));

    for row in 0..h {
        let y_row = &y_plane[row * w..row * w + w];
        let uv_row = &uv_plane[(row / 2) * w..(row / 2) * w + w];
        let d_row = &mut dst[row * w * 4..(row + 1) * w * 4];
        let mut col = 0usize;
        while col + 8 <= w {
            // 8 mức xám -> hai nhóm 4 i32: [c0..c3] và [c4..c7]
            let y8 = unsafe { _mm_loadl_epi64(y_row[col..].as_ptr().cast()) };
            let y16 = _mm_sub_epi16(_mm_unpacklo_epi8(y8, zero), c16);
            let c_lo = _mm_unpacklo_epi16(y16, zero);
            let c_hi = _mm_unpackhi_epi16(y16, zero);
            // 8 cặp U,V: [u0,v0,u1,v1,u2,v2,u3,v3] (mỗi cặp dùng cho 2 điểm ảnh)
            let uv8 = unsafe { _mm_loadl_epi64(uv_row[col..].as_ptr().cast()) };
            let uv16 = _mm_unpacklo_epi8(uv8, zero);
            // U nằm ở lane chẵn, V ở lane lẻ -> nhân đôi đúng cặp cho mỗi nhóm.
            let u_lo = _mm_shufflelo_epi16::<0b10_10_00_00>(uv16);
            let v_lo = _mm_shufflelo_epi16::<0b11_11_01_01>(uv16);
            let u_hi = _mm_shufflehi_epi16::<0b10_10_00_00>(uv16);
            let v_hi = _mm_shufflehi_epi16::<0b11_11_01_01>(uv16);
            let d_lo = _mm_unpacklo_epi16(_mm_sub_epi16(u_lo, c128), zero);
            let e_lo = _mm_unpacklo_epi16(_mm_sub_epi16(v_lo, c128), zero);
            let d_hi = _mm_unpackhi_epi16(_mm_sub_epi16(u_hi, c128), zero);
            let e_hi = _mm_unpackhi_epi16(_mm_sub_epi16(v_hi, c128), zero);
            let bb_lo = _mm_add_epi32(
                _mm_madd_epi16(c_lo, k_y),
                _mm_add_epi32(_mm_madd_epi16(d_lo, k_b), c128_32),
            );
            let gg_lo = _mm_add_epi32(
                _mm_add_epi32(_mm_madd_epi16(c_lo, k_y), _mm_madd_epi16(d_lo, k_gu)),
                _mm_add_epi32(_mm_madd_epi16(e_lo, k_gv), c128_32),
            );
            let rr_lo = _mm_add_epi32(
                _mm_madd_epi16(c_lo, k_y),
                _mm_add_epi32(_mm_madd_epi16(e_lo, k_r), c128_32),
            );
            let bb_hi = _mm_add_epi32(
                _mm_madd_epi16(c_hi, k_y),
                _mm_add_epi32(_mm_madd_epi16(d_hi, k_b), c128_32),
            );
            let gg_hi = _mm_add_epi32(
                _mm_add_epi32(_mm_madd_epi16(c_hi, k_y), _mm_madd_epi16(d_hi, k_gu)),
                _mm_add_epi32(_mm_madd_epi16(e_hi, k_gv), c128_32),
            );
            let rr_hi = _mm_add_epi32(
                _mm_madd_epi16(c_hi, k_y),
                _mm_add_epi32(_mm_madd_epi16(e_hi, k_r), c128_32),
            );
            let bb = clamp16(_mm_packs_epi32(sh(bb_lo), sh(bb_hi)));
            let gg = clamp16(_mm_packs_epi32(sh(gg_lo), sh(gg_hi)));
            let rr = clamp16(_mm_packs_epi32(sh(rr_lo), sh(rr_hi)));
            // Mỗi lane 16 bit = hai byte (B thấp, G cao); lane kia = R|A.
            let bg = _mm_or_si128(_mm_slli_epi16(gg, 8), bb);
            let ra = _mm_or_si128(rr, alpha);
            let out_lo = _mm_unpacklo_epi16(bg, ra);
            let out_hi = _mm_unpackhi_epi16(bg, ra);
            unsafe {
                _mm_storeu_si128(d_row[col * 4..].as_mut_ptr().cast(), out_lo);
                _mm_storeu_si128(d_row[col * 4 + 16..].as_mut_ptr().cast(), out_hi);
            }
            col += 8;
        }
        // Phần dư (nếu w không chia hết 8): xử lý nốt bằng vô hướng.
        while col < w {
            let c = y_row[col] as i32 - 16;
            let uvi = col & !1;
            let d = uv_row[uvi] as i32 - 128;
            let e = uv_row[uvi + 1] as i32 - 128;
            let y = 298 * c;
            let i = col * 4;
            d_row[i] = ((y + 516 * d + 128) >> 8).clamp(0, 255) as u8;
            d_row[i + 1] = ((y - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
            d_row[i + 2] = ((y + 409 * e + 128) >> 8).clamp(0, 255) as u8;
            col += 1;
        }
    }
}

/// Đổi NV12 sang BGRA cho đường hiển thị ở máy nhận (đảo ngược `bgra_to_nv12`, BT.601).
pub fn nv12_to_bgra(nv12: &[u8], width: u32, height: u32) -> BackendResult<Vec<u8>> {
    let mut out = Vec::new();
    nv12_to_bgra_into(&mut out, nv12, width, height)?;
    Ok(out)
}

/// Chạy vòng lặp encode->decode trên các frame NV12 CPU có sẵn.
pub fn encode_decode_loop(
    encoder: &mut MfH264Encoder,
    decoder: &mut MfH264Decoder,
    frames: &[Vec<u8>],
    width: u32,
    height: u32,
) -> BackendResult<StageTiming> {
    let mut t = StageTiming::default();
    for (i, nv12) in frames.iter().enumerate() {
        let frame = VideoFrame {
            meta: FrameMeta {
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width,
                height,
                timestamp_100ns: i as i64,
                keyframe: i == 0,
            },
            payload: FramePayload::Cpu(nv12.clone()),
        };

        let e0 = Instant::now();
        let packet = encoder.encode(&frame)?;
        let e_ms = e0.elapsed().as_secs_f64() * 1000.0;
        t.encode_ms_total += e_ms;
        t.encode_ms_max = t.encode_ms_max.max(e_ms);

        if let Some(packet) = packet {
            let d0 = Instant::now();
            let _decoded = decoder.decode(&packet)?;
            let d_ms = d0.elapsed().as_secs_f64() * 1000.0;
            t.decode_ms_total += d_ms;
            t.decode_ms_max = t.decode_ms_max.max(d_ms);
            t.frames += 1;
        }
    }
    Ok(t)
}

/// Đọc BGRA từ texture GPU về CPU (baseline đo lường; KHÔNG dùng cho đường sản phẩm D014).
pub fn read_texture_bgra(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) -> BackendResult<(Vec<u8>, u32, u32)> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.MiscFlags = 0;
    desc.MipLevels = 1;
    desc.ArraySize = 1;

    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging)) }
        .map_err(|e| BackendError::Message(format!("TS-PIPE-010 staging: {e}")))?;
    let staging =
        staging.ok_or_else(|| BackendError::Message("TS-PIPE-010 missing staging".into()))?;

    unsafe { context.CopyResource(&staging, texture) };

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
        .map_err(|e| BackendError::Message(format!("TS-PIPE-011 map: {e}")))?;

    let width = desc.Width;
    let height = desc.Height;
    let row_pitch = mapped.RowPitch as usize;
    let src = mapped.pData as *const u8;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    for row in 0..(height as usize) {
        let src_row = unsafe { src.add(row * row_pitch) };
        let dst_row = &mut out[row * (width as usize) * 4..(row + 1) * (width as usize) * 4];
        unsafe {
            std::ptr::copy_nonoverlapping(src_row, dst_row.as_mut_ptr(), (width as usize) * 4)
        };
    }
    unsafe { context.Unmap(&staging, 0) };
    Ok((out, width, height))
}

/// Chuyển một khung BGRA (có `pitch` byte mỗi hàng) sang NV12 BT.601.
///
/// Đường Y dùng SSE2: mỗi lần 4 điểm ảnh, cộng dồn bằng `pmaddwd` nên không
/// tràn số. Đường U/V lấy mẫu tại điểm ảnh chẵn (giống bản tham chiếu cũ) để
/// hình sau giải nén không đổi màu so với trước.
///
/// # Safety
/// `src` phải trỏ tới vùng đọc được ít nhất `pitch * h` byte.
pub unsafe fn bgra_pitch_to_nv12_into(
    src: *const u8,
    pitch: usize,
    w: usize,
    h: usize,
    out: &mut Vec<u8>,
) {
    out.resize(w * h * 3 / 2, 0);
    let (y_plane, uv_plane) = out.split_at_mut(w * h);
    unsafe {
        for row in 0..h {
            let srow = src.add(row * pitch);
            y_row(srow, y_plane.as_mut_ptr().add(row * w), w);
        }
        for row in (0..h).step_by(2) {
            let srow = src.add(row * pitch);
            let uv = uv_plane.as_mut_ptr().add((row / 2) * w);
            uv_row(srow, uv, w);
        }
    }
}

#[inline]
unsafe fn y_row(src: *const u8, dst: *mut u8, w: usize) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            unsafe { y_row_avx2(src, dst, w) };
            return;
        }
        if std::arch::is_x86_feature_detected!("sse2") {
            unsafe { y_row_sse2(src, dst, w) };
            return;
        }
    }
    unsafe { y_row_scalar(src, dst, w) };
}

/// Hàng Y bằng AVX2: 16 điểm ảnh mỗi vòng (mỗi thanh ghi 256-bit giữ 8 điểm
/// ảnh BGRA). Kết quả trùng từng byte với `y_row_scalar`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn y_row_avx2(src: *const u8, dst: *mut u8, w: usize) {
    use core::arch::x86_64::*;
    let mask = _mm256_set1_epi32(0xff);
    let cb = _mm256_set1_epi32(25);
    let cg = _mm256_set1_epi32(129);
    let cr = _mm256_set1_epi32(66);
    let round = _mm256_set1_epi32(128);
    let sixteen = _mm256_set1_epi32(16);
    let y8 = |p: __m256i| -> __m256i {
        let b = _mm256_and_si256(p, mask);
        let g = _mm256_and_si256(_mm256_srli_epi32(p, 8), mask);
        let r = _mm256_and_si256(_mm256_srli_epi32(p, 16), mask);
        let sum = _mm256_add_epi32(
            _mm256_add_epi32(_mm256_madd_epi16(b, cb), _mm256_madd_epi16(g, cg)),
            _mm256_add_epi32(_mm256_madd_epi16(r, cr), round),
        );
        _mm256_add_epi32(_mm256_srli_epi32(sum, 8), sixteen)
    };
    let mut col = 0usize;
    while col + 16 <= w {
        let p0 = unsafe { _mm256_loadu_si256(src.add(col * 4).cast()) };
        let p1 = unsafe { _mm256_loadu_si256(src.add(col * 4 + 32).cast()) };
        let ya = y8(p0);
        let yb = y8(p1);
        // Gộp theo đúng thứ tự điểm ảnh (pack 256-bit làm theo từng làn 128-bit
        // nên phải tách làn trước khi pack 128-bit).
        let ya16 = _mm_packs_epi32(
            _mm256_castsi256_si128(ya),
            _mm256_extracti128_si256::<1>(ya),
        );
        let yb16 = _mm_packs_epi32(
            _mm256_castsi256_si128(yb),
            _mm256_extracti128_si256::<1>(yb),
        );
        let y8b = _mm_packus_epi16(ya16, yb16);
        unsafe { _mm_storeu_si128(dst.add(col).cast(), y8b) };
        col += 16;
    }
    if col < w {
        unsafe { y_row_sse2(src.add(col * 4), dst.add(col), w - col) };
    }
}

#[inline]
unsafe fn uv_row(src: *const u8, dst: *mut u8, w: usize) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("sse2") {
        unsafe { uv_row_sse2(src, dst, w) };
        return;
    }
    unsafe { uv_row_scalar(src, dst, w) };
}

unsafe fn uv_row_scalar(src: *const u8, dst: *mut u8, w: usize) {
    let mut col = 0usize;
    while col + 2 <= w {
        let p = unsafe { std::ptr::read_unaligned(src.add(col * 4).cast::<u32>()) };
        let b = (p & 0xff) as i32;
        let g = ((p >> 8) & 0xff) as i32;
        let r = ((p >> 16) & 0xff) as i32;
        let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
        let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
        unsafe {
            *dst.add(col) = u.clamp(0, 255) as u8;
            *dst.add(col + 1) = v.clamp(0, 255) as u8;
        }
        col += 2;
    }
}

/// Hàng sắc U/V bằng SSE2: mỗi lần 8 điểm ảnh nguồn (4 cặp U,V, 8 byte ra).
/// Trước đây vòng scalar xử lý từng cặp: đo thật 1080p tốn ~6,2 ms/khung đổi
/// màu, chiếm gần nửa ngân sách 16,7 ms của 60 fps. Kết quả trùng từng byte
/// với `uv_row_scalar` (test `bgra_pitch_to_nv12_matches_scalar_reference`).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn uv_row_sse2(src: *const u8, dst: *mut u8, w: usize) {
    use core::arch::x86_64::*;
    // [cb, cg, cr, ca] lặp lại cho 2 điểm ảnh trong một thanh ghi.
    let cu = _mm_setr_epi16(112, -74, -38, 0, 112, -74, -38, 0);
    let cv = _mm_setr_epi16(-18, -94, 112, 0, -18, -94, 112, 0);
    let zero = _mm_setzero_si128();
    let bias = _mm_set1_epi32(128);
    let mut col = 0usize;
    while col + 8 <= w {
        // Lấy 4 điểm ảnh CHẴN (0,2,4,6) từ 8 điểm ảnh nguồn.
        let a = unsafe { _mm_loadu_si128(src.add(col * 4).cast()) };
        let b = unsafe { _mm_loadu_si128(src.add(col * 4 + 16).cast()) };
        let even_a = _mm_unpacklo_epi32(a, _mm_srli_si128(a, 8)); // [p0, p2, p1, p3]
        let even_b = _mm_unpacklo_epi32(b, _mm_srli_si128(b, 8)); // [p4, p6, p5, p7]
        let even = _mm_unpacklo_epi64(even_a, even_b); // [p0, p2, p4, p6]
        let lo = _mm_unpacklo_epi8(even, zero); // 16-bit: p0,p2
        let hi = _mm_unpackhi_epi8(even, zero); // 16-bit: p4,p6

        // U: (112B - 74G - 38R + 128) >> 8 + 128
        let mu_lo = _mm_madd_epi16(lo, cu);
        let mu_hi = _mm_madd_epi16(hi, cu);
        // V: (-18B - 94G + 112R + 128) >> 8 + 128
        let mv_lo = _mm_madd_epi16(lo, cv);
        let mv_hi = _mm_madd_epi16(hi, cv);

        let sum_pairs = |m_lo: __m128i, m_hi: __m128i| -> __m128i {
            let s_lo = _mm_add_epi32(m_lo, _mm_srli_si128(m_lo, 4));
            let s_hi = _mm_add_epi32(m_hi, _mm_srli_si128(m_hi, 4));
            // Lấy dword 0 và 2 của mỗi thanh ghi: [p0, p2, p4, p6].
            let g_lo = _mm_shuffle_epi32::<0b10_00>(s_lo);
            let g_hi = _mm_shuffle_epi32::<0b10_00>(s_hi);
            _mm_unpacklo_epi64(g_lo, g_hi)
        };
        let u32v = _mm_srai_epi32::<8>(_mm_add_epi32(sum_pairs(mu_lo, mu_hi), bias));
        let v32v = _mm_srai_epi32::<8>(_mm_add_epi32(sum_pairs(mv_lo, mv_hi), bias));
        let u32v = _mm_add_epi32(u32v, bias);
        let v32v = _mm_add_epi32(v32v, bias);
        // 32-bit -> 16-bit -> byte (bão hòa 0..255) rồi xen kẽ U,V.
        let u8v = _mm_packus_epi16(_mm_packs_epi32(u32v, zero), zero);
        let v8v = _mm_packus_epi16(_mm_packs_epi32(v32v, zero), zero);
        let uv = _mm_unpacklo_epi8(u8v, v8v);
        unsafe { _mm_storel_epi64(dst.add(col).cast(), uv) };
        col += 8;
    }
    if col < w {
        unsafe { uv_row_scalar(src.add(col * 4), dst.add(col), w - col) };
    }
}

unsafe fn y_row_scalar(src: *const u8, dst: *mut u8, w: usize) {
    for col in 0..w {
        let p = unsafe { std::ptr::read_unaligned(src.add(col * 4).cast::<u32>()) };
        let b = (p & 0xff) as i32;
        let g = ((p >> 8) & 0xff) as i32;
        let r = ((p >> 16) & 0xff) as i32;
        let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
        unsafe { *dst.add(col) = y.clamp(0, 255) as u8 };
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn y_row_sse2(src: *const u8, dst: *mut u8, w: usize) {
    use core::arch::x86_64::*;
    let mask = _mm_set1_epi32(0xff);
    let cb = _mm_set1_epi32(25);
    let cg = _mm_set1_epi32(129);
    let cr = _mm_set1_epi32(66);
    let round = _mm_set1_epi32(128);
    let sixteen = _mm_set1_epi32(16);
    let y4 = |p: __m128i| -> __m128i {
        let b = _mm_and_si128(p, mask);
        let g = _mm_and_si128(_mm_srli_epi32(p, 8), mask);
        let r = _mm_and_si128(_mm_srli_epi32(p, 16), mask);
        let sum = _mm_add_epi32(
            _mm_add_epi32(_mm_madd_epi16(b, cb), _mm_madd_epi16(g, cg)),
            _mm_add_epi32(_mm_madd_epi16(r, cr), round),
        );
        _mm_add_epi32(_mm_srli_epi32(sum, 8), sixteen)
    };
    let mut col = 0usize;
    // 8 điểm ảnh mỗi vòng: giảm một nửa số vòng lặp và ghi 8 byte một lần.
    while col + 8 <= w {
        let p0 = unsafe { _mm_loadu_si128(src.add(col * 4).cast()) };
        let p1 = unsafe { _mm_loadu_si128(src.add(col * 4 + 16).cast()) };
        let y16 = _mm_packs_epi32(y4(p0), y4(p1));
        let y8 = _mm_packus_epi16(y16, y16);
        unsafe { _mm_storel_epi64(dst.add(col).cast(), y8) };
        col += 8;
    }
    while col + 4 <= w {
        let p = unsafe { _mm_loadu_si128(src.add(col * 4).cast()) };
        let y32 = y4(p);
        let y16 = _mm_packs_epi32(y32, y32);
        let y8 = _mm_packus_epi16(y16, y16);
        let value = _mm_cvtsi128_si32(y8) as u32;
        unsafe { std::ptr::write_unaligned(dst.add(col).cast::<u32>(), value) };
        col += 4;
    }
    if col < w {
        unsafe { y_row_scalar(src.add(col * 4), dst.add(col), w - col) };
    }
}

/// Đọc texture GPU sang NV12, giữ lại texture staging giữa các khung.
///
/// Mỗi khung 1080p tạo texture staging mới tốn vài ms và cấp phát GPU liên tục;
/// giữ lại một texture + một bộ đệm đích giúp hạ CPU/RAM trên máy chính.
#[derive(Default)]
pub struct Nv12Reader {
    staging: Option<ID3D11Texture2D>,
    key: (u32, u32, u32),
}

impl Nv12Reader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Đọc texture và ghi NV12 vào `out` (giữ dung lượng đệm giữa các khung).
    pub fn read_into(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        out: &mut Vec<u8>,
    ) -> BackendResult<(u32, u32)> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let w = desc.Width;
        let h = desc.Height;
        let key = (w, h, desc.Format.0 as u32);
        if self.staging.is_none() || self.key != key {
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            desc.MipLevels = 1;
            desc.ArraySize = 1;
            let mut staging: Option<ID3D11Texture2D> = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging)) }
                .map_err(|e| BackendError::Message(format!("TS-PIPE-020 staging: {e}")))?;
            self.staging = Some(
                staging
                    .ok_or_else(|| BackendError::Message("TS-PIPE-020 missing staging".into()))?,
            );
            self.key = key;
        }
        let staging = self
            .staging
            .as_ref()
            .ok_or_else(|| BackendError::Message("TS-PIPE-020 missing staging".into()))?;
        unsafe { context.CopyResource(staging, texture) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| BackendError::Message(format!("TS-PIPE-021 map: {e}")))?;
        unsafe {
            bgra_pitch_to_nv12_into(
                mapped.pData as *const u8,
                mapped.RowPitch as usize,
                w as usize,
                h as usize,
                out,
            );
        }
        unsafe { context.Unmap(staging, 0) };
        Ok((w, h))
    }
}

/// Đọc texture GPU thẳng sang NV12 trong một lượt (tạo reader dùng một lần).
pub fn read_texture_nv12(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) -> BackendResult<Vec<u8>> {
    let mut reader = Nv12Reader::new();
    let mut out = Vec::new();
    reader.read_into(device, context, texture, &mut out)?;
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct LocalLoopReport {
    pub captured: u32,
    pub encoded: u32,
    pub decoded: u32,
    pub capture_ms_total: f64,
    pub convert_ms_total: f64,
    pub encode_ms_total: f64,
    pub decode_ms_total: f64,
}

/// Vòng lặp local baseline: capture (DXGI) -> readback CPU -> BGRA->NV12 -> encode -> decode.
/// KHÔNG render, KHÔNG GPU-only. Chỉ để đo baseline trên 1 máy. [CẦN NGƯỜI TEST]
pub fn run_local_loop_baseline(max_frames: u32) -> BackendResult<LocalLoopReport> {
    let mut capture = DxgiCapture::new()?;
    let (w, h) = capture.size();
    let mut encoder = MfH264Encoder::new(w, h, 60, 8_000_000)?;
    let mut decoder = MfH264Decoder::new()?;

    let mut report = LocalLoopReport::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while report.captured < max_frames && std::time::Instant::now() < deadline {
        let t0 = std::time::Instant::now();
        let Some(frame) = capture.next_frame()? else {
            continue;
        };
        report.capture_ms_total += t0.elapsed().as_secs_f64() * 1000.0;
        report.captured += 1;

        let bgra = match &frame.payload {
            FramePayload::GpuTexture(tex) => {
                let (bytes, _w, _h) = read_texture_bgra(capture.device(), capture.context(), tex)?;
                bytes
            }
            FramePayload::Cpu(b) => b.clone(),
        };

        let t1 = std::time::Instant::now();
        let nv12 = bgra_to_nv12(&bgra, w, h)?;
        report.convert_ms_total += t1.elapsed().as_secs_f64() * 1000.0;

        let nv12_frame = VideoFrame {
            meta: FrameMeta {
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width: w,
                height: h,
                timestamp_100ns: frame.meta.timestamp_100ns,
                keyframe: report.encoded == 0,
            },
            payload: FramePayload::Cpu(nv12),
        };

        let t2 = std::time::Instant::now();
        let packet = encoder.encode(&nv12_frame)?;
        report.encode_ms_total += t2.elapsed().as_secs_f64() * 1000.0;
        if let Some(packet) = packet {
            report.encoded += 1;
            let t3 = std::time::Instant::now();
            let decoded = decoder.decode(&packet)?;
            report.decode_ms_total += t3.elapsed().as_secs_f64() * 1000.0;
            if decoded.is_some() {
                report.decoded += 1;
            }
        }
    }
    Ok(report)
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Đo thật đường nóng nhất của máy chính: đọc texture GPU về NV12.
    #[test]
    #[ignore = "bench: doc texture GPU 1080p sang NV12"]
    fn bench_read_texture_nv12_1080p() {
        use std::hint::black_box;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
            ID3D11DeviceContext, ID3D11Texture2D,
        };
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (w, h) = (1920u32, 1080u32);
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .expect("D3D11CreateDevice");
        let device = device.expect("device");
        let context = context.expect("context");
        let mut bg = vec![0u8; (w * h * 4) as usize];
        for (i, b) in bg.iter_mut().enumerate() {
            *b = (i.wrapping_mul(2654435761) >> 13) as u8;
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bg.as_ptr().cast(),
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }
            .expect("CreateTexture2D");
        let tex = tex.expect("texture");
        let mut reader = Nv12Reader::new();
        let mut out = Vec::new();
        for _ in 0..3 {
            reader.read_into(&device, &context, &tex, &mut out).unwrap();
            black_box(&out);
        }
        let t = std::time::Instant::now();
        const N: u32 = 20;
        for _ in 0..N {
            reader.read_into(&device, &context, &tex, &mut out).unwrap();
            black_box(&out);
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(N);
        eprintln!("BENCH read_texture_nv12 (reader cache) 1080p: {ms:.2} ms/khung");
        let t2 = std::time::Instant::now();
        for _ in 0..5 {
            black_box(read_texture_nv12(&device, &context, &tex).unwrap());
        }
        let ms2 = t2.elapsed().as_secs_f64() * 1000.0 / 5.0;
        eprintln!("BENCH read_texture_nv12 (tao moi) 1080p: {ms2:.2} ms/khung");
        assert!(ms < 500.0);
    }

    /// Tách thời gian đường đọc texture GPU->NV12 1080p thành ba phần: (1) sao
    /// chép bằng CopyResource kèm Map/Unmap về CPU, (2) đổi BGRA->NV12 trên CPU,
    /// (3) cả hai. Dùng để biết nút thắt thật thay vì đoán.
    #[test]
    #[ignore = "bench: tach thoi gian doc texture GPU -> NV12 1080p"]
    fn bench_read_texture_breakdown_1080p() {
        use std::hint::black_box;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
            D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
            D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
            ID3D11Texture2D,
        };
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (w, h) = (1920u32, 1080u32);
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .expect("D3D11CreateDevice");
        let device = device.expect("device");
        let context = context.expect("context");
        let mut bg = vec![0u8; (w * h * 4) as usize];
        for (i, b) in bg.iter_mut().enumerate() {
            *b = (i.wrapping_mul(2654435761) >> 13) as u8;
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bg.as_ptr().cast(),
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }
            .expect("CreateTexture2D");
        let tex = tex.expect("texture");

        let sdesc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..desc
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&sdesc, None, Some(&mut staging)) }
            .expect("CreateTexture2D staging");
        let staging = staging.expect("staging");
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        const N: u32 = 20;
        for _ in 0..3 {
            unsafe {
                context.CopyResource(&staging, &tex);
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .unwrap();
                context.Unmap(&staging, 0);
            }
        }
        let t = std::time::Instant::now();
        for _ in 0..N {
            unsafe {
                context.CopyResource(&staging, &tex);
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .unwrap();
                black_box(mapped.pData);
                context.Unmap(&staging, 0);
            }
        }
        let copy_ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(N);

        let pitch = mapped.RowPitch as usize;
        let mut src = vec![0u8; pitch * h as usize];
        for (i, b) in src.iter_mut().enumerate() {
            *b = (i.wrapping_mul(31) & 0xff) as u8;
        }
        let mut out = Vec::new();
        for _ in 0..3 {
            unsafe {
                bgra_pitch_to_nv12_into(src.as_ptr(), pitch, w as usize, h as usize, &mut out)
            };
        }
        let t = std::time::Instant::now();
        for _ in 0..N {
            unsafe {
                bgra_pitch_to_nv12_into(src.as_ptr(), pitch, w as usize, h as usize, &mut out)
            };
            black_box(&out);
        }
        let conv_ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(N);

        let mut y_plane = vec![0u8; w as usize * h as usize];
        let t = std::time::Instant::now();
        for _ in 0..N {
            for row in 0..h as usize {
                unsafe {
                    y_row(
                        src.as_ptr().add(row * pitch),
                        y_plane.as_mut_ptr().add(row * w as usize),
                        w as usize,
                    )
                };
            }
            black_box(&y_plane);
        }
        let y_ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(N);

        let mut uv_plane = vec![0u8; w as usize * h as usize / 2];
        let t = std::time::Instant::now();
        for _ in 0..N {
            for row in (0..h as usize).step_by(2) {
                unsafe {
                    uv_row(
                        src.as_ptr().add(row * pitch),
                        uv_plane.as_mut_ptr().add((row / 2) * w as usize),
                        w as usize,
                    )
                };
            }
            black_box(&uv_plane);
        }
        let uv_ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(N);
        eprintln!("BENCH breakdown convert: y={y_ms:.2} ms, uv={uv_ms:.2} ms");

        let mut reader = Nv12Reader::new();
        for _ in 0..3 {
            reader.read_into(&device, &context, &tex, &mut out).unwrap();
        }
        let t = std::time::Instant::now();
        for _ in 0..N {
            reader.read_into(&device, &context, &tex, &mut out).unwrap();
            black_box(&out);
        }
        let full_ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(N);
        eprintln!(
            "BENCH breakdown 1080p: copy+map={copy_ms:.2} ms, convert={conv_ms:.2} ms, full={full_ms:.2} ms"
        );
        assert!(full_ms < 500.0);
    }

    /// Kết quả SSE2 phải trùng từng byte với bản tham chiếu scalar, kể cả khi
    /// hàng có `pitch` lớn hơn chiều rộng.
    #[test]
    fn bgra_pitch_to_nv12_matches_scalar_reference() {
        for (w, h, pad) in [
            (2usize, 2usize, 0usize),
            (6, 4, 12),
            (16, 4, 4),
            (64, 16, 0),
            (38, 10, 20),
        ] {
            let pitch = w * 4 + pad;
            let mut src = vec![0u8; pitch * h];
            for (i, b) in src.iter_mut().enumerate() {
                *b = (i.wrapping_mul(37).wrapping_add(11) & 0xff) as u8;
            }
            let mut got = Vec::new();
            unsafe {
                bgra_pitch_to_nv12_into(src.as_ptr(), pitch, w, h, &mut got);
            }
            assert_eq!(got.len(), w * h * 3 / 2);
            let mut want = vec![0u8; w * h * 3 / 2];
            for row in 0..h {
                for col in 0..w {
                    let p = row * pitch + col * 4;
                    let (b, g, r) = (src[p] as i32, src[p + 1] as i32, src[p + 2] as i32);
                    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
                    want[row * w + col] = y.clamp(0, 255) as u8;
                }
            }
            for row in (0..h).step_by(2) {
                for col in (0..w).step_by(2) {
                    let p = row * pitch + col * 4;
                    let (b, g, r) = (src[p] as i32, src[p + 1] as i32, src[p + 2] as i32);
                    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                    let uv = (row / 2) * w + col;
                    want[w * h + uv] = u.clamp(0, 255) as u8;
                    want[w * h + uv + 1] = v.clamp(0, 255) as u8;
                }
            }
            assert_eq!(got, want, "sai o w={w} h={h} pad={pad}");
        }
    }

    #[test]
    #[ignore = "bench: do thoi gian BGRA->NV12 1080p"]
    fn bench_bgra_to_nv12_1080p() {
        use std::hint::black_box;
        let (w, h) = (1920u32, 1080u32);
        let mut bg = vec![0u8; (w * h * 4) as usize];
        for (i, b) in bg.iter_mut().enumerate() {
            *b = (i.wrapping_mul(31) & 0xff) as u8;
        }
        // Làm nóng cache/CPU.
        for _ in 0..3 {
            black_box(bgra_to_nv12(&bg, w, h).unwrap());
        }
        let t = std::time::Instant::now();
        const N: u32 = 10;
        for _ in 0..N {
            black_box(bgra_to_nv12(black_box(&bg), w, h).unwrap());
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(N);
        eprintln!("BENCH bgra_to_nv12 1080p: {ms:.2} ms/khung");
        assert!(ms < 500.0);
    }

    #[test]
    fn bgra_to_nv12_size() {
        let bgra = vec![0u8; 4 * 2 * 2];
        let nv12 = bgra_to_nv12(&bgra, 2, 2).expect("nv12");
        assert_eq!(nv12.len(), 2 * 2 * 3 / 2);
    }

    /// Đường SIMD và đường vô hướng phải cho đúng từng byte như công thức
    /// tham chiếu, với đủ mọi giá trị Y/U/V (kể cả vùng bão hòa 0 và 255).
    #[test]
    fn nv12_to_bgra_matches_reference() {
        for (w, h) in [(16u32, 8u32), (12, 6), (1920, 1088), (8, 2)] {
            let mut nv12 = vec![0u8; (w * h * 3 / 2) as usize];
            let mut seed: u32 = 12345;
            for b in nv12.iter_mut() {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                *b = (seed >> 16) as u8;
            }
            let out = nv12_to_bgra(&nv12, w, h).expect("bgra");
            let (ys, uvs) = nv12.split_at((w * h) as usize);
            for row in 0..h as usize {
                for col in 0..w as usize {
                    let y = ys[row * w as usize + col] as i32;
                    let uv = (row / 2) * w as usize + (col & !1);
                    let u = uvs[uv] as i32;
                    let v = uvs[uv + 1] as i32;
                    let c = y - 16;
                    let d = u - 128;
                    let e = v - 128;
                    let r = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
                    let g = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
                    let b = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
                    let i = (row * w as usize + col) * 4;
                    assert_eq!(&out[i..i + 3], &[b, g, r], "pixel {row},{col} cua {w}x{h}");
                    assert_eq!(out[i + 3], 255);
                }
            }
        }
    }

    /// Đo độ trễ nội bộ của cặp nén/giải nén: mỗi frame có mức xám Y riêng,
    /// đọc mức xám của frame đầu ra để biết nó thuộc frame đầu vào số mấy.
    #[test]
    #[ignore = "diagnostic measures encoder/decoder pipeline delay"]
    fn diag_codec_delay() {
        use crate::traits::{DecodeBackend, EncodeBackend};
        let (w, h) = (640u32, 360u32);
        let mut encoder = MfH264Encoder::new(w, h, 60, 4_000_000).expect("encoder");
        let mut decoder = MfH264Decoder::new().expect("decoder");
        let mut lags: Vec<i64> = Vec::new();
        for i in 0..60u32 {
            let y = 30u8 + (i as u8).wrapping_mul(2);
            let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
            nv12[..(w * h) as usize].fill(y);
            let frame = VideoFrame {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: w,
                    height: h,
                    timestamp_100ns: i64::from(i) * 166_666,
                    keyframe: true,
                },
                payload: FramePayload::Cpu(nv12),
            };
            if let Some(pkt) = encoder.encode(&frame).expect("encode")
                && let Some(out) = decoder.decode(&pkt).expect("decode")
            {
                let FramePayload::Cpu(nv12o) = out.payload else {
                    continue;
                };
                let center = nv12o[((h / 2) * w + w / 2) as usize] as i64;
                let src = (center - 30).max(0) / 2;
                lags.push(i64::from(i) - src);
            }
        }
        eprintln!("DELAY samples={} lags={lags:?}", lags.len());
        // Tách pha: nén một mạch ghi chỉ số đầu vào khi gói đầu ra xuất hiện,
        // rồi giải nén từ danh sách gói đã có để đo riêng phía giải mã.
        let mut enc2 = MfH264Encoder::new(w, h, 60, 4_000_000).expect("encoder2");
        let mut packets: Vec<(u32, Vec<u8>)> = Vec::new();
        for i in 0..60u32 {
            let y = 30u8 + (i as u8).wrapping_mul(2);
            let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
            nv12[..(w * h) as usize].fill(y);
            let frame = VideoFrame {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: w,
                    height: h,
                    timestamp_100ns: i64::from(i) * 166_666,
                    keyframe: i == 0,
                },
                payload: FramePayload::Cpu(nv12),
            };
            if let Some(pkt) = enc2.encode(&frame).expect("encode2") {
                packets.push((i, pkt.bytes));
            }
        }
        eprintln!(
            "ENCDELAY packets={} first_at={:?}",
            packets.len(),
            packets.first().map(|p| p.0)
        );
        let mut dec2 = MfH264Decoder::new().expect("decoder2");
        let mut first_out_at: Option<usize> = None;
        let mut out_count = 0u32;
        for (idx, (_src, bytes)) in packets.iter().enumerate() {
            let dp = crate::traits::EncodedPacket {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: w,
                    height: h,
                    timestamp_100ns: 0,
                    keyframe: false,
                },
                bytes: bytes.clone(),
            };
            if let Ok(Some(_)) = dec2.decode(&dp) {
                if first_out_at.is_none() {
                    first_out_at = Some(idx);
                }
                out_count += 1;
            }
        }
        eprintln!("DECDELAY first_out_at={first_out_at:?} out_count={out_count}");
        for (idx, (_s, b)) in packets.iter().take(4).enumerate() {
            let hex: Vec<String> = b.iter().take(48).map(|x| format!("{x:02x}")).collect();
            eprintln!("PKT{idx} len={} {}", b.len(), hex.join(" "));
        }
    }

    fn save_bmp(testa_bgra: &[u8], w: u32, h: u32, path: &std::path::Path) {
        let row = (w * 4) as usize;
        let pixels = row * h as usize;
        let mut out = Vec::with_capacity(54 + pixels);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + pixels) as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(-(h as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&[0u8; 24]);
        out.extend_from_slice(&testa_bgra[..pixels]);
        std::fs::write(path, out).expect("ghi bmp");
    }

    /// Chẩn đoán dài hạn: nén/giải nén 90 frame tổng hợp chuyển động, lưu frame mẫu ra TEMP.
    #[test]
    #[ignore = "diagnostic writes BMP files to TEMP"]
    fn diag_synthetic_roundtrip() {
        use crate::traits::{DecodeBackend, EncodeBackend};
        let (w, h) = (1920u32, 1088u32);
        let mut encoder = MfH264Encoder::new(w, h, 30, 2_000_000).expect("encoder");
        let mut decoder = MfH264Decoder::new().expect("decoder");
        let (mut encoded, mut decoded) = (0u32, 0u32);
        for i in 0..90u32 {
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let p = ((y * w + x) * 4) as usize;
                    bgra[p] = (x % 256) as u8;
                    bgra[p + 1] = (y % 256) as u8;
                    bgra[p + 2] = 128u8;
                    bgra[p + 3] = 255u8;
                }
            }
            let rx = 40 + i * 3;
            for y in 80..180u32 {
                for x in rx..rx + 90 {
                    let p = ((y * w + x) * 4) as usize;
                    bgra[p] = 255u8;
                    bgra[p + 1] = 255u8;
                    bgra[p + 2] = 255u8;
                }
            }
            let nv12 = bgra_to_nv12(&bgra, w, h).expect("nv12");
            let frame = VideoFrame {
                meta: FrameMeta {
                    cursor_x: 0,
                    cursor_y: 0,
                    cursor_visible: false,
                    output_origin_x: 0,
                    output_origin_y: 0,
                    width: w,
                    height: h,
                    timestamp_100ns: i64::from(i) * 333_333,
                    keyframe: encoded == 0,
                },
                payload: FramePayload::Cpu(nv12),
            };
            if let Some(pkt) = encoder.encode(&frame).expect("encode") {
                encoded += 1;
                if let Some(out) = decoder.decode(&pkt).expect("decode") {
                    decoded += 1;
                    if matches!(decoded, 1 | 30 | 60 | 90) {
                        let FramePayload::Cpu(nv12_out) = &out.payload else {
                            continue;
                        };
                        if let Ok(b) = nv12_to_bgra(nv12_out, out.meta.width, out.meta.height) {
                            let path = std::env::temp_dir().join(format!("ts_synth_{decoded}.bmp"));
                            save_bmp(&b, out.meta.width, out.meta.height, &path);
                        }
                    }
                }
            }
        }
        let mut drained = 0u32;
        for _ in 0..200 {
            match decoder.drain_latest() {
                Ok(Some(_)) => drained += 1,
                _ => break,
            }
        }
        eprintln!("SYNTH encoded={encoded} decoded={decoded} drained={drained}");
    }
}

#[cfg(test)]
mod openh264_spike {
    use super::*;
    use crate::EncodedPacket;
    use crate::OpenH264Decoder;
    use crate::traits::{DecodeBackend, EncodeBackend};
    use openh264::decoder::Decoder;
    use openh264::formats::YUVSource;
    use std::time::Instant;

    fn make_frame(w: u32, h: u32, i: u32) -> VideoFrame {
        let y = 30u8.wrapping_add((i as u8).wrapping_mul(2));
        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        nv12[..(w * h) as usize].fill(y);
        VideoFrame {
            meta: FrameMeta {
                cursor_x: 0,
                cursor_y: 0,
                cursor_visible: false,
                output_origin_x: 0,
                output_origin_y: 0,
                width: w,
                height: h,
                timestamp_100ns: i64::from(i) * 166_666,
                keyframe: i == 0,
            },
            payload: FramePayload::Cpu(nv12),
        }
    }

    #[test]
    #[ignore = "diagnostic: do tre + CPU 1080p, so sanh 2 bo giai ma va 2 cach doi mau"]
    fn diag_1080p_full() {
        let (w, h) = (1920u32, 1080u32);
        let n = 90u32;
        let mut enc = MfH264Encoder::new(w, h, 60, 8_000_000).expect("encoder");
        let mut packets: Vec<Vec<u8>> = Vec::new();
        for i in 0..n {
            if let Some(p) = enc.encode(&make_frame(w, h, i)).expect("encode") {
                packets.push(p.bytes);
            }
        }
        eprintln!("packets={}", packets.len());

        let mut last_nv12: Vec<u8> = Vec::new();
        // --- Media Foundation ---
        {
            let mut dec = MfH264Decoder::new().expect("mf");
            let mut first: Option<usize> = None;
            let mut out = 0usize;
            let mut ms = 0f64;
            for (i, bytes) in packets.iter().enumerate() {
                let dp = EncodedPacket {
                    meta: FrameMeta {
                        cursor_x: 0,
                        cursor_y: 0,
                        cursor_visible: false,
                        output_origin_x: 0,
                        output_origin_y: 0,
                        width: 0,
                        height: 0,
                        timestamp_100ns: i as i64,
                        keyframe: false,
                    },
                    bytes: bytes.clone(),
                };
                let t0 = Instant::now();
                if let Ok(Some(f)) = dec.decode(&dp) {
                    out += 1;
                    if first.is_none() {
                        first = Some(i);
                    }
                    if let FramePayload::Cpu(v) = f.payload {
                        last_nv12 = v;
                    }
                }
                ms += t0.elapsed().as_secs_f64() * 1000.0;
            }
            eprintln!(
                "MF       first={first:?} out={out}/{} total={ms:.1}ms per={:.2}ms size={}",
                packets.len(),
                ms / packets.len() as f64,
                last_nv12.len()
            );
        }
        // --- OpenH264 (co ca buoc YUV420P -> NV12) ---
        {
            let mut dec = OpenH264Decoder::new().expect("oh264");
            let mut first: Option<usize> = None;
            let mut out = 0usize;
            let mut ms = 0f64;
            for (i, bytes) in packets.iter().enumerate() {
                let dp = EncodedPacket {
                    meta: FrameMeta {
                        cursor_x: 0,
                        cursor_y: 0,
                        cursor_visible: false,
                        output_origin_x: 0,
                        output_origin_y: 0,
                        width: 0,
                        height: 0,
                        timestamp_100ns: i as i64,
                        keyframe: false,
                    },
                    bytes: bytes.clone(),
                };
                let t0 = Instant::now();
                if let Ok(Some(f)) = dec.decode(&dp) {
                    out += 1;
                    if first.is_none() {
                        first = Some(i);
                    }
                    if let FramePayload::Cpu(v) = f.payload {
                        last_nv12 = v;
                    }
                }
                ms += t0.elapsed().as_secs_f64() * 1000.0;
            }
            eprintln!(
                "OPENH264 first={first:?} out={out}/{} total={ms:.1}ms per={:.2}ms size={} dims={:?}",
                packets.len(),
                ms / packets.len() as f64,
                last_nv12.len(),
                dec.output_size()
            );
        }

        // --- Doi mau NV12 -> BGRA: ban cu vs ban dung bang tra ---
        let runs = 30;
        let t0 = Instant::now();
        for _ in 0..runs {
            let v = nv12_to_bgra(&last_nv12, w, h).expect("bgra");
            std::hint::black_box(&v);
        }
        let new_ms = t0.elapsed().as_secs_f64() * 1000.0 / runs as f64;
        let t0 = Instant::now();
        for _ in 0..runs {
            let v = nv12_to_bgra_old(&last_nv12, w, h);
            std::hint::black_box(&v);
        }
        let old_ms = t0.elapsed().as_secs_f64() * 1000.0 / runs as f64;
        eprintln!("BGRA 1080p: bang-tra={new_ms:.2}ms/lan  vong-lap-cu={old_ms:.2}ms/lan");
    }

    #[test]
    #[ignore = "diagnostic: do CPU rieng tung buoc o 1080p"]
    fn diag_bgra_cpu_1080p() {
        let (w, h) = (1920usize, 1080usize);
        let mut nv12 = vec![0u8; w * h * 3 / 2];
        let mut seed: u32 = 1;
        for b in nv12.iter_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *b = (seed >> 16) as u8;
        }
        let runs = 20;
        let bgra_bytes = w * h * 4;

        // 1. Chi memset 8 MB (chi phi toi thieu cua viec cap phat/don buffer)
        let mut acc = 0u64;
        let t0 = Instant::now();
        for _ in 0..runs {
            let mut v = vec![0u8; bgra_bytes];
            std::hint::black_box(&mut v);
            acc += v[0] as u64;
        }
        let memset_ms = t0.elapsed().as_secs_f64() * 1000.0 / runs as f64;

        // 2. memcpy 8 MB
        let src = vec![7u8; bgra_bytes];
        let t0 = Instant::now();
        for _ in 0..runs {
            let mut v = Vec::with_capacity(bgra_bytes);
            v.extend_from_slice(&src);
            std::hint::black_box(&v);
        }
        let memcpy_ms = t0.elapsed().as_secs_f64() * 1000.0 / runs as f64;

        // 3. Doi mau hien tai
        let mut buf = Vec::new();
        let t0 = Instant::now();
        for _ in 0..runs {
            nv12_to_bgra_into(&mut buf, &nv12, w as u32, h as u32).expect("bgra");
            std::hint::black_box(&buf);
        }
        let cur_ms = t0.elapsed().as_secs_f64() * 1000.0 / runs as f64;

        // 4. Ban 2 diem anh/cap UV, ghi u32
        let mut buf4 = Vec::new();
        let t0 = Instant::now();
        for _ in 0..runs {
            pair_into(&mut buf4, &nv12, w, h);
            std::hint::black_box(&buf4);
        }
        let pair_ms = t0.elapsed().as_secs_f64() * 1000.0 / runs as f64;

        eprintln!(
            "1080p: memset={memset_ms:.2}ms memcpy={memcpy_ms:.2}ms hien-tai={cur_ms:.2}ms cap-UV={pair_ms:.2}ms (acc={acc})"
        );
    }

    fn pair_into(dst: &mut Vec<u8>, nv12: &[u8], w: usize, h: usize) {
        dst.clear();
        dst.resize(w * h * 4, 255);
        let (y_plane, uv_plane) = nv12.split_at(w * h);
        let out = dst.as_mut_slice();
        for row in 0..h {
            let y_row = &y_plane[row * w..row * w + w];
            let uv_row = &uv_plane[(row / 2) * w..(row / 2) * w + w];
            let d_row = &mut out[row * w * 4..(row + 1) * w * 4];
            let (pairs, _) = d_row.as_chunks_mut::<8>();
            for (i, px) in pairs.iter_mut().enumerate() {
                let d = uv_row[i * 2] as i32 - 128;
                let e = uv_row[i * 2 + 1] as i32 - 128;
                let r_add = 409 * e + 128;
                let g_add = -100 * d - 208 * e + 128;
                let b_add = 516 * d + 128;
                for k in 0..2 {
                    let y = 298 * (y_row[i * 2 + k] as i32 - 16);
                    px[k * 4] = ((y + b_add) >> 8).clamp(0, 255) as u8;
                    px[k * 4 + 1] = ((y + g_add) >> 8).clamp(0, 255) as u8;
                    px[k * 4 + 2] = ((y + r_add) >> 8).clamp(0, 255) as u8;
                }
            }
        }
    }

    fn nv12_to_bgra_old(nv12: &[u8], width: u32, height: u32) -> Vec<u8> {
        let w = width as usize;
        let h = height as usize;
        let (y_plane, uv_plane) = nv12.split_at(w * h);
        let mut out = vec![0u8; w * h * 4];
        for row in 0..h {
            for col in 0..w {
                let y = y_plane[row * w + col] as i32;
                let uv = (row / 2) * w + (col & !1);
                let u = uv_plane[uv] as i32;
                let v = uv_plane[uv + 1] as i32;
                let c = y - 16;
                let d = u - 128;
                let e = v - 128;
                let r = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
                let g = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
                let b = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
                let i = (row * w + col) * 4;
                out[i] = b;
                out[i + 1] = g;
                out[i + 2] = r;
                out[i + 3] = 255;
            }
        }
        out
    }

    #[test]
    #[ignore = "diagnostic: so sanh do tre/CPU giua MF va openh264"]
    fn diag_openh264_vs_mf() {
        let (w, h) = (1280u32, 720u32);
        let n = 120u32;
        let mut enc = MfH264Encoder::new(w, h, 60, 6_000_000).expect("encoder");
        let mut packets: Vec<Vec<u8>> = Vec::new();
        for i in 0..n {
            if let Some(p) = enc.encode(&make_frame(w, h, i)).expect("encode") {
                packets.push(p.bytes);
            }
        }
        eprintln!("packets={}", packets.len());

        // --- Media Foundation (hien tai) ---
        {
            let mut dec = MfH264Decoder::new().expect("mf decoder");
            let mut first_out_at: Option<usize> = None;
            let mut out_count = 0usize;
            let mut ms: Vec<f64> = Vec::new();
            for (i, bytes) in packets.iter().enumerate() {
                let dp = EncodedPacket {
                    meta: FrameMeta {
                        cursor_x: 0,
                        cursor_y: 0,
                        cursor_visible: false,
                        output_origin_x: 0,
                        output_origin_y: 0,
                        width: 0,
                        height: 0,
                        timestamp_100ns: i as i64,
                        keyframe: false,
                    },
                    bytes: bytes.clone(),
                };
                let t0 = Instant::now();
                let r = dec.decode(&dp);
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                ms.push(dt);
                if matches!(r, Ok(Some(_))) {
                    out_count += 1;
                    if first_out_at.is_none() {
                        first_out_at = Some(i);
                    }
                }
            }
            let avg = ms.iter().sum::<f64>() / ms.len() as f64;
            let max = ms.iter().cloned().fold(0.0, f64::max);
            eprintln!(
                "MF first_out_at={first_out_at:?} out={out_count}/{} decode_avg={avg:.2}ms max={max:.2}ms",
                packets.len()
            );
        }

        // --- openh264 (do tre thap) ---
        {
            let mut dec = Decoder::new().expect("openh264 decoder");
            let mut first_out_at: Option<usize> = None;
            let mut out_count = 0usize;
            let mut ms: Vec<f64> = Vec::new();
            let mut dims = (0usize, 0usize);
            let mut errs = 0usize;
            for (i, bytes) in packets.iter().enumerate() {
                let t0 = Instant::now();
                let r = dec.decode(bytes);
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                ms.push(dt);
                match r {
                    Ok(Some(img)) => {
                        dims = img.dimensions();
                        out_count += 1;
                        if first_out_at.is_none() {
                            first_out_at = Some(i);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => errs += 1,
                }
            }
            let avg = ms.iter().sum::<f64>() / ms.len() as f64;
            let max = ms.iter().cloned().fold(0.0, f64::max);
            eprintln!(
                "OH264 first_out_at={first_out_at:?} out={out_count}/{} errs={errs} decode_avg={avg:.2}ms max={max:.2}ms dims={dims:?}",
                packets.len()
            );
        }
    }
}
