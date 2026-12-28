//! Vulkan 1.3 video decode with optional parallel transfer. Each ring entry
//! uses mapped input, a fence and either host output or a device-local frame.
//! The DPB belongs to the session and is independent of the display ring.
use ash::{vk, Entry};
use std::cell::{Cell, OnceCell};
use std::{ffi::c_void, ptr, rc::Rc};
use vk::native::StdVideoDecodeH265ReferenceInfo as HevcRef;
use vk::native::{StdVideoAV1SequenceHeader, StdVideoDecodeAV1ReferenceInfo as Ref};
use vk::{
    AccessFlags2 as Access, ImageLayout as Layout, ImageUsageFlags as Usage,
    MemoryPropertyFlags as Mem, PipelineStageFlags2 as Stage,
};
type Result<T> = std::result::Result<T, vk::Result>;
const BAD: vk::Result = vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
const N: usize = 9;
const MAX_DPB: usize = 17;
type AvcRef = vk::native::StdVideoDecodeH264ReferenceInfo;
pub(super) enum Headers<'a> {
    Avc {
        profile: u32,
        refs: u32,
        params: &'a vk::VideoDecodeH264SessionParametersAddInfoKHR<'a>,
    },
    Hevc(&'a vk::VideoDecodeH265SessionParametersAddInfoKHR<'a>),
    Av1(&'a StdVideoAV1SequenceHeader),
    Vp9,
}
struct AvcDpb {
    profile: u32,
    keys: [Option<u64>; MAX_DPB],
    refs: [AvcRef; MAX_DPB],
    setup: AvcRef,
}
fn avc_profile(profile: u32) -> vk::VideoDecodeH264ProfileInfoKHR<'static> {
    vk::VideoDecodeH264ProfileInfoKHR::default()
        .std_profile_idc(profile)
        .picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE)
}
const MAX_PICTURES: u32 = 16;
#[repr(C)]
struct Unified {
    ty: vk::StructureType,
    next: *mut c_void,
    layouts: u32,
    video: u32,
}
impl Unified {
    fn new() -> Self {
        Self {
            ty: vk::StructureType::from_raw(1000527000),
            next: ptr::null_mut(),
            layouts: 0,
            video: 0,
        }
    }
}

#[repr(C)]
struct Vp9Ext {
    ty: vk::StructureType,
    next: *mut c_void,
    value: u32,
}
impl Vp9Ext {
    fn new(id: i32, value: u32) -> Self {
        Self {
            ty: vk::StructureType::from_raw(1000514000 + id),
            next: ptr::null_mut(),
            value,
        }
    }
}
struct Instance {
    api: ash::Instance,
    _entry: Entry,
}
impl Instance {
    unsafe fn create(local: bool) -> Result<Self> {
        let entry = Entry::load().map_err(|_| BAD)?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        // WSI is optional. A headless decoder or a preview never needs it.
        let mut extensions = Vec::new();
        #[cfg(windows)]
        if local {
            extensions.extend([
                vk::KHR_SURFACE_NAME.as_ptr(),
                vk::KHR_WIN32_SURFACE_NAME.as_ptr(),
            ]);
        }
        #[cfg(not(windows))]
        if local {
            let available = entry.enumerate_instance_extension_properties(None)?;
            for ext in [
                vk::KHR_SURFACE_NAME,
                vk::KHR_WAYLAND_SURFACE_NAME,
                vk::KHR_XLIB_SURFACE_NAME,
                vk::KHR_XCB_SURFACE_NAME,
            ] {
                if available
                    .iter()
                    .any(|e| e.extension_name_as_c_str().ok() == Some(ext))
                {
                    extensions.push(ext.as_ptr());
                }
            }
        }
        let api = entry.create_instance(
            &vk::InstanceCreateInfo::default()
                .application_info(&app)
                .enabled_extension_names(&extensions),
            None,
        )?;
        Ok(Instance { api, _entry: entry })
    }
}

// Only share the loader and WSI instance between consecutive files on the
// same player thread. Every stream still negotiates its own device, queues,
// profile, frame storage and video session. Previews use a separate instance.
thread_local! {
    static DISPLAY: std::cell::RefCell<Option<Rc<Instance>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) struct DisplayLifetime;
impl Drop for DisplayLifetime {
    fn drop(&mut self) {
        DISPLAY.with_borrow_mut(Option::take);
    }
}

