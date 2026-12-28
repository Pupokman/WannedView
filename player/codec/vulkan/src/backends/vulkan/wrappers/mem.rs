use std::sync::{Arc, Mutex, Weak};

use ash::vk::{self, Handle};

use crate::backends::vulkan::{
    VulkanCommonError, VulkanDeviceInitError,
    codec::h264::parameters::H264DecodeProfileInfo,
    vulkan_decoder::VulkanDecoderError,
    vulkan_device::EncodingDevice,
    vulkan_encoder::VulkanEncoderError,
    wrappers::{ImageLayoutTracker, OpenCommandBuffer, ProfileInfo},
};

use super::{Device, Instance};

// Owned by a single buffer, including while it is parked in the pool.
// Mapping a coherent allocation is independent of device access. We borrow
// its bytes only before submission or after completion, never in flight.
struct Mapping(std::ptr::NonNull<u8>);
// SAFETY: Moving the handle cannot invalidate the mapping. Access to memory
// requires exclusive ownership or a completed, immutable MappedFrame.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

type IdleBuffer = (u64, vk::Buffer, vk::DeviceMemory, Option<Mapping>);

// Dedicated zero-offset bindings. Recycle only completed readback buffers
// with exactly the same size, usage and queue family on this device.
pub(crate) struct Allocator {
    props: vk::PhysicalDeviceMemoryProperties,
    pub(crate) device: Arc<Device>,
    idle: Mutex<Vec<IdleBuffer>>,
}

impl Allocator {
    pub(crate) fn new(
        instance: Arc<Instance>,
        physical_device: vk::PhysicalDevice,
        device: Arc<Device>,
    ) -> Result<Self, VulkanDeviceInitError> {
        let props = unsafe { instance.get_physical_device_memory_properties(physical_device) };
        Ok(Self {
            props,
            device,
            idle: Mutex::new(Vec::new()),
        })
    }
    fn allocate(
        &self,
        req: &vk::MemoryRequirements,
        required: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
        mut dedicated: Option<vk::MemoryDedicatedAllocateInfo<'_>>,
    ) -> Result<vk::DeviceMemory, vk::Result> {
        let index = self.props.memory_types[..self.props.memory_type_count as usize]
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                req.memory_type_bits & (1u32 << i) != 0 && t.property_flags.contains(required)
            })
            .max_by_key(|(_, t)| t.property_flags.contains(preferred))
            .ok_or(vk::Result::ERROR_FEATURE_NOT_PRESENT)?
            .0;
        let mut info = vk::MemoryAllocateInfo::default()
            .allocation_size(req.size)
            .memory_type_index(index as u32);
        if let Some(d) = dedicated.as_mut() {
            info = info.push_next(d);
        }
        unsafe { self.device.allocate_memory(&info, None) }
    }
    unsafe fn map_memory(&self, memory: &mut vk::DeviceMemory) -> Result<*mut u8, vk::Result> {
        unsafe {
            self.device
                .map_memory(*memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .map(|p| p.cast())
        }
    }
    fn free_buffer(&self, b: vk::Buffer, m: vk::DeviceMemory, mapping: Option<Mapping>) {
        unsafe {
            if mapping.is_some() {
                self.device.unmap_memory(m);
            }
            self.device.destroy_buffer(b, None);
            self.device.free_memory(m, None);
        }
    }
    fn free_image(&self, i: vk::Image, m: vk::DeviceMemory) {
        unsafe {
            self.device.destroy_image(i, None);
            self.device.free_memory(m, None);
        }
    }
}
impl Drop for Allocator {
    fn drop(&mut self) {
        let list = std::mem::take(self.idle.get_mut().unwrap_or_else(|p| p.into_inner()));
        for (_, b, m, mapping) in list {
            self.free_buffer(b, m, mapping);
        }
    }
}
pub(crate) struct MemoryAllocation {
    pub(crate) device_memory: vk::DeviceMemory,
    pub(crate) size: u64,
    allocator: Arc<Allocator>,
}
impl MemoryAllocation {
    pub(crate) fn new(
        allocator: Arc<Allocator>,
        req: &vk::MemoryRequirements,
    ) -> Result<Self, VulkanCommonError> {
        let device_memory = allocator.allocate(
            req,
            vk::MemoryPropertyFlags::empty(),
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            None,
        )?;
        Ok(Self {
            device_memory,
            size: req.size,
            allocator,
        })
    }
}
impl Drop for MemoryAllocation {
    fn drop(&mut self) {
        unsafe {
            self.allocator.device.free_memory(self.device_memory, None);
        }
    }
}

