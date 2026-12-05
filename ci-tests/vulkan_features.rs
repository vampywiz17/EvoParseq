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

#[test]
fn evoparseq_contract_required_extensions_follow_core_promotions_and_requested_features() {
    fn extension(name: &CStr) -> vk::ExtensionProperties {
        let mut out = vk::ExtensionProperties::default();
        for (dst, src) in out.extension_name.iter_mut().zip(name.to_bytes_with_nul()) {
            *dst = *src as core::ffi::c_char;
        }
        out.spec_version = 1;
        out
    }
    let optional = [
        khr::maintenance2::NAME,
        khr::maintenance3::NAME,
        khr::image_format_list::NAME,
        khr::driver_properties::NAME,
        khr::timeline_semaphore::NAME,
        khr::shader_float16_int8::NAME,
        ext::image_robustness::NAME,
        khr::shader_integer_dot_product::NAME,
        khr::swapchain_mutable_format::NAME,
        ext::robustness2::NAME,
        khr::external_memory_fd::NAME,
        ext::external_memory_dma_buf::NAME,
        ext::memory_budget::NAME,
    ];
    for api in [
        vk::API_VERSION_1_0,
        vk::API_VERSION_1_1,
        vk::API_VERSION_1_2,
        vk::API_VERSION_1_3,
    ] {
        let props = PhysicalDeviceProperties {
            device_api_version: api,
            supported_extensions: optional.iter().map(|name| extension(name)).collect(),
            ..Default::default()
        };
        let plain = props.get_required_extensions(wgt::Features::empty());
        assert!(plain.contains(&khr::swapchain::NAME));
        assert_eq!(
            plain.contains(&khr::maintenance1::NAME),
            api < vk::API_VERSION_1_1
        );
        assert_eq!(
            plain.contains(&khr::timeline_semaphore::NAME),
            api < vk::API_VERSION_1_2
        );
        assert_eq!(
            plain.contains(&ext::image_robustness::NAME),
            api < vk::API_VERSION_1_3
        );
        assert!(!plain.contains(&khr::ray_query::NAME));
        assert!(!plain.contains(&ext::mesh_shader::NAME));
        assert!(plain.contains(&khr::external_memory_fd::NAME));
        let selected = props.get_required_extensions(wgt::Features::all());
        for name in [
            khr::deferred_host_operations::NAME,
            khr::acceleration_structure::NAME,
            khr::buffer_device_address::NAME,
            khr::ray_query::NAME,
            ext::mesh_shader::NAME,
            ext::conservative_rasterization::NAME,
        ] {
            assert!(selected.contains(&name));
        }
        assert_eq!(
            selected.contains(&ext::descriptor_indexing::NAME),
            api < vk::API_VERSION_1_2
        );
        assert_eq!(
            selected.contains(&khr::spirv_1_4::NAME),
            api < vk::API_VERSION_1_2
        );
        assert_eq!(
            selected.contains(&khr::maintenance4::NAME),
            api < vk::API_VERSION_1_3
        );
        assert!(!props.supports_extension(c"VK_NOT_A_REAL_EXTENSION"));
    }
    let props = PhysicalDeviceProperties {
        device_api_version: vk::API_VERSION_1_3,
        ..Default::default()
    };
    assert!(!props
        .get_required_extensions(wgt::Features::empty())
        .contains(&ext::memory_budget::NAME));
}

