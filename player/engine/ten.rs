//! P010 -> RGB10A2 or NV12 -> BGRA8/RGBA8 presentation. One SDL Vulkan window owns the WSI
//! surface. The renderer runs on the player thread. Mapped storage remains
//! valid through the frame fence and each swapchain image owns its own
//! presentation semaphore (its lifetime can exceed the submission fence).
use super::SDL_Window;
use crate::native::vkweb::{Context, Frame, Stream};
use ash::{vk, Entry};
use std::rc::Rc;
use std::{ffi::c_char, ptr};
use vk::{
    AccessFlags as Access, BufferUsageFlags as Usage, MemoryPropertyFlags as Mem,
    PipelineStageFlags as Stage,
};
type Result<T> = std::result::Result<T, vk::Result>;
const BAD: vk::Result = vk::Result::ERROR_FORMAT_NOT_SUPPORTED;
extern "C" {
    fn SDL_Vulkan_GetInstanceExtensions(
        window: *mut SDL_Window,
        count: *mut u32,
        names: *mut *const c_char,
    ) -> i32;
    fn SDL_Vulkan_CreateSurface(
        window: *mut SDL_Window,
        instance: vk::Instance,
        surface: *mut vk::SurfaceKHR,
    ) -> i32;
    fn SDL_Vulkan_GetDrawableSize(window: *mut SDL_Window, w: *mut i32, h: *mut i32);
}
struct Surface {
    _entry: Option<Entry>,
    shared: Option<Rc<Context>>,
    api: ash::Instance,
    ext: ash::khr::surface::Instance,
    handle: vk::SurfaceKHR,
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            self.ext.destroy_surface(self.handle, None);
            if self.shared.is_none() {
                self.api.destroy_instance(None);
            }
        }
    }
}
#[derive(Default)]
struct Buffer {
    buf: vk::Buffer,
    local: Option<Rc<Frame>>,
    mem: vk::DeviceMemory,
    addr: *mut u8,
    size: usize,
}
impl Buffer {
    unsafe fn release(&mut self, d: &ash::Device) {
        if self.local.is_some() {
            *self = Self::default();
            return;
        }
        if !self.addr.is_null() {
            d.unmap_memory(self.mem);
        }
        d.destroy_buffer(self.buf, None);
        d.free_memory(self.mem, None);
        *self = Self::default();
    }
}
pub(super) struct Screen {
    surface: Surface,
    phy: vk::PhysicalDevice,
    d: ash::Device,
    queue: vk::Queue,
    swap: ash::khr::swapchain::Device,
    chain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    size: vk::Extent2D,
    format: vk::SurfaceFormatKHR,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    acquire: vk::Semaphore,
    ready: Vec<vk::Semaphore>,
    layout: vk::PipelineLayout,
    sets: vk::DescriptorSetLayout,
    descriptors: vk::DescriptorPool,
    set: vk::DescriptorSet,
    pipeline: vk::Pipeline,
    input: Buffer,
    staged: Buffer,
    next_color: (bool, u32),
    overlay: Buffer,
    output: Buffer,
    source: (i32, i32),
    nv12: bool,
    color: (bool, u32),
    dirty: (i32, i32),
    window: *mut SDL_Window,
    resize: bool,
    mode: vk::PresentModeKHR,
    limit: usize,
    #[cfg(test)]
    probe: Buffer,
}
impl Drop for Screen {
    fn drop(&mut self) {
        unsafe {
            let d = &self.d;
            let _ = d.device_wait_idle();
            d.destroy_command_pool(self.pool, None);
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_pool(self.descriptors, None);
            d.destroy_descriptor_set_layout(self.sets, None);
            self.input.release(d);
            self.staged.release(d);
            self.overlay.release(d);
            self.output.release(d);
            #[cfg(test)]
            self.probe.release(d);
            d.destroy_fence(self.fence, None);
            d.destroy_semaphore(self.acquire, None);
            for s in self.ready.drain(..) {
                d.destroy_semaphore(s, None);
            }
            self.swap.destroy_swapchain(self.chain, None);
            if self.surface.shared.is_none() {
                d.destroy_device(None);
            }
        }
    }
}
impl Screen {
    // The shader writes packed words, not typed image texels. Keep this
    // selector in sync with the output packing in ten.comp.
    fn packing(&self) -> i32 {
        match self.format.format {
            vk::Format::A2B10G10R10_UNORM_PACK32 => 0,
            vk::Format::A2R10G10B10_UNORM_PACK32 => 1,
            vk::Format::R8G8B8A8_UNORM => 2,
            vk::Format::B8G8R8A8_UNORM => 3,
            _ => unreachable!("unsupported presentation format"),
        }
    }
    pub(super) fn bits(&self) -> u8 {
        if self.packing() >= 2 {
            8
        } else {
            10
        }
    }
    pub(super) unsafe fn new(
        window: *mut SDL_Window,
        shared: Option<Rc<Context>>,
        prefer_eight: bool,
    ) -> Result<Self> {
        let mut surface = if let Some(ctx) = shared {
            Surface {
                ext: ash::khr::surface::Instance::new(ctx.entry(), ctx.api()),
                api: ctx.api().clone(),
                _entry: None,
                shared: Some(ctx),
                handle: Default::default(),
            }
        } else {
            let mut n = 0;
            if SDL_Vulkan_GetInstanceExtensions(window, &mut n, ptr::null_mut()) == 0 || n == 0 {
                return Err(BAD);
            }
            let mut names = vec![ptr::null(); n as usize];
            if SDL_Vulkan_GetInstanceExtensions(window, &mut n, names.as_mut_ptr()) == 0 {
                return Err(BAD);
            }
            let entry = Entry::load().map_err(|_| BAD)?;
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
            let api = entry.create_instance(
                &vk::InstanceCreateInfo::default()
                    .application_info(&app)
                    .enabled_extension_names(&names),
                None,
            )?;
            Surface {
                ext: ash::khr::surface::Instance::new(&entry, &api),
                api,
                _entry: Some(entry),
                shared: None,
                handle: Default::default(),
            }
        };
        if SDL_Vulkan_CreateSurface(window, surface.api.handle(), &mut surface.handle) == 0 {
            return Err(BAD);
        }
        let api = &surface.api;
        let devices = if let Some(ctx) = &surface.shared {
            vec![ctx.phy]
        } else {
            api.enumerate_physical_devices()?
        };
        let (phy, q, format) = devices
            .into_iter()
            .filter_map(|phy| {
                let q = api
                    .get_physical_device_queue_family_properties(phy)
                    .iter()
                    .enumerate()
                    .find(|(i, p)| {
                        if surface
                            .shared
                            .as_ref()
                            .is_some_and(|ctx| ctx.family != Some(*i as u32))
                        {
                            return false;
                        }
                        p.queue_flags
                            .contains(vk::QueueFlags::COMPUTE | vk::QueueFlags::GRAPHICS)
                            && surface
                                .ext
                                .get_physical_device_surface_support(phy, *i as u32, surface.handle)
                                .unwrap_or(false)
                    })?
                    .0 as u32;
                let formats = surface
                    .ext
                    .get_physical_device_surface_formats(phy, surface.handle)
                    .ok()?;
                // Avoid creating a 10-bit swapchain for an 8-bit source:
                // on Windows this can add ~180 ms to vkCreateSwapchainKHR.
                let order = [
                    vk::Format::B8G8R8A8_UNORM,
                    vk::Format::R8G8B8A8_UNORM,
                    vk::Format::A2B10G10R10_UNORM_PACK32,
                    vk::Format::A2R10G10B10_UNORM_PACK32,
                ];
                let fmt = order[if prefer_eight { 0 } else { 2 }..]
                    .iter()
                    .find_map(|&format| {
                        formats.iter().copied().find(|f| {
                            f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR && f.format == format
                        })
                    })?;
                Some((phy, q, fmt))
            })
            .max_by_key(|(p, _, _)| {
                api.get_physical_device_properties(*p).device_type
                    == vk::PhysicalDeviceType::DISCRETE_GPU
            })
            .ok_or(BAD)?;
        let modes = surface
            .ext
            .get_physical_device_surface_present_modes(phy, surface.handle)?;
        let mode = if modes.contains(&vk::PresentModeKHR::MAILBOX) {
            vk::PresentModeKHR::MAILBOX
        } else {
            vk::PresentModeKHR::FIFO
        };
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(q)
            .queue_priorities(&[1.0])];
        let d = if let Some(ctx) = &surface.shared {
            ctx.device.clone()
        } else {
            api.create_device(
                phy,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&[vk::KHR_SWAPCHAIN_NAME.as_ptr()]),
                None,
            )?
        };
        #[cfg(test)]
        eprintln!("vulkan_shared_surface={}", surface.shared.is_some());
        let mut s = Self {
            swap: ash::khr::swapchain::Device::new(api, &d),
            phy,
            queue: d.get_device_queue(q, 0),
            d,
            window,
            format,
            mode,
            limit: api
                .get_physical_device_properties(phy)
                .limits
                .max_storage_buffer_range as usize,
            surface,
            resize: true,
            chain: Default::default(),
            images: vec![],
            size: Default::default(),
            pool: Default::default(),
            cmd: Default::default(),
            fence: Default::default(),
            acquire: Default::default(),
            ready: vec![],
            layout: Default::default(),
            sets: Default::default(),
            descriptors: Default::default(),
            set: Default::default(),
            pipeline: Default::default(),
            input: Default::default(),
            staged: Default::default(),
            next_color: (false, 2),
            overlay: Default::default(),
            output: Default::default(),
            source: (0, 0),
            nv12: false,
            color: (false, 2),
            dirty: (0, 0),
            #[cfg(test)]
            probe: Default::default(),
        };
        let d = &s.d;
        s.pool = d.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(q)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        s.cmd = d.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(s.pool)
                .command_buffer_count(1),
        )?[0];
        s.fence = d.create_fence(
            &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
            None,
        )?;
        s.acquire = d.create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
        let bindings = [0, 1, 2].map(|i| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(i)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        s.sets = d.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;
        let push = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(14 * 4);
        s.layout = d.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&[s.sets])
                .push_constant_ranges(&[push]),
            None,
        )?;
        let pool_size = vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_BUFFER,
            descriptor_count: 3,
        };
        s.descriptors = d.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&[pool_size]),
            None,
        )?;
        s.set = d.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(s.descriptors)
                .set_layouts(&[s.sets]),
        )?[0];
        let code = ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!("ten.spv")))
            .map_err(|_| BAD)?;
        let shader =
            d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(shader)
            .name(c"main");
        let result = d.create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default()
                .stage(stage)
                .layout(s.layout)],
            None,
        );
        d.destroy_shader_module(shader, None);
        s.pipeline = result.map_err(|(_, e)| e)?[0];
        s.sync_size()?;
        #[cfg(test)]
        eprintln!(
            "present_format={:?} color_space={:?} mode={:?}",
            s.format.format, s.format.color_space, s.mode
        );
        Ok(s)
    }
    unsafe fn buffer(&self, size: usize, usage: Usage, host: bool) -> Result<Buffer> {
        if size == 0 || size > self.limit {
            return Err(BAD);
        }
        let d = &self.d;
        let buf = d.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(size as u64)
                .usage(usage),
            None,
        )?;
        let mut b = Buffer {
            buf,
            size,
            ..Default::default()
        };
        let result = (|| {
            let r = d.get_buffer_memory_requirements(buf);
            let mem = self
                .surface
                .api
                .get_physical_device_memory_properties(self.phy);
            let required = if host {
                Mem::HOST_VISIBLE | Mem::HOST_COHERENT
            } else {
                Mem::DEVICE_LOCAL
            };
            let ty = (0..mem.memory_type_count)
                .filter(|&i| {
                    r.memory_type_bits & (1 << i) != 0
                        && mem.memory_types[i as usize]
                            .property_flags
                            .contains(required)
                })
                .max_by_key(|&i| {
                    mem.memory_types[i as usize].property_flags.contains(
                        if host && usage == Usage::STORAGE_BUFFER && self.surface.shared.is_some() {
                            Mem::HOST_CACHED
                        } else {
                            Mem::DEVICE_LOCAL
                        },
                    )
                })
                .ok_or(BAD)?;
            b.mem = d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .memory_type_index(ty)
                    .allocation_size(r.size),
                None,
            )?;
            d.bind_buffer_memory(buf, b.mem, 0)?;
            if host {
                b.addr = d
                    .map_memory(b.mem, 0, size as u64, vk::MemoryMapFlags::empty())?
                    .cast();
            }
            Ok(())
        })();
        if let Err(e) = result {
            b.release(d);
            return Err(e);
        }
        Ok(b)
    }
    unsafe fn bind(&self) {
        if self.input.size == 0 || self.output.size == 0 {
            return;
        }
        let buffers = [&self.input, &self.overlay, &self.output].map(|b| {
            vk::DescriptorBufferInfo::default()
                .buffer(b.buf)
                .range(b.size as u64)
        });
        let writes = [0, 1, 2].map(|i| {
            vk::WriteDescriptorSet::default()
                .dst_set(self.set)
                .dst_binding(i as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&buffers[i]))
        });
        self.d.update_descriptor_sets(&writes, &[]);
    }
    unsafe fn sync_size(&mut self) -> Result<bool> {
        let (mut w, mut h) = (0, 0);
        SDL_Vulkan_GetDrawableSize(self.window, &mut w, &mut h);
        if w <= 0 || h <= 0 {
            return Ok(false);
        }
        if !self.resize && (w as u32, h as u32) == (self.size.width, self.size.height) {
            return Ok(true);
        }
        if self.chain != vk::SwapchainKHR::null() {
            self.d.queue_wait_idle(self.queue)?;
        }
        let caps = self
            .surface
            .ext
            .get_physical_device_surface_capabilities(self.phy, self.surface.handle)?;
        let size = if caps.current_extent.width != u32::MAX {
            caps.current_extent
        } else {
            vk::Extent2D {
                width: (w as u32).clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: (h as u32)
                    .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        };
        if size.width == 0 || size.height == 0 {
            return Ok(false);
        }
        let mut count = caps.min_image_count.max(3);
        if caps.max_image_count > 0 {
            count = count.min(caps.max_image_count)
        }
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::INHERIT,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
        ]
        .into_iter()
        .find(|&a| caps.supported_composite_alpha.contains(a))
        .ok_or(BAD)?;
        let usage = vk::ImageUsageFlags::TRANSFER_DST;
        #[cfg(test)]
        let usage = if self.probe.size != 0 {
            usage | vk::ImageUsageFlags::TRANSFER_SRC
        } else {
            usage
        };
        if !caps.supported_usage_flags.contains(usage) {
            return Err(BAD);
        }
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(self.surface.handle)
            .min_image_count(count)
            .image_format(self.format.format)
            .image_color_space(self.format.color_space)
            .image_extent(size)
            .image_array_layers(1)
            .image_usage(usage)
            .pre_transform(caps.current_transform)
            .composite_alpha(alpha)
            .present_mode(self.mode)
            .clipped(false)
            .old_swapchain(self.chain);
        let chain = self.swap.create_swapchain(&info, None)?;
        self.swap.destroy_swapchain(self.chain, None);
        self.chain = chain;
        self.images = self.swap.get_swapchain_images(chain)?;
        for s in self.ready.drain(..) {
            self.d.destroy_semaphore(s, None);
        }
        for _ in &self.images {
            self.ready.push(
                self.d
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?,
            );
        }
        let len = size.width as usize * size.height as usize * 4;
        self.output.release(&self.d);
        self.overlay.release(&self.d);
        self.output = self.buffer(len, Usage::STORAGE_BUFFER | Usage::TRANSFER_SRC, false)?;
        self.overlay = self.buffer(len, Usage::STORAGE_BUFFER, true)?;
        self.size = size;
        self.resize = false;
        self.dirty = (0, 0);
        self.bind();
        Ok(true)
    }
    unsafe fn wait(&self) -> Result<()> {
        self.d.wait_for_fences(&[self.fence], true, 2_000_000_000)
    }
    // In shared mode the decode copy and the shader use the same queue.
    // Keep the buffer alive until the fence for the last draw has signalled.
    pub(super) unsafe fn accept(
        &mut self,
        stream: &Stream,
        w: i32,
        h: i32,
        staged: bool,
    ) -> Result<()> {
        if self.surface.shared.is_none() {
            if !stream.ten() {
                return Err(BAD);
            }
            let data = stream.frame().ok_or(BAD)?;
            return if staged {
                self.stage(data, stream.color())
            } else {
                self.upload(data, w, h, stream.color())
            };
        }
        let frame = stream.local_frame().ok_or(BAD)?;
        let size =
            (w as usize * h as usize * 3 / if stream.ten() { 1 } else { 2 }).next_multiple_of(4);
        if size > self.limit || size == 0 {
            return Err(BAD);
        }
        let buf = frame.descriptor(&self.d, size).ok_or(BAD)?;
        let new = Buffer {
            buf,
            size,
            local: Some(frame),
            ..Default::default()
        };
        if staged {
            if self.source != (w, h) || self.nv12 == stream.ten() {
                return Err(BAD);
            }
            self.staged = new;
            self.next_color = stream.color();
        } else {
            self.wait()?;
            self.input = new;
            self.source = (w, h);
            self.nv12 = !stream.ten();
            self.color = stream.color();
            self.bind();
        }
        Ok(())
    }
    // Preload the next frame while the currently displayed buffer stays
    // available for exposure events, pause and cancelled seeks.
    pub(super) unsafe fn stage(&mut self, data: &[u8], color: (bool, u32)) -> Result<()> {
        if data.len() != self.input.size || data.is_empty() {
            return Err(BAD);
        }
        if self.staged.size != data.len() {
            self.staged.release(&self.d);
            self.staged = self.buffer(data.len(), Usage::STORAGE_BUFFER, true)?;
        }
        ptr::copy_nonoverlapping(data.as_ptr(), self.staged.addr, data.len());
        self.next_color = color;
        Ok(())
    }
    pub(super) unsafe fn activate(&mut self) -> Result<()> {
        self.wait()?;
        std::mem::swap(&mut self.staged, &mut self.input);
        self.color = self.next_color;
        self.bind();
        Ok(())
    }
    pub(super) unsafe fn upload(
        &mut self,
        data: &[u8],
        w: i32,
        h: i32,
        color: (bool, u32),
    ) -> Result<()> {
        if w <= 0 || h <= 0 || w % 2 != 0 || h % 2 != 0 || data.len() != w as usize * h as usize * 3
        {
            return Err(BAD);
        }
        self.wait()?;
        if self.input.size != data.len() {
            self.input.release(&self.d);
            self.input = self.buffer(data.len(), Usage::STORAGE_BUFFER, true)?;
            self.bind();
        }
        ptr::copy_nonoverlapping(data.as_ptr(), self.input.addr, data.len());
        self.source = (w, h);
        self.color = color;
        Ok(())
    }

    pub(super) unsafe fn begin(&mut self) -> Result<Option<(i32, i32)>> {
        if self.input.size == 0 || !self.sync_size()? {
            return Ok(None);
        }
        self.wait()?;
        self.dirty = (self.size.height as i32, 0);
        Ok(Some((self.size.width as i32, self.size.height as i32)))
    }
    // Clear only rows containing the current controls or glyphs. The shader
    // ignores the rest, including pixels from an earlier subtitle.
    unsafe fn rows(&mut self, y: i32, end: i32) {
        let pitch = self.size.width as usize * 4;
        let clear = |a: i32, b: i32| {
            if b > a {
                ptr::write_bytes(
                    self.overlay.addr.add(a as usize * pitch),
                    0,
                    (b - a) as usize * pitch,
                );
            }
        };
        let (top, bottom) = self.dirty;
        if top >= bottom {
            clear(y, end);
            self.dirty = (y, end);
        } else {
            clear(y, top);
            clear(bottom, end);
            self.dirty = (y.min(top), end.max(bottom));
        }
    }
    // The transport strip is opaque RGBA, already antialiased by the
    // vector renderer. Copy once to the mapped overlay, after subtitles.
    pub(super) unsafe fn panel(&mut self, rgba: &[u8], height: i32) {
        let bottom = self.size.height as i32;
        let pitch = self.size.width as usize * 4;
        if !(1..=bottom).contains(&height) || rgba.len() != pitch * height as usize {
            return;
        }
        let top = bottom - height;
        if self.dirty.0 < self.dirty.1 && self.dirty.1 < top {
            self.rows(self.dirty.1, top);
        }
        self.dirty = (self.dirty.0.min(top), bottom);
        ptr::copy_nonoverlapping(
            rgba.as_ptr(),
            self.overlay.addr.add(top as usize * pitch),
            rgba.len(),
        );
    }
    // Premultiplied RGBA, the same representation as the subtitle overlay.
    pub(super) unsafe fn tooltip(&mut self, x: i32, y: i32, img: &tiny_skia::Pixmap) {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let pitch = self.size.width as usize;
        if x < 0 || y < 0 || x as usize + w > pitch || y as usize + h > self.size.height as usize {
            return;
        }
        self.rows(y, y + h as i32);
        for (row, src) in img.data().chunks_exact(w * 4).enumerate() {
            let dst = self
                .overlay
                .addr
                .add(((row + y as usize) * pitch + x as usize) * 4);
            for (from, to) in src
                .chunks_exact(4)
                .zip(std::slice::from_raw_parts_mut(dst, w * 4).chunks_exact_mut(4))
            {
                if from[3] == 255 {
                    to.copy_from_slice(from);
                } else if from[3] != 0 {
                    for j in 0..4 {
                        to[j] = from[j].saturating_add(
                            ((to[j] as u16 * (255 - from[3]) as u16 + 127) / 255) as u8,
                        );
                    }
                }
            }
        }
    }
    pub(super) unsafe fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8) {
        let width = self.size.width as i32;
        let x2 = x.saturating_add(w).min(width);
        let y2 = y.saturating_add(h).min(self.size.height as i32);
        let x = x.max(0);
        let y = y.max(0);
        if x >= x2 || y >= y2 {
            return;
        }
        self.rows(y, y2);
        for row in y..y2 {
            let p = self
                .overlay
                .addr
                .cast::<u32>()
                .add((row * width + x) as usize);
            std::slice::from_raw_parts_mut(p, (x2 - x) as usize)
                .fill(u32::from_le_bytes([r, g, b, 255]));
        }
    }
    pub(super) unsafe fn glyph(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        stride: i32,
        bitmap: *const u8,
        color: u32,
    ) {
        let width = self.size.width as i32;
        let x2 = x.saturating_add(w).min(width);
        let y2 = y.saturating_add(h).min(self.size.height as i32);
        if x.max(0) >= x2 || y.max(0) >= y2 || bitmap.is_null() || stride < w {
            return;
        }
        self.rows(y.max(0), y2);
        let rgba = color.to_be_bytes();
        for row in y.max(0)..y2 {
            let mask = bitmap.add((row - y) as usize * stride as usize);
            for col in x.max(0)..x2 {
                let alpha = *mask.add((col - x) as usize) as u32 * (255 - rgba[3] as u32) / 255;
                if alpha == 0 {
                    continue;
                }
                let pix = self.overlay.addr.add((row * width + col) as usize * 4);
                for i in 0..4 {
                    let v = if i == 3 { 255 } else { rgba[i] as u32 };
                    *pix.add(i) =
                        ((v * alpha + *pix.add(i) as u32 * (255 - alpha) + 127) / 255) as u8;
                }
            }
        }
    }
    pub(super) unsafe fn present(&mut self, aspect: f64) -> Result<()> {
        let (idx, suboptimal) = match self.swap.acquire_next_image(
            self.chain,
            1_000_000_000,
            self.acquire,
            vk::Fence::null(),
        ) {
            Ok(x) => x,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.resize = true;
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        self.resize |= suboptimal;
        let image = self.images[idx as usize];
        let cmd = self.cmd;
        let d = &self.d;
        d.begin_command_buffer(
            cmd,
            &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
        )?;
        let (w, h) = (self.size.width as i32, self.size.height as i32);
        let dw = w.min((h as f64 * aspect).round() as i32).max(1);
        let dh = h.min((w as f64 / aspect).round() as i32).max(1);
        let pc = [
            self.source.0,
            self.source.1,
            w,
            h,
            (w - dw) / 2,
            (h - dh) / 2,
            dw,
            dh,
            self.color.0 as i32,
            self.color.1 as i32,
            self.packing(),
            self.dirty.0,
            self.dirty.1,
            self.nv12 as i32,
        ];
        let params =
            std::slice::from_raw_parts(pc.as_ptr().cast::<u8>(), std::mem::size_of_val(&pc));
        d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
        d.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::COMPUTE,
            self.layout,
            0,
            &[self.set],
            &[],
        );
        d.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::COMPUTE, 0, params);
        d.cmd_dispatch(
            cmd,
            self.size.width.div_ceil(16),
            self.size.height.div_ceil(16),
            1,
        );
        let transition = |old, new, src, dst| {
            vk::ImageMemoryBarrier::default()
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(src)
                .dst_access_mask(dst)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(
                    vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .level_count(1)
                        .layer_count(1),
                )
        };
        use vk::ImageLayout as L;
        d.cmd_pipeline_barrier(
            cmd,
            Stage::COMPUTE_SHADER | Stage::TRANSFER,
            Stage::TRANSFER,
            vk::DependencyFlags::empty(),
            &[vk::MemoryBarrier::default()
                .src_access_mask(Access::SHADER_WRITE)
                .dst_access_mask(Access::TRANSFER_READ)],
            &[],
            &[transition(
                L::UNDEFINED,
                L::TRANSFER_DST_OPTIMAL,
                Access::empty(),
                Access::TRANSFER_WRITE,
            )],
        );
        let region = vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )
            .image_extent(vk::Extent3D {
                width: self.size.width,
                height: self.size.height,
                depth: 1,
            });
        d.cmd_copy_buffer_to_image(
            cmd,
            self.output.buf,
            image,
            L::TRANSFER_DST_OPTIMAL,
            &[region],
        );
        let last = (L::TRANSFER_DST_OPTIMAL, Access::TRANSFER_WRITE);
        #[cfg(test)]
        let last = if self.probe.size != 0 {
            assert_eq!(self.probe.size, w as usize * h as usize * 4);
            d.cmd_pipeline_barrier(
                cmd,
                Stage::TRANSFER,
                Stage::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[transition(
                    last.0,
                    L::TRANSFER_SRC_OPTIMAL,
                    last.1,
                    Access::TRANSFER_READ,
                )],
            );
            d.cmd_copy_image_to_buffer(
                cmd,
                image,
                L::TRANSFER_SRC_OPTIMAL,
                self.probe.buf,
                &[region],
            );
            d.cmd_pipeline_barrier(
                cmd,
                Stage::TRANSFER,
                Stage::HOST,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(Access::TRANSFER_WRITE)
                    .dst_access_mask(Access::HOST_READ)],
                &[],
                &[],
            );
            (L::TRANSFER_SRC_OPTIMAL, Access::TRANSFER_READ)
        } else {
            last
        };
        d.cmd_pipeline_barrier(
            cmd,
            Stage::TRANSFER,
            Stage::BOTTOM_OF_PIPE,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[transition(
                last.0,
                L::PRESENT_SRC_KHR,
                last.1,
                Access::empty(),
            )],
        );
        d.end_command_buffer(cmd)?;
        let signals = [self.ready[idx as usize]];
        let acquired = [self.acquire];
        let submit = vk::SubmitInfo::default()
            .wait_semaphores(&acquired)
            .wait_dst_stage_mask(&[Stage::TRANSFER])
            .command_buffers(std::slice::from_ref(&cmd))
            .signal_semaphores(&signals);
        d.reset_fences(&[self.fence])?;
        d.queue_submit(self.queue, &[submit], self.fence)?;
        match self.swap.queue_present(
            self.queue,
            &vk::PresentInfoKHR::default()
                .wait_semaphores(&signals)
                .swapchains(&[self.chain])
                .image_indices(&[idx]),
        ) {
            Ok(b) => self.resize |= b,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.resize = true,
            Err(e) => return Err(e),
        }
        Ok(())
    }
}