// A completed, coherent NV12 transfer. The buffer cannot return to the
// pool until the consumer releases the last borrow and drops this owner.
pub struct MappedFrame {
    buffer: Buffer,
    len: usize,
}
impl MappedFrame {
    pub(crate) unsafe fn completed(
        mut buffer: Buffer,
        len: usize,
    ) -> Result<Self, VulkanCommonError> {
        if len as u64 != buffer.size || !buffer.reusable || len > isize::MAX as usize {
            return Err(vk::Result::ERROR_MEMORY_MAP_FAILED.into());
        }
        buffer.mapped()?;
        Ok(Self { buffer, len })
    }
}
impl std::ops::Deref for MappedFrame {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        let ptr = self.buffer.mapping.as_ref().unwrap().0;
        unsafe { std::slice::from_raw_parts(ptr.as_ptr(), self.len) }
    }
}

pub(crate) struct DecodeInputBufferPool<'a> {
    freelist: Arc<Mutex<Vec<DecodeInputBuffer>>>,
    allocator: Arc<Allocator>,
    profile: Arc<H264DecodeProfileInfo<'a>>,
}

impl<'a> DecodeInputBufferPool<'a> {
    pub(crate) fn new(allocator: Arc<Allocator>, profile: Arc<H264DecodeProfileInfo<'a>>) -> Self {
        Self {
            allocator,
            freelist: Arc::new(Mutex::new(Vec::new())),
            profile,
        }
    }

    pub(crate) fn buffer(&mut self) -> Result<DecodeInputBuffer, VulkanDecoderError> {
        if let Some(buffer) = self.freelist.lock().unwrap().pop() {
            return Ok(buffer);
        }

        DecodeInputBuffer::new(
            self.allocator.clone(),
            &self.profile,
            Arc::downgrade(&self.freelist),
        )
    }
}

pub(crate) struct DecodeInputBuffer {
    pub(crate) buffer: Buffer,
    capacity: u64,
    allocator: Arc<Allocator>,
    pool_freelist: Weak<Mutex<Vec<DecodeInputBuffer>>>,
}

impl DecodeInputBuffer {
    pub(crate) fn new(
        allocator: Arc<Allocator>,
        profile: &H264DecodeProfileInfo,
        pool_freelist: Weak<Mutex<Vec<DecodeInputBuffer>>>,
    ) -> Result<Self, VulkanDecoderError> {
        const INITIAL_SIZE: u64 = 1024 * 1024; // 1MiB
        let buffer = Buffer::new_decode(allocator.clone(), INITIAL_SIZE, profile)?;

        Ok(Self {
            buffer,
            capacity: INITIAL_SIZE,
            allocator,
            pool_freelist,
        })
    }

    /// size must be passed in here for alignment reasons
    pub(crate) fn upload_data(
        &mut self,
        data: &[u8],
        size: u64,
        profile: &H264DecodeProfileInfo,
    ) -> Result<(), VulkanDecoderError> {
        if data.len() as u64 > size || size > isize::MAX as u64 {
            return Err(VulkanCommonError::from(vk::Result::ERROR_INITIALIZATION_FAILED).into());
        }

        if self.capacity < size {
            let new_capacity = size.max(2 * self.capacity);
            self.buffer = Buffer::new_decode(self.allocator.clone(), new_capacity, profile)?;
            self.capacity = new_capacity;
        }

        let mem = self.buffer.mapped()?.as_ptr();
        // This pool returns only completed submissions. Initialize the
        // aligned tail as well, so it cannot contain an earlier slice.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), mem, data.len());
            std::ptr::write_bytes(mem.add(data.len()), 0, size as usize - data.len());
        }

        Ok(())
    }

    pub(crate) fn release_to_pool(self) {
        if let Some(pool_freelist) = self.pool_freelist.upgrade() {
            pool_freelist.lock().unwrap().push(self);
        }
    }
}

