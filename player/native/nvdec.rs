// Win64 NVDEC driver ABI. All parser callbacks run synchronously on the
// calling thread. Do not transfer a decoder, or a mapped surface, to SDL.
use super::web::Codec;
use std::{
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::null_mut,
};
use windows::{
    core::{w, PCSTR, PCWSTR},
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::*,
    },
};
type Handle = *mut c_void;
type Callback = unsafe extern "system" fn(Handle, Handle) -> i32;
#[repr(C)]
struct ParserInfo {
    codec: u32,
    surfaces: u32,
    clock: u32,
    threshold: u32,
    delay: u32,
    flags: u32,
    reserved: [u32; 4],
    user: Handle,
    sequence: Callback,
    decode: Callback,
    display: Callback,
    tail: [usize; 8],
}
#[repr(C)]
struct Packet {
    flags: u32,
    len: u32,
    bytes: *const u8,
    timestamp: i64,
}
#[repr(C)]
struct SequencePrefix {
    codec: u32,
    rate: [u32; 2],
    progressive: u8,
    depth: u8,
    chroma_depth: u8,
    surfaces: u8,
    w: u32,
    h: u32,
    area: [i32; 4],
    chroma: u32,
}
#[repr(C)]
struct DecoderInfo {
    w: u32,
    h: u32,
    surfaces: u32,
    codec: u32,
    chroma: u32,
    flags: u32,
    depth: u32,
    intra: u32,
    max_w: u32,
    max_h: u32,
    reserved: u32,
    area: [i16; 4],
    format: u32,
    deinterlace: u32,
    target_w: u32,
    target_h: u32,
    outputs: u32,
    lock: Handle,
    target: [i16; 4],
    rest: [u32; 5],
}
#[repr(C)]
struct Display {
    index: i32,
    progressive: i32,
    top: i32,
    repeat: i32,
    pts: i64,
}
#[repr(C)]
struct Blit {
    sx: usize,
    sy: usize,
    source_kind: u32,
    host: *const u8,
    device: u64,
    array: Handle,
    src_pitch: usize,
    dx: usize,
    dy: usize,
    dest_kind: u32,
    dest: *mut u8,
    dest_device: u64,
    dest_array: Handle,
    dst_pitch: usize,
    width: usize,
    height: usize,
}
const _: () = {
    assert!(size_of::<ParserInfo>() == 136);
    assert!(size_of::<DecoderInfo>() == 112);
    assert!(size_of::<Blit>() == 128);
    assert!(size_of::<Packet>() == 24);
    assert!(size_of::<Display>() == 24);
};
struct Module(HMODULE);
impl Module {
    unsafe fn load(name: PCWSTR) -> Option<Self> {
        Some(Self(
            LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?,
        ))
    }
}
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}
type Destroy = unsafe extern "system" fn(Handle) -> i32;
struct Api {
    create: unsafe extern "system" fn(*mut Handle, *mut DecoderInfo) -> i32,
    destroy: Destroy,
    decode: unsafe extern "system" fn(Handle, Handle) -> i32,
    map: unsafe extern "system" fn(Handle, i32, *mut u64, *mut u32, *mut u64) -> i32,
    unmap: unsafe extern "system" fn(Handle, u64) -> i32,
    parser: unsafe extern "system" fn(*mut Handle, *mut ParserInfo) -> i32,
    parse: unsafe extern "system" fn(Handle, *mut Packet) -> i32,
    destroy_parser: Destroy,
    copy: unsafe extern "system" fn(*const Blit) -> i32,
    push: Destroy,
    pop: unsafe extern "system" fn(*mut Handle) -> i32,
    release: unsafe extern "system" fn(i32) -> i32,
    _driver: Module,
    _cuda: Module,
}
impl Api {
    unsafe fn load(planes: Option<&Planes>) -> Option<(Self, Handle, i32)> {
        let cuda = Module::load(w!("nvcuda.dll"))?;
        let nv = Module::load(w!("nvcuvid.dll"))?;
        macro_rules! get {
            ($lib:ident,$s:literal) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress(
                    $lib.0,
                    PCSTR(concat!($s, "\0").as_ptr()),
                )?)
            };
        }
        let init: unsafe extern "system" fn(u32) -> i32 = get!(cuda, "cuInit");
        let device: unsafe extern "system" fn(*mut i32, i32) -> i32 = get!(cuda, "cuDeviceGet");
        let retain: unsafe extern "system" fn(*mut Handle, i32) -> i32 =
            get!(cuda, "cuDevicePrimaryCtxRetain");
        let api = Self {
            create: get!(nv, "cuvidCreateDecoder"),
            destroy: get!(nv, "cuvidDestroyDecoder"),
            decode: get!(nv, "cuvidDecodePicture"),
            map: get!(nv, "cuvidMapVideoFrame64"),
            unmap: get!(nv, "cuvidUnmapVideoFrame64"),
            parser: get!(nv, "cuvidCreateVideoParser"),
            parse: get!(nv, "cuvidParseVideoData"),
            destroy_parser: get!(nv, "cuvidDestroyVideoParser"),
            copy: get!(cuda, "cuMemcpy2D_v2"),
            push: get!(cuda, "cuCtxPushCurrent_v2"),
            pop: get!(cuda, "cuCtxPopCurrent_v2"),
            release: get!(cuda, "cuDevicePrimaryCtxRelease_v2"),
            _driver: nv,
            _cuda: cuda,
        };
        let mut dev = 0;
        let mut ctx = null_mut();
        if init(0) != 0 {
            return None;
        }
        if let Some(p) = planes {
            let from_adapter: unsafe extern "system" fn(*mut i32, Handle) -> i32 =
                std::mem::transmute(GetProcAddress(
                    api._cuda.0,
                    PCSTR(c"cuD3D11GetDevice".as_ptr().cast()),
                )?);
            if from_adapter(&mut dev, p.adapter.as_raw()) != 0 {
                return None;
            }
        } else if device(&mut dev, 0) != 0 {
            return None;
        }
        if retain(&mut ctx, dev) != 0 {
            return None;
        }
        Some((api, ctx, dev))
    }
}
use windows::{
    core::Interface,
    Win32::Graphics::{Direct3D11::ID3D11Texture2D, Dxgi::IDXGIAdapter},
};
#[derive(Clone)]
pub(crate) struct Planes {
    pub adapter: IDXGIAdapter,
    pub textures: Vec<ID3D11Texture2D>,
}
struct Bridge {
    handles: Vec<Handle>,
    _planes: Planes,
    unregister: Destroy,
    map: unsafe extern "system" fn(u32, *mut Handle, Handle) -> i32,
    unmap: unsafe extern "system" fn(u32, *mut Handle, Handle) -> i32,
    array: unsafe extern "system" fn(*mut Handle, Handle, u32, u32) -> i32,
}
impl Bridge {
    unsafe fn register(api: &Api, planes: Planes) -> Option<Self> {
        let cuda = &api._cuda;
        macro_rules! get {
            ($s:literal) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, _>(GetProcAddress(
                    cuda.0,
                    PCSTR(concat!($s, "\0").as_ptr()),
                )?)
            };
        }
        let register: unsafe extern "system" fn(*mut Handle, Handle, u32) -> i32 =
            get!("cuGraphicsD3D11RegisterResource");
        let mut bridge = Self {
            handles: Vec::new(),
            _planes: planes,
            unregister: get!("cuGraphicsUnregisterResource"),
            map: get!("cuGraphicsMapResources"),
            unmap: get!("cuGraphicsUnmapResources"),
            array: get!("cuGraphicsSubResourceGetMappedArray"),
        };
        for tex in &bridge._planes.textures {
            let mut p = null_mut();
            if register(&mut p, tex.as_raw(), 0) != 0 || p.is_null() {
                return None;
            }
            bridge.handles.push(p);
        }
        Some(bridge)
    }
    unsafe fn blit(&mut self, slot: usize, src: &mut Blit, api: &Api) -> bool {
        let Some(pair) = self.handles.get_mut(2 * slot..2 * slot + 2) else {
            return false;
        };
        let p = pair.as_mut_ptr();
        if (self.map)(2, p, null_mut()) != 0 {
            return false;
        }
        let height = src.height;
        src.dest_kind = 3; // CU_MEMORYTYPE_ARRAY
        let mut ok = true;
        for (i, handle) in pair.iter().enumerate() {
            src.height = height >> i;
            src.sy = height * i;
            if (self.array)(&mut src.dest_array, *handle, 0, 0) != 0 || (api.copy)(src) != 0 {
                ok = false;
                break;
            }
        }
        (self.unmap)(2, p, null_mut()) == 0 && ok
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        for p in self.handles.drain(..) {
            unsafe {
                (self.unregister)(p);
            }
        }
    }
}