#[test]
#[ignore = "Requires Vulkan WSI RGB10A2 and transfer-source support"]
fn rgb10_ramp() {
    use super::*;
    unsafe {
        SDL_SetMainReady();
        assert_eq!(SDL_Init(SDL_INIT_VIDEO), 0);
        let win = SDL_CreateWindow(
            c"WannedView RGB10".as_ptr(),
            0,
            0,
            1024,
            256,
            SDL_WINDOW_VULKAN | SDL_WINDOW_HIDDEN | SDL_WINDOW_RESIZABLE,
        );
        assert!(!win.is_null());
        for eight in [false, true] {
            let mut screen = Screen::new(win, None, eight).unwrap();
            assert_eq!(screen.bits(), if eight { 8 } else { 10 });
            for (w, h) in [(1024, 256), (1280, 720)] {
                SDL_SetWindowSize(win, w, h);
                SDL_PumpEvents();
                screen.d.device_wait_idle().unwrap();
                screen.probe.release(&screen.d);
                screen.probe = screen
                    .buffer((w * h * 4) as usize, Usage::TRANSFER_DST, true)
                    .unwrap();
                screen.resize = true;
                if !eight {
                    let mut input = vec![512u16 << 6; (w * h * 3 / 2) as usize];
                    for (i, v) in input[..(w * h) as usize].iter_mut().enumerate() {
                        *v = ((i % w as usize % 1024) as u16) << 6;
                    }
                    let bytes =
                        std::slice::from_raw_parts(input.as_ptr().cast::<u8>(), input.len() * 2);
                    screen.nv12 = false;
                    screen.upload(bytes, w, h, (true, 1)).unwrap();
                    assert_eq!(screen.begin().unwrap(), Some((w, h)));
                    screen.rect(1, 1, 10, 10, 255, 255, 255);
                    screen.present(w as f64 / h as f64).unwrap();
                    screen.wait().unwrap();
                    let output = std::slice::from_raw_parts(
                        screen.probe.addr.cast::<u32>(),
                        (w * h) as usize,
                    );
                    for i in 0..1024u32 {
                        let word = output[i as usize];
                        assert_eq!(
                            [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023],
                            [i; 3]
                        );
                    }
                    assert_eq!(output[w as usize + 1], 0xffff_ffff);
                    eprintln!("swapchain_readback={w}x{h} levels=1024");
                }
                screen.source = (w, h);
                screen.color = (true, 1);
                // Interleaved chroma and four luma samples per shader word.
                screen.input.release(&screen.d);
                let n = (w * h) as usize;
                screen.input = screen
                    .buffer(n * 3 / 2, Usage::STORAGE_BUFFER, true)
                    .unwrap();
                let nv = std::slice::from_raw_parts_mut(screen.input.addr, n * 3 / 2);
                nv[n..].fill(128);
                for (i, p) in nv[..n].iter_mut().enumerate() {
                    *p = i as u8;
                }
                screen.nv12 = true;
                screen.bind();
                screen.begin().unwrap();
                screen.rect(1, 1, 3, 3, 17, 34, 51);
                screen.present(w as f64 / h as f64).unwrap();
                screen.wait().unwrap();
                let output = std::slice::from_raw_parts(screen.probe.addr.cast::<u32>(), n);
                for (i, &word) in output[..256].iter().enumerate() {
                    if eight {
                        assert_eq!(word, 0xff000000 | i as u32 * 0x010101);
                        continue;
                    }
                    let expected = (i as u32 * 1023 + 127) / 255;
                    assert_eq!(
                        [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023],
                        [expected; 3]
                    );
                }
                if eight {
                    assert_eq!(
                        output[w as usize + 1],
                        if screen.packing() == 3 {
                            0xff112233
                        } else {
                            0xff332211
                        }
                    );
                }
                eprintln!("nv12_readback={w}x{h} levels=256 bits={}", screen.bits());
            }
            drop(screen);
        }
        SDL_DestroyWindow(win);
        SDL_Quit();
    }
}