pub(crate) struct EncodeOutputBufferPool<'a> {
    freelist: Arc<Mutex<Vec<EncodeOutputBuffer>>>,
    allocator: Arc<Allocator>,
    profile: Arc<ProfileInfo<'a>>,
    buffer_len: u64,
}

impl<'a> EncodeOutputBufferPool<'a> {
    pub(crate) fn new(
        allocator: Arc<Allocator>,
        profile: Arc<ProfileInfo<'a>>,
        buffer_len: u64,
    ) -> Self {
        Self {
            allocator,
            freelist: Arc::new(Mutex::new(Vec::new())),
            profile,
            buffer_len,
        }
    }

    pub(crate) fn buffer(&mut self) -> Result<EncodeOutputBuffer, VulkanEncoderError> {
        if let Some(buffer) = self.freelist.lock().unwrap().pop() {
            return Ok(buffer);
        }

        let buffer = Buffer::new_encode(self.allocator.clone(), self.buffer_len, &self.profile)?;

        Ok(EncodeOutputBuffer {
            buffer,
            pool_freelist: Arc::downgrade(&self.freelist),
        })
    }
}

pub(crate) struct EncodeOutputBuffer {
    // TODO: this buffer should grow when necessary
    pub(crate) buffer: Buffer,
    pool_freelist: Weak<Mutex<Vec<EncodeOutputBuffer>>>,
}