#[test]
fn evoparseq_contract_device_limits_bound_arrays_workgroups_and_mapping_alignment() {
    let raw = vk::PhysicalDeviceLimits::default()
        .max_image_dimension2_d(8192)
        .max_image_array_layers(256)
        .max_bound_descriptor_sets(u32::MAX)
        .max_vertex_input_bindings(u32::MAX)
        .max_uniform_buffer_range(u32::MAX)
        .max_storage_buffer_range(u32::MAX)
        .max_compute_work_group_count([128, 64, 256])
        .max_compute_work_group_size([256, 128, 64])
        .max_vertex_output_components(96)
        .max_fragment_input_components(64)
        .optimal_buffer_copy_offset_alignment(4)
        .optimal_buffer_copy_row_pitch_alignment(256);
    let mut props = PhysicalDeviceProperties {
        properties: vk::PhysicalDeviceProperties {
            limits: raw,
            ..Default::default()
        },
        ..Default::default()
    };
    let minimal = props.to_wgpu_limits();
    assert_eq!(minimal.max_texture_dimension_2d, 8192);
    assert_eq!(minimal.max_texture_array_layers, 256);
    assert_eq!(minimal.max_compute_workgroups_per_dimension, 64);
    assert_eq!(minimal.max_compute_workgroup_size_x, 256);
    assert_eq!(minimal.max_inter_stage_shader_components, 64);
    assert_eq!(minimal.max_bind_groups, crate::MAX_BIND_GROUPS as u32);
    assert_eq!(minimal.max_vertex_buffers, crate::MAX_VERTEX_BUFFERS as u32);
    assert_eq!(minimal.max_binding_array_elements_per_shader_stage, 0);
    assert_eq!(minimal.max_task_workgroups_per_dimension, 0);
    assert_eq!(minimal.max_buffer_size, i32::MAX as u64);
    props.properties.vendor_id = crate::auxil::db::nvidia::VENDOR;
    assert_eq!(props.to_wgpu_limits().max_buffer_size, 1u64 << 52);
    props.descriptor_indexing = Some(
        vk::PhysicalDeviceDescriptorIndexingPropertiesEXT::default()
            .max_descriptor_set_update_after_bind_sampled_images(40)
            .max_descriptor_set_update_after_bind_storage_images(30)
            .max_descriptor_set_update_after_bind_storage_buffers(20)
            .max_per_stage_descriptor_update_after_bind_sampled_images(10)
            .max_per_stage_descriptor_update_after_bind_storage_images(8)
            .max_per_stage_descriptor_update_after_bind_storage_buffers(6)
            .max_descriptor_set_update_after_bind_samplers(12)
            .max_per_stage_descriptor_update_after_bind_samplers(5),
    );
    props.mesh_shader = Some(
        vk::PhysicalDeviceMeshShaderPropertiesEXT::default()
            .max_task_work_group_count([9, 7, 8])
            .max_task_work_group_total_count(63)
            .max_mesh_multiview_view_count(2)
            .max_mesh_output_layers(4),
    );
    props.acceleration_structure = Some(
        vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default()
            .max_geometry_count(16)
            .max_primitive_count(32)
            .max_instance_count(64)
            .min_acceleration_structure_scratch_offset_alignment(256),
    );
    props.robustness2 = Some(
        vk::PhysicalDeviceRobustness2PropertiesEXT::default()
            .robust_uniform_buffer_access_size_alignment(16),
    );
    let rich = props.to_wgpu_limits();
    assert_eq!(rich.max_binding_array_elements_per_shader_stage, 6);
    assert_eq!(rich.max_binding_array_sampler_elements_per_shader_stage, 5);
    assert_eq!(rich.max_task_workgroups_per_dimension, 7);
    assert_eq!(rich.max_blas_geometry_count, 16);
    assert_eq!(rich.max_tlas_instance_count, 64);
    let precise = props.to_hal_alignments(false);
    let robust = props.to_hal_alignments(true);
    assert_eq!(precise.uniform_bounds_check_alignment.get(), 1);
    assert_eq!(robust.uniform_bounds_check_alignment.get(), 16);
    assert_eq!(robust.buffer_copy_offset.get(), 4);
    assert_eq!(robust.buffer_copy_pitch.get(), 256);
    assert_eq!(robust.ray_tracing_scratch_buffer_alignment, 256);
}

