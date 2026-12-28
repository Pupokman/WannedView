# WannedView Preview 11

Local derivative of Software Mansion gpu-video 0.5.0 (MIT). The original crate is in third-party. Only the default build for Windows and Linux and the AVC decode path are maintained here. Upstream feature combinations, examples and encoding are outside the scope of this fork.

The player can open a Vulkan decode queue without requiring encode support. profiles.rs checks the driver for AVC, HEVC, AV1 and VP9 profiles. This library supplies the AVC packet feeder. The player implements the other three separately. The memory wrapper uses Vulkan allocation directly from Rust instead of vk-mem. Completed transfers are host-visible, coherent and referenced by mapped frames. The pool retains at most three idle buffers totalling at most 24 MiB. This limit excludes the decoder images, outstanding frames and SDL allocations. A transfer-to-host barrier precedes access by SDL. This path still copies NV12 from device memory.

The CPU and hardware paths share MP4 indexing. A failed Vulkan submission or an incompatible output returns to the CPU decoder at a sync sample. See player/native/vulkan.rs and player/native.rs for integration.

Version 8 can keep indexed AVC pre-roll on the GPU. The tracker retains decoder inputs and checks query results even when a picture does not need readback. AV1, VP9 and HEVC use the separate packet parsers in player/native/vkweb.

Version 9 exposes the AVC slice parser to the player and assembles AVC pictures, slice offsets and reference information for the shared Vulkan Video presentation path. The host-output path remains available.