impl EncodeOutputBuffer {
    pub(crate) fn release_to_pool(self) {
        if let Some(pool_freelist) = self.pool_freelist.upgrade() {
            pool_freelist.lock().unwrap().push(self);
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct EncodeImagePoolConfig {
    pub image_usages: vk::ImageUsageFlags,
    pub queue_family_indices: Vec<u32>,
}

pub(crate) struct EncodeInputImagePool<'a> {
    freelist: Arc<Mutex<Vec<EncodeInputImage>>>,
    encoding_device: Arc<EncodingDevice>,
    config: EncodeImagePoolConfig,
    profile: Arc<ProfileInfo<'a>>,
    extent: vk::Extent3D,
    layout_tracker: Arc<Mutex<ImageLayoutTracker>>,
}

impl<'a> EncodeInputImagePool<'a> {
    pub(crate) fn new(
        encoding_device: Arc<EncodingDevice>,
        config: EncodeImagePoolConfig,
        profile: Arc<ProfileInfo<'a>>,
        extent: vk::Extent3D,
        layout_tracker: Arc<Mutex<ImageLayoutTracker>>,
    ) -> Self {
        Self {
            freelist: Arc::new(Mutex::new(Vec::new())),
            encoding_device,
            config,
            profile,
            extent,
            layout_tracker,
        }
    }

    pub(crate) fn image(&mut self) -> Result<EncodeInputImage, VulkanEncoderError> {
        if let Some(image) = self.freelist.lock().unwrap().pop() {
            return Ok(image);
        }

        let image = Image::new_encode(
            &self.encoding_device,
            self.extent,
            &self.profile,
            self.config.image_usages,
            &self.config.queue_family_indices,
            self.layout_tracker.clone(),
        )?;

        Ok(EncodeInputImage {
            image: Arc::new(image),
            pool_freelist: Arc::downgrade(&self.freelist),
        })
    }

    #[cfg(feature = "wgpu")]
    pub(crate) fn image_with_wgpu_texture(
        &mut self,
        wgpu_device: &wgpu::Device,
    ) -> Result<(EncodeInputImage, wgpu::Texture), VulkanEncoderError> {
        use wgpu::hal::vulkan::Api as VkApi;

        let hal_device = unsafe { wgpu_device.as_hal::<VkApi>().unwrap() };

        let image = self.image()?;

        let vk_extent = image.image.extent;
        let size = wgpu::Extent3d {
            width: vk_extent.width,
            height: vk_extent.height,
            depth_or_array_layers: vk_extent.depth,
        };

        let image_clone = image.image.clone();
        let hal_texture = unsafe {
            hal_device.texture_from_raw(
                image.image.image,
                &wgpu::hal::TextureDescriptor {
                    label: Some("gpu-video encoder input texture"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::NV12,
                    usage: wgpu::hal::vulkan::conv::map_vk_image_usage(self.config.image_usages),
                    memory_flags: wgpu::hal::MemoryFlags::empty(),
                    view_formats: Vec::new(),
                },
                Some(Box::new(move || {
                    drop(image_clone);
                })),
                wgpu::hal::vulkan::TextureMemory::External,
            )
        };

        let wgpu_texture = unsafe {
            wgpu_device.create_texture_from_hal::<VkApi>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("gpu-video encoder input texture"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::NV12,
                    usage: image_usage_to_wgpu_texture_usages(self.config.image_usages),
                    view_formats: &[],
                },
                wgpu::TextureUses::UNINITIALIZED,
            )
        };

        Ok((image, wgpu_texture))
    }
}

pub(crate) struct EncodeInputImage {
    pub(crate) image: Arc<Image>,
    pool_freelist: Weak<Mutex<Vec<EncodeInputImage>>>,
}

impl EncodeInputImage {
    pub(crate) fn release_to_pool(self) {
        if let Some(pool_freelist) = self.pool_freelist.upgrade() {
            pool_freelist.lock().unwrap().push(self);
        }
    }
}

#[cfg(feature = "wgpu")]
fn image_usage_to_wgpu_texture_usages(usage: vk::ImageUsageFlags) -> wgpu::TextureUsages {
    let mut usages = wgpu::TextureUsages::empty();
    usages.set(
        wgpu::TextureUsages::COPY_SRC,
        usage.contains(vk::ImageUsageFlags::TRANSFER_SRC),
    );
    usages.set(
        wgpu::TextureUsages::COPY_DST,
        usage.contains(vk::ImageUsageFlags::TRANSFER_DST),
    );
    usages.set(
        wgpu::TextureUsages::TEXTURE_BINDING,
        usage.contains(vk::ImageUsageFlags::SAMPLED),
    );
    usages.set(
        wgpu::TextureUsages::STORAGE_BINDING,
        usage.contains(vk::ImageUsageFlags::STORAGE),
    );
    usages.set(
        wgpu::TextureUsages::RENDER_ATTACHMENT,
        usage.intersects(
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        ),
    );
    usages.set(
        wgpu::TextureUsages::TRANSIENT_ATTACHMENT,
        usage.contains(vk::ImageUsageFlags::TRANSIENT_ATTACHMENT),
    );
    usages
}

pub(crate) struct Buffer {
    pub(crate) buffer: vk::Buffer,
    allocation: vk::DeviceMemory,
    mapping: Option<Mapping>,
    size: u64,
    reusable: bool,
    allocator: Arc<Allocator>,
    transfer_direction: TransferDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferDirection {
    GpuToMem,
    MemToGpu,
}

impl Buffer {
    fn mapped(&mut self) -> Result<std::ptr::NonNull<u8>, VulkanCommonError> {
        if let Some(m) = &self.mapping {
            return Ok(m.0);
        }
        let address = unsafe { self.allocator.map_memory(&mut self.allocation)? };
        let ptr = std::ptr::NonNull::new(address).ok_or(vk::Result::ERROR_MEMORY_MAP_FAILED)?;
        self.mapping = Some(Mapping(ptr));
        Ok(ptr)
    }

    pub(crate) fn new_decode(
        allocator: Arc<Allocator>,
        size: u64,
        profile: &H264DecodeProfileInfo,
    ) -> Result<Self, VulkanCommonError> {
        let mut profile_list_info = vk::VideoProfileListInfoKHR::default()
            .profiles(std::slice::from_ref(&profile.profile_info.profile_info));

        let buffer_create_info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut profile_list_info);

        Self::new(allocator, buffer_create_info, TransferDirection::MemToGpu)
    }

    pub(crate) fn new_encode(
        allocator: Arc<Allocator>,
        size: u64,
        profile: &ProfileInfo,
    ) -> Result<Self, VulkanCommonError> {
        let mut profile_list_info = vk::VideoProfileListInfoKHR::default()
            .profiles(std::slice::from_ref(&profile.profile_info));

        let buffer_create_info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(vk::BufferUsageFlags::VIDEO_ENCODE_DST_KHR)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut profile_list_info);

        Self::new(allocator, buffer_create_info, TransferDirection::GpuToMem)
    }

    pub(crate) fn new_transfer(
        allocator: Arc<Allocator>,
        size: u64,
        direction: TransferDirection,
    ) -> Result<Self, VulkanCommonError> {
        let usage = match direction {
            TransferDirection::GpuToMem => vk::BufferUsageFlags::TRANSFER_DST,
            TransferDirection::MemToGpu => vk::BufferUsageFlags::TRANSFER_SRC,
        };

        let buffer_create_info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);

        Self::new(allocator, buffer_create_info, direction)
    }