pub(crate) fn prepare_display(init_window_system: impl FnOnce()) {
    if DISPLAY.with_borrow(Option::is_some) {
        return;
    }
    #[cfg(test)]
    if std::env::var_os("WV_SERIAL_INIT").is_some() {
        return;
    }
    // All SDL operations must stay on the UI thread. Join the loader before
    // creating an SDL Vulkan window, even on driver or SDL initialization error.
    std::thread::scope(|scope| {
        let work = std::thread::Builder::new()
            .name("Vulkan init".into())
            .spawn_scoped(scope, || unsafe { Instance::create(true) });
        init_window_system();
        if let Ok(worker) = work {
            if let Ok(Ok(instance)) = worker.join() {
                DISPLAY.with_borrow_mut(|slot| *slot = Some(Rc::new(instance)));
            }
        }
    });
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { self.api.destroy_instance(None) }
    }
}
#[derive(Default)]
struct Buffer {
    handle: vk::Buffer,
    memory: vk::DeviceMemory,
    addr: *mut u8,
    size: usize,
}
impl Buffer {
    unsafe fn release(&mut self, d: &ash::Device) {
        if !self.addr.is_null() {
            d.unmap_memory(self.memory);
        }
        d.destroy_buffer(self.handle, None);
        d.free_memory(self.memory, None);
        *self = Self::default();
    }
}
// Decode and presentation share one logical device. The renderer can
// outlive the decoder during fallback or hold its front frame across a seek.
pub(crate) struct Context {
    instance: Rc<Instance>,
    pub(crate) device: ash::Device,
    pub(crate) phy: vk::PhysicalDevice,
    pub(crate) family: Option<u32>,
    pub(crate) ten: bool,
}
impl Context {
    pub(crate) fn api(&self) -> &ash::Instance {
        &self.instance.api
    }
    pub(crate) fn entry(&self) -> &Entry {
        &self.instance._entry
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_device(None);
        }
    }
}
pub(crate) struct Frame {
    context: Rc<Context>,
    buffer: Buffer,
}
impl Frame {
    pub(crate) fn descriptor(&self, device: &ash::Device, size: usize) -> Option<vk::Buffer> {
        (self.context.device.handle() == device.handle() && size <= self.buffer.size)
            .then_some(self.buffer.handle)
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            self.buffer.release(&self.context.device);
        }
    }
}
#[derive(Default)]
struct Job {
    copy_src: Option<usize>,
    count: u32,
    signal: vk::Semaphore,
    copy: vk::CommandBuffer,
    cmd: vk::CommandBuffer,
    done: vk::Fence,
    src: Buffer,
    dst: Buffer,
}
#[derive(Default)]
struct Image {
    handle: vk::Image,
    view: vk::ImageView,
    init: bool,
}
pub(super) struct Gpu {
    context: Rc<Context>,
    local: Vec<Rc<Frame>>,
    mirror: OnceCell<Buffer>,
    mirrored: Cell<Option<usize>>,
    d: ash::Device,
    video: ash::khr::video_queue::Device,
    decode: ash::khr::video_decode_queue::Device,
    transfer: vk::Queue,
    transfer_pool: vk::CommandPool,
    queries: vk::QueryPool,
    mem: vk::PhysicalDeviceMemoryProperties,
    queue: vk::Queue,
    pool: vk::CommandPool,
    session: vk::VideoSessionKHR,
    params: vk::VideoSessionParametersKHR,
    memory: Vec<vk::DeviceMemory>,
    images: Vec<Image>,
    jobs: Vec<Job>,
    extent: vk::Extent2D,
    align: usize,
    used: usize,
    bytes: usize,
    reset: bool,
    refs: [Ref; N],
    hevc: bool,
    slots: usize,
    avc: Option<Box<AvcDpb>>,
    h_refs: [HevcRef; N],
    h_poc: i32,
    display: (u32, u32),
    map: [i32; 8],
    active: usize,
    pub(super) output_from: u64,
    pub(super) preroll: bool,
    distinct: bool,
    pub(super) ten: bool,
}
impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let d = &self.d;
            let _ = d.device_wait_idle();
            d.destroy_command_pool(self.pool, None);
            d.destroy_command_pool(self.transfer_pool, None);
            d.destroy_query_pool(self.queries, None);
            for j in &mut self.jobs {
                d.destroy_fence(j.done, None);
                d.destroy_semaphore(j.signal, None);
                j.src.release(d);
                j.dst.release(d);
            }
            if let Some(mirror) = self.mirror.get_mut() {
                mirror.release(d);
            }
            for i in &self.images {
                d.destroy_image_view(i.view, None);
                d.destroy_image(i.handle, None);
            }
            let v = self.video.fp();
            if self.params != vk::VideoSessionParametersKHR::null() {
                (v.destroy_video_session_parameters_khr)(d.handle(), self.params, ptr::null());
            }
            if self.session != vk::VideoSessionKHR::null() {
                (v.destroy_video_session_khr)(d.handle(), self.session, ptr::null());
            }
            for &m in &self.memory {
                d.free_memory(m, None);
            }
        }
    }
}

