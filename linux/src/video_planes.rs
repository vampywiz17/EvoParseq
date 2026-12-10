//! Read-only Vulkan image borrowing. No pixel allocation, conversion or copy.
use anyhow::{Context, Result};
use ash::vk;

/// # Safety
/// Same native image/layout contract as `borrow`; all three views borrow the
/// same original 4:4:4 allocation. Partial errors release already borrowed views.
pub unsafe fn borrow_444<T: Send + Sync + 'static>(
    device: &wgpu::Device,
    image: vk::Image,
    size: wgpu::Extent3d,
    ten_bit: bool,
    owner: std::sync::Arc<T>,
) -> Result<[wgpu::Texture; 3]> {
    let plane = |aspect| {
        let lease = owner.clone();
        unsafe {
            borrow(
                device,
                image,
                size,
                if ten_bit {
                    wgpu::TextureFormat::R16Unorm
                } else {
                    wgpu::TextureFormat::R8Unorm
                },
                Some(aspect),
                Box::new(move || drop(lease)),
            )
        }
    };
    Ok([
        plane(vk::ImageAspectFlags::PLANE_0)?,
        plane(vk::ImageAspectFlags::PLANE_1)?,
        plane(vk::ImageAspectFlags::PLANE_2)?,
    ])
}

/// Sample the decoder's original planes, including layered DPB outputs. The
/// synthetic Vulkan test calls this exact production view construction path.
pub fn views(
    textures: [&wgpu::Texture; 3],
    format: crate::video_format::Format,
    layer: u32,
) -> [wgpu::TextureView; 3] {
    std::array::from_fn(|plane| {
        let scalar = if format.ten_bit {
            wgpu::TextureFormat::R16Unorm
        } else {
            wgpu::TextureFormat::R8Unorm
        };
        textures[plane].create_view(&wgpu::TextureViewDescriptor {
            label: Some("Original decoder plane"),
            format: Some(if !format.full_chroma && plane == 1 {
                if format.ten_bit {
                    wgpu::TextureFormat::Rg16Unorm
                } else {
                    wgpu::TextureFormat::Rg8Unorm
                }
            } else {
                scalar
            }),
            aspect: if format.full_chroma {
                wgpu::TextureAspect::All
            } else if plane == 1 {
                wgpu::TextureAspect::Plane1
            } else {
                wgpu::TextureAspect::Plane0
            },
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_array_layer: layer,
            array_layer_count: Some(1),
            ..Default::default()
        })
    })
}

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

/// Exact production plane, sampler and uniform interface, also validated offline.
pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Original decoder planes"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    })
}

pub fn bindings(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    planes: [&wgpu::TextureView; 3],
    sampler: &wgpu::Sampler,
    uniform: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Original decoder output"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(planes[0]),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(planes[1]),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(planes[2]),
            },
        ],
    })
}