    pub(crate) fn new_transfer_with_data(
        allocator: Arc<Allocator>,
        data: &[u8],
    ) -> Result<Self, VulkanCommonError> {
        let mut result =
            Self::new_transfer(allocator, data.len() as u64, TransferDirection::MemToGpu)?;
        result.copy_data_into(data)?;

        Ok(result)
    }

    fn new(
        allocator: Arc<Allocator>,
        create_info: vk::BufferCreateInfo,
        transfer_direction: TransferDirection,
    ) -> Result<Self, VulkanCommonError> {
        let size = create_info.size;
        let reusable = create_info.usage == vk::BufferUsageFlags::TRANSFER_DST;
        if reusable {
            let cached = {
                let mut pool = allocator.idle.lock().unwrap_or_else(|p| p.into_inner());
                pool.iter()
                    .position(|item| item.0 == size)
                    .map(|i| pool.swap_remove(i))
            };
            if let Some((_, buffer, allocation, mapping)) = cached {
                return Ok(Self {
                    buffer,
                    allocation,
                    mapping,
                    allocator,
                    size,
                    reusable,
                    transfer_direction,
                });
            }
        }
        let d = &allocator.device;
        let buffer = unsafe { d.create_buffer(&create_info, None)? };
        let req = unsafe { d.get_buffer_memory_requirements(buffer) };
        let required =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let preferred = if transfer_direction == TransferDirection::GpuToMem {
            vk::MemoryPropertyFlags::HOST_CACHED
        } else {
            vk::MemoryPropertyFlags::empty()
        };
        let allocation = match allocator.allocate(
            &req,
            required,
            preferred,
            Some(vk::MemoryDedicatedAllocateInfo::default().buffer(buffer)),
        ) {
            Ok(mem) => mem,
            Err(e) => {
                unsafe { d.destroy_buffer(buffer, None) };
                return Err(e.into());
            }
        };
        if let Err(e) = unsafe { d.bind_buffer_memory(buffer, allocation, 0) } {
            allocator.free_buffer(buffer, allocation, None);
            return Err(e.into());
        }
        Ok(Self {
            buffer,
            allocation,
            mapping: None,
            allocator,
            size,
            reusable,
            transfer_direction,
        })
    }

    /// ## Safety
    /// the buffer has to be mappable and readable.
    /// `offset + size` must not exceed the buffer allocation size.
    pub(crate) unsafe fn download_data_from_buffer_at(
        &mut self,
        offset: usize,
        size: usize,
    ) -> Result<Vec<u8>, VulkanCommonError> {
        let output;
        unsafe {
            let memory = self.mapped()?.as_ptr();
            let memory_slice = std::slice::from_raw_parts(memory.add(offset), size);
            output = memory_slice.to_vec();
        }

        Ok(output)
    }

    fn copy_data_into(&mut self, data: &[u8]) -> Result<(), VulkanCommonError> {
        if self.transfer_direction != TransferDirection::MemToGpu || data.len() as u64 > self.size {
            return Err(VulkanCommonError::UploadToImproperBuffer);
        }

        unsafe {
            let mem = self.mapped()?.as_ptr();
            std::ptr::copy_nonoverlapping(data.as_ptr(), mem, data.len());
        }

        Ok(())
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if self.reusable {
            let mut pool = self
                .allocator
                .idle
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if pool.len() < 3
                && self.size + pool.iter().map(|item| item.0).sum::<u64>() <= 24 * 1024 * 1024
            {
                pool.push((self.size, self.buffer, self.allocation, self.mapping.take()));
                return;
            }
        }
        self.allocator
            .free_buffer(self.buffer, self.allocation, self.mapping.take());
    }
}

