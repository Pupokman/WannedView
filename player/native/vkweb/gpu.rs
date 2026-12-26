//! Vulkan 1.3 video decode with optional parallel readback on a transfer queue. Each ring
//! entry owns its command buffer, mapped input, mapped output and fence.
//! The DPB belongs to the session and is independent of the display ring.
use ash::{vk, Entry};
use std::{ffi::c_void, ptr};
use vk::native::StdVideoDecodeH265ReferenceInfo as HevcRef;
use vk::native::{StdVideoAV1SequenceHeader, StdVideoDecodeAV1ReferenceInfo as Ref};
use vk::{
    AccessFlags2 as Access, ImageLayout as Layout, ImageUsageFlags as Usage,
    MemoryPropertyFlags as Mem, PipelineStageFlags2 as Stage,
};
type Result<T> = std::result::Result<T, vk::Result>;
const BAD: vk::Result = vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
const N: usize = 9;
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
    _instance: Instance,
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
            d.destroy_device(None);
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
        seq: Option<&StdVideoAV1SequenceHeader>,
        h265: Option<&vk::VideoDecodeH265SessionParametersAddInfoKHR>,
        depth: usize,
    ) -> Result<Self> {
        let entry = Entry::load().map_err(|_| BAD)?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let api = entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&app),
            None,
        )?;
        let instance = Instance { api, _entry: entry };
        let api = &instance.api;
        let query = ash::khr::video_queue::Instance::new(&instance._entry, api);
        let is_av1 = seq.is_some();
        let hevc = h265.is_some();
        let active_refs = if hevc {
            8
        } else if is_av1 {
            7
        } else {
            3
        };
        let (op, ext) = if hevc {
            (
                vk::VideoCodecOperationFlagsKHR::DECODE_H265,
                vk::KHR_VIDEO_DECODE_H265_NAME,
            )
        } else if is_av1 {
            (
                vk::VideoCodecOperationFlagsKHR::DECODE_AV1,
                vk::KHR_VIDEO_DECODE_AV1_NAME,
            )
        } else {
            (
                vk::VideoCodecOperationFlagsKHR::from_raw(8),
                c"VK_KHR_video_decode_vp9",
            )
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
        if hevc {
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
                if !is_av1 && !hevc {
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
                let q = videos.iter().zip(props).position(|(v, f)| {
                    v.video_codec_operations.contains(op)
                        && f.contains(vk::QueueFlags::VIDEO_DECODE_KHR)
                        && (tq.is_some() || f.contains(vk::QueueFlags::TRANSFER))
                })? as u32;
                let mut dc = vk::VideoDecodeCapabilitiesKHR::default();
                let mut ac = vk::VideoDecodeAV1CapabilitiesKHR::default();
                let mut vc = Vp9Ext::new(1, 0);
                let mut c = vk::VideoCapabilitiesKHR::default().push_next(&mut dc);
                let mut hc = vk::VideoDecodeH265CapabilitiesKHR::default();
                if hevc {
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
                if c.max_dpb_slots < N as u32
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
        if !is_av1 && !hevc {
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
            _instance: instance,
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
            .max_dpb_slots(N as u32)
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
        if let Some(add) = h265 {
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
        } else if let Some(header) = seq {
            let mut av = vk::VideoDecodeAV1SessionParametersCreateInfoKHR::default()
                .std_sequence_header(header);
            let info = vk::VideoSessionParametersCreateInfoKHR::default()
                .video_session(gpu.session)
                .push_next(&mut av);
            (v.create_video_session_parameters_khr)(dev, &info, ptr::null(), &mut gpu.params)
                .result()?;
        }
        for i in 0..if distinct { 2 * N } else { N } {
            let usage = if !distinct {
                dpb | out
            } else if i < N {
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
            let dst = gpu.buffer(gpu.bytes, None)?;
            gpu.jobs.last_mut().unwrap().dst = dst;
        }
        Ok(gpu)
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
    ) -> Result<Buffer> {
        let mut list = vk::VideoProfileListInfoKHR::default();
        let mut info = vk::BufferCreateInfo::default()
            .size(size as u64)
            .usage(vk::BufferUsageFlags::TRANSFER_DST);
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
                Mem::HOST_VISIBLE | Mem::HOST_COHERENT,
                Mem::HOST_CACHED,
            )?;
            self.d.bind_buffer_memory(handle, b.memory, 0)?;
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
                if self.hevc {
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
                let src = self.buffer(size, Some(&prof))?;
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
        self.reset = true;
        Ok(())
    }
    // A slot is borrowed only after its fence signals, until its next begin.
    pub(super) unsafe fn output(&self, id: usize) -> &[u8] {
        std::slice::from_raw_parts(self.jobs[id].dst.addr, self.bytes)
    }
    pub(super) fn visible_size(&mut self, w: u32, h: u32) -> Option<()> {
        if w > self.extent.width || h > self.extent.height {
            return None;
        }
        self.display = (w, h);
        self.bytes = w as usize * h as usize * 3 / 2 * if self.ten { 2 } else { 1 };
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
        } else if id < N {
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
        let free = |i: usize| !self.map.contains(&(i as i32));
        let id = if let Some(id) =
            (0..N).find(|&i| free(i) && !self.jobs.iter().any(|j| j.copy_src == Some(i)))
        {
            id
        } else {
            let id = (0..N).find(|&i| free(i)).ok_or(BAD)?;
            for job in &self.jobs {
                if job.copy_src == Some(id) {
                    self.d.wait_for_fences(&[job.done], true, 2_000_000_000)?;
                }
            }
            id
        };
        let out = if self.distinct { id + N } else { id };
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
        let hr = self
            .h_refs
            .each_ref()
            .map(|r| vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(r));
        let resources: [_; N] = std::array::from_fn(|i| self.picture(i));
        let av = self
            .refs
            .each_ref()
            .map(|r| vk::VideoDecodeAV1DpbSlotInfoKHR::default().std_reference_info(r));
        let slot = |i: usize| {
            let mut s = vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(i as i32)
                .picture_resource(&resources[i]);
            if self.hevc {
                s.p_next = ptr::from_ref(&hr[i]).cast();
            } else if reference.is_some() {
                s.p_next = ptr::from_ref(&av[i]).cast();
            }
            s
        };
        let mut slots = [vk::VideoReferenceSlotInfoKHR::default(); N];
        let mut n = 0;
        for &name in names {
            if name >= 0 && !slots[..n].iter().any(|r| r.slot_index == name) {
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
        let out = if self.distinct { id + N } else { id };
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
                j.dst.handle,
                &regions,
            );
            if !self.parallel() {
                self.barrier(out, Layout::TRANSFER_SRC_OPTIMAL, self.layout(out));
            }
            let host = vk::MemoryBarrier2::default()
                .src_stage_mask(Stage::TRANSFER)
                .src_access_mask(Access::TRANSFER_WRITE)
                .dst_stage_mask(Stage::HOST)
                .dst_access_mask(Access::HOST_READ);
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