impl Gpu {
    // The optional AV1 standard header and its nested color/timing pointers
    // remain live for the synchronous creation of session parameters.
    pub(super) unsafe fn new(
        w: u32,
        h: u32,
        ten: bool,
        headers: Headers<'_>,
        depth: usize,
        local: bool,
    ) -> Result<Self> {
        let existing = if local {
            DISPLAY.with_borrow(Clone::clone)
        } else {
            None
        };
        let instance = match existing {
            Some(i) => i,
            None => Rc::new(Instance::create(local)?),
        };
        let api = &instance.api;
        let query = ash::khr::video_queue::Instance::new(&instance._entry, api);
        let is_av1 = matches!(headers, Headers::Av1(_));
        let hevc = matches!(headers, Headers::Hevc(_));
        let is_vp9 = matches!(headers, Headers::Vp9);
        let (op, ext, active_refs) = match headers {
            Headers::Avc { refs, .. } => (
                vk::VideoCodecOperationFlagsKHR::DECODE_H264,
                vk::KHR_VIDEO_DECODE_H264_NAME,
                refs.max(1),
            ),
            Headers::Hevc(_) => (
                vk::VideoCodecOperationFlagsKHR::DECODE_H265,
                vk::KHR_VIDEO_DECODE_H265_NAME,
                8,
            ),
            Headers::Av1(_) => (
                vk::VideoCodecOperationFlagsKHR::DECODE_AV1,
                vk::KHR_VIDEO_DECODE_AV1_NAME,
                7,
            ),
            Headers::Vp9 => (
                vk::VideoCodecOperationFlagsKHR::from_raw(8),
                c"VK_KHR_video_decode_vp9",
                3,
            ),
        };
        let slots = N.max(active_refs as usize + 1);
        if slots > MAX_DPB {
            return Err(BAD);
        }
        let avc = if let Headers::Avc { profile, .. } = headers {
            Some(Box::new(AvcDpb {
                profile,
                keys: [None; MAX_DPB],
                refs: std::mem::zeroed(),
                setup: std::mem::zeroed(),
            }))
        } else {
            None
        };
        let bits = if ten {
            vk::VideoComponentBitDepthFlagsKHR::TYPE_10
        } else {
            vk::VideoComponentBitDepthFlagsKHR::TYPE_8
        };
        let fmt = if ten {
            vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16
        } else {
            vk::Format::G8_B8R8_2PLANE_420_UNORM
        };
        let mut prof = vk::VideoProfileInfoKHR::default()
            .video_codec_operation(op)
            .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
            .luma_bit_depth(bits)
            .chroma_bit_depth(bits);
        let mut av = vk::VideoDecodeAV1ProfileInfoKHR::default();
        let vp = Vp9Ext::new(3, if ten { 2 } else { 0 });
        let mut hp =
            vk::VideoDecodeH265ProfileInfoKHR::default().std_profile_idc(if ten { 2 } else { 1 });
        let mut ap = avc.as_ref().map(|a| avc_profile(a.profile));
        if let Some(ref mut ap) = ap {
            prof = prof.push_next(ap)
        } else if hevc {
            prof = prof.push_next(&mut hp)
        } else if is_av1 {
            prof = prof.push_next(&mut av)
        } else {
            prof.p_next = ptr::from_ref(&vp).cast();
        }
        let exts = [
            vk::KHR_VIDEO_QUEUE_NAME,
            vk::KHR_VIDEO_DECODE_QUEUE_NAME,
            ext,
        ];
        let (phy, q, cap, flags, tq, status) = api
            .enumerate_physical_devices()?
            .into_iter()
            .find_map(|phy| {
                if api.get_physical_device_properties(phy).api_version < vk::API_VERSION_1_3 {
                    return None;
                }
                let names = api.enumerate_device_extension_properties(phy).ok()?;
                if !exts.iter().all(|e| {
                    names
                        .iter()
                        .any(|n| n.extension_name_as_c_str().ok() == Some(*e))
                }) {
                    return None;
                }
                let mut feat = Vp9Ext::new(0, 0);
                if is_vp9 {
                    let mut f = vk::PhysicalDeviceFeatures2::default();
                    f.p_next = ptr::from_mut(&mut feat).cast();
                    api.get_physical_device_features2(phy, &mut f);
                    if feat.value == 0 {
                        return None;
                    }
                }
                let mut videos = vec![
                    vk::QueueFamilyVideoPropertiesKHR::default();
                    api.get_physical_device_queue_family_properties2_len(phy)
                ];
                let mut status =
                    vec![vk::QueueFamilyQueryResultStatusPropertiesKHR::default(); videos.len()];
                let mut families = videos
                    .iter_mut()
                    .zip(status.iter_mut())
                    .map(|(v, s)| {
                        vk::QueueFamilyProperties2::default()
                            .push_next(s)
                            .push_next(v)
                    })
                    .collect::<Vec<_>>();
                api.get_physical_device_queue_family_properties2(phy, &mut families);
                let mut tq = None;
                if names.iter().any(|n| {
                    n.extension_name_as_c_str().ok() == Some(c"VK_KHR_unified_image_layouts")
                }) && std::env::var_os("WV_VK_SERIAL").is_none()
                {
                    let mut unified = Unified::new();
                    let mut info = vk::PhysicalDeviceFeatures2::default();
                    info.p_next = ptr::from_mut(&mut unified).cast();
                    api.get_physical_device_features2(phy, &mut info);
                    if unified.layouts != 0 && unified.video != 0 {
                        tq = families
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| {
                                let p = f.queue_family_properties;
                                p.queue_flags.contains(vk::QueueFlags::TRANSFER)
                                    && !p.queue_flags.intersects(
                                        vk::QueueFlags::VIDEO_DECODE_KHR
                                            | vk::QueueFlags::VIDEO_ENCODE_KHR,
                                    )
                                    && p.min_image_transfer_granularity
                                        == vk::Extent3D {
                                            width: 1,
                                            height: 1,
                                            depth: 1,
                                        }
                            })
                            .min_by_key(|(_, f)| {
                                f.queue_family_properties.queue_flags.as_raw().count_ones()
                            })
                            .map(|(i, _)| i as u32);
                    }
                }
                let props = families
                    .iter()
                    .map(|f| f.queue_family_properties.queue_flags)
                    .collect::<Vec<_>>();
                if local {
                    // The shader and the image-to-buffer copy execute on
                    // the same queue. No queue-family handoff for the SSBO.
                    tq?;
                    if !names
                        .iter()
                        .any(|e| e.extension_name_as_c_str().ok() == Some(vk::KHR_SWAPCHAIN_NAME))
                    {
                        return None;
                    }
                    let graphics = families.iter().position(|f| {
                        let p = f.queue_family_properties;
                        p.queue_flags
                            .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
                            && p.min_image_transfer_granularity
                                == vk::Extent3D {
                                    width: 1,
                                    height: 1,
                                    depth: 1,
                                }
                    })? as u32;
                    tq = Some(graphics);
                }
                let q = videos.iter().zip(props).position(|(v, f)| {
                    v.video_codec_operations.contains(op)
                        && f.contains(vk::QueueFlags::VIDEO_DECODE_KHR)
                        && (tq.is_some() || f.contains(vk::QueueFlags::TRANSFER))
                })? as u32;
                if tq == Some(q) {
                    return None;
                }
                let mut dc = vk::VideoDecodeCapabilitiesKHR::default();
                let mut ac = vk::VideoDecodeAV1CapabilitiesKHR::default();
                let mut vc = Vp9Ext::new(1, 0);
                let mut c = vk::VideoCapabilitiesKHR::default().push_next(&mut dc);
                let mut hc = vk::VideoDecodeH265CapabilitiesKHR::default();
                let mut ah = vk::VideoDecodeH264CapabilitiesKHR::default();
                if avc.is_some() {
                    c = c.push_next(&mut ah)
                } else if hevc {
                    c = c.push_next(&mut hc)
                } else if is_av1 {
                    c = c.push_next(&mut ac)
                } else {
                    vc.next = c.p_next;
                    c.p_next = ptr::from_mut(&mut vc).cast();
                }
                (query.fp().get_physical_device_video_capabilities_khr)(phy, &prof, &mut c)
                    .result()
                    .ok()?;
                if c.max_dpb_slots < slots as u32
                    || c.max_active_reference_pictures < active_refs
                    || w < c.min_coded_extent.width
                    || w > c.max_coded_extent.width
                    || h < c.min_coded_extent.height
                    || h > c.max_coded_extent.height
                    || !c
                        .flags
                        .contains(vk::VideoCapabilityFlagsKHR::SEPARATE_REFERENCE_IMAGES)
                {
                    return None;
                }
                let mut cap = vk::VideoCapabilitiesKHR::default();
                cap.std_header_version = c.std_header_version;
                cap.min_bitstream_buffer_size_alignment = c.min_bitstream_buffer_size_alignment;
                cap.min_bitstream_buffer_offset_alignment = c.min_bitstream_buffer_offset_alignment;
                Some((
                    phy,
                    q,
                    cap,
                    dc.flags,
                    tq,
                    status[q as usize].query_result_status_support != 0,
                ))
            })
            .ok_or(BAD)?;
        #[cfg(test)]
        eprintln!("Vulkan flags={flags:?} transfer={tq:?} status={status}");
        let distinct = !flags.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE);
        if distinct && !flags.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT) {
            return Err(BAD);
        }
        let dpb = Usage::VIDEO_DECODE_DPB_KHR;
        let out = Usage::VIDEO_DECODE_DST_KHR | Usage::TRANSFER_SRC;
        let profiles = [prof];
        for usage in if distinct {
            vec![dpb, out]
        } else {
            vec![dpb | out]
        } {
            let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
            let request = vk::PhysicalDeviceVideoFormatInfoKHR::default()
                .image_usage(usage)
                .push_next(&mut list);
            let get = query.fp().get_physical_device_video_format_properties_khr;
            let mut n = 0;
            get(phy, &request, &mut n, ptr::null_mut()).result()?;
            let mut formats = vec![vk::VideoFormatPropertiesKHR::default(); n as usize];
            get(phy, &request, &mut n, formats.as_mut_ptr()).result()?;
            if !formats
                .iter()
                .any(|f| f.format == fmt && f.image_tiling == vk::ImageTiling::OPTIMAL)
            {
                return Err(BAD);
            }
        }
        let mut queues = vec![vk::DeviceQueueCreateInfo::default()
            .queue_family_index(q)
            .queue_priorities(&[1.0])];
        let mut names = exts.map(|e| e.as_ptr()).to_vec();
        if local {
            names.push(vk::KHR_SWAPCHAIN_NAME.as_ptr());
        }
        let mut unified = Unified::new();
        if let Some(t) = tq {
            queues.push(
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(t)
                    .queue_priorities(&[1.0]),
            );
            names.push(c"VK_KHR_unified_image_layouts".as_ptr());
            unified.layouts = 1;
            unified.video = 1;
        }
        let mut sync = vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
        let mut feature = Vp9Ext::new(0, 1);
        let mut info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&names)
            .push_next(&mut sync);
        if is_vp9 {
            feature.next = info.p_next.cast_mut();
            info.p_next = ptr::from_ref(&feature).cast();
        }
        if tq.is_some() {
            unified.next = info.p_next.cast_mut();
            info.p_next = ptr::from_ref(&unified).cast();
        }
        let d = api.create_device(phy, &info, None)?;
        let extent = vk::Extent2D {
            width: w,
            height: h,
        };
        let mut gpu = Self {
            video: ash::khr::video_queue::Device::new(api, &d),
            decode: ash::khr::video_decode_queue::Device::new(api, &d),
            transfer: tq.map(|t| d.get_device_queue(t, 0)).unwrap_or_default(),
            transfer_pool: Default::default(),
            queries: Default::default(),
            mem: api.get_physical_device_memory_properties(phy),
            queue: d.get_device_queue(q, 0),
            context: Rc::new(Context {
                instance,
                device: d.clone(),
                phy,
                ten,
                family: if local { tq } else { None },
            }),
            local: Vec::new(),
            mirror: OnceCell::new(),
            mirrored: Cell::new(None),
            d,
            pool: Default::default(),
            params: Default::default(),
            session: Default::default(),
            memory: vec![],
            images: vec![],
            jobs: vec![],
            extent,
            align: cap
                .min_bitstream_buffer_size_alignment
                .max(cap.min_bitstream_buffer_offset_alignment)
                .max(1) as usize,
            used: 0,
            bytes: w as usize * h as usize * 3 / 2 * if ten { 2 } else { 1 },
            reset: true,
            refs: std::mem::zeroed(),
            hevc,
            slots,
            avc,
            h_refs: std::mem::zeroed(),
            h_poc: 0,
            display: (w, h),
            map: [-1; 8],
            active: 0,
            output_from: 0,
            preroll: false,
            distinct,
            ten,
        };
        let session_info = vk::VideoSessionCreateInfoKHR::default()
            .queue_family_index(q)
            .video_profile(&prof)
            .picture_format(fmt)
            .reference_picture_format(fmt)
            .max_coded_extent(extent)
            .max_dpb_slots(slots as u32)
            .max_active_reference_pictures(active_refs)
            .std_header_version(&cap.std_header_version);
        let v = gpu.video.fp();
        let dev = gpu.d.handle();
        (v.create_video_session_khr)(dev, &session_info, ptr::null(), &mut gpu.session).result()?;
        let mut n = 0;
        (v.get_video_session_memory_requirements_khr)(dev, gpu.session, &mut n, ptr::null_mut())
            .result()?;
        let mut reqs = vec![vk::VideoSessionMemoryRequirementsKHR::default(); n as usize];
        (v.get_video_session_memory_requirements_khr)(dev, gpu.session, &mut n, reqs.as_mut_ptr())
            .result()?;
        let mut binds = vec![];
        for req in reqs {
            let m = gpu.allocate(req.memory_requirements, Mem::empty(), Mem::DEVICE_LOCAL)?;
            gpu.memory.push(m);
            binds.push(
                vk::BindVideoSessionMemoryInfoKHR::default()
                    .memory_bind_index(req.memory_bind_index)
                    .memory(m)
                    .memory_size(req.memory_requirements.size),
            );
        }
        if n != 0 {
            (v.bind_video_session_memory_khr)(dev, gpu.session, n, binds.as_ptr()).result()?;
        }
        if let Headers::Avc { params, .. } = headers {
            let mut hs = vk::VideoDecodeH264SessionParametersCreateInfoKHR::default()
                .max_std_sps_count(1)
                .max_std_pps_count(1)
                .parameters_add_info(params);
            let info = vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(gpu.session)
                .push_next(&mut hs);
            (v.create_video_session_parameters_khr)(dev, &info, ptr::null(), &mut gpu.params)
                .result()?;
        } else if let Headers::Hevc(add) = headers {
            let mut hs = vk::VideoDecodeH265SessionParametersCreateInfoKHR::default()
                .max_std_vps_count(1)
                .max_std_sps_count(1)
                .max_std_pps_count(1)
                .parameters_add_info(add);
            let info = vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(gpu.session)
                .push_next(&mut hs);
            (v.create_video_session_parameters_khr)(dev, &info, ptr::null(), &mut gpu.params)
                .result()?;
        } else if let Headers::Av1(header) = headers {
            let mut av = vk::VideoDecodeAV1SessionParametersCreateInfoKHR::default()
                .std_sequence_header(header);
            let info = vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(gpu.session)
                .push_next(&mut av);
            (v.create_video_session_parameters_khr)(dev, &info, ptr::null(), &mut gpu.params)
                .result()?;
        }
        for i in 0..if distinct { 2 * slots } else { slots } {
            let usage = if !distinct {
                dpb | out
            } else if i < slots {
                dpb
            } else {
                out
            };
            let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
            let mut info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .extent(vk::Extent3D {
                    width: w,
                    height: h,
                    depth: 1,
                })
                .format(fmt)
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(usage)
                .push_next(&mut list);
            let families = [q, tq.unwrap_or(q)];
            if tq.is_some() && usage.contains(Usage::TRANSFER_SRC) {
                info = info
                    .sharing_mode(vk::SharingMode::CONCURRENT)
                    .queue_family_indices(&families);
            }
            let handle = gpu.d.create_image(&info, None)?;
            gpu.images.push(Image {
                handle,
                ..Default::default()
            });
            let m = gpu.allocate(
                gpu.d.get_image_memory_requirements(handle),
                Mem::DEVICE_LOCAL,
                Mem::empty(),
            )?;
            gpu.memory.push(m);
            gpu.d.bind_image_memory(handle, m, 0)?;
            let view = vk::ImageViewCreateInfo::default()
                .image(handle)
                .format(fmt)
                .view_type(vk::ImageViewType::TYPE_2D)
                .subresource_range(range());
            gpu.images[i].view = gpu.d.create_image_view(&view, None)?;
        }
        gpu.pool = gpu.d.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(q)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        let cmds = gpu.d.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(gpu.pool)
                .command_buffer_count(depth as u32),
        )?;
        if status {
            let mut qp = prof;
            let ci = vk::QueryPoolCreateInfo::default()
                .query_type(vk::QueryType::RESULT_STATUS_ONLY_KHR)
                .query_count(depth as u32 * MAX_PICTURES)
                .push_next(&mut qp);
            gpu.queries = gpu.d.create_query_pool(&ci, None)?;
        }
        let copies = if let Some(t) = tq {
            gpu.transfer_pool = gpu.d.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(t)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            gpu.d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(gpu.transfer_pool)
                    .command_buffer_count(depth as u32),
            )?
        } else {
            vec![vk::CommandBuffer::null(); depth]
        };
        for (cmd, copy) in cmds.into_iter().zip(copies) {
            let done = gpu.d.create_fence(
                &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                None,
            )?;
            gpu.jobs.push(Job {
                done,
                cmd,
                copy,
                ..Default::default()
            });
            if tq.is_some() {
                gpu.jobs.last_mut().unwrap().signal = gpu
                    .d
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
            }
            if local {
                let frame = gpu.make_frame()?;
                gpu.local.push(frame);
            } else {
                let dst = gpu.buffer(gpu.bytes, None, false)?;
                gpu.jobs.last_mut().unwrap().dst = dst;
            }
        }
        Ok(gpu)
    }
    pub(super) fn context(&self) -> Option<Rc<Context>> {
        self.context.family.map(|_| self.context.clone())
    }
    pub(super) fn local_frame(&self, id: usize) -> Option<Rc<Frame>> {
        self.local.get(id).cloned()
    }
    unsafe fn make_frame(&self) -> Result<Rc<Frame>> {
        let size = self.bytes.next_multiple_of(4);
        let buffer = self.buffer(size, None, true)?;
        Ok(Rc::new(Frame {
            context: self.context.clone(),
            buffer,
        }))
    }
    // The first jobs.len() entries correspond to the decode ring. At
    // most two spare slots protect the visible and staged pictures while
    // the renderer keeps them for pause, resize and cancellation.
    unsafe fn reserve_frame(&mut self, id: usize) -> Result<()> {
        if self.local.is_empty() || Rc::strong_count(&self.local[id]) == 1 {
            return Ok(());
        }
        let depth = self.jobs.len();
        let free = match (depth..self.local.len()).find(|&i| Rc::strong_count(&self.local[i]) == 1)
        {
            Some(i) => i,
            None if self.local.len() < depth + 2 => {
                let frame = self.make_frame()?;
                self.local.push(frame);
                self.local.len() - 1
            }
            None => return Err(BAD),
        };
        self.local.swap(id, free);
        Ok(())
    }
    unsafe fn allocate(
        &self,
        r: vk::MemoryRequirements,
        required: Mem,
        preferred: Mem,
    ) -> Result<vk::DeviceMemory> {
        let i = (0..self.mem.memory_type_count)
            .filter(|&i| {
                r.memory_type_bits & (1 << i) != 0
                    && self.mem.memory_types[i as usize]
                        .property_flags
                        .contains(required)
            })
            .max_by_key(|&i| {
                self.mem.memory_types[i as usize]
                    .property_flags
                    .contains(preferred)
            })
            .ok_or(BAD)?;
        self.d.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(r.size)
                .memory_type_index(i),
            None,
        )
    }
    unsafe fn buffer(
        &self,
        size: usize,
        profile: Option<&vk::VideoProfileInfoKHR>,
        direct: bool,
    ) -> Result<Buffer> {
        let mut list = vk::VideoProfileListInfoKHR::default();
        let mut info = vk::BufferCreateInfo::default()
            .size(size as u64)
            .usage(vk::BufferUsageFlags::TRANSFER_DST);

        if direct {
            info = info.usage(
                vk::BufferUsageFlags::TRANSFER_DST
                    | vk::BufferUsageFlags::TRANSFER_SRC
                    | vk::BufferUsageFlags::STORAGE_BUFFER,
            );
        }
        if let Some(p) = profile {
            list = list.profiles(std::slice::from_ref(p));
            info = info
                .usage(vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR)
                .push_next(&mut list);
        }
        let handle = self.d.create_buffer(&info, None)?;
        let mut b = Buffer {
            handle,
            size,
            ..Default::default()
        };
        let r = (|| {
            b.memory = self.allocate(
                self.d.get_buffer_memory_requirements(handle),
                if direct {
                    Mem::DEVICE_LOCAL
                } else {
                    Mem::HOST_VISIBLE | Mem::HOST_COHERENT
                },
                if direct {
                    Mem::empty()
                } else {
                    Mem::HOST_CACHED
                },
            )?;
            self.d.bind_buffer_memory(handle, b.memory, 0)?;
            if direct {
                return Ok(());
            }
            b.addr = self
                .d
                .map_memory(b.memory, 0, size as u64, vk::MemoryMapFlags::empty())?
                .cast();
            Ok(())
        })();
        if let Err(e) = r {
            b.release(&self.d);
            return Err(e);
        }
        Ok(b)
    }

    pub(super) fn begin(&mut self, id: usize, size: usize, tick: u64) -> Result<()> {
        self.preroll = tick < self.output_from;
        unsafe {
            if !self.preroll {
                self.reserve_frame(id)?;
            }
            let j = &self.jobs[id];
            // The previous owner has already been waited on before presentation.
            if j.copy_src.is_some() {
                return Err(BAD);
            }
            let size = size
                .checked_add((MAX_PICTURES as usize).checked_mul(self.align).ok_or(BAD)?)
                .ok_or(BAD)?
                .checked_next_power_of_two()
                .ok_or(BAD)?
                .max(256 * 1024);
            if size > 32 * 1024 * 1024 {
                return Err(BAD);
            }
            if size > j.src.size {
                let bits = if self.ten {
                    vk::VideoComponentBitDepthFlagsKHR::TYPE_10
                } else {
                    vk::VideoComponentBitDepthFlagsKHR::TYPE_8
                };
                let mut prof = vk::VideoProfileInfoKHR::default()
                    .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
                    .luma_bit_depth(bits)
                    .chroma_bit_depth(bits);
                let mut av = vk::VideoDecodeAV1ProfileInfoKHR::default();
                let vp = Vp9Ext::new(3, if self.ten { 2 } else { 0 });
                let mut hp = vk::VideoDecodeH265ProfileInfoKHR::default()
                    .std_profile_idc(if self.ten { 2 } else { 1 });
                let mut ap = self.avc.as_ref().map(|a| avc_profile(a.profile));
                if let Some(ref mut ap) = ap {
                    prof = prof
                        .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_H264)
                        .push_next(ap)
                } else if self.hevc {
                    prof = prof
                        .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_H265)
                        .push_next(&mut hp)
                } else if self.params != vk::VideoSessionParametersKHR::null() {
                    prof = prof
                        .video_codec_operation(vk::VideoCodecOperationFlagsKHR::DECODE_AV1)
                        .push_next(&mut av)
                } else {
                    prof.video_codec_operation = vk::VideoCodecOperationFlagsKHR::from_raw(8);
                    prof.p_next = ptr::from_ref(&vp).cast();
                }
                let src = self.buffer(size, Some(&prof), false)?;
                self.jobs[id].src.release(&self.d);
                self.jobs[id].src = src;
            }
            self.active = id;
            self.used = 0;
            let j = &mut self.jobs[id];
            j.count = 0;
            let info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.d.begin_command_buffer(j.cmd, &info)?;
            if j.copy != vk::CommandBuffer::null() && !self.preroll {
                self.d.begin_command_buffer(j.copy, &info)?;
            }
            if self.queries != vk::QueryPool::null() {
                self.d.cmd_reset_query_pool(
                    j.cmd,
                    self.queries,
                    id as u32 * MAX_PICTURES,
                    MAX_PICTURES,
                );
            }
            Ok(())
        }
    }
    pub(super) fn finish(&self) -> Result<()> {
        let j = &self.jobs[self.active];
        unsafe {
            self.d.end_command_buffer(j.cmd)?;
            // No decode, and show() never records a copy during preroll.
            // Keep the already signalled fence. A visible show_existing_frame
            // with count == 0 still needs its transfer and fence below.
            if self.preroll && j.count == 0 {
                return Ok(());
            }
            self.d.reset_fences(&[j.done])?;
            let decode = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&j.cmd));
            if self.parallel() && !self.preroll {
                self.d.end_command_buffer(j.copy)?;
                let semaphore = std::slice::from_ref(&j.signal);
                let transfer = vk::SubmitInfo::default()
                    .command_buffers(std::slice::from_ref(&j.copy))
                    .wait_semaphores(semaphore)
                    .wait_dst_stage_mask(&[vk::PipelineStageFlags::TRANSFER]);
                self.d.queue_submit(
                    self.queue,
                    &[decode.signal_semaphores(semaphore)],
                    vk::Fence::null(),
                )?;
                self.d.queue_submit(self.transfer, &[transfer], j.done)
            } else {
                self.d.queue_submit(self.queue, &[decode], j.done)
            }
        }
    }
    fn parallel(&self) -> bool {
        self.transfer != vk::Queue::null()
    }
    pub(super) fn wait(&mut self, id: usize) -> Result<()> {
        let j = &mut self.jobs[id];
        unsafe {
            self.d.wait_for_fences(&[j.done], true, 2_000_000_000)?;
            if j.count > 0 && self.queries != vk::QueryPool::null() {
                let mut results = [vk::QueryResultStatusKHR::NOT_READY; MAX_PICTURES as usize];
                let used = &mut results[..j.count as usize];
                self.d.get_query_pool_results(
                    self.queries,
                    id as u32 * MAX_PICTURES,
                    used,
                    vk::QueryResultFlags::WITH_STATUS_KHR,
                )?;
                if used
                    .iter()
                    .any(|&r| r != vk::QueryResultStatusKHR::COMPLETE)
                {
                    return Err(BAD);
                }
            }
        }
        j.copy_src = None;
        self.mirrored.set(None);
        Ok(())
    }
    pub(super) fn idle(&mut self) -> Result<()> {
        unsafe {
            self.d.device_wait_idle()?;
        }
        for j in &mut self.jobs {
            j.copy_src = None;
        }
        self.map = [-1; 8];
        if let Some(a) = &mut self.avc {
            a.keys.fill(None);
        }
        self.reset = true;
        Ok(())
    }
    // A slot is borrowed only after its fence signals, until its next begin.
    pub(super) unsafe fn output(&self, id: usize) -> Option<&[u8]> {
        let addr = if self.local.is_empty() {
            self.jobs[id].dst.addr
        } else {
            self.readback(id).ok()?
        };
        Some(std::slice::from_raw_parts(addr, self.bytes))
    }

    // Only validation and emergency SDL fallback request CPU pixels from
    // a local frame. Reuse one mirror and the completed copy command buffer.
    // The next exclusive wait() invalidates the mirror after all borrows end.
    unsafe fn readback(&self, id: usize) -> Result<*mut u8> {
        let size = self.bytes.next_multiple_of(4);
        if self.mirror.get().is_none() {
            let mirror = self.buffer(size, None, false)?;
            self.mirror.set(mirror).map_err(|_| BAD)?;
        }
        let mirror = self.mirror.get().ok_or(BAD)?;
        if let Some(done) = self.mirrored.get() {
            return if id == done {
                Ok(mirror.addr)
            } else {
                Err(BAD)
            };
        }
        let cmd = self.jobs[id].copy;
        self.d.begin_command_buffer(
            cmd,
            &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
        )?;
        self.d.cmd_copy_buffer(
            cmd,
            self.local[id].buffer.handle,
            mirror.handle,
            &[vk::BufferCopy::default().size(size as u64)],
        );
        let host = vk::MemoryBarrier2::default()
            .src_stage_mask(Stage::TRANSFER)
            .src_access_mask(Access::TRANSFER_WRITE)
            .dst_stage_mask(Stage::HOST)
            .dst_access_mask(Access::HOST_READ);
        self.d
            .cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&[host]));
        self.d.end_command_buffer(cmd)?;
        let submit = vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd));
        self.d
            .queue_submit(self.transfer, &[submit], vk::Fence::null())?;
        self.d.queue_wait_idle(self.transfer)?;
        self.mirrored.set(Some(id));
        Ok(mirror.addr)
    }
    pub(super) fn visible_size(&mut self, w: u32, h: u32) -> Option<()> {
        if w > self.extent.width || h > self.extent.height {
            return None;
        }
        self.display = (w, h);
        self.bytes = w as usize * h as usize * 3 / 2 * if self.ten { 2 } else { 1 };
        Some(())
    }
    // Translate parser reference identities into physical DPB slots. Keys
    // remain stable across frame_num wrap, MMCO and reordered B pictures.
    pub(super) fn decode_avc(&mut self, p: &gpu_video::avc::Picture) -> Option<()> {
        if self.preroll && p.info.flags.is_reference() == 0 {
            return Some(());
        }
        let dpb = self.avc.as_mut()?;
        if p.refs.len() >= self.slots {
            return None;
        }
        let mut names = [-1; MAX_DPB - 1];
        for (i, (key, info)) in p.refs.iter().enumerate() {
            let slot = dpb.keys.iter().position(|k| *k == Some(*key))?;
            dpb.refs[slot] = *info;
            names[i] = slot as i32;
        }
        dpb.setup = p.setup;
        let pic = vk::VideoDecodeH264PictureInfoKHR::default()
            .std_picture_info(&p.info)
            .slice_offsets(&p.offsets);
        let id = unsafe {
            self.decode(
                &p.data,
                ptr::from_ref(&pic).cast(),
                &names[..p.refs.len()],
                0,
                None,
            )
        }
        .ok()?;
        self.avc.as_mut()?.keys[id] = Some(p.id);
        self.show(id);
        Some(())
    }
    // Reserve every retained reference, including pictures not used by this slice.
    pub(super) fn hevc_references(&mut self, poc: i32, retained: &[i32]) -> Option<()> {
        if retained.len() > 8 || !self.hevc {
            return None;
        }
        self.h_poc = poc;
        self.map.fill(-1);
        self.map[..retained.len()].copy_from_slice(retained);
        Some(())
    }
    pub(super) fn slot(&self, index: usize) -> Option<i32> {
        self.map.get(index).copied().filter(|&x| x >= 0)
    }
    pub(super) fn show_av1_reference(&mut self, index: usize) -> Option<()> {
        let slot = self.slot(index)? as usize;
        if self.refs[slot].frame_type == 0 {
            self.map.fill(slot as i32);
        }
        self.show(slot);
        Some(())
    }
    pub(super) fn hint(&self, slot: i32) -> u8 {
        self.refs[slot as usize].OrderHint
    }
    fn picture(&self, id: usize) -> vk::VideoPictureResourceInfoKHR<'static> {
        vk::VideoPictureResourceInfoKHR::default()
            .image_view_binding(self.images[id].view)
            .coded_extent(self.extent)
    }
    fn layout(&self, id: usize) -> Layout {
        if self.parallel() {
            Layout::GENERAL
        } else if id < self.slots {
            Layout::VIDEO_DECODE_DPB_KHR
        } else {
            Layout::VIDEO_DECODE_DST_KHR
        }
    }
    unsafe fn barrier(&self, id: usize, old: Layout, new: Layout) {
        let (src, read) = if old == Layout::TRANSFER_SRC_OPTIMAL {
            (Stage::TRANSFER, Access::TRANSFER_READ)
        } else if old == Layout::UNDEFINED {
            (Stage::NONE, Access::NONE)
        } else {
            (
                Stage::VIDEO_DECODE_KHR,
                Access::VIDEO_DECODE_WRITE_KHR | Access::VIDEO_DECODE_READ_KHR,
            )
        };
        let (dst, write) = if new == Layout::TRANSFER_SRC_OPTIMAL {
            (Stage::TRANSFER, Access::TRANSFER_READ)
        } else {
            (
                Stage::VIDEO_DECODE_KHR,
                Access::VIDEO_DECODE_READ_KHR | Access::VIDEO_DECODE_WRITE_KHR,
            )
        };
        let b = vk::ImageMemoryBarrier2::default()
            .image(self.images[id].handle)
            .subresource_range(range())
            .old_layout(old)
            .new_layout(new)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .src_stage_mask(src)
            .src_access_mask(read)
            .dst_stage_mask(dst)
            .dst_access_mask(write);
        self.d.cmd_pipeline_barrier2(
            self.jobs[self.active].cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&[b]),
        );
    }
    // picture_info points to codec-specific stack structures, consumed by
    // cmd_decode_video_khr before returning. The DPB map uses physical slots,
    // so several logical names can safely refer to a single reconstructed image.
    pub(super) unsafe fn decode(
        &mut self,
        data: &[u8],
        picture_info: *const c_void,
        names: &[i32],
        refresh: u8,
        reference: Option<Ref>,
    ) -> Result<usize> {
        let j = &mut self.jobs[self.active];
        if j.count == MAX_PICTURES || j.copy_src.is_some() {
            return Err(BAD);
        }
        let query = self.active as u32 * MAX_PICTURES + j.count;
        j.count += 1;
        let cmd = j.cmd;
        let handle = j.src.handle;
        let start = self.used;
        let len = data.len().next_multiple_of(self.align);
        self.used = start.checked_add(len).ok_or(BAD)?;
        if self.used > j.src.size || data.is_empty() {
            return Err(BAD);
        }
        let target = j.src.addr.add(start);
        ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
        ptr::write_bytes(target.add(data.len()), 0, len - data.len());
        // The copy engine can still read a frame after its last logical
        // reference is gone. Never overwrite that slot before the fence.
        let reserved = if self.avc.is_some() { names } else { &self.map };
        let free = |i: usize| !reserved.contains(&(i as i32));
        let id = if let Some(id) =
            (0..self.slots).find(|&i| free(i) && !self.jobs.iter().any(|j| j.copy_src == Some(i)))
        {
            id
        } else {
            let id = (0..self.slots).find(|&i| free(i)).ok_or(BAD)?;
            for job in &self.jobs {
                if job.copy_src == Some(id) {
                    self.d.wait_for_fences(&[job.done], true, 2_000_000_000)?;
                }
            }
            id
        };
        let out = if self.distinct { id + self.slots } else { id };
        for i in [id, out] {
            if !self.images[i].init {
                self.barrier(i, Layout::UNDEFINED, self.layout(i));
                self.images[i].init = true;
            }
        }
        // The previous decode may have written a reference or read a slot
        // that can now be reused. Serialize DPB access without a host wait.
        let dep = vk::MemoryBarrier2::default()
            .src_stage_mask(Stage::VIDEO_DECODE_KHR)
            .src_access_mask(Access::VIDEO_DECODE_WRITE_KHR | Access::VIDEO_DECODE_READ_KHR)
            .dst_stage_mask(Stage::VIDEO_DECODE_KHR)
            .dst_access_mask(Access::VIDEO_DECODE_READ_KHR | Access::VIDEO_DECODE_WRITE_KHR);
        self.d
            .cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&[dep]));
        if let Some(r) = reference {
            self.refs[id] = r;
        }
        if self.hevc {
            self.h_refs[id].PicOrderCntVal = self.h_poc;
        }
        if let Some(a) = &mut self.avc {
            a.refs[id] = a.setup;
        }
        let ar = self.avc.as_ref().map(|a| {
            a.refs
                .each_ref()
                .map(|r| vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(r))
        });
        let hr = self
            .h_refs
            .each_ref()
            .map(|r| vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(r));
        let mut resources = [vk::VideoPictureResourceInfoKHR::default(); MAX_DPB];
        for (i, res) in resources[..self.slots].iter_mut().enumerate() {
            *res = self.picture(i);
        }
        let av = self
            .refs
            .each_ref()
            .map(|r| vk::VideoDecodeAV1DpbSlotInfoKHR::default().std_reference_info(r));
        let slot = |i: usize| {
            let mut s = vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(i as i32)
                .picture_resource(&resources[i]);
            if let Some(ar) = &ar {
                s.p_next = ptr::from_ref(&ar[i]).cast();
            } else if self.hevc {
                s.p_next = ptr::from_ref(&hr[i]).cast();
            } else if reference.is_some() {
                s.p_next = ptr::from_ref(&av[i]).cast();
            }
            s
        };
        let mut slots = [vk::VideoReferenceSlotInfoKHR::default(); MAX_DPB];
        let mut n = 0;
        for &name in names {
            if name >= 0 && !slots[..n].iter().any(|r| r.slot_index == name) {
                if name as usize >= self.slots || n + 1 >= self.slots {
                    return Err(BAD);
                }
                slots[n] = slot(name as usize);
                n += 1;
            }
        }
        slots[n] = vk::VideoReferenceSlotInfoKHR::default()
            .slot_index(-1)
            .picture_resource(&resources[id]);
        let begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(self.session)
            .video_session_parameters(self.params)
            .reference_slots(&slots[..=n]);
        let v = self.video.fp();
        (v.cmd_begin_video_coding_khr)(cmd, &begin);
        if self.reset {
            (v.cmd_control_video_coding_khr)(
                cmd,
                &vk::VideoCodingControlInfoKHR::default()
                    .flags(vk::VideoCodingControlFlagsKHR::RESET),
            );
            self.reset = false;
        }
        let setup = slot(id);
        let mut decode = vk::VideoDecodeInfoKHR::default()
            .src_buffer(handle)
            .src_buffer_offset(start as u64)
            .src_buffer_range(len as u64)
            .dst_picture_resource(self.picture(out))
            .setup_reference_slot(&setup)
            .reference_slots(&slots[..n]);
        decode.p_next = picture_info;
        if self.queries != vk::QueryPool::null() {
            self.d
                .cmd_begin_query(cmd, self.queries, query, vk::QueryControlFlags::empty());
        }
        (self.decode.fp().cmd_decode_video_khr)(cmd, &decode);
        if self.queries != vk::QueryPool::null() {
            self.d.cmd_end_query(cmd, self.queries, query);
        }
        (v.cmd_end_video_coding_khr)(cmd, &vk::VideoEndCodingInfoKHR::default());
        for i in 0..8 {
            if refresh & (1 << i) != 0 {
                self.map[i] = id as i32;
            }
        }
        Ok(id)
    }
    pub(super) fn show(&mut self, id: usize) {
        // References are still updated. No transfer or host barrier is
        // needed when the presentation loop will discard this timestamp.
        if self.preroll {
            return;
        }
        if self.parallel() {
            self.jobs[self.active].copy_src = Some(id);
        }
        let out = if self.distinct { id + self.slots } else { id };
        let j = &self.jobs[self.active];
        let (w, h) = self.display;
        let plane = |mask, width, height, offset| {
            vk::BufferImageCopy::default()
                .buffer_offset(offset)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(mask)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
        };
        let regions = [
            plane(vk::ImageAspectFlags::PLANE_0, w, h, 0),
            plane(
                vk::ImageAspectFlags::PLANE_1,
                w / 2,
                h / 2,
                (w * h) as u64 * if self.ten { 2 } else { 1 },
            ),
        ];
        unsafe {
            let (cmd, layout) = if self.parallel() {
                (j.copy, Layout::GENERAL)
            } else {
                self.barrier(out, self.layout(out), Layout::TRANSFER_SRC_OPTIMAL);
                (j.cmd, Layout::TRANSFER_SRC_OPTIMAL)
            };
            self.d.cmd_copy_image_to_buffer(
                cmd,
                self.images[out].handle,
                layout,
                self.local
                    .get(self.active)
                    .map_or(j.dst.handle, |f| f.buffer.handle),
                &regions,
            );
            if !self.parallel() {
                self.barrier(out, Layout::TRANSFER_SRC_OPTIMAL, self.layout(out));
            }
            let (dst_stage, dst_access) = if self.local.is_empty() {
                (Stage::HOST, Access::HOST_READ)
            } else {
                (
                    Stage::COMPUTE_SHADER | Stage::TRANSFER,
                    Access::SHADER_READ | Access::TRANSFER_READ,
                )
            };
            let host = vk::MemoryBarrier2::default()
                .src_stage_mask(Stage::TRANSFER)
                .src_access_mask(Access::TRANSFER_WRITE)
                .dst_stage_mask(dst_stage)
                .dst_access_mask(dst_access);
            self.d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().memory_barriers(&[host]),
            );
        }
    }
}
fn range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}