impl std::ops::Deref for Buffer {
    type Target = vk::Buffer;

    fn deref(&self) -> &Self::Target {
        &self.buffer
    }
}

pub(crate) struct Image {
    pub(crate) image: vk::Image,
    allocation: vk::DeviceMemory,
    allocator: Arc<Allocator>,
    tracker: Arc<Mutex<ImageLayoutTracker>>,
    pub(crate) device: Arc<Device>,
    pub(crate) extent: vk::Extent3D,
}

#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub struct ImageKey(u64);

impl Image {
    pub(crate) fn new(
        allocator: Arc<Allocator>,
        image_create_info: &vk::ImageCreateInfo,
        tracker: Arc<Mutex<ImageLayoutTracker>>,
        use_dedicated_memory_block: bool,
    ) -> Result<Self, VulkanCommonError> {
        let extent = image_create_info.extent;
        let _ = use_dedicated_memory_block;
        let d = &allocator.device;
        let image = unsafe { d.create_image(image_create_info, None)? };
        let req = unsafe { d.get_image_memory_requirements(image) };
        let allocation = match allocator.allocate(
            &req,
            vk::MemoryPropertyFlags::empty(),
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            Some(vk::MemoryDedicatedAllocateInfo::default().image(image)),
        ) {
            Ok(mem) => mem,
            Err(e) => {
                unsafe { d.destroy_image(image, None) };
                return Err(e.into());
            }
        };
        if let Err(e) = unsafe { d.bind_image_memory(image, allocation, 0) } {
            allocator.free_image(image, allocation);
            return Err(e.into());
        }
        if let Err(e) = tracker.lock().unwrap().register_image(
            ImageKey(image.as_raw()),
            image_create_info.initial_layout,
            image_create_info.array_layers as usize,
        ) {
            allocator.free_image(image, allocation);
            return Err(e.into());
        }
        Ok(Image {
            image,
            allocation,
            device: allocator.device.clone(),
            allocator,
            tracker,
            extent,
        })
    }

    pub(crate) fn new_encode(
        device: &EncodingDevice,
        extent: vk::Extent3D,
        profile: &ProfileInfo,
        additional_usages: vk::ImageUsageFlags,
        additional_queue_family_indices: &[u32],
        tracker: Arc<Mutex<ImageLayoutTracker>>,
    ) -> Result<Self, VulkanCommonError> {
        let mut profile_list_info = vk::VideoProfileListInfoKHR::default()
            .profiles(std::slice::from_ref(&profile.profile_info));
        let mut queue_indices = vec![device.encode_queues.family_index as u32];
        queue_indices.extend_from_slice(additional_queue_family_indices);

        let encode_image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::G8_B8R8_2PLANE_420_UNORM)
            .extent(extent)
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(additional_usages | vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR)
            .sharing_mode(vk::SharingMode::CONCURRENT)
            .queue_family_indices(&queue_indices)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .flags(vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE)
            .push_next(&mut profile_list_info);

