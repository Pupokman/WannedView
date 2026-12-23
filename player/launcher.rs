#![windows_subsystem = "windows"]
use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr::null_mut};
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(lib: *mut c_void, name: *const i8) -> *mut c_void;
}
#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, title: *const u16, flags: u32) -> i32;
}
fn main() {
    let path = std::env::current_exe()
        .unwrap()
        .with_file_name("wvmedia.dll");
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let lib = LoadLibraryExW(wide.as_ptr(), null_mut(), 0x900);
        if !lib.is_null() {
            let p = GetProcAddress(lib, c"wv_play".as_ptr());
            if !p.is_null() {
                std::mem::transmute::<_, unsafe extern "C" fn()>(p)();
                return;
            }
        }
        let error = format!("Wanned View Media — {}", std::io::Error::last_os_error());
        MessageBoxW(
            null_mut(),
            error.encode_utf16().chain([0]).collect::<Vec<_>>().as_ptr(),
            null_mut(),
            16,
        );
        std::process::exit(1)
    }
}
