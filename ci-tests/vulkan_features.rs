//! Synthetic device-feature negotiation, independent of the runner's GPU.
use super::*;

fn private_caps() -> super::super::PrivateCapabilities {
    super::super::PrivateCapabilities {
        image_view_usage: false,
        timeline_semaphores: false,
        texture_d24: false,
        texture_d24_s8: false,
        texture_s8: false,
        can_present: false,
        non_coherent_map_mask: 0,
        multi_draw_indirect: false,
        robust_buffer_access: false,
        robust_image_access: false,
        robust_buffer_access2: false,
        robust_image_access2: false,
        zero_initialize_workgroup_memory: false,
        image_format_list: false,
        maximum_samplers: 16,
        shader_integer_dot_product: false,
        shader_int8: false,
    }
}

#[test]
fn evoparseq_contract_device_features_do_not_enable_unrequested_capabilities() {
    let physical = PhysicalDeviceFeatures::default();
    let caps = private_caps();
    for api in [
        vk::API_VERSION_1_0,
        vk::API_VERSION_1_1,
        vk::API_VERSION_1_2,
        vk::API_VERSION_1_3,
    ] {
        let properties = PhysicalDeviceProperties {
            device_api_version: api,
            ..Default::default()
        };
        let mut selected = PhysicalDeviceFeatures::from_extensions_and_requested_features(
            &properties,
            &physical,
            &[],
            wgt::Features::empty(),
            wgt::DownlevelFlags::empty(),
            &caps,
        );
        let core = selected.get_core();
        assert_eq!(core.shader_float64, vk::FALSE);
        assert_eq!(core.shader_int64, vk::FALSE);
        assert_eq!(core.sampler_anisotropy, vk::FALSE);
        assert_eq!(core.texture_compression_bc, vk::FALSE);
        assert_eq!(core.robust_buffer_access, vk::FALSE);
        assert!(selected.descriptor_indexing.is_none());
        assert_eq!(
            selected.timeline_semaphore.is_some(),
            api >= vk::API_VERSION_1_2
        );
        assert_eq!(selected.multiview.is_some(), api >= vk::API_VERSION_1_1);
        assert_eq!(
            selected.image_robustness.is_some(),
            api >= vk::API_VERSION_1_3
        );
        let info = selected.add_to_device_create(vk::DeviceCreateInfo::default());
        assert!(!info.p_enabled_features.is_null());
        // pNext is constructed entirely from the owned `selected` value.
        unsafe {
            assert_eq!((*info.p_enabled_features).shader_float64, vk::FALSE);
        }
    }
}

