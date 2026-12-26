// Common discovery for 4:2:0 streams. Hardware support does not imply
// a bitstream parser or an implemented submission path in the player.
use crate::backends::vulkan::{
    vulkan_adapter::VulkanAdapter, vulkan_device::caps::query_video_format_properties,
    vulkan_instance::VulkanInstance,
};
use crate::VideoDevice;
use ash::vk;
use std::ffi::CStr;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    AvcBaseline,
    AvcMain,
    AvcHigh,
    HevcMain,
    HevcMain10,
    Av1Main,
    Av1Main10,
    Vp9Profile0,
    Vp9Profile2,
}
use Profile::*;
pub const PROFILES: [Profile; 9] = [
    AvcBaseline,
    AvcMain,
    AvcHigh,
    HevcMain,
    HevcMain10,
    Av1Main,
    Av1Main10,
    Vp9Profile0,
    Vp9Profile2,
];
impl Profile {
    pub fn bits(self) -> u8 {
        match self {
            HevcMain10 | Av1Main10 | Vp9Profile2 => 10,
            _ => 8,
        }
    }
    /// Player support. Web codecs have a separate Vulkan session in native/vkweb.
    pub fn playable(self) -> bool {
        self.avc()
            || matches!(
                self,
                HevcMain | HevcMain10 | Av1Main | Av1Main10 | Vp9Profile0 | Vp9Profile2
            )
    }
    pub fn avc(self) -> bool {
        matches!(self, AvcBaseline | AvcMain | AvcHigh)
    }
    fn operation(self) -> (vk::VideoCodecOperationFlagsKHR, &'static CStr) {
        use vk::VideoCodecOperationFlagsKHR as Op;
        match self {
            AvcBaseline | AvcMain | AvcHigh => (Op::DECODE_H264, vk::KHR_VIDEO_DECODE_H264_NAME),
            HevcMain | HevcMain10 => (Op::DECODE_H265, vk::KHR_VIDEO_DECODE_H265_NAME),
            Av1Main | Av1Main10 => (Op::DECODE_AV1, vk::KHR_VIDEO_DECODE_AV1_NAME),
            Vp9Profile0 | Vp9Profile2 => (Op::from_raw(8), c"VK_KHR_video_decode_vp9"),
        }
    }
}
#[derive(Debug)]
pub struct Limits {
    pub profile: Profile,
    pub min: [u32; 2],
    pub max: [u32; 2],
    pub dpb_slots: u32,
    pub active_refs: u32,
}
impl Limits {
    pub fn fits(&self, w: u32, h: u32, refs: u32) -> bool {
        (self.min[0]..=self.max[0]).contains(&w)
            && (self.min[1]..=self.max[1]).contains(&h)
            && refs <= self.active_refs
            && refs < self.dpb_slots
    }
}
// VK_KHR_video_decode_vp9 postdates ash 0.38. Mirror the two query-only
// C structs from Khronos vulkan_core.h. Submission structures live in native/vkweb/vp9.rs.
#[repr(C)]
struct Vp9Query {
    ty: vk::StructureType,
    next: *mut std::ffi::c_void,
    value: u32,
}
fn query(v: &VulkanInstance, dev: vk::PhysicalDevice, profile: Profile) -> Option<Limits> {
    let i = &v.instance;
    let (operation, extension) = profile.operation();
    let extensions = unsafe { i.enumerate_device_extension_properties(dev) }.ok()?;
    for required in [
        extension,
        vk::KHR_VIDEO_QUEUE_NAME,
        vk::KHR_VIDEO_DECODE_QUEUE_NAME,
    ] {
        if !extensions
            .iter()
            .any(|e| e.extension_name_as_c_str().ok() == Some(required))
        {
            return None;
        }
    }
    let n = unsafe { i.get_physical_device_queue_family_properties2_len(dev) };
    let mut videos = vec![vk::QueueFamilyVideoPropertiesKHR::default(); n];
    let mut queues = videos
        .iter_mut()
        .map(|info| vk::QueueFamilyProperties2::default().push_next(info))
        .collect::<Vec<_>>();
    unsafe { i.get_physical_device_queue_family_properties2(dev, &mut queues) };
    let decode = queues
        .iter()
        .map(|q| {
            q.queue_family_properties.queue_count > 0
                && q.queue_family_properties
                    .queue_flags
                    .contains(vk::QueueFlags::VIDEO_DECODE_KHR)
        })
        .collect::<Vec<_>>();
    if !videos
        .iter()
        .zip(decode)
        .any(|(v, q)| q && v.video_codec_operations.contains(operation))
    {
        return None;
    }
    let depth = if profile.bits() == 10 {
        vk::VideoComponentBitDepthFlagsKHR::TYPE_10
    } else {
        vk::VideoComponentBitDepthFlagsKHR::TYPE_8
    };
    let mut info = vk::VideoProfileInfoKHR::default()
        .video_codec_operation(operation)
        .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
        .luma_bit_depth(depth)
        .chroma_bit_depth(depth);
    let mut decode_caps = vk::VideoDecodeCapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default().push_next(&mut decode_caps);
    let mut h264 = vk::VideoDecodeH264ProfileInfoKHR::default()
        .picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE);
    let mut hevc = vk::VideoDecodeH265ProfileInfoKHR::default();
    let mut av1 = vk::VideoDecodeAV1ProfileInfoKHR::default().std_profile(0);
    let mut avc_caps = vk::VideoDecodeH264CapabilitiesKHR::default();
    let mut hevc_caps = vk::VideoDecodeH265CapabilitiesKHR::default();
    let mut av1_caps = vk::VideoDecodeAV1CapabilitiesKHR::default();
    let vi = Vp9Query {
        ty: vk::StructureType::from_raw(1000514003),
        next: std::ptr::null_mut(),
        value: if profile == Vp9Profile2 { 2 } else { 0 },
    };
    let mut vo = Vp9Query {
        ty: vk::StructureType::from_raw(1000514001),
        next: caps.p_next,
        value: 0,
    };
    match profile {
        AvcBaseline | AvcMain | AvcHigh => {
            h264.std_profile_idc = match profile {
                AvcBaseline => 66,
                AvcMain => 77,
                _ => 100,
            };
            info = info.push_next(&mut h264);
            caps = caps.push_next(&mut avc_caps);
        }
        HevcMain | HevcMain10 => {
            hevc.std_profile_idc = if profile == HevcMain { 1 } else { 2 };
            info = info.push_next(&mut hevc);
            caps = caps.push_next(&mut hevc_caps);
        }
        Av1Main | Av1Main10 => {
            info = info.push_next(&mut av1);
            caps = caps.push_next(&mut av1_caps);
        }
        Vp9Profile0 | Vp9Profile2 => {
            info.p_next = std::ptr::from_ref(&vi).cast();
            caps.p_next = std::ptr::from_mut(&mut vo).cast();
        }
    }
    let ext = &i.video_queue_instance_ext;
    unsafe { (ext.fp().get_physical_device_video_capabilities_khr)(dev, &info, &mut caps) }
        .result()
        .ok()?;
    let fmt = if profile.bits() == 10 {
        vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16
    } else {
        vk::Format::G8_B8R8_2PLANE_420_UNORM
    };
    let usage = vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR | vk::ImageUsageFlags::TRANSFER_SRC;
    let formats = query_video_format_properties(dev, ext, &info, usage).ok()?;
    if !formats.iter().any(|p| p.format == fmt) {
        return None;
    }
    Some(Limits {
        profile,
        min: [caps.min_coded_extent.width, caps.min_coded_extent.height],
        max: [caps.max_coded_extent.width, caps.max_coded_extent.height],
        dpb_slots: caps.max_dpb_slots,
        active_refs: caps.max_active_reference_pictures,
    })
}
pub fn inventory() -> Option<Vec<(String, Vec<Limits>)>> {
    let v = VulkanInstance::new(&Default::default()).ok()?;
    let devices = unsafe { v.instance.enumerate_physical_devices() }.ok()?;
    Some(
        devices
            .into_iter()
            .map(|dev| {
                let props = unsafe { v.instance.get_physical_device_properties(dev) };
                let name = props
                    .device_name_as_c_str()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                (
                    name,
                    PROFILES
                        .into_iter()
                        .filter_map(|p| query(&v, dev, p))
                        .collect(),
                )
            })
            .collect(),
    )
}
pub fn open(profile: Profile, w: u32, h: u32, refs: u32) -> Option<VideoDevice> {
    if !profile.avc() {
        return None;
    }
    let v = VulkanInstance::new(&Default::default()).ok()?;
    let devices = unsafe { v.instance.enumerate_physical_devices() }.ok()?;
    devices.into_iter().find_map(|dev| {
        if !query(&v, dev, profile)?.fits(w, h, refs) {
            return None;
        }
        let adapter = VulkanAdapter::new(&v, dev)?;
        if !adapter.supports_decoding() {
            return None;
        }
        adapter.create_device(&Default::default()).ok()
    })
}