        Self::new(device.allocator.clone(), &encode_image_info, tracker, false)
    }

    pub(crate) fn transition_layout_raw(
        &self,
        command_buffer: vk::CommandBuffer,
        layout: &mut [vk::ImageLayout],
        stages: std::ops::Range<vk::PipelineStageFlags2>,
        accesses: std::ops::Range<vk::AccessFlags2>,
        new_layout: vk::ImageLayout,
        subresource_range: vk::ImageSubresourceRange,
    ) -> Result<(), VulkanCommonError> {
        let barrier = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(stages.start)
            .dst_stage_mask(stages.end)
            .src_access_mask(accesses.start)
            .dst_access_mask(accesses.end)
            .new_layout(new_layout)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.image)
            .subresource_range(subresource_range);

        let end = if subresource_range.layer_count == vk::REMAINING_ARRAY_LAYERS {
            layout.len()
        } else {
            subresource_range.base_array_layer as usize + subresource_range.layer_count as usize
        };

        let mut current_old_layout = None;
        let mut current_start = None;

        for (i, layout) in layout[subresource_range.base_array_layer as usize..end]
            .iter()
            .enumerate()
        {
            let i = i + subresource_range.base_array_layer as usize;

            if current_old_layout.is_none() {
                if *layout == new_layout {
                    continue;
                }

                current_old_layout = Some(*layout);
                current_start = Some(i);
                continue;
            }

            if let Some(old) = current_old_layout {
                if old == *layout {
                    continue;
                }

                let start = current_start.unwrap();

                let barrier =
                    barrier
                        .old_layout(old)
                        .subresource_range(vk::ImageSubresourceRange {
                            base_array_layer: start as u32,
                            layer_count: (i - start) as u32,
                            ..subresource_range
                        });

                unsafe {
                    self.device.cmd_pipeline_barrier2(
                        command_buffer,
                        &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
                    );
                }

                if *layout != new_layout {
                    current_old_layout = Some(*layout);
                    current_start = Some(i);
                } else {
                    current_old_layout = None;
                    current_start = None;
                }
            }
        }

        if let Some(old) = current_old_layout {
            let start = current_start.unwrap();

            let barrier = barrier
                .old_layout(old)
                .subresource_range(vk::ImageSubresourceRange {
                    base_array_layer: start as u32,
                    layer_count: (end - start) as u32,
                    ..subresource_range
                });

            unsafe {
                self.device.cmd_pipeline_barrier2(
                    command_buffer,
                    &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
                );
            }
        }

        for layout in layout[subresource_range.base_array_layer as usize..end].iter_mut() {
            *layout = new_layout;
        }

        Ok(())
    }

    pub(crate) fn transition_layout(
        &self,
        command_buffer: &mut OpenCommandBuffer,
        stages: std::ops::Range<vk::PipelineStageFlags2>,
        accesses: std::ops::Range<vk::AccessFlags2>,
        new_layout: vk::ImageLayout,
        subresource_range: vk::ImageSubresourceRange,
    ) -> Result<(), VulkanCommonError> {
        let raw_buffer = command_buffer.buffer();
        let layout = command_buffer.image_layout(self.key(), &self.tracker)?;

        self.transition_layout_raw(
            raw_buffer,
            layout,
            stages,
            accesses,
            new_layout,
            subresource_range,
        )
    }

    pub(crate) fn transition_layout_single_layer(
        &self,
        command_buffer: &mut OpenCommandBuffer,
        stages: std::ops::Range<vk::PipelineStageFlags2>,
        accesses: std::ops::Range<vk::AccessFlags2>,
        new_layout: vk::ImageLayout,
        base_array_layer: u32,
    ) -> Result<(), VulkanCommonError> {
        self.transition_layout(
            command_buffer,
            stages,
            accesses,
            new_layout,
            vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                base_array_layer,
                layer_count: 1,
                base_mip_level: 0,
                level_count: 1,
            },
        )
    }

    pub(crate) fn key(&self) -> ImageKey {
        ImageKey(self.image.as_raw())
    }

    #[cfg_attr(not(feature = "transcoder"), allow(dead_code))]
    pub(crate) fn create_plane_view(
        self: &Arc<Self>,
        layer: u32,
        plane: vk::ImageAspectFlags,
        usage: vk::ImageUsageFlags,
    ) -> Result<ImageView, VulkanCommonError> {
        let mut view_usage_info = vk::ImageViewUsageCreateInfo::default().usage(usage);

        let format = match plane {
            vk::ImageAspectFlags::PLANE_0 => vk::Format::R8_UNORM,
            vk::ImageAspectFlags::PLANE_1 => vk::Format::R8G8_UNORM,
            aspect => return Err(VulkanCommonError::UnsupportedImageAspect(aspect)),
        };

        let view_create_info = vk::ImageViewCreateInfo::default()
            .flags(vk::ImageViewCreateFlags::empty())
            .image(self.image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .components(vk::ComponentMapping::default())
            .subresource_range(vk::ImageSubresourceRange {
                aspect_mask: plane,
                base_array_layer: layer,
                level_count: 1,
                base_mip_level: 0,
                layer_count: 1,
            })
            .push_next(&mut view_usage_info);

        ImageView::new(self.device.clone(), self.clone(), &view_create_info)
    }
}

impl std::ops::Deref for Image {
    type Target = vk::Image;

