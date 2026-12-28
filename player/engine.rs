use super::ffi::*;
mod controls;
mod pack;
#[cfg(windows)]
mod resize;
mod ten;
mod window;
const MIN_CLIENT: (i32, i32) = (300, 112);
pub(crate) use controls::{
    begin_preview, event, over_controls, preview_wait, scrubbing, set_marks, take_drop,
    update_preview,
};
use window::Opening;
thread_local! {
 static SCREEN:std::cell::RefCell<Option<ten::Screen>>=const{std::cell::RefCell::new(None)};
}
pub(super) fn vulkan_screen_active() -> bool {
    SCREEN.with(|cell| cell.borrow().is_some())
}
pub(super) fn output_bits() -> u8 {
    SCREEN.with(|cell| cell.borrow().as_ref().map_or(8, ten::Screen::bits))
}
// Establish the decode format before choosing the window type. SDL's normal
// renderer would allocate an 8-bit swapchain, even for a P010 source.
pub(super) unsafe fn request_vulkan_screen(t: Ptr) -> bool {
    let Some(Native::Video(v)) = t.cast::<Stream>().as_mut().and_then(|s| s.native.as_mut()) else {
        return false;
    };
    let local = std::env::var_os("WV_VK_HOST").is_none();
    if v.avc() {
        if !local
            || std::env::var_os("WV_D3D11_FIRST").is_some()
            || std::env::var_os("WV_8BIT_OUTPUT").is_some()
        {
            return false;
        }
        native::vkweb::prepare_display(|| {
            init_video();
        });
        return v.vulkan_output(true);
    }
    if !matches!(v.web_kind(), 8 | 9 | 12) || std::env::var_os("WV_DISABLE_WEB_VULKAN").is_some() {
        return false;
    }
    let allow = std::env::var_os("WV_8BIT_OUTPUT").is_none();
    if allow && local {
        native::vkweb::prepare_display(|| {
            init_video();
        });
        if v.vulkan_output(true) {
            return true;
        }
    }
    v.try_vulkan() && allow && v.vkweb.as_ref().is_some_and(|s| s.ten())
}
unsafe fn restore_sdl() -> bool {
    SCREEN.with(|s| s.borrow_mut().take());
    let title = std::ffi::CStr::from_ptr(SDL_GetWindowTitle(WINDOW)).to_owned();
    let full = SDL_GetWindowFlags(WINDOW) & SDL_WINDOW_FULLSCREEN != 0;
    let mut rect = window::current();
    if full {
        rect = WINDOWED.unwrap_or(rect);
    }
    SDL_DestroyWindow(WINDOW);
    WINDOW = null_mut();
    if init_window(title.as_ptr(), Opening::Existing(rect), false) == 0 {
        return false;
    }
    if full {
        fullscreen()
    }
    true
}

