//! Stub tối thiểu cho các ký hiệu CRT của MSVC mà WebView2LoaderStatic.lib tham chiếu.
//!
//! Thư viện tĩnh của Microsoft được biên dịch bằng MSVC nên cần thêm các hàm
//! operator new/delete, cookie bảo mật (/GS) và khởi tạo luồng thread-safe.
//! Các stub này cung cấp hành vi tương đương ở mức tối thiểu cho loader.

#![allow(non_snake_case, non_upper_case_globals)]

/// Cookie toàn cục cho /GS của loader tĩnh (MSVC khởi tạo lúc khởi động; ở đây đặt sẵn giá trị).
#[unsafe(export_name = "__security_cookie")]
pub static mut __security_cookie: usize = 0x2B99_2DDF_A232;

/// Kiểm tra cookie /GS: cookie truyền vào phải thỏa (cookie ^ cookie_toàn_cục) == 0.
#[unsafe(export_name = "__security_check_cookie")]
pub unsafe extern "C" fn __security_check_cookie(cookie: usize) {
    let expected = unsafe { __security_cookie };
    if cookie ^ expected != 0 {
        std::process::abort();
    }
}

/// Epoch khởi tạo thread-safe của MSVC (loader chỉ đọc để so khớp).
#[unsafe(export_name = "_Init_thread_epoch")]
pub static mut _Init_thread_epoch: u32 = 0;

/// MSVC: trả 0 nghĩa là luồng hiện tại được khởi tạo đối tượng.
#[unsafe(export_name = "_Init_thread_header")]
pub unsafe extern "C" fn _Init_thread_header(_once: *mut u32) -> i32 {
    0
}

/// MSVC: đánh dấu khởi tạo xong (không cần làm gì thêm ở stub này).
#[unsafe(export_name = "_Init_thread_footer")]
pub unsafe extern "C" fn _Init_thread_footer(_once: *mut u32) -> i32 {
    0
}

fn alloc_with_layout(size: usize) -> *mut core::ffi::c_void {
    // Lưu kích thước gốc ở 16 byte đầu để delete không kèm kích thước vẫn giải phóng đúng.
    let layout = core::alloc::Layout::from_size_align(size.max(1) + 16, 16)
        .unwrap_or(core::alloc::Layout::new::<u8>());
    let base = unsafe { std::alloc::alloc(layout) };
    if base.is_null() {
        return base.cast();
    }
    unsafe {
        (base as *mut usize).write(size.max(1));
    }
    unsafe { base.add(16) }.cast()
}

/// operator new(size_t) của MSVC: cấp phát, hỏng thì dừng chương trình.
#[unsafe(export_name = "??2@YAPEAX_K@Z")]
pub unsafe extern "C" fn operator_new(size: usize) -> *mut core::ffi::c_void {
    let ptr = alloc_with_layout(size);
    if ptr.is_null() {
        std::process::abort();
    }
    ptr
}

/// operator new[](size_t) của MSVC.
#[unsafe(export_name = "??_U@YAPEAX_K@Z")]
pub unsafe extern "C" fn operator_new_array(size: usize) -> *mut core::ffi::c_void {
    let ptr = alloc_with_layout(size);
    if ptr.is_null() {
        std::process::abort();
    }
    ptr
}

/// operator new(size_t, nothrow) của MSVC: hỏng thì trả null.
#[unsafe(export_name = "??2@YAPEAX_KAEBUnothrow_t@std@@@Z")]
pub unsafe extern "C" fn operator_new_nothrow(size: usize) -> *mut core::ffi::c_void {
    alloc_with_layout(size)
}

fn free_with_layout(ptr: *mut core::ffi::c_void, _size: usize) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let base = (ptr.cast::<u8>()).sub(16);
        let stored = (base as *const usize).read();
        let layout = core::alloc::Layout::from_size_align(stored.max(1) + 16, 16)
            .unwrap_or(core::alloc::Layout::new::<u8>());
        std::alloc::dealloc(base, layout);
    }
}

/// operator delete(void*, size_t) của MSVC.
#[unsafe(export_name = "??3@YAXPEAX_K@Z")]
pub unsafe extern "C" fn operator_delete(ptr: *mut core::ffi::c_void, size: usize) {
    free_with_layout(ptr, size);
}

/// operator delete[](void*, size_t) của MSVC.
#[unsafe(export_name = "??_V@YAXPEAX_K@Z")]
pub unsafe extern "C" fn operator_delete_array(ptr: *mut core::ffi::c_void, size: usize) {
    free_with_layout(ptr, size);
}

/// operator delete[](void*) không kèm kích thước của MSVC.
#[unsafe(export_name = "??_V@YAXPEAX@Z")]
pub unsafe extern "C" fn operator_delete_array_unsized(ptr: *mut core::ffi::c_void) {
    free_with_layout(ptr, 0);
}

/// Đối tượng std::nothrow của MSVC.
#[unsafe(export_name = "?nothrow@std@@3Unothrow_t@1@B")]
pub static STD_NOTHROW: u8 = 0;