#[test]
fn evoparseq_contract_extension_feature_chain_is_owned_unique_and_request_scoped() {
    let extensions = [
        khr::timeline_semaphore::NAME,
        ext::image_robustness::NAME,
        ext::robustness2::NAME,
        khr::multiview::NAME,
        khr::sampler_ycbcr_conversion::NAME,
        ext::texture_compression_astc_hdr::NAME,
        khr::acceleration_structure::NAME,
        khr::buffer_device_address::NAME,
        khr::ray_query::NAME,
        khr::zero_initialize_workgroup_memory::NAME,
        khr::shader_atomic_int64::NAME,
        ext::shader_image_atomic_int64::NAME,
        ext::shader_atomic_float::NAME,
        ext::subgroup_size_control::NAME,
        khr::ray_tracing_position_fetch::NAME,
        ext::mesh_shader::NAME,
        khr::maintenance4::NAME,
        khr::shader_integer_dot_product::NAME,
    ];
    let physical = PhysicalDeviceFeatures::default();
    let properties = PhysicalDeviceProperties {
        device_api_version: vk::API_VERSION_1_3,
        ..Default::default()
    };
    for enabled in [false, true] {
        let requested = if enabled {
            wgt::Features::all()
        } else {
            wgt::Features::empty()
        };
        let downlevel = if enabled {
            wgt::DownlevelFlags::all()
        } else {
            wgt::DownlevelFlags::empty()
        };
        let mut caps = private_caps();
        caps.timeline_semaphores = enabled;
        caps.robust_buffer_access = enabled;
        caps.robust_buffer_access2 = enabled;
        caps.robust_image_access = enabled;
        caps.robust_image_access2 = enabled;
        caps.zero_initialize_workgroup_memory = enabled;
        caps.shader_integer_dot_product = enabled;
        caps.shader_int8 = enabled;
        let mut selected = PhysicalDeviceFeatures::from_extensions_and_requested_features(
            &properties,
            &physical,
            &extensions,
            requested,
            downlevel,
            &caps,
        );
        let expected = u32::from(enabled);
        let core = selected.get_core();
        assert_eq!(core.robust_buffer_access, expected);
        assert_eq!(core.sampler_anisotropy, expected);
        assert_eq!(core.shader_float64, expected);
        assert_eq!(core.shader_int64, expected);
        assert_eq!(core.texture_compression_bc, expected);
        assert_eq!(
            selected
                .timeline_semaphore
                .as_ref()
                .unwrap()
                .timeline_semaphore,
            expected
        );
        assert_eq!(
            selected.robustness2.as_ref().unwrap().robust_buffer_access2,
            expected
        );
        assert_eq!(selected.multiview.as_ref().unwrap().multiview, expected);
        assert_eq!(
            selected
                .shader_atomic_int64
                .as_ref()
                .unwrap()
                .shader_buffer_int64_atomics,
            expected
        );
        assert_eq!(selected.mesh_shader.as_ref().unwrap().mesh_shader, expected);
        assert_eq!(selected.descriptor_indexing.is_some(), enabled);
        let info = selected.add_to_device_create(vk::DeviceCreateInfo::default());
        let mut seen = std::collections::HashSet::new();
        let mut next = info.p_next.cast::<vk::BaseInStructure<'_>>();
        while !next.is_null() {
            // Every pointer originates in `selected`, which remains borrowed by info.
            let item = unsafe { &*next };
            assert!(
                seen.insert(item.s_type),
                "duplicate or cyclic feature chain"
            );
            assert!(seen.len() <= 24, "unexpectedly unbounded feature chain");
            next = item.p_next;
        }
        assert!(seen.contains(&vk::StructureType::PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES));
        assert!(seen.contains(&vk::StructureType::PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT));
        assert_eq!(
            seen.contains(&vk::StructureType::PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES),
            enabled
        );
    }
}

#[test]
fn evoparseq_contract_video_formats_and_plane_ranges_preserve_precision_and_layers() {
    use wgt::TextureFormat as T;
    for (format, expected) in [
        (T::NV12, vk::Format::G8_B8R8_2PLANE_420_UNORM),
        (
            T::P010,
            vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
        ),
        (T::R8Unorm, vk::Format::R8_UNORM),
        (T::Rg8Unorm, vk::Format::R8G8_UNORM),
        (T::R16Unorm, vk::Format::R16_UNORM),
        (T::Rg16Unorm, vk::Format::R16G16_UNORM),
        (T::Rgba8Unorm, vk::Format::R8G8B8A8_UNORM),
        (T::Bgra8Unorm, vk::Format::B8G8R8A8_UNORM),
        (T::Rgb10a2Unorm, vk::Format::A2B10G10R10_UNORM_PACK32),
        (T::Rgba16Float, vk::Format::R16G16B16A16_SFLOAT),
        (T::Depth16Unorm, vk::Format::D16_UNORM),
        (T::Depth32Float, vk::Format::D32_SFLOAT),
    ] {
        assert_eq!(private_caps().map_texture_format(format), expected);
    }
    let range = wgt::ImageSubresourceRange {
        aspect: wgt::TextureAspect::Plane1,
        base_mip_level: 0,
        mip_level_count: Some(1),
        base_array_layer: 2,
        array_layer_count: Some(1),
    };
    let plane = conv::map_subresource_range(&range, T::P010);
    assert_eq!(plane.aspect_mask, vk::ImageAspectFlags::PLANE_1);
    assert_eq!((plane.base_array_layer, plane.layer_count), (2, 1));
    let remaining =
        conv::map_subresource_range(&wgt::ImageSubresourceRange::default(), T::Rgba8Unorm);
    assert_eq!(remaining.level_count, vk::REMAINING_MIP_LEVELS);
    assert_eq!(remaining.layer_count, vk::REMAINING_ARRAY_LAYERS);
    for native_stencil in [false, true] {
        let mut caps = private_caps();
        caps.texture_s8 = native_stencil;
        let range = conv::map_subresource_range_combined_aspect(
            &wgt::ImageSubresourceRange::default(),
            T::Stencil8,
            &caps,
        );
        assert!(range.aspect_mask.contains(vk::ImageAspectFlags::STENCIL));
        assert_eq!(
            range.aspect_mask.contains(vk::ImageAspectFlags::DEPTH),
            !native_stencil
        );
    }
    for (d24, d24s8, s8) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let mut caps = private_caps();
        caps.texture_d24 = d24;
        caps.texture_d24_s8 = d24s8;
        caps.texture_s8 = s8;
        assert_eq!(
            caps.map_texture_format(T::Depth24Plus),
            if d24 {
                vk::Format::X8_D24_UNORM_PACK32
            } else {
                vk::Format::D32_SFLOAT
            }
        );
        assert_eq!(
            caps.map_texture_format(T::Depth24PlusStencil8),
            if d24s8 {
                vk::Format::D24_UNORM_S8_UINT
            } else {
                vk::Format::D32_SFLOAT_S8_UINT
            }
        );
        assert_eq!(
            caps.map_texture_format(T::Stencil8),
            if s8 {
                vk::Format::S8_UINT
            } else if d24s8 {
                vk::Format::D24_UNORM_S8_UINT
            } else {
                vk::Format::D32_SFLOAT_S8_UINT
            }
        );
    }
}