struct State {
    bridge: Option<Bridge>,
    api: Api,
    decoder: Handle,
    codec: u32,
    width: u32,
    height: u32,
    writer: super::frame_pipe::Writer,
    surfaces: u32,
    failed: bool,
}
unsafe extern "system" fn sequence(user: Handle, p: Handle) -> i32 {
    let Some(fmt) = p.cast::<SequencePrefix>().as_ref() else {
        return 0;
    };
    let s = &mut *user.cast::<State>();
    let [x, y, r, b] = fmt.area;
    if fmt.codec != s.codec
        || !matches!(fmt.depth, 0 | 2)
        || fmt.chroma_depth != fmt.depth
        || fmt.chroma != 1
        || fmt.w > 8192
        || fmt.h > 8192
        || x < 0
        || y < 0
        || r > fmt.w as i32
        || b > fmt.h as i32
        || r - x != s.width as i32
        || b - y != s.height as i32
        || fmt.surfaces > 32
    {
        return 0;
    }
    let n = u32::from(fmt.surfaces).max(2);
    if !s.decoder.is_null() {
        return if n <= s.surfaces {
            s.surfaces as i32
        } else {
            0
        };
    }
    let mut info: DecoderInfo = zeroed();
    info.codec = s.codec;
    info.depth = fmt.depth as u32;
    info.w = fmt.w;
    info.h = fmt.h;
    info.chroma = 1;
    info.area = [x as i16, y as i16, r as i16, b as i16];
    info.flags = 4;
    info.surfaces = n;
    info.outputs = 1;
    info.target_w = s.width;
    info.target_h = s.height;
    info.target = [0, 0, s.width as i16, s.height as i16];
    if (s.api.create)(&mut s.decoder, &mut info) != 0 {
        return 0;
    }
    s.surfaces = n;
    n as i32
}
unsafe extern "system" fn decode(user: Handle, p: Handle) -> i32 {
    let s = &mut *user.cast::<State>();
    let ok = !s.decoder.is_null() && !p.is_null() && (s.api.decode)(s.decoder, p) == 0;
    s.failed |= !ok;
    ok as i32
}
unsafe extern "system" fn display(user: Handle, p: Handle) -> i32 {
    let s = &mut *user.cast::<State>();
    let Some(frame) = p.cast::<Display>().as_ref() else {
        return 0;
    };
    if s.failed
        || s.decoder.is_null()
        || frame.index < 0
        || frame.index as u32 >= s.surfaces
        || frame.progressive == 0
    {
        s.failed = true;
        return 0;
    }
    let Some(mut output) = s.writer.acquire() else {
        s.failed = true;
        return 0;
    };
    // CUVIDPROCPARAMS is 264 bytes on Win64. Progressive 4:2:0, NV12.
    let mut proc = [0u64; 33];
    proc[0] = 1;
    let mut ptr = 0;
    let mut pitch = 0;
    if (s.api.map)(
        s.decoder,
        frame.index,
        &mut ptr,
        &mut pitch,
        proc.as_mut_ptr(),
    ) != 0
    {
        s.failed = true;
        return 0;
    }
    let mut blit: Blit = zeroed();
    blit.source_kind = 2;
    blit.device = ptr;
    blit.src_pitch = pitch as usize;
    blit.width = s.width as usize;
    blit.height = s.height as usize;
    let ok = pitch >= s.width
        && ptr != 0
        && if let Some(bridge) = s.bridge.as_mut() {
            output.len() == 1 && bridge.blit(output[0] as usize, &mut blit, &s.api)
        } else {
            blit.dest_kind = 1;
            blit.dest = output.as_mut_ptr();
            blit.height += blit.height / 2;
            blit.dst_pitch = blit.width;
            output.len() == blit.width * blit.height && (s.api.copy)(&blit) == 0
        };
    let done = (s.api.unmap)(s.decoder, ptr) == 0 && ok && s.writer.publish(output);
    s.failed |= !done;
    done as i32
}
pub(super) struct Session {
    state: Box<State>,
    ctx: Handle,
    dev: i32,
    parser: Handle,
}
impl Session {
    pub(super) fn new(
        codec: Codec,
        w: usize,
        h: usize,
        planes: Option<Planes>,
        writer: super::frame_pipe::Writer,
    ) -> Option<Self> {
        unsafe {
            let (api, ctx, dev) = Api::load(planes.as_ref())?;
            let codec = match codec {
                Codec::Hevc => 8,
                Codec::Vp9 => 10,
                Codec::Av1 => 11,
            };
            let mut session = Self {
                state: Box::new(State {
                    bridge: None,
                    api,
                    decoder: null_mut(),
                    codec,
                    width: w as u32,
                    height: h as u32,
                    writer,
                    failed: false,
                    surfaces: 0,
                }),
                ctx,
                dev,
                parser: null_mut(),
            };
            let mut params = ParserInfo {
                codec,
                surfaces: 1,
                clock: 1_000_000,
                threshold: 0,
                delay: if codec == 8 { 4 } else { 0 },
                flags: 0,
                reserved: [0; 4],
                user: (&mut *session.state as *mut State).cast(),
                sequence,
                decode,
                display,
                tail: [0; 8],
            };
            if (session.state.api.push)(ctx) != 0 {
                return None;
            }
            let mut can_start = true;
            if let Some(p) = planes {
                session.state.bridge = Bridge::register(&session.state.api, p);
                can_start = session.state.bridge.is_some();
            }
            let rc = if can_start {
                (session.state.api.parser)(&mut session.parser, &mut params)
            } else {
                -1
            };
            let mut old = null_mut();
            (session.state.api.pop)(&mut old);
            if rc != 0 || session.parser.is_null() {
                return None;
            }
            Some(session)
        }
    }
    // NVDEC may deliver zero, one or several reordered pictures per
    // call. The display callback owns one token for each actual picture.
    pub(super) fn submit(&mut self, bytes: &[u8], ts: u64) -> bool {
        unsafe {
            let mut packet = Packet {
                flags: if bytes.is_empty() { 1 } else { 2 | 8 },
                len: bytes.len() as u32,
                bytes: if bytes.is_empty() {
                    std::ptr::null()
                } else {
                    bytes.as_ptr()
                },
                timestamp: ts as i64,
            };

            if (self.state.api.push)(self.ctx) != 0 {
                return false;
            }
            let parse = self.state.api.parse;
            let rc = parse(self.parser, &mut packet);
            let mut old = null_mut();
            (self.state.api.pop)(&mut old);
            rc == 0 && !self.state.failed
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if (self.state.api.push)(self.ctx) == 0 {
                self.state.bridge.take();
                if !self.parser.is_null() {
                    (self.state.api.destroy_parser)(self.parser);
                }
                if !self.state.decoder.is_null() {
                    (self.state.api.destroy)(self.state.decoder);
                }
                let mut old = null_mut();
                (self.state.api.pop)(&mut old);
            } else if let Some(b) = self.state.bridge.take() {
                std::mem::forget(b)
            }
            (self.state.api.release)(self.dev);
        }
    }
}