#[cfg(windows)]
use super::subtitle_loader::{
    ass_free_track, ass_library_done, ass_library_init, ass_read_memory, ass_render_frame,
    ass_renderer_done, ass_renderer_init, ass_set_fonts, ass_set_frame_size,
};
use super::{
    native::{self, Pixels, Track as Native},
    Ptr,
};
use std::{
    ffi::c_char,
    mem::zeroed,
    ptr::{null, null_mut},
};
#[cfg(windows)]
#[path = "direct.rs"]
mod direct;
#[cfg(windows)]
#[path = "nv_textures.rs"]
mod nv_textures;
static mut DISPLAY_PLANE: *mut SDL_Texture = null_mut();
static mut MUSIC_MARK: *mut SDL_Texture = null_mut();
static mut SOFTWARE_OUTPUT: bool = false;
static mut RENDERER: *mut SDL_Renderer = null_mut();
struct Stream {
    native: Option<Native>,
}
#[cfg(test)]
pub(super) fn local_open(path: &std::path::Path) -> Option<(Ptr, Ptr)> {
    open_choices(path).map(|(v, a, _)| (v, a))
}
pub(super) fn open_choices(path: &std::path::Path) -> Option<(Ptr, Ptr, native::Selection)> {
    let (v, a, choices) = native::open_mode(path, true)?;
    let wrap = |track| {
        Box::into_raw(Box::new(Stream {
            native: Some(track),
        }))
        .cast()
    };
    Some((
        wrap(Native::Video(v)),
        a.map_or(null_mut(), |t| wrap(Native::Audio(t))),
        choices,
    ))
}
pub(super) unsafe fn select_acceleration(t: Ptr) {
    let Some(Native::Video(v)) = t.cast::<Stream>().as_mut().and_then(|s| s.native.as_mut()) else {
        return;
    };
    SDL_SetYUVConversionMode(yuv_mode(v.color()));
    if SOFTWARE_OUTPUT {
        // Presentation can fall back to SDL even if Vulkan Video succeeded.
        // HEVC also supports NVDEC download without an SDL D3D11 texture.
        #[cfg(windows)]
        if v.vkweb.is_none() && v.web_kind() == 12 {
            v.try_nvdec(|_, _| None);
        }
        return;
    }
    v.allow_pitched();
    if v.vkweb.is_some() {
        return;
    }
    #[cfg(windows)]
    if v.try_nvdec(|w, h| {
        let r = nv_textures::open(w, h);
        if r.is_none() {
            nv_textures::close()
        }
        r
    }) {
        return;
    }
    // Prefer the same AVC backend on Windows and Linux. Keep the native
    // Windows path available for comparison and unsupported Vulkan devices.
    let native_first = std::env::var_os("WV_D3D11_FIRST").is_some();
    if !v.avc() {
        return;
    }
    if !native_first && v.try_vulkan() {
        return;
    }
    #[cfg(windows)]
    if v.avc() {
        let raw = SDL_RenderGetD3D11Device(RENDERER);
        if !raw.is_null() {
            use windows::{core::Interface, Win32::Graphics::Direct3D11::ID3D11Device};
            v.accelerate(ID3D11Device::from_raw(raw.cast()));
            if v.gpu.is_some() {
                return;
            }
        }
    }
    if native_first {
        v.try_vulkan();
    }
}
#[cfg(all(windows, test))]
pub(super) unsafe fn accelerate(t: Ptr) {
    use windows::{core::Interface, Win32::Graphics::Direct3D11::ID3D11Device};
    if let Some(Native::Video(v)) = t.cast::<Stream>().as_mut().and_then(|s| s.native.as_mut()) {
        if SOFTWARE_OUTPUT || !v.avc() {
            return;
        }
        // SDL_RenderGetD3D11Device returns an owned reference.
        let raw = SDL_RenderGetD3D11Device(RENDERER);
        if !raw.is_null() {
            v.accelerate(ID3D11Device::from_raw(raw.cast()));
        }
    }
}
pub(super) unsafe fn using_vulkan(t: Ptr) -> bool {
    matches!(t.cast::<Stream>().as_ref().and_then(|s|s.native.as_ref()),Some(Native::Video(v)) if v.vk.is_some()||v.vkweb.is_some())
}
pub(super) unsafe fn extend_index(
    video: Ptr,
    audio: Ptr,
    tracks: &mut native::Selection,
    active: usize,
) -> Option<bool> {
    let Some(Native::Video(v)) = video.cast::<Stream>().as_mut()?.native.as_mut() else {
        return None;
    };
    let a = match audio
        .cast::<Stream>()
        .as_mut()
        .and_then(|s| s.native.as_mut())
    {
        Some(Native::Audio(a)) => Some(a),
        _ => None,
    };
    tracks.extend(v, a, active)
}
pub(super) unsafe fn prime_video(t: Ptr) {
    if let Some(Native::Video(v)) = t.cast::<Stream>().as_mut().and_then(|s| s.native.as_mut()) {
        v.prime_video();
    }
}
pub(super) unsafe fn hevc(t: Ptr) -> bool {
    matches!(t.cast::<Stream>().as_ref().and_then(|s|s.native.as_ref()),Some(Native::Video(v)) if v.web_kind()==12)
}
pub(super) unsafe fn timed_video(t: Ptr) -> bool {
    matches!(t.cast::<Stream>().as_ref().and_then(|s|s.native.as_ref()),Some(Native::Video(v)) if v.avc()||v.web_kind()!=0)
}
pub(super) unsafe fn codec_name(t: Ptr) -> Option<&'static str> {
    t.cast::<Stream>().as_ref()?.native.as_ref()?.name()
}
pub(super) unsafe fn local_sound(t: Ptr) -> Option<(i32, u8)> {
    match &t.cast::<Stream>().as_ref()?.native {
        Some(Native::Audio(a)) => Some((a.rate(), a.channels)),
        _ => None,
    }
}
pub(super) unsafe fn switch_audio(
    t: Ptr,
    tracks: &mut native::Selection,
    current: &mut usize,
    to: usize,
) -> bool {
    let Some(Native::Audio(old)) = t.cast::<Stream>().as_mut().and_then(|s| s.native.as_mut())
    else {
        return false;
    };
    if *current == to || to >= tracks.audio.len() {
        return false;
    }
    let Some(mut next) = tracks.audio[to].take() else {
        return false;
    };
    pause_audio(1);
    clear_audio();
    if next.surround() {
        next.set_output(speaker_count());
    }
    if (old.channels, old.rate()) != (next.channels, next.rate()) && !open_audio_track(&mut next) {
        tracks.audio[to] = Some(next);
        let _ = sound_open(old.rate(), old.channels);
        return false;
    }
    tracks.audio[*current] = Some(std::mem::replace(old, next));
    *current = to;
    true
}
pub(super) unsafe fn track_free(t: Ptr) {
    if !t.is_null() {
        drop(Box::from_raw(t.cast::<Stream>()))
    }
}
pub(super) unsafe fn duration(t: Ptr) -> f64 {
    t.cast::<Stream>()
        .as_ref()
        .and_then(|s| s.native.as_ref())
        .map_or(0., Native::duration)
}
pub(super) unsafe fn decode(t: Ptr, p: &mut f64) -> i32 {
    t.cast::<Stream>()
        .as_mut()
        .and_then(|s| s.native.as_mut())
        .map_or(-1, |n| {
            if SOFTWARE_OUTPUT && !RENDERER.is_null() {
                if let Native::Video(v) = n {
                    if v.web_kind() != 0
                        || (v.avc() && i64::from(v.w) * i64::from(v.h) >= 7_000_000)
                    {
                        let mut size = (0, 0);
                        let (mut rw, mut rh) = (0, 0);
                        if SDL_GetRendererOutputSize(RENDERER, &mut rw, &mut rh) == 0 {
                            let dw = rw.min((rh as f64 * v.aspect) as i32) & !1;
                            let dh = rh.min((rw as f64 / v.aspect) as i32) & !1;
                            if dw >= 4
                                && dh >= 4
                                && dw <= v.w / 2
                                && dh <= v.h / 2
                                && dw % 2 == 0
                                && dh % 2 == 0
                            {
                                size = (dw, dh);
                            }
                        }
                        // Check SDL's color conversion mode on the display
                        // thread. Only the CPU scaler touches the future pixels.
                        let rgb = size.0 >= 32
                            && size.1 >= 4
                            && size.0 as i64 * size.1 as i64 <= 524288
                            && SDL_GetYUVConversionModeForResolution(size.0, size.1)
                                == SDL_YUV_CONVERSION_BT601;
                        v.set_software_target(size.0, size.1, rgb);
                    }
                }
            }
            n.read(p)
        })
}
pub(super) unsafe fn seek_to(t: Ptr, pos: f64) -> i32 {
    if let Some(n) = t.cast::<Stream>().as_mut().and_then(|s| s.native.as_mut()) {
        if matches!(n, Native::Video(_)) {
            DISPLAY_PLANE = null_mut();
            n.seek_playback(pos)
        } else {
            n.seek(pos)
        }
        1
    } else {
        0
    }
}
#[repr(C)]
struct Info {
    w: i32,
    h: i32,
    fps: f64,
    duration: f64,
}
type Reader = unsafe extern "C" fn(Ptr, *mut u8, i32) -> i32;
type Seek = unsafe extern "C" fn(Ptr, i64, i32) -> i64;
// The host owns the byte cursor for the lifetime of the motion session.
struct MotionInput {
    p: Ptr,
    read: Reader,
    seek: Seek,
}
impl std::io::Read for MotionInput {
    fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
        let n = dst.len().min(i32::MAX as usize) as i32;
        if n == 0 {
            return Ok(0);
        }
        let count = unsafe { (self.read)(self.p, dst.as_mut_ptr(), n) };
        if count < 0 || count > n {
            return Err(std::io::Error::other("motion input"));
        }
        Ok(count as usize)
    }
}
impl std::io::Seek for MotionInput {
    fn seek(&mut self, from: std::io::SeekFrom) -> std::io::Result<u64> {
        use std::io::SeekFrom::*;
        let (off, mode) = match from {
            Start(n) => (i64::try_from(n).map_err(std::io::Error::other)?, 0),
            Current(n) => (n, 1),
            End(n) => (n, 2),
        };
        u64::try_from(unsafe { (self.seek)(self.p, off, mode) }).map_err(std::io::Error::other)
    }
}
struct Session {
    source: MotionInput,
    clip: native::Motion,
}
#[no_mangle]
unsafe extern "C" fn wv_motion_open(p: Ptr, reader: Reader, seek: Seek, out: *mut Info) -> Ptr {
    if p.is_null() || out.is_null() {
        return null_mut();
    }
    std::panic::catch_unwind(|| {
        let mut source = MotionInput {
            p,
            read: reader,
            seek,
        };
        let len = u64::try_from(seek(p, 0, 65536)).ok()?;
        let clip = native::Motion::open(&mut source, len)?;
        let (w, h, fps, duration) = clip.info();
        *out = Info {
            w,
            h,
            fps,
            duration,
        };
        Some(Box::into_raw(Box::new(Session { source, clip })).cast())
    })
    .ok()
    .flatten()
    .unwrap_or(null_mut())
}
#[no_mangle]
unsafe extern "C" fn wv_motion_close(t: Ptr) {
    if !t.is_null() {
        drop(Box::from_raw(t.cast::<Session>()));
    }
}
#[no_mangle]
unsafe extern "C" fn wv_motion_next(
    t: Ptr,
    dst: *mut u8,
    cap: i32,
    pts: *mut f64,
    w: *mut i32,
    h: *mut i32,
) -> i32 {
    if t.is_null() || dst.is_null() || pts.is_null() || w.is_null() || h.is_null() {
        return -1;
    }
    std::panic::catch_unwind(|| {
        let session = &mut *t.cast::<Session>();
        let (width, height, _, _) = session.clip.info();
        let n = width * height * 4;
        if n > cap {
            return -1;
        }
        (*w, *h) = (width, height);
        let out = std::slice::from_raw_parts_mut(dst, n as usize);
        match session.clip.next(&mut session.source, out) {
            Ok(Some(t)) => {
                *pts = t;
                n
            }
            Ok(None) => 0,
            Err(()) => -1,
        }
    })
    .unwrap_or(-1)
}
// Accessed only by the single playback thread. Motion sessions use separate input cursors.
static mut WINDOW: *mut SDL_Window = null_mut();
static mut WINDOWED: Option<SDL_Rect> = None;
static mut TEXTURE: *mut SDL_Texture = null_mut();
static mut DEVICE: u32 = 0;
static mut RATE: f64 = 1.;
// SDL2 has one full-range conversion and two limited-range matrices.
// P010 on a ten-bit swapchain uses the exact matrix in ten.comp instead.
fn yuv_mode((full, matrix): (bool, u32)) -> SDL_YUV_CONVERSION_MODE {
    match (full, matrix) {
        (true, _) => SDL_YUV_CONVERSION_JPEG,
        (_, 5 | 6) => SDL_YUV_CONVERSION_BT601,
        _ => SDL_YUV_CONVERSION_BT709,
    }
}
#[test]
fn source_color_selects_sdl_mode() {
    assert_eq!(yuv_mode((true, 6)), SDL_YUV_CONVERSION_JPEG);
    assert_eq!(yuv_mode((true, 1)), SDL_YUV_CONVERSION_JPEG);
    assert_eq!(yuv_mode((false, 1)), SDL_YUV_CONVERSION_BT709);
    assert_eq!(yuv_mode((false, 5)), SDL_YUV_CONVERSION_BT601);
    assert_eq!(yuv_mode((false, 6)), SDL_YUV_CONVERSION_BT601);
}
type TextureKey = (i32, i32, u32, SDL_YUV_CONVERSION_MODE);
static mut SIZE: TextureKey = (0, 0, 0, 0);
unsafe fn texture(w: i32, h: i32, format: u32) -> bool {
    let key = (w, h, format, SDL_GetYUVConversionMode());
    if !TEXTURE.is_null() && SIZE == key {
        return true;
    }
    if !TEXTURE.is_null() {
        SDL_DestroyTexture(TEXTURE)
    }
    TEXTURE = SDL_CreateTexture(RENDERER, format, SDL_TEXTUREACCESS_STREAMING as _, w, h);
    SIZE = key;
    !TEXTURE.is_null()
}
static mut ASPECT: f64 = 1.;
static mut LIB: *mut ASS_Library = null_mut();
static mut ASS: *mut ASS_Renderer = null_mut();
static mut SUB: *mut ASS_Track = null_mut();
thread_local! {
    static OVERLAY:std::cell::RefCell<Vec<(*mut SDL_Texture, SDL_Rect)>>=const{std::cell::RefCell::new(Vec::new())};
}
unsafe fn discard_overlay() {
    OVERLAY.with(|textures| {
        for (tex, _) in textures.borrow_mut().drain(..) {
            SDL_DestroyTexture(tex)
        }
    });
}
pub(super) unsafe fn subtitle(name: *const c_char) {
    discard_overlay();
    if !SUB.is_null() {
        ass_free_track(SUB);
        SUB = null_mut()
    }
    if name.is_null() {
        return;
    }
    if LIB.is_null() {
        LIB = ass_library_init()
    }
    if LIB.is_null() {
        return;
    }
    if ASS.is_null() {
        ASS = ass_renderer_init(LIB);
        if ASS.is_null() {
            return;
        }
        ass_set_fonts(
            ASS,
            null(),
            c"Arial".as_ptr(),
            ASS_FONTPROVIDER_AUTODETECT as _,
            null(),
            1,
        );
    }
    let mut bytes = std::ffi::CStr::from_ptr(name).to_bytes_with_nul().to_vec();
    SUB = ass_read_memory(LIB, bytes.as_mut_ptr().cast(), bytes.len() - 1, null_mut());
}
pub(super) unsafe fn init_player(name: *const c_char, video: Ptr, ten: bool) -> i32 {
    let opening = match video
        .cast::<Stream>()
        .as_ref()
        .and_then(|s| s.native.as_ref())
    {
        Some(Native::Video(v)) => Opening::Video {
            height: v.h,
            aspect: v.aspect,
        },
        _ => Opening::Music,
    };
    let stream = video
        .cast::<Stream>()
        .as_mut()
        .and_then(|s| s.native.as_mut());
    if let Some(Native::Video(v)) = stream {
        if let Some(ctx) = v.vkweb.as_ref().and_then(|s| s.context()) {
            if init_surface(name, opening, true, Some(ctx)) != 0 {
                return 1;
            }
            // No compatible presentation format or queue. Reopen on the
            // cached host path before reading the first packet.
            v.vkweb = None;
            // AVC's legacy renderer selects acceleration after the SDL window opens.
            let legacy = !v.avc() && v.try_vulkan() && v.vkweb.as_ref().is_some_and(|s| s.ten());
            return init_window(name, opening, legacy);
        }
    }
    init_window(name, opening, ten)
}
unsafe fn init_window(name: *const c_char, opening: Opening, ten: bool) -> i32 {
    init_surface(name, opening, ten, None)
}
unsafe fn init_video() -> bool {
    if SDL_WasInit(SDL_INIT_VIDEO) != 0 {
        return true;
    }
    SDL_SetMainReady();
    #[cfg(windows)]
    {
        SDL_SetHint(
            c"SDL_WINDOWS_DPI_AWARENESS".as_ptr(),
            c"permonitorv2".as_ptr(),
        );
        SDL_SetHint(c"SDL_RENDER_DRIVER".as_ptr(), c"direct3d11".as_ptr());
        SDL_SetHint(c"SDL_RENDER_DIRECT3D_THREADSAFE".as_ptr(), c"1".as_ptr());
    }
    SDL_SetHint(c"SDL_RENDER_SCALE_QUALITY".as_ptr(), c"linear".as_ptr());
    SDL_Init(SDL_INIT_VIDEO) == 0
}
unsafe fn init_surface(
    name: *const c_char,
    opening: Opening,
    ten: bool,
    ctx: Option<std::rc::Rc<native::vkweb::Context>>,
) -> i32 {
    let shared = ctx.is_some();
    if !RENDERER.is_null() || vulkan_screen_active() {
        return 1;
    }
    if !init_video() {
        return 0;
    }
    WINDOW = opening.create(name, ten);
    if ten {
        if !WINDOW.is_null() {
            let eight = ctx.as_ref().is_some_and(|ctx| !ctx.ten)
                && std::env::var_os("WV_RGB10_OUTPUT").is_none();
            match ten::Screen::new(WINDOW, ctx, eight) {
                Ok(screen) => {
                    SCREEN.with(|s| s.replace(Some(screen)));
                }
                Err(e) => {
                    eprintln!("Vulkan presentation unavailable ({e:?}), using SDL");
                    SDL_DestroyWindow(WINDOW);
                    WINDOW = null_mut();
                }
            }
        }
        if !vulkan_screen_active() {
            if shared {
                return 0;
            }
            return init_window(name, opening, false);
        }
    } else {
        if WINDOW.is_null() {
            return 0;
        }
        RENDERER = SDL_CreateRenderer(WINDOW, -1, 0);
        if RENDERER.is_null() {
            RENDERER = SDL_CreateRenderer(WINDOW, -1, SDL_RENDERER_SOFTWARE)
        }
    }
    SDL_SetWindowMinimumSize(WINDOW, MIN_CLIENT.0, MIN_CLIENT.1);
    #[cfg(windows)]
    resize::attach(WINDOW);
    // SDL copies the pixels when setting the window icon or creating a texture.
    let mut pixels = include_bytes!("mark.rgba").to_vec();
    let icon = SDL_CreateRGBSurfaceWithFormatFrom(
        pixels.as_mut_ptr().cast(),
        96,
        96,
        32,
        96 * 4,
        SDL_PIXELFORMAT_RGBA32,
    );
    if !icon.is_null() {
        SDL_SetWindowIcon(WINDOW, icon);
        if matches!(opening, Opening::Music) && !RENDERER.is_null() {
            MUSIC_MARK = SDL_CreateTextureFromSurface(RENDERER, icon);
        }
        SDL_FreeSurface(icon);
    }
    if !(cfg!(test) && std::env::var_os("WV_HIDDEN").is_some()) {
        SDL_ShowWindow(WINDOW);
    }
    let mut info: SDL_RendererInfo = zeroed();
    SOFTWARE_OUTPUT = !RENDERER.is_null()
        && SDL_GetRendererInfo(RENDERER, &mut info) == 0
        && info.flags & SDL_RENDERER_SOFTWARE != 0;
    (!RENDERER.is_null() || vulkan_screen_active()) as i32
}
pub(super) unsafe fn speaker_count() -> u8 {
    #[cfg(windows)]
    SDL_SetHint(
        c"SDL_AUDIODRIVER".as_ptr(),
        c"wasapi,directsound,winmm".as_ptr(),
    );
    if SDL_WasInit(SDL_INIT_AUDIO) == 0 && SDL_InitSubSystem(SDL_INIT_AUDIO) < 0 {
        return 2;
    }
    let mut spec: SDL_AudioSpec = zeroed();
    let physical = if SDL_GetDefaultAudioInfo(null_mut(), &mut spec, 0) == 0 {
        spec.channels
    } else {
        2
    };
    let requested = std::env::var("WV_SPEAKERS")
        .ok()
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(physical);
    match requested {
        6 | 8 => requested,
        _ => 2,
    }
}
unsafe fn open_audio_track(a: &mut native::Audio) -> bool {
    if sound_open(a.rate(), a.channels) != 0 {
        return true;
    }
    if a.channels > 2 {
        a.set_output(2);
        return sound_open(a.rate(), a.channels) != 0;
    }
    false
}
pub(super) unsafe fn open_track_audio(t: Ptr) -> bool {
    let Some(Native::Audio(a)) = t.cast::<Stream>().as_mut().and_then(|s| s.native.as_mut()) else {
        return false;
    };
    if a.surround() {
        a.set_output(speaker_count());
    }
    open_audio_track(a)
}
pub(super) unsafe fn sound_open(rate: i32, channels: u8) -> i32 {
    sound_format(rate, channels, super::music::Format::Int16)
}
pub(super) unsafe fn sound_format(rate: i32, channels: u8, format: super::music::Format) -> i32 {
    use super::music::Format;
    #[cfg(windows)]
    SDL_SetHint(
        c"SDL_AUDIODRIVER".as_ptr(),
        c"wasapi,directsound,winmm".as_ptr(),
    );
    if DEVICE != 0 {
        SDL_CloseAudioDevice(DEVICE);
        DEVICE = 0;
    }
    if SDL_WasInit(SDL_INIT_AUDIO) == 0 && SDL_InitSubSystem(SDL_INIT_AUDIO) < 0 {
        return 0;
    }
    let mut spec: SDL_AudioSpec = zeroed();
    spec.freq = rate;
    spec.format = match format {
        Format::Int16 => AUDIO_S16SYS,
        Format::Int32 => AUDIO_S32SYS,
        Format::Float => AUDIO_F32SYS,
    } as u16;
    spec.channels = channels;
    spec.samples = 1024;
    RATE = rate as f64 * (if format == Format::Int16 { 2. } else { 4. }) * channels as f64;
    DEVICE = SDL_OpenAudioDevice(null(), 0, &spec, null_mut(), 0);
    if DEVICE != 0 {
        crate::audio_fx::configure(rate, channels, format);
    }
    (DEVICE != 0) as i32
}
pub(super) unsafe fn pause_audio(p: i32) {
    if DEVICE != 0 {
        SDL_PauseAudioDevice(DEVICE, p)
    }
}
pub(super) unsafe fn clear_audio() {
    crate::audio_fx::reset();
    if DEVICE != 0 {
        SDL_ClearQueuedAudio(DEVICE)
    }
}
pub(super) unsafe fn buffered() -> f64 {
    if DEVICE == 0 {
        0.
    } else {
        SDL_GetQueuedAudioSize(DEVICE) as f64 / RATE
    }
}
pub(super) unsafe fn pcm(p: *const u8, n: i32) -> i32 {
    if n == 0 {
        return 1;
    }
    if p.is_null() || n < 0 {
        return 0;
    }
    let bytes = std::slice::from_raw_parts(p, n as usize);
    crate::audio_fx::process(bytes, |b| {
        SDL_QueueAudio(DEVICE, b.as_ptr().cast(), b.len() as u32) == 0
    }) as i32
}
pub(super) unsafe fn enqueue(t: Ptr, volume: i32) -> i32 {
    let s = &mut *t.cast::<Stream>();
    if let Some(Native::Audio(a)) = &mut s.native {
        let block = a.samples(volume);
        return pcm(block.as_ptr().cast(), block.len() as i32);
    }
    0
}
thread_local! {static SCALED:std::cell::RefCell<[super::scale420::Scaler;3]>=Default::default();}
unsafe fn put_yuv(w: i32, h: i32, y: &[u8], u: &[u8], v: &[u8]) -> bool {
    #[cfg(target_arch = "x86_64")]
    if SOFTWARE_OUTPUT
        && w > 0
        && h > 0
        && w <= 8192
        && h <= 8192
        && w >= 32
        && w % 2 == 0
        && h % 2 == 0
        && is_x86_feature_detected!("avx2")
        && SDL_GetYUVConversionModeForResolution(w, h) == SDL_YUV_CONVERSION_BT601
        && y.len() == (w * h) as usize
        && u.len() == y.len() / 4
        && v.len() == u.len()
        && texture(w, h, SDL_PIXELFORMAT_RGB888)
    {
        let mut dst = null_mut();
        let mut pitch = 0;
        if SDL_LockTexture(TEXTURE, null(), &mut dst, &mut pitch) == 0 {
            let valid = !dst.is_null() && pitch >= w * 4;
            if valid {
                // SDL owns and locks the whole streaming texture. Conversion
                // writes every pixel and leaves any row padding untouched.
                super::software_rgb::convert(
                    y,
                    u,
                    v,
                    w as usize,
                    h as usize,
                    dst.cast(),
                    pitch as usize,
                );
            }
            SDL_UnlockTexture(TEXTURE);
            if valid {
                return true;
            }
        }
    }
    texture(w, h, SDL_PIXELFORMAT_IYUV)
        && SDL_UpdateYUVTexture(
            TEXTURE,
            null(),
            y.as_ptr(),
            w,
            u.as_ptr(),
            w / 2,
            v.as_ptr(),
            w / 2,
        ) == 0
}
unsafe fn reduced_view(w: i32, h: i32) -> Option<(i32, i32)> {
    let (mut rw, mut rh) = (0, 0);
    if SDL_GetRendererOutputSize(RENDERER, &mut rw, &mut rh) != 0 {
        return None;
    }
    // Round the software viewport to an even pair so odd aspect ratios
    // still use the small planar scaler instead of full-size RGB resampling.
    let dw = rw.min((rh as f64 * ASPECT) as i32) & !1;
    let dh = rh.min((rw as f64 / ASPECT) as i32) & !1;
    if dw < 4 || dh < 4 || dw % 2 != 0 || dh % 2 != 0 || dw >= w || dh >= h {
        return None;
    }
    Some((dw, dh))
}
unsafe fn scaled_nv(w: i32, h: i32, data: &[u8], ten: bool) -> Option<bool> {
    let (dw, dh) = reduced_view(w, h)?;
    let (x, z, dx, dz) = (w as usize, h as usize, dw as usize, dh as usize);
    let len = x * z * if ten { 2 } else { 1 };
    if data.len() != len + len / 2 {
        return None;
    }
    let (y, uv) = data.split_at(len);
    SCALED.with(|q| {
        let mut s = q.borrow_mut();
        let [l, a, b] = &mut *s;
        let (cx, cz, cw, ch) = (x / 2, z / 2, dx / 2, dz / 2);
        if ten {
            Some(put_yuv(
                dw,
                dh,
                l.component::<2>(y, 1, x, z, dx, dz)?,
                a.component::<4>(uv, 1, cx, cz, cw, ch)?,
                b.component::<4>(uv, 3, cx, cz, cw, ch)?,
            ))
        } else {
            Some(put_yuv(
                dw,
                dh,
                l.plane(y, x, z, dx, dz)?,
                a.component::<2>(uv, 0, cx, cz, cw, ch)?,
                b.component::<2>(uv, 1, cx, cz, cw, ch)?,
            ))
        }
    })
}
// Both decoders provide tightly packed 4:2:0 planes. Only the SDL fallback
// needs P010 truncated to 8 bits. Native 10-bit presentation bypasses this.
unsafe fn upload_nv(w: i32, h: i32, data: &[u8], ten: bool) -> bool {
    let pixels = w as usize * h as usize;
    let expected = if ten { pixels * 3 } else { pixels * 3 / 2 };
    if data.len() != expected {
        return false;
    }
    if SOFTWARE_OUTPUT && scaled_nv(w, h, data, ten) == Some(true) {
        return true;
    }
    let send = |packed: &[u8]| {
        let (y, uv) = packed.split_at(pixels);
        if texture(w, h, SDL_PIXELFORMAT_NV12)
            && SDL_UpdateNVTexture(TEXTURE, null(), y.as_ptr(), w, uv.as_ptr(), w) == 0
        {
            return true;
        }
        pack::planar(uv, |u, v| put_yuv(w, h, y, u, v))
    };
    if ten {
        pack::p010(data, send)
    } else {
        send(data)
    }
}
unsafe fn scaled_upload(w: i32, h: i32, y: &[u8], u: &[u8], v: &[u8]) -> Option<bool> {
    let (dw, dh) = reduced_view(w, h)?;
    SCALED.with(|q| {
        let mut s = q.borrow_mut();
        let [l, a, b] = &mut *s;
        let (x, z, dx, dz) = (w as usize, h as usize, dw as usize, dh as usize);
        Some(put_yuv(
            dw,
            dh,
            l.plane(y, x, z, dx, dz)?,
            a.plane(u, x / 2, z / 2, dx / 2, dz / 2)?,
            b.plane(v, x / 2, z / 2, dx / 2, dz / 2)?,
        ))
    })
}
unsafe fn upload_pixels(w: i32, h: i32, pixels: Pixels<'_>) -> i32 {
    let (data, format, pitch, kind) = match pixels {
        Pixels::Yuv(y, u, v) => {
            if SOFTWARE_OUTPUT && scaled_upload(w, h, y, u, v) == Some(true) {
                return 5;
            }
            return if put_yuv(w, h, y, u, v) { 5 } else { 0 };
        }
        Pixels::Pitched([(y, py), (u, pu), (v, pv)]) => {
            // Validated 8-bit I420, including independent plane pitches. SDL
            // consumes the three independent strides during this call.
            return if texture(w, h, SDL_PIXELFORMAT_IYUV)
                && SDL_UpdateYUVTexture(
                    TEXTURE,
                    null(),
                    y.as_ptr(),
                    py as i32,
                    u.as_ptr(),
                    pu as i32,
                    v.as_ptr(),
                    pv as i32,
                ) == 0
            {
                5
            } else {
                0
            };
        }
        Pixels::Rle(data, b) => (
            data,
            match b {
                2 => SDL_PIXELFORMAT_RGB555,
                3 => SDL_PIXELFORMAT_RGB24,
                _ => SDL_PIXELFORMAT_ARGB32,
            },
            b * w as usize,
            3,
        ),
        Pixels::Jpeg(data) => (data, SDL_PIXELFORMAT_RGBA32, 4 * w as usize, 2),
        Pixels::Bitmap(data, b, pitch) => (
            data,
            if b == 3 {
                SDL_PIXELFORMAT_BGR24
            } else {
                SDL_PIXELFORMAT_RGB888
            },
            pitch,
            4,
        ),
    };
    if data.len() >= pitch * h as usize
        && texture(w, h, format)
        && SDL_SetTextureBlendMode(TEXTURE, SDL_BLENDMODE_NONE) == 0
        && SDL_UpdateTexture(TEXTURE, null(), data.as_ptr().cast(), pitch as i32) == 0
    {
        kind
    } else {
        0
    }
}
fn vulkan_kind(v: &native::Video) -> i32 {
    match v.web_kind() {
        8 => 13,
        9 => 14,
        12 => 15,
        _ => 7,
    }
}
pub(super) unsafe fn upload(t: Ptr) -> i32 {
    let s = &mut *t.cast::<Stream>();
    if let Some(Native::Video(v)) = &mut s.native {
        ASPECT = v.aspect;
        DISPLAY_PLANE = null_mut();
        if vulkan_screen_active() {
            if let Some(stream) = v.vkweb.as_ref() {
                if SCREEN.with(|s| {
                    s.borrow_mut()
                        .as_mut()
                        .unwrap()
                        .accept(stream, v.w, v.h, false)
                        .is_ok()
                }) {
                    return vulkan_kind(v);
                }
            }
            if !restore_sdl() {
                return 0;
            }
        }
        let mode = yuv_mode(v.color());
        if SDL_GetYUVConversionMode() != mode {
            SDL_SetYUVConversionMode(mode);
        }
        if let Some(data) = v.vkweb.as_ref().and_then(|s| s.frame()) {
            let (w, h) = (v.w, v.h);
            let kind = vulkan_kind(v);
            let ten = v.vkweb.as_ref().unwrap().ten();
            return if upload_nv(w, h, data, ten) { kind } else { 0 };
        }
        #[cfg(windows)]
        if let Some(data) = v.nv_frame() {
            if let [slot] = data {
                let Some(tex) = nv_textures::slot(*slot) else {
                    return 0;
                };
                DISPLAY_PLANE = tex;
                return 11;
            }
            return if upload_nv(v.w, v.h, data, false) {
                10
            } else {
                0
            };
        }
        if let Some(vk) = &mut v.vk {
            let (w, h) = (v.w, v.h);
            if let Some(frame) = vk.current.as_ref() {
                let data = frame.frame.as_ptr();
                if texture(w, h, SDL_PIXELFORMAT_NV12)
                    && SDL_UpdateNVTexture(
                        TEXTURE,
                        null(),
                        data,
                        w,
                        data.add(w as usize * h as usize),
                        w,
                    ) == 0
                {
                    return 7;
                }
            }
            return if v.restore_upload(|pixels| upload_pixels(w, h, pixels) == 5) {
                5
            } else {
                0
            };
        }
        #[cfg(windows)]
        if let Some(gpu) = &mut v.gpu {
            return if gpu.show() { 6 } else { 0 };
        }
        if let Some((w, h)) = v.prepared_size() {
            let kind = match v.web_kind() {
                0 => 5,
                k => k,
            };
            return match v.pixels() {
                Pixels::Yuv(y, u, v) if put_yuv(w, h, y, u, v) => kind,
                pixels @ Pixels::Bitmap(_, 4, _) => {
                    if upload_pixels(w, h, pixels) == 4 {
                        kind
                    } else {
                        0
                    }
                }
                _ => 0,
            };
        }
        let code = upload_pixels(v.w, v.h, v.pixels());
        if code != 0 && v.extra_codec() {
            return 16;
        }
        if code == 5 && v.web_kind() != 0 {
            return v.web_kind();
        }
        return code;
    }
    0
}
unsafe fn rect(x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8) {
    if vulkan_screen_active() {
        SCREEN.with(|s| s.borrow_mut().as_mut().unwrap().rect(x, y, w, h, r, g, b));
        return;
    }
    SDL_SetRenderDrawColor(RENDERER, r, g, b, 255);
    SDL_RenderFillRect(RENDERER, &SDL_Rect { x, y, w, h });
}
static mut SUB_DELAY: i32 = 0;
pub(super) unsafe fn set_delay(ms: i32) {
    SUB_DELAY = ms
}
unsafe fn captions(pos: f64, w: i32, h: i32) {
    if SUB.is_null() {
        return;
    }
    ass_set_frame_size(ASS, w, h);
    let mut changed = 0;
    let mut img = ass_render_frame(
        ASS,
        SUB,
        (pos * 1000.) as i64 - i64::from(SUB_DELAY),
        &mut changed,
    );
    if vulkan_screen_active() {
        SCREEN.with(|s| {
            let mut borrow = s.borrow_mut();
            let screen = borrow.as_mut().unwrap();
            while let Some(i) = img.as_ref() {
                screen.glyph(i.dst_x, i.dst_y, i.w, i.h, i.stride, i.bitmap, i.color);
                img = i.next;
            }
        });
        return;
    }
    if changed == 0
        && OVERLAY.with(|textures| {
            let textures = textures.borrow();
            for (tex, rect) in textures.iter() {
                SDL_RenderCopy(RENDERER, *tex, null(), rect);
            }
            !textures.is_empty()
        })
    {
        return;
    }
    discard_overlay();
    let mut budget = 2_097_152usize;
    let mut cache = true;
    while let Some(i) = img.as_ref() {
        img = i.next;
        if i.w <= 0 || i.h <= 0 {
            continue;
        }
        let tex = SDL_CreateTexture(
            RENDERER,
            SDL_PIXELFORMAT_RGBA8888,
            SDL_TEXTUREACCESS_STREAMING as _,
            i.w,
            i.h,
        );
        if tex.is_null() {
            continue;
        }
        let mut pixels = null_mut();
        let mut pitch = 0;
        if SDL_LockTexture(tex, null(), &mut pixels, &mut pitch) == 0 {
            for y in 0..i.h as usize {
                let row = pixels.cast::<u8>().add(y * pitch as usize).cast::<u32>();
                for x in 0..i.w as usize {
                    let a = *i.bitmap.add(y * i.stride as usize + x) as u32;
                    *row.add(x) = (i.color & 0xffffff00) | (a * (255 - (i.color & 255)) / 255)
                }
            }
            SDL_UnlockTexture(tex);
            SDL_SetTextureBlendMode(tex, SDL_BLENDMODE_BLEND);
            let rect = SDL_Rect {
                x: i.dst_x,
                y: i.dst_y,
                w: i.w,
                h: i.h,
            };
            SDL_RenderCopy(RENDERER, tex, null(), &rect);
            let area = i.w as usize * i.h as usize;
            if cache && area <= budget && OVERLAY.with(|v| v.borrow().len() < 128) {
                budget -= area;
                OVERLAY.with(|v| v.borrow_mut().push((tex, rect)));
                continue;
            }
        }
        cache = false;
        SDL_DestroyTexture(tex);
    }
    if !cache {
        discard_overlay()
    }
}
// SDL textures and the back buffer stay on the render thread. Keep the
// visible texture intact so pause, seek and resize can invalidate a staged draw.
pub(super) struct Stage {
    plane: *mut SDL_Texture,
    texture: *mut SDL_Texture,
    shape: TextureKey,
    kind: Option<i32>,
}
impl Stage {
    pub(super) fn new() -> Self {
        Self {
            plane: null_mut(),
            texture: null_mut(),
            shape: (0, 0, 0, 0),
            kind: None,
        }
    }
    unsafe fn swap(&mut self) {
        std::ptr::swap(&raw mut DISPLAY_PLANE, &mut self.plane);
        std::ptr::swap(&raw mut TEXTURE, &mut self.texture);
        std::ptr::swap(&raw mut SIZE, &mut self.shape);
    }
    pub(super) fn ready(&self) -> bool {
        self.kind.is_some()
    }
    pub(super) fn cancel(&mut self) {
        self.kind = None;
    }
    pub(super) unsafe fn prepare(
        &mut self,
        video: Ptr,
        pts: f64,
        total: f64,
        controls: bool,
        volume: i32,
    ) {
        let Some(Native::Video(v)) = video
            .cast::<Stream>()
            .as_ref()
            .and_then(|s| s.native.as_ref())
        else {
            return;
        };
        if vulkan_screen_active() {
            if let Some(stream) = v.vkweb.as_ref() {
                if SCREEN.with(|s| {
                    s.borrow_mut()
                        .as_mut()
                        .unwrap()
                        .accept(stream, v.w, v.h, true)
                        .is_ok()
                }) {
                    self.kind = Some(vulkan_kind(v));
                }
            }
            return;
        }
        if (v.web_kind() == 0 && v.vk.is_none()) || v.w as i64 * v.h as i64 > 9_000_000 {
            return;
        }
        self.swap();
        let kind = upload(video);
        if kind != 0
            && render(video, pts, total, 0, controls as i32, volume)
            && SDL_RenderFlush(RENDERER) == 0
        {
            self.kind = Some(kind);
        }
        self.swap();
        if let Some(Native::Video(v)) = video
            .cast::<Stream>()
            .as_mut()
            .and_then(|s| s.native.as_mut())
        {
            v.resume_video();
        }
    }
    pub(super) unsafe fn activate(&mut self) -> Option<i32> {
        let kind = self.kind.take()?;
        if vulkan_screen_active() {
            SCREEN
                .with(|s| s.borrow_mut().as_mut().unwrap().activate())
                .ok()?;
        } else {
            self.swap();
        }
        Some(kind)
    }
    pub(super) unsafe fn present(&self) {
        SDL_RenderPresent(RENDERER);
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if !self.texture.is_null() {
            // SAFETY: play owns this texture and returns before finish destroys SDL.
            unsafe { SDL_DestroyTexture(self.texture) }
        }
    }
}

