//! Read-only Vulkan image borrowing. No allocation, conversion or pixel copy.
use anyhow::{Context, Result};
use ash::vk;

/// # Safety
/// The owner callback must retain the image/allocation. For a selected native
/// plane, the owner manages COLOR layout transitions and decode/render ordering.
/// The image must be mutable; `format` and `size` describe the compatible plane.
pub unsafe fn borrow(
    device: &wgpu::Device,
    image: vk::Image,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    plane: Option<vk::ImageAspectFlags>,
    owner: wgpu::hal::DropCallback,
) -> Result<wgpu::Texture> {
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
        .context("Vulkan texture interop unavailable")?;
    let desc = wgpu::hal::TextureDescriptor {
        label: Some("Original decoder surface"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let texture = unsafe {
        if let Some(plane) = plane {
            hal.texture_from_raw_video_plane(image, &desc, plane, owner)
        } else {
            hal.texture_from_raw(image, &desc, Some(owner))
        }
    };
    drop(hal);
    Ok(unsafe {
        device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
            texture,
            &wgpu::TextureDescriptor {
                label: Some("Original decoder surface"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        )
    })
}
