// Synchronous Windows H.264 MFT, on the SDL render thread. All demux,
// timing, random access and audio remain in the Rust player.
use super::{
    access::{time, Annex},
    at, File, Index,
};
use std::{ffi::c_void, mem::ManuallyDrop, ptr::null_mut};
use windows::{
    core::{w, Interface, Result, HRESULT, PCSTR},
    Win32::{
        Foundation::{FreeLibrary, HMODULE, RPC_E_CHANGED_MODE},
        Graphics::{Direct3D11::*, Dxgi::Common::DXGI_FORMAT_NV12},
        Media::MediaFoundation::*,
        System::{Com::*, LibraryLoader::*},
    },
};
type Raw = *mut c_void;
type Create = unsafe extern "system" fn(*mut Raw) -> HRESULT;
type CreateBuffer = unsafe extern "system" fn(u32, *mut Raw) -> HRESULT;
type CreateManager = unsafe extern "system" fn(*mut u32, *mut Raw) -> HRESULT;
type Start = unsafe extern "system" fn(u32, u32) -> HRESULT;
type Stop = unsafe extern "system" fn() -> HRESULT;

// No static dependency on mfplat.dll (optional on Windows N).
struct Module(HMODULE);
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}
struct Apartment(bool);
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}
struct Runtime {
    stop: Stop,
    media_type: Create,
    sample: Create,
    buffer: CreateBuffer,
    manager: CreateManager,
    _module: Module,
    _com: Apartment,
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.stop)();
        }
    }
}
impl Runtime {
    unsafe fn new() -> Option<Self> {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return None;
        }
        let com = Apartment(hr.is_ok());
        let module =
            Module(LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?);
        macro_rules! load {
            ($id:literal,$ty:ty) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(GetProcAddress(
                    module.0,
                    PCSTR(concat!($id, "\0").as_ptr()),
                )?)
            };
        }
        let start = load!("MFStartup", Start);
        let stop = load!("MFShutdown", Stop);
        let media_type = load!("MFCreateMediaType", Create);
        let sample = load!("MFCreateSample", Create);
        let buffer = load!("MFCreateMemoryBuffer", CreateBuffer);
        let manager = load!("MFCreateDXGIDeviceManager", CreateManager);
        start(MF_VERSION, MFSTARTUP_LITE).ok().ok()?;
        Some(Self {
            stop,
            media_type,
            sample,
            buffer,
            manager,
            _module: module,
            _com: com,
        })
    }
}
pub(crate) struct Surface {
    pub(crate) texture: ID3D11Texture2D,
    pub(crate) slice: u32,
    pub(crate) number: usize,
    // The MFT may recycle an array slice as soon as its sample is released.
    _sample: IMFSample,
}
pub(crate) struct Gpu {
    pub(crate) displayed: Option<Surface>,
    pending: Option<Surface>,
    pub(crate) video: ID3D11VideoDevice,
    pub(crate) vc: ID3D11VideoContext,
    pub(crate) context: ID3D11DeviceContext,
    device: ID3D11Device,
    codec: IMFTransform,
    _manager: IMFDXGIDeviceManager,
    // Must outlive every MF object above.
    runtime: Runtime,
    packet: Annex,
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    input: usize,
    first: bool,
    drain: bool,
}
impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            self.pending = None;
            self.displayed = None;
            let _ = self.codec.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self
                .codec
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.codec.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
        }
    }
}
unsafe fn configure(codec: &IMFTransform) -> Option<()> {
    for i in 0..32 {
        let t = codec.GetOutputAvailableType(0, i).ok()?;
        if t.GetGUID(&MF_MT_SUBTYPE).ok()? == MFVideoFormat_NV12
            && codec.SetOutputType(0, &t, 0).is_ok()
        {
            return Some(());
        }
    }
    None
}
impl Gpu {
    pub(super) unsafe fn new(
        device: ID3D11Device,
        config: &[u8],
        width: u32,
        height: u32,
    ) -> Option<Self> {
        let packet = Annex::new(config)?;
        let c = rust_h264::nal::parse_avcc_config(config).ok()?;
        let s = rust_h264::sps::parse_sps(&c.sps_nals.first()?.rbsp).ok()?;
        if s.frame_crop_top_offset != 0
            || s.frame_crop_left_offset != 0
            || device.GetCreationFlags() & D3D11_CREATE_DEVICE_SINGLETHREADED.0 as u32 != 0
        {
            return None;
        }
        let runtime = Runtime::new()?;
        let context = device.GetImmediateContext().ok()?;
        let video = device.cast().ok()?;
        let vc = context.cast().ok()?;
        let lock = context
            .cast::<ID3D11Multithread>()
            .or_else(|_| device.cast())
            .ok()?;
        let _ = lock.SetMultithreadProtected(true);
        let mut raw = null_mut();
        let mut token = 0;
        (runtime.manager)(&mut token, &mut raw).ok().ok()?;
        let manager = IMFDXGIDeviceManager::from_raw(raw);
        manager.ResetDevice(&device, token).ok()?;
        let codec: IMFTransform =
            CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).ok()?;
        if codec
            .GetAttributes()
            .ok()?
            .GetUINT32(&MF_SA_D3D11_AWARE)
            .ok()?
            == 0
        {
            return None;
        }
        codec
            .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
            .ok()?;
        (runtime.media_type)(&mut raw).ok().ok()?;
        let mt = IMFMediaType::from_raw(raw);
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).ok()?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)
            .ok()?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .ok()?;
        codec.SetInputType(0, &mt, 0).ok()?;
        configure(&codec)?;
        codec
            .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
            .ok()?;
        codec
            .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
            .ok()?;
        Some(Self {
            runtime,
            device,
            context,
            video,
            vc,
            codec,
            _manager: manager,
            packet,
            width,
            height,
            input: 0,
            first: true,
            drain: false,
            pending: None,
            displayed: None,
            bytes: Vec::new(),
        })
    }
    pub(super) fn seek(&mut self, i: usize) -> Option<()> {
        self.pending = None;
        self.displayed = None;
        unsafe {
            self.codec
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)
                .ok()?;
            self.codec
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .ok()?;
        }
        self.input = i;
        self.first = true;
        self.drain = false;
        Some(())
    }
    unsafe fn send(&self, pts: i64, duration: i64, key: bool) -> Result<()> {
        let mut raw = null_mut();
        (self.runtime.sample)(&mut raw).ok()?;
        let sample = IMFSample::from_raw(raw);
        (self.runtime.buffer)(self.bytes.len() as u32, &mut raw).ok()?;
        let buf = IMFMediaBuffer::from_raw(raw);
        let mut ptr = null_mut();
        buf.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(self.bytes.as_ptr(), ptr, self.bytes.len());
        buf.Unlock()?;
        buf.SetCurrentLength(self.bytes.len() as u32)?;
        sample.AddBuffer(&buf)?;
        sample.SetSampleTime(pts)?;
        sample.SetSampleDuration(duration)?;
        if key {
            sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
        }
        if self.first {
            sample.SetUINT32(&MFSampleExtension_Discontinuity, 1)?;
        }
        self.codec.ProcessInput(0, &sample, 0)
    }
    pub(super) fn read(
        &mut self,
        f: &mut File,
        index: &Index,
        n: usize,
        buf: &mut Vec<u8>,
    ) -> Option<()> {
        self.pending = None;
        unsafe { self.pump(f, index, n, buf) }
    }
    unsafe fn pump(
        &mut self,
        f: &mut File,
        index: &Index,
        n: usize,
        buf: &mut Vec<u8>,
    ) -> Option<()> {
        let expected = time(index, index.entries.get(n)?.tick)?;
        for _ in 0..40 {
            let mut out = MFT_OUTPUT_DATA_BUFFER::default();
            let result = self
                .codec
                .ProcessOutput(0, std::slice::from_mut(&mut out), &mut 0);
            let sample = ManuallyDrop::take(&mut out.pSample);
            drop(ManuallyDrop::take(&mut out.pEvents));
            match result {
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => configure(&self.codec)?,
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT && !self.drain => {
                    let Some(e) = index.entries.get(self.input) else {
                        self.codec
                            .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)
                            .ok()?;
                        self.codec
                            .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
                            .ok()?;
                        self.drain = true;
                        continue;
                    };
                    if e.size > 16 * 1024 * 1024 {
                        return None;
                    }
                    buf.resize(e.size as usize, 0);
                    at(f, e.offset, buf)?;
                    self.packet.packet(buf, e.key, &mut self.bytes)?;
                    let tick = index.composition.get(self.input).copied().unwrap_or(e.tick);
                    let pos = if index.composition.is_empty() {
                        self.input
                    } else {
                        index.entries.binary_search_by_key(&tick, |e| e.tick).ok()?
                    };
                    let end = index.entries.get(pos + 1).map_or(index.end, |e| e.tick);
                    let pts = time(index, tick)?;
                    let duration = time(index, end)?.checked_sub(pts)?;
                    if duration <= 0 {
                        return None;
                    }
                    self.send(pts, duration, e.key).ok()?;
                    self.first = false;
                    self.input += 1;
                }
                Err(_) => return None,
                Ok(()) => {
                    let sample = sample?;
                    if sample.GetSampleTime().ok()? != expected {
                        return None;
                    }
                    let dx = sample
                        .GetBufferByIndex(0)
                        .ok()?
                        .cast::<IMFDXGIBuffer>()
                        .ok()?;
                    let mut ptr = null_mut();
                    dx.GetResource(&ID3D11Texture2D::IID, &mut ptr).ok()?;
                    let texture = ID3D11Texture2D::from_raw(ptr);
                    let slice = dx.GetSubresourceIndex().ok()?;
                    let mut d = D3D11_TEXTURE2D_DESC::default();
                    texture.GetDesc(&mut d);
                    if d.Format != DXGI_FORMAT_NV12
                        || d.MipLevels != 1
                        || slice >= d.ArraySize
                        || d.Width < self.width
                        || d.Height < self.height
                        || d.BindFlags & D3D11_BIND_DECODER.0 as u32 == 0
                        || texture.GetDevice().ok()?.as_raw() != self.device.as_raw()
                    {
                        return None;
                    }
                    self.pending = Some(Surface {
                        texture,
                        slice,
                        number: n,
                        _sample: sample,
                    });
                    return Some(());
                }
            }
        }
        None
    }
    pub(crate) fn show(&mut self) -> bool {
        self.displayed = self.pending.take();
        self.displayed.is_some()
    }
}