thread_local! { static SYNTHETIC_FORMAT_SUPPORT: core::cell::Cell<bool> = const { core::cell::Cell::new(false) }; }
unsafe extern "system" fn synthetic_format_properties(
    _: vk::PhysicalDevice,
    _: vk::Format,
    out: *mut vk::FormatProperties,
) {
    let flags = if SYNTHETIC_FORMAT_SUPPORT.with(|v| v.get()) {
        vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::STORAGE_IMAGE
            | vk::FormatFeatureFlags::TRANSFER_SRC
            | vk::FormatFeatureFlags::TRANSFER_DST
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
            | vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
    } else {
        vk::FormatFeatureFlags::empty()
    };
    // Ash supplies a valid writable output structure; no driver is called.
    unsafe {
        *out = vk::FormatProperties {
            linear_tiling_features: flags,
            optimal_tiling_features: flags,
            buffer_features: vk::FormatFeatureFlags::empty(),
        };
    }
}
unsafe extern "system" fn synthetic_image_properties(
    _: vk::PhysicalDevice,
    _: vk::Format,
    _: vk::ImageType,
    _: vk::ImageTiling,
    _: vk::ImageUsageFlags,
    _: vk::ImageCreateFlags,
    out: *mut vk::ImageFormatProperties,
) -> vk::Result {
    if SYNTHETIC_FORMAT_SUPPORT.with(|v| v.get()) {
        unsafe {
            *out = vk::ImageFormatProperties::default();
        }
        vk::Result::SUCCESS
    } else {
        vk::Result::ERROR_FORMAT_NOT_SUPPORTED
    }
}
unsafe extern "system" fn synthetic_format_properties2(
    physical: vk::PhysicalDevice,
    format: vk::Format,
    out: *mut vk::FormatProperties2<'_>,
) {
    // The test caller owns the writable output and pNext chain. Preserve each
    // node's header/link and fill only the documented format feature fields.
    unsafe {
        synthetic_format_properties(physical, format, &mut (*out).format_properties);
    }
    let mut next = unsafe { (*out).p_next.cast::<vk::BaseOutStructure<'_>>() };
    while !next.is_null() {
        let (kind, following) = unsafe { ((*next).s_type, (*next).p_next) };
        if kind == vk::StructureType::FORMAT_PROPERTIES_3 {
            let properties = unsafe { &mut *next.cast::<vk::FormatProperties3<'_>>() };
            let flags = if SYNTHETIC_FORMAT_SUPPORT.with(|v| v.get()) {
                vk::FormatFeatureFlags2::STORAGE_IMAGE
                    | vk::FormatFeatureFlags2::STORAGE_WRITE_WITHOUT_FORMAT
            } else {
                vk::FormatFeatureFlags2::empty()
            };
            properties.linear_tiling_features = flags;
            properties.optimal_tiling_features = flags;
            properties.buffer_features = vk::FormatFeatureFlags2::empty();
        }
        next = following;
    }
}

unsafe extern "system" fn synthetic_query_loader(
    _: vk::Instance,
    name: *const core::ffi::c_char,
) -> vk::PFN_vkVoidFunction {
    // Function types are exactly the documented PFNs used by Ash. Missing
    // functions retain Ash's fail-fast stub, preventing an accidental real call.
    match unsafe { CStr::from_ptr(name) }.to_bytes() {
        b"vkGetPhysicalDeviceFormatProperties2" => Some(unsafe {
            core::mem::transmute::<
                vk::PFN_vkGetPhysicalDeviceFormatProperties2,
                unsafe extern "system" fn(),
            >(synthetic_format_properties2)
        }),
        b"vkGetPhysicalDeviceFormatProperties" => Some(unsafe {
            core::mem::transmute::<
                vk::PFN_vkGetPhysicalDeviceFormatProperties,
                unsafe extern "system" fn(),
            >(synthetic_format_properties)
        }),
        b"vkGetPhysicalDeviceImageFormatProperties" => Some(unsafe {
            core::mem::transmute::<
                vk::PFN_vkGetPhysicalDeviceImageFormatProperties,
                unsafe extern "system" fn(),
            >(synthetic_image_properties)
        }),
        _ => None,
    }
}

#[test]
fn evoparseq_contract_advertised_video_formats_require_format_evidence_and_respect_driver_limits() {
    let instance = unsafe {
        ash::Instance::load(
            &ash::StaticFn {
                get_instance_proc_addr: synthetic_query_loader,
            },
            vk::Instance::null(),
        )
    };
    let features = PhysicalDeviceFeatures {
        sampler_ycbcr_conversion: Some(
            vk::PhysicalDeviceSamplerYcbcrConversionFeatures::default()
                .sampler_ycbcr_conversion(true),
        ),
        shader_float16_int8: Some(
            vk::PhysicalDeviceShaderFloat16Int8Features::default().shader_float16(true),
        ),
        _16bit_storage: Some(
            vk::PhysicalDevice16BitStorageFeatures::default()
                .storage_buffer16_bit_access(true)
                .uniform_and_storage_buffer16_bit_access(true),
        ),
        core: vk::PhysicalDeviceFeatures::default().texture_compression_astc_ldr(true),
        ..Default::default()
    };
    for available in [false, true] {
        SYNTHETIC_FORMAT_SUPPORT.with(|v| v.set(available));
        let properties = PhysicalDeviceProperties {
            device_api_version: vk::API_VERSION_1_3,
            ..Default::default()
        };
        let (reported, downlevel) =
            features.to_wgpu(&instance, vk::PhysicalDevice::null(), &properties);
        assert_eq!(
            reported.contains(wgt::Features::TEXTURE_FORMAT_NV12),
            available
        );
        assert_eq!(
            reported.contains(wgt::Features::TEXTURE_FORMAT_P010),
            available
        );
        assert_eq!(
            reported.contains(wgt::Features::TEXTURE_FORMAT_16BIT_NORM),
            available
        );
        assert_eq!(
            reported.contains(wgt::Features::FLOAT32_FILTERABLE),
            available
        );
        assert_eq!(
            reported.contains(wgt::Features::TEXTURE_COMPRESSION_ASTC_SLICED_3D),
            available
        );
        assert_eq!(
            downlevel.contains(wgt::DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT),
            available
        );
        assert!(reported.contains(wgt::Features::SHADER_F16));
        assert_eq!(
            reported.contains(wgt::Features::BGRA8UNORM_STORAGE),
            available
        );
        let blocked = PhysicalDeviceProperties {
            driver: Some(
                vk::PhysicalDeviceDriverProperties::default().driver_id(vk::DriverId::MOLTENVK),
            ),
            ..properties
        };
        let (reported, _) = features.to_wgpu(&instance, vk::PhysicalDevice::null(), &blocked);
        assert!(!reported
            .intersects(wgt::Features::TEXTURE_FORMAT_NV12 | wgt::Features::TEXTURE_FORMAT_P010));
    }
    SYNTHETIC_FORMAT_SUPPORT.with(|v| v.set(false));
}