pub(super) unsafe fn draw(
    _video: Ptr,
    pos: f64,
    total: f64,
    paused: i32,
    controls: i32,
    volume: i32,
) -> bool {
    if vulkan_screen_active() {
        let draw = || -> Result<(), ash::vk::Result> {
            let Some((w, h)) = SCREEN.with(|s| s.borrow_mut().as_mut().unwrap().begin())? else {
                return Ok(());
            };
            captions(pos, w, h);
            if controls != 0 {
                controls::draw(pos, total, paused, volume, w, h);
            }
            SCREEN.with(|s| s.borrow_mut().as_mut().unwrap().present(ASPECT))
        };
        if draw().is_ok() {
            return true;
        }
        if !restore_sdl() || upload(_video) == 0 {
            return false;
        }
    }
    if !render(_video, pos, total, paused, controls, volume) {
        return false;
    }
    SDL_RenderPresent(RENDERER);
    true
}
unsafe fn render(
    _video: Ptr,
    pos: f64,
    total: f64,
    paused: i32,
    controls: i32,
    volume: i32,
) -> bool {
    let (mut w, mut h) = (0, 0);
    SDL_GetRendererOutputSize(RENDERER, &mut w, &mut h);
    if w <= 0 || h <= 0 {
        return true;
    }
    let visible = if DISPLAY_PLANE.is_null() {
        TEXTURE
    } else {
        DISPLAY_PLANE
    };
    let picture = !visible.is_null();
    #[cfg(windows)]
    let local = _video
        .cast::<Stream>()
        .as_mut()
        .and_then(|s| match &mut s.native {
            Some(Native::Video(v)) if v.gpu.as_ref().is_some_and(|g| g.displayed.is_some()) => {
                Some(v)
            }
            _ => None,
        });
    #[cfg(windows)]
    let picture = picture || local.is_some();
    if picture {
        let mut dw = w.min((h as f64 * ASPECT) as i32);
        let mut dh = h.min((w as f64 / ASPECT) as i32);
        if SOFTWARE_OUTPUT && dw >= 4 && dh >= 4 && SIZE.0 == dw & !1 && SIZE.1 == dh & !1 {
            dw = SIZE.0;
            dh = SIZE.1;
        }
        if dw < w || dh < h {
            if SOFTWARE_OUTPUT {
                // Only paint the bars. Odd sizes can differ by one pixel.
                let (x, y) = ((w - dw) / 2, (h - dh) / 2);
                if x > 0 {
                    rect(0, 0, x, h, 17, 20, 25);
                }
                if x + dw < w {
                    rect(x + dw, 0, w - x - dw, h, 17, 20, 25);
                }
                if y > 0 {
                    rect(x, 0, dw, y, 17, 20, 25);
                }
                if y + dh < h {
                    rect(x, y + dh, dw, h - y - dh, 17, 20, 25);
                }
            } else {
                rect(0, 0, w, h, 17, 20, 25);
            }
        }
        let dst = SDL_Rect {
            x: (w - dw) / 2,
            y: (h - dh) / 2,
            w: dw,
            h: dh,
        };
        #[cfg(windows)]
        let done = match local.and_then(|v| direct::native(RENDERER, dst, w, h, v)) {
            Some(true) => true,
            Some(false) => return false,
            None => false,
        };
        #[cfg(not(windows))]
        let done = false;
        if !done && !visible.is_null() {
            if SDL_RenderCopy(RENDERER, visible, null(), &dst) != 0 {
                return false;
            }
        }
    } else {
        let [r, g, b] = if _video.is_null() {
            crate::theme::current().panel
        } else {
            [17, 20, 25]
        };
        rect(0, 0, w, h, r, g, b);
    }
    if !picture && !MUSIC_MARK.is_null() && h > 60 {
        let size = (h - 80).max(1).min(w).min(96);
        let dst = SDL_Rect {
            x: (w - size) / 2,
            y: (h - 64 - size) / 2,
            w: size,
            h: size,
        };
        SDL_RenderCopy(RENDERER, MUSIC_MARK, null(), &dst);
    }
    captions(pos, w, h);
    if controls != 0 || !picture {
        controls::draw(pos, total, paused, volume, w, h);
    }
    true
}
pub(super) unsafe fn title(s: *const c_char) {
    SDL_SetWindowTitle(WINDOW, s)
}
pub(super) unsafe fn alert(s: *const c_char) {
    SDL_ShowSimpleMessageBox(SDL_MESSAGEBOX_ERROR, c"Wanned View".as_ptr(), s, WINDOW);
}
pub(super) unsafe fn is_full() -> bool {
    !WINDOW.is_null() && SDL_GetWindowFlags(WINDOW) & SDL_WINDOW_FULLSCREEN != 0
}
pub(super) unsafe fn pin_window(value: bool) {
    SDL_SetWindowAlwaysOnTop(WINDOW, if value { SDL_TRUE } else { SDL_FALSE });
}
pub(super) unsafe fn fullscreen() {
    // SDL2 remembers a client-relative point across the window move. Keep
    // the desktop point instead, including negative monitor coordinates.
    let focused = SDL_GetMouseFocus() == WINDOW;
    let (mut x, mut y) = (0, 0);
    if focused {
        SDL_GetGlobalMouseState(&mut x, &mut y);
    }
    let full = SDL_GetWindowFlags(WINDOW) & SDL_WINDOW_FULLSCREEN != 0;
    if !full {
        WINDOWED = Some(window::current());
    }
    SDL_SetWindowFullscreen(
        WINDOW,
        if full {
            0
        } else {
            SDL_WINDOW_FULLSCREEN_DESKTOP
        },
    );
    if focused {
        let (mut a, mut b) = (0, 0);
        SDL_GetGlobalMouseState(&mut a, &mut b);
        if (a, b) != (x, y) {
            SDL_WarpMouseGlobal(x, y);
        }
    }
    controls::reset_pointer();
}
pub(super) unsafe fn finish() {
    controls::release();
    pack::release();
    SCREEN.with(|s| s.borrow_mut().take());
    #[cfg(windows)]
    {
        direct::finish();
        nv_textures::close();
        DISPLAY_PLANE = null_mut();
    }
    if DEVICE != 0 {
        SDL_CloseAudioDevice(DEVICE)
    }
    subtitle(null());
    if !ASS.is_null() {
        ass_renderer_done(ASS)
    }
    if !LIB.is_null() {
        ass_library_done(LIB)
    }
    if !TEXTURE.is_null() {
        SDL_DestroyTexture(TEXTURE)
    }
    if !MUSIC_MARK.is_null() {
        SDL_DestroyTexture(MUSIC_MARK);
        MUSIC_MARK = null_mut();
    }
    if !RENDERER.is_null() {
        SDL_DestroyRenderer(RENDERER)
    }
    if !WINDOW.is_null() {
        SDL_DestroyWindow(WINDOW)
    }
    // Queue entries may use different devices, window types and subtitles.
    // No handle from a finished session can be reused after SDL_Quit.
    DEVICE = 0;
    TEXTURE = null_mut();
    RENDERER = null_mut();
    WINDOW = null_mut();
    WINDOWED = None;
    ASS = null_mut();
    LIB = null_mut();
    SUB_DELAY = 0;
    ASPECT = 1.;
    SIZE = (0, 0, 0, 0);
    SOFTWARE_OUTPUT = false;
    SDL_Quit()
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read, Seek as _, SeekFrom};
    type Input = Cursor<Vec<u8>>;
    unsafe extern "C" fn read(p: Ptr, buf: *mut u8, len: i32) -> i32 {
        let c = &mut *p.cast::<Input>();
        match c.read(std::slice::from_raw_parts_mut(buf, len as usize)) {
            Ok(0) => 0,
            Ok(n) => n as i32,
            Err(_) => -1,
        }
    }
    unsafe extern "C" fn seek(p: Ptr, off: i64, kind: i32) -> i64 {
        let c = &mut *p.cast::<Input>();
        let mode = match kind {
            65536 => return c.get_ref().len() as i64,
            0 => SeekFrom::Start(off as u64),
            1 => SeekFrom::Current(off),
            2 => SeekFrom::End(off),
            _ => return -1,
        };
        c.seek(mode).map_or(-1, |x| x as i64)
    }
    #[test]
    fn memory_video() {
        let file = std::env::temp_dir().join(format!("wv-test-{}.mp4", std::process::id()));
        assert!(std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=red:s=64x64:r=10:d=1",
                "-c:v",
                "libx264"
            ])
            .arg(&file)
            .status()
            .unwrap()
            .success());
        let mut data = Input::new(std::fs::read(&file).unwrap());
        std::fs::remove_file(file).unwrap();
        unsafe {
            let mut info = zeroed();
            let t = wv_motion_open((&mut data as *mut Input).cast(), read, seek, &mut info);
            assert!(!t.is_null());
            assert_eq!((info.w, info.h), (64, 64));
            let mut buf = vec![0; 64 * 64 * 4];
            let (mut pts, mut w, mut h) = (0., 0, 0);
            for _ in 0..10 {
                assert_eq!(
                    wv_motion_next(t, buf.as_mut_ptr(), 16384, &mut pts, &mut w, &mut h),
                    16384
                );
                assert!(buf[0] > 240 && buf[2] < 10 && buf[3] == 255);
            }
            assert_eq!(
                wv_motion_next(t, buf.as_mut_ptr(), 16384, &mut pts, &mut w, &mut h),
                0
            );
            wv_motion_close(t);
        }
    }
}
#[cfg(all(test, windows))]
#[test]
#[ignore = "requires a Windows D3D11 video decoder and the 360-frame AVC fixture"]
fn hardware_avc_roundtrip() {
    use crate::Track;
    let path = std::path::PathBuf::from(std::env::var_os("WV_CONTROL_CLIP").unwrap());

    let (video, audio) = local_open(&path).unwrap();
    let (video, _audio) = (Track(video), Track(audio));
    let mut reference = Native::Video(native::open(&path).unwrap().0);
    unsafe {
        assert_eq!(init_player(c"AVC roundtrip".as_ptr(), video.0, false), 1);
        accelerate(video.0);
        for (start, end) in [(0, 360), (180, 187), (0, 5)] {
            if end != 360 {
                assert_eq!(seek_to(video.0, start as f64 / 30.), 1);
                reference.seek(start as f64 / 30.);
            }
            for i in start..end {
                let (mut a, mut b) = (0., 0.);
                assert_eq!(decode(video.0, &mut a), 1);
                assert_eq!(reference.read(&mut b), 1);
                assert_eq!(a, b);
                assert!((a * 30. - i as f64).abs() < 0.00001);
                assert_eq!(upload(video.0), 6, "no DXGI sample at frame {i}");
                assert!(draw(video.0, a, 12., 0, 0, 100));
                let Some(Native::Video(v)) = &(*video.0.cast::<Stream>()).native else {
                    unreachable!()
                };
                let gpu = v.gpu.as_ref().expect("D3D11 presentation failed");
                if i == start || i + 1 == end || i % 30 == 1 {
                    let Native::Video(cpu) = &reference else {
                        unreachable!()
                    };
                    let Pixels::Yuv(y, u, v) = cpu.pixels() else {
                        unreachable!()
                    };
                    let result = gpu.download();
                    assert_eq!(result.len(), y.len() + u.len() + v.len());
                    assert!(
                        result.iter().eq(y.iter().chain(u).chain(v)),
                        "YUV mismatch at frame {i}"
                    );
                }
            }
        }

        drop(video);
        finish();
    }
}