// Readback is restricted to the test. Normal playback passes the original
// texture directly to the video processor.
#[cfg(test)]
impl Gpu {
    pub(crate) unsafe fn download(&self) -> Vec<u8> {
        let frame = self.displayed.as_ref().unwrap();
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame.texture.GetDesc(&mut desc);
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        desc.ArraySize = 1;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut copy = None;
        self.device
            .CreateTexture2D(&desc, None, Some(&mut copy))
            .unwrap();
        let copy = copy.unwrap();
        self.context
            .CopySubresourceRegion(&copy, 0, 0, 0, 0, &frame.texture, frame.slice, None);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        self.context
            .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .unwrap();
        let pitch = map.RowPitch as usize;
        let (w, h) = (self.width as usize, self.height as usize);
        assert!(pitch >= w && !map.pData.is_null());
        let mut pixels = Vec::with_capacity(w * h * 3 / 2);
        let base = map.pData.cast::<u8>();
        for y in 0..h {
            pixels.extend_from_slice(std::slice::from_raw_parts(base.add(y * pitch), w));
        }
        for plane in 0..2 {
            for y in 0..h / 2 {
                let uv =
                    std::slice::from_raw_parts(base.add((desc.Height as usize + y) * pitch), w);
                pixels.extend(uv.iter().skip(plane).step_by(2).copied());
            }
        }
        self.context.Unmap(&copy, 0);
        pixels
    }
}