    fn deref(&self) -> &Self::Target {
        &self.image
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        {
            if let Err(e) = self.tracker.lock().unwrap().unregister_image(self.key()) {
                tracing::error!("Error while freeing image: {e}")
            }

            self.allocator.free_image(self.image, self.allocation)
        };
    }
}

pub(crate) struct ImageView {
    pub(crate) view: vk::ImageView,
    pub(crate) _image: Arc<Image>,
    pub(crate) device: Arc<Device>,
}

impl ImageView {
    pub(crate) fn new(
        device: Arc<Device>,
        image: Arc<Image>,
        create_info: &vk::ImageViewCreateInfo,
    ) -> Result<Self, VulkanCommonError> {
        let view = unsafe { device.create_image_view(create_info, None)? };

        Ok(ImageView {
            view,
            _image: image,
            device: device.clone(),
        })
    }
}

impl Drop for ImageView {
    fn drop(&mut self) {
        unsafe { self.device.destroy_image_view(self.view, None) };
    }
}

// Exercise real Vulkan memory binding, submission, readback and reuse
// without requiring the test driver to implement a video decoder.
#[cfg(test)]
#[test]
#[ignore = "requires a Vulkan 1.3 driver, including lavapipe"]
fn transfer_roundtrip() {
    use crate::backends::vulkan::vulkan_instance::VulkanInstance;
    use ash::khr::{video_decode_queue, video_encode_queue, video_queue};
    let v = VulkanInstance::new(&Default::default()).unwrap();
    let i = v.instance.clone();
    unsafe {
        let physical = i.enumerate_physical_devices().unwrap()[0];
        let family = i
            .get_physical_device_queue_family_properties(physical)
            .iter()
            .position(|p| p.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .unwrap() as u32;
        let priorities = [1.0];
        let queue_info = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&priorities)];
        let d = i
            .create_device(
                physical,
                &vk::DeviceCreateInfo::default().queue_create_infos(&queue_info),
                None,
            )
            .unwrap();
        let dev = Arc::new(Device {
            video_queue_ext: video_queue::Device::new(&i, &d),
            video_decode_queue_ext: video_decode_queue::Device::new(&i, &d),
            video_encode_queue_ext: video_encode_queue::Device::new(&i, &d),
            debug_utils_ext: None,
            device: d,
            _instance: i.clone(),
        });
        let alloc = Arc::new(Allocator::new(i, physical, dev.clone()).unwrap());
        let queue = dev.get_device_queue(family, 0);
        let cp = dev
            .create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(family),
                None,
            )
            .unwrap();
        let mut previous = None;
        let size = 1920 * 1080 * 3 / 2;
        for frame in 0..6u8 {
            let bytes: Vec<u8> = (0..size).map(|i| (i as u8).wrapping_add(frame)).collect();
            let src = Buffer::new_transfer_with_data(alloc.clone(), &bytes).unwrap();
            let dst = Buffer::new_transfer(alloc.clone(), size as u64, TransferDirection::GpuToMem)
                .unwrap();
            if let Some(handle) = previous {
                assert_eq!(handle, dst.buffer);
                assert!(dst.mapping.is_some());
            }
            previous = Some(dst.buffer);
            let cmds = dev
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(cp)
                        .command_buffer_count(1),
                )
                .unwrap();
            let cmd = cmds[0];
            dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())
                .unwrap();
            dev.cmd_copy_buffer(
                cmd,
                src.buffer,
                dst.buffer,
                &[vk::BufferCopy::default().size(size as u64)],
            );
            dev.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::HOST_READ)],
                &[],
                &[],
            );
            dev.end_command_buffer(cmd).unwrap();
            dev.queue_submit(
                queue,
                &[vk::SubmitInfo::default().command_buffers(&cmds)],
                vk::Fence::null(),
            )
            .unwrap();
            dev.queue_wait_idle(queue).unwrap();
            dev.free_command_buffers(cp, &cmds);
            let mapped = MappedFrame::completed(dst, size).unwrap();
            assert!(mapped[..] == bytes[..]);
            assert!(alloc.idle.lock().unwrap().is_empty());
            drop(mapped);
            assert_eq!(alloc.idle.lock().unwrap().len(), 1);
        }
        dev.destroy_command_pool(cp, None);
    }
}