#[test]
fn evoparseq_contract_transfer_and_shader_barriers_keep_all_required_accesses() {
    use wgt::{BufferUses as B, TextureUses as T};
    let texture_cases = [
        (
            T::COPY_SRC,
            vk::ImageUsageFlags::TRANSFER_SRC,
            vk::AccessFlags::TRANSFER_READ,
        ),
        (
            T::COPY_DST,
            vk::ImageUsageFlags::TRANSFER_DST,
            vk::AccessFlags::TRANSFER_WRITE,
        ),
        (
            T::RESOURCE,
            vk::ImageUsageFlags::SAMPLED,
            vk::AccessFlags::SHADER_READ,
        ),
        (
            T::COLOR_TARGET,
            vk::ImageUsageFlags::COLOR_ATTACHMENT,
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
        ),
        (
            T::DEPTH_STENCIL_READ,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ,
        ),
        (
            T::DEPTH_STENCIL_WRITE,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
            vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
        ),
        (
            T::STORAGE_READ_ONLY,
            vk::ImageUsageFlags::STORAGE,
            vk::AccessFlags::SHADER_READ,
        ),
        (
            T::STORAGE_WRITE_ONLY,
            vk::ImageUsageFlags::STORAGE,
            vk::AccessFlags::SHADER_WRITE,
        ),
        (
            T::STORAGE_READ_WRITE,
            vk::ImageUsageFlags::STORAGE,
            vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
        ),
    ];
    for (usage, flags, access) in texture_cases {
        assert!(conv::map_texture_usage(usage).contains(flags));
        let (stages, actual) = conv::map_texture_usage_to_barrier(usage);
        assert!(!stages.is_empty());
        assert!(actual.contains(access));
        assert!(conv::map_vk_image_usage(flags).contains(usage));
    }
    for (usage, flags, access) in [
        (
            B::COPY_SRC,
            vk::BufferUsageFlags::TRANSFER_SRC,
            vk::AccessFlags::TRANSFER_READ,
        ),
        (
            B::COPY_DST,
            vk::BufferUsageFlags::TRANSFER_DST,
            vk::AccessFlags::TRANSFER_WRITE,
        ),
        (
            B::UNIFORM,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            vk::AccessFlags::UNIFORM_READ,
        ),
        (
            B::STORAGE_READ_ONLY,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            vk::AccessFlags::SHADER_READ,
        ),
        (
            B::STORAGE_READ_WRITE,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            vk::AccessFlags::SHADER_WRITE,
        ),
        (
            B::INDEX,
            vk::BufferUsageFlags::INDEX_BUFFER,
            vk::AccessFlags::INDEX_READ,
        ),
        (
            B::VERTEX,
            vk::BufferUsageFlags::VERTEX_BUFFER,
            vk::AccessFlags::VERTEX_ATTRIBUTE_READ,
        ),
        (
            B::INDIRECT,
            vk::BufferUsageFlags::INDIRECT_BUFFER,
            vk::AccessFlags::INDIRECT_COMMAND_READ,
        ),
    ] {
        assert!(conv::map_buffer_usage(usage).contains(flags));
        let (stages, actual) = conv::map_buffer_usage_to_barrier(usage);
        assert!(!stages.is_empty());
        assert!(actual.contains(access));
    }
    let mixed = T::COPY_SRC | T::RESOURCE;
    let (stages, access) = conv::map_texture_usage_to_barrier(mixed);
    assert!(
        stages.contains(vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER)
    );
    assert!(access.contains(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ));
    assert_eq!(
        conv::derive_image_layout(mixed, wgt::TextureFormat::Rgba8Unorm),
        vk::ImageLayout::GENERAL
    );
    assert_eq!(
        conv::derive_image_layout(T::UNINITIALIZED, wgt::TextureFormat::Rgba8Unorm),
        vk::ImageLayout::UNDEFINED
    );
    assert_eq!(
        conv::derive_image_layout(T::PRESENT, wgt::TextureFormat::Rgba8Unorm),
        vk::ImageLayout::PRESENT_SRC_KHR
    );
    assert_eq!(
        conv::derive_image_layout(T::RESOURCE, wgt::TextureFormat::Depth32Float),
        vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL
    );
    for usage in [T::UNINITIALIZED, T::PRESENT] {
        assert_eq!(
            conv::map_texture_usage_to_barrier(usage),
            (
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::AccessFlags::empty()
            )
        );
    }
}

