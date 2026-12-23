// The subtitle library and its font stack are needed only when a track is enabled.
// Resolve the entire API together, using only our application directory and System32.
use super::ffi::{ASS_Image, ASS_Library, ASS_Renderer, ASS_Track};
use std::{
    ffi::{c_char, c_void},
    os::windows::ffi::OsStrExt,
    ptr::null_mut,
    sync::OnceLock,
};
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(lib: *mut c_void, name: *const c_char) -> *mut c_void;
    fn FreeLibrary(lib: *mut c_void) -> i32;
}
macro_rules! api{
 ($($name:ident($($arg:ident:$t:ty),*) -> $ret:ty;)*)=>{
 struct Api{$($name:unsafe extern "C" fn($($t),*)->$ret,)*}
 impl Api{
 unsafe fn load()->Option<Api>{
 let path=std::env::current_exe().ok()?.with_file_name("libass-9.dll");
 let name:Vec<u16>=path.as_os_str().encode_wide().chain([0]).collect();
 let module=LoadLibraryExW(name.as_ptr(),null_mut(),0x900);
 if module.is_null(){return None}
 // Retain a single successful handle for the life of this player process.
 Some(Api{$($name:{
 let addr=GetProcAddress(module,concat!(stringify!($name),"\0").as_ptr().cast());
 if addr.is_null(){FreeLibrary(module);return None}
 std::mem::transmute::<*mut c_void,unsafe extern "C" fn($($t),*)->$ret>(addr)
 },)*})
 }
 }
 static API:OnceLock<Option<Api>>=OnceLock::new();
 $(pub(super) unsafe fn $name($($arg:$t),*)->$ret{
 match API.get_or_init(||Api::load()){
 Some(api)=>(api.$name)($($arg),*),
 None=>Default::default()
 }
 })*
 }
}
api! {
 ass_library_init()->*mut ASS_Library;
 ass_library_done(l:*mut ASS_Library)->();
 ass_renderer_init(l:*mut ASS_Library)->*mut ASS_Renderer;
 ass_renderer_done(r:*mut ASS_Renderer)->();
 ass_set_fonts(r:*mut ASS_Renderer,font:*const c_char,family:*const c_char,provider:i32,config:*const c_char,update:i32)->();
 ass_read_memory(l:*mut ASS_Library,b:*mut c_char,len:usize,cp:*const c_char)->*mut ASS_Track;
 ass_free_track(t:*mut ASS_Track)->();
 ass_set_frame_size(r:*mut ASS_Renderer,w:i32,h:i32)->();
 ass_render_frame(r:*mut ASS_Renderer,t:*mut ASS_Track,now:i64,change:*mut i32)->*mut ASS_Image;
}
