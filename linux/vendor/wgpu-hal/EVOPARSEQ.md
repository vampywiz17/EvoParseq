# Linux-only external semaphore wait integration

Base: crates.io wgpu-hal 27.0.4, checksum
`5b21cb61c57ee198bc4aff71aeadff4cbb80b927beb912506af9c780d64313ce`.
Original MIT/Apache licenses are retained and installed in the Flatpak.

Only linux/Cargo.toml patches this crate. Windows/Android manifests and lockfiles
continue to use their original dependencies.

The Vulkan queue adds `add_wait_semaphore`, following the public upstream API:
https://wgpu.rs/doc/wgpu_hal/vulkan/struct.Queue.html#method.add_wait_semaphore
This is a small compatibility implementation for 27.0.4, not a wholesale upstream
version upgrade or a claim of byte-identical backport. Only the Vulkan backend is distributed in this Linux-specific copy. External waits are consumed by the next submit, with values aligned
with existing binary swapchain/relay waits and timeline signal values preserved.
The caller retains semaphore ownership and attaches dependencies immediately
before the intended submit. No private fields are accessed by the application.

Vulkan synchronization changes: src/vulkan/mod.rs, adapter.rs, semaphore_list.rs.
The latter's CPU-only submit-structure tests also run in Linux video_contract.

Unused upstream examples, their development-only dependencies, and DX12/Metal/GLES
backend sources are not distributed. This patch explicitly rejects those backend
features and non-Linux targets; it is not a general replacement for upstream HAL.
The no-op backend and common/Vulkan code remain because HAL uses their interfaces.
Cargo.toml.orig records the original upstream manifest. The root Windows/Android
builds continue to resolve their unmodified upstream crates.
The two upstream documentation whitespace defects are normalized only.

## Read-only native video planes

`Device::texture_from_raw_video_plane` is an EvoParseq-specific Linux adapter,
not an upstream wgpu API or a WebGPU texture-format extension. Vulkan supports
plane-compatible views of mutable multi-planar images; wgpu 27 does not expose
4:4:4 image formats. The adapter borrows an R8/R16 view of one original decoder
plane for sampled reads only and retains its native allocation through the drop
callback. It never allocates/copies pixel storage. Storage, attachment, clear and
copy operations are outside its safety contract.

The caller owns the complete image's layouts and decode/render synchronization.
HAL creates the selected PLANE_0/1/2 view and omits its own transitions only for
these explicit native-plane imports. Vulkan requires COLOR barriers for the
non-disjoint image; independent logical-plane transitions would be incorrect.
Ordinary imported/owned textures, NV12/P010 and swapchain images retain their
original behavior. The software-Vulkan test samples both bit depths and array
layers with the production shader and checks allocation retirement.

References:
https://docs.vulkan.org/refpages/latest/refpages/source/VkImageViewCreateInfo.html
https://docs.vulkan.org/refpages/latest/refpages/source/VkImageMemoryBarrier.html