#[test]
fn evoparseq_contract_present_modes_and_surface_color_spaces_do_not_get_reinterpreted() {
    for mode in [
        wgt::PresentMode::Immediate,
        wgt::PresentMode::Mailbox,
        wgt::PresentMode::Fifo,
        wgt::PresentMode::FifoRelaxed,
    ] {
        assert_eq!(
            conv::map_vk_present_mode(conv::map_present_mode(mode)),
            Some(mode)
        );
    }
    for mode in [
        vk::PresentModeKHR::SHARED_DEMAND_REFRESH,
        vk::PresentModeKHR::SHARED_CONTINUOUS_REFRESH,
        vk::PresentModeKHR::from_raw(-1),
    ] {
        assert_eq!(conv::map_vk_present_mode(mode), None);
    }
    for mode in [
        wgt::CompositeAlphaMode::Opaque,
        wgt::CompositeAlphaMode::PreMultiplied,
        wgt::CompositeAlphaMode::PostMultiplied,
        wgt::CompositeAlphaMode::Inherit,
    ] {
        assert_eq!(
            conv::map_vk_composite_alpha(conv::map_composite_alpha_mode(mode)),
            vec![mode]
        );
    }
    assert!(conv::map_vk_composite_alpha(vk::CompositeAlphaFlagsKHR::empty()).is_empty());
    for (format, space, expected) in [
        (
            vk::Format::R8G8B8A8_UNORM,
            vk::ColorSpaceKHR::SRGB_NONLINEAR,
            Some(wgt::TextureFormat::Rgba8Unorm),
        ),
        (
            vk::Format::R8G8B8A8_SRGB,
            vk::ColorSpaceKHR::SRGB_NONLINEAR,
            Some(wgt::TextureFormat::Rgba8UnormSrgb),
        ),
        (
            vk::Format::R16G16B16A16_SFLOAT,
            vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT,
            Some(wgt::TextureFormat::Rgba16Float),
        ),
        (
            vk::Format::R16G16B16A16_SFLOAT,
            vk::ColorSpaceKHR::SRGB_NONLINEAR,
            None,
        ),
        (
            vk::Format::R8G8B8A8_UNORM,
            vk::ColorSpaceKHR::HDR10_ST2084_EXT,
            None,
        ),
    ] {
        assert_eq!(
            conv::map_vk_surface_formats(vk::SurfaceFormatKHR {
                format,
                color_space: space
            }),
            expected
        );
    }
}
