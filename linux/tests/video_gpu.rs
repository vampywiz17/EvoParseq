//! Offline GPU contracts: generated data only, no session or decoded-frame readback.
use std::{sync::mpsc, time::Duration};
use wgpu::util::DeviceExt;

fn read(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Vec<u8> {
    let (tx, rx) = mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    let bytes = buffer.slice(..).get_mapped_range().to_vec();
    buffer.unmap();
    bytes
}

fn buffer(device: &wgpu::Device, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Synthetic contract data"),
        size,
        usage,
        mapped_at_creation: false,
    })
}

#[test]
#[ignore = "required separately in CI with the isolated Mesa software Vulkan driver"]
fn linux_vulkan_compute_transfer_and_resource_reuse_preserve_exact_data() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: wgpu::Features::PIPELINE_CACHE,
                ..Default::default()
            })
            .await
            .unwrap();
        // SAFETY: initial cache has no external data. All later bytes come from
        // get_data on this exact device; no files or user cache are consumed.
        let mut cache = unsafe {
            device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: None,
                data: None,
                fallback: true,
            })
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Synthetic integer reference"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
                @group(0) @binding(0) var<storage, read_write> values: array<u32>;
                @compute @workgroup_size(8) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
                    if (id.x < arrayLength(&values)) { values[id.x] = id.x ^ 0x5aa5u; }
                }
            "#
                .into(),
            ),
        });
        let storage = buffer(
            &device,
            256,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        );
        let staging = buffer(
            &device,
            256,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let indirect = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &[8, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0],
            usage: wgpu::BufferUsages::INDIRECT,
        });
        for indirect_dispatch in [false, true] {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &shader,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: Some(&cache),
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: storage.as_entire_binding(),
                }],
            });

            queue.write_buffer(&storage, 0, &[0xff; 256]);
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.push_debug_group("synthetic compute and copy");
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group, &[]);
                if indirect_dispatch {
                    pass.dispatch_workgroups_indirect(&indirect, 0);
                } else {
                    pass.dispatch_workgroups(8, 1, 1);
                }
            }
            encoder.copy_buffer_to_buffer(&storage, 0, &staging, 0, 256);
            encoder.pop_debug_group();
            queue.submit([encoder.finish()]);
            let bytes = read(&device, &staging);
            let values: Vec<_> = bytes
                .chunks_exact(4)
                .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
                .collect();
            assert_eq!(values, (0..64).map(|i| i ^ 0x5aa5).collect::<Vec<_>>());
            let saved = cache
                .get_data()
                .expect("Vulkan pipeline cache serialization");
            assert!(!saved.is_empty());
            // SAFETY: unmodified bytes returned by this device above.
            cache = unsafe {
                device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                    label: None,
                    data: Some(&saved),
                    fallback: false,
                })
            };
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&storage, 0, None);
        encoder.copy_buffer_to_buffer(&storage, 0, &staging, 0, 256);
        queue.submit([encoder.finish()]);
        assert_eq!(read(&device, &staging), vec![0; 256]);
        device.destroy();
    });
}

#[test]
#[ignore = "required separately in CI with the isolated Mesa software Vulkan driver"]
fn linux_vulkan_indexed_indirect_msaa_and_depth_render_match_reference() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: wgpu::Backends::VULKAN, ..Default::default() });
        let adapter = instance.request_adapter(&wgpu::RequestAdapterOptions { force_fallback_adapter: true, ..Default::default() }).await.unwrap();
        let (device, queue) = adapter.request_device(&Default::default()).await.unwrap();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(r#"
            @vertex fn vertex(@location(0) pos: vec2<f32>) -> @builtin(position) vec4<f32> { return vec4<f32>(pos,0.5,1.0); }
            @fragment fn fragment() -> @location(0) vec4<f32> { return vec4<f32>(1.0,0.0,1.0,1.0); }
        "#.into()) });
        let vertices: Vec<u8> = [-1.0f32,-1.0,3.0,-1.0,-1.0,3.0].into_iter().flat_map(f32::to_le_bytes).collect();
        let vertex = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: &vertices, usage: wgpu::BufferUsages::VERTEX });
        let index = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: &[0,0,1,0,2,0,0,0], usage: wgpu::BufferUsages::INDEX });
        let arguments: Vec<u8> = [3u32,1,0,0,0].into_iter().flat_map(u32::to_le_bytes).collect();
        let indirect = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: &arguments, usage: wgpu::BufferUsages::INDIRECT });
        let size = wgpu::Extent3d { width: 8, height: 8, depth_or_array_layers: 1 };
        let texture = |format, sample_count, usage| device.create_texture(&wgpu::TextureDescriptor { label: None, size, mip_level_count: 1, sample_count, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] });
        for samples in [1,4] {
            let output = texture(wgpu::TextureFormat::Rgba8Unorm, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
            let multisampled = texture(wgpu::TextureFormat::Rgba8Unorm, samples, wgpu::TextureUsages::RENDER_ATTACHMENT);
            let depth = texture(wgpu::TextureFormat::Depth24PlusStencil8, samples, wgpu::TextureUsages::RENDER_ATTACHMENT);
            let output_view = output.create_view(&Default::default());
            let msaa_view = multisampled.create_view(&Default::default());
            let depth_view = depth.create_view(&Default::default());
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None, layout: None,
                vertex: wgpu::VertexState { module: &shader, entry_point: Some("vertex"), compilation_options: Default::default(), buffers: &[wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: &[wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 }] }] },
                fragment: Some(wgpu::FragmentState { module: &shader, entry_point: Some("fragment"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8Unorm, blend: Some(wgpu::BlendState::REPLACE), write_mask: wgpu::ColorWrites::ALL })] }),
                primitive: Default::default(), depth_stencil: Some(wgpu::DepthStencilState { format: wgpu::TextureFormat::Depth24PlusStencil8, depth_write_enabled: true, depth_compare: wgpu::CompareFunction::Less, stencil: Default::default(), bias: Default::default() }),
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() }, multiview: None, cache: None,
            });
            let readback = buffer(&device, 8*256, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
            let queries = device.create_query_set(&wgpu::QuerySetDescriptor { label: None, ty: wgpu::QueryType::Occlusion, count: 2 });
            let query_results = buffer(&device, 256, wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
            let query_readback = buffer(&device, 256, wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
            for indirect_draw in [false,true] {
                let mut encoder = device.create_command_encoder(&Default::default());
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        occlusion_query_set: Some(&queries),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: if samples==1 { &output_view } else { &msaa_view }, depth_slice: None, resolve_target: (samples!=1).then_some(&output_view), ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &depth_view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }), stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0), store: wgpu::StoreOp::Discard }) }),
                        ..Default::default()
                    });
                    pass.set_pipeline(&pipeline);
                    pass.set_vertex_buffer(0,vertex.slice(..));
                    pass.set_index_buffer(index.slice(..),wgpu::IndexFormat::Uint16);
                    pass.set_viewport(0.0,0.0,8.0,8.0,0.0,1.0);
                    pass.set_scissor_rect(0,0,8,8);
                    pass.set_stencil_reference(0);
                    pass.set_blend_constant(wgpu::Color::WHITE);
                    pass.begin_occlusion_query(0);
                    if indirect_draw { pass.draw_indexed_indirect(&indirect,0); } else { pass.draw_indexed(0..3,0,0..1); }
                    pass.end_occlusion_query();
                    // The identical second draw must fail Less against its own depth.
                    pass.begin_occlusion_query(1);
                    if indirect_draw { pass.draw_indexed_indirect(&indirect,0); } else { pass.draw_indexed(0..3,0,0..1); }
                    pass.end_occlusion_query();
                }
                encoder.copy_texture_to_buffer(output.as_image_copy(),wgpu::TexelCopyBufferInfo { buffer: &readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: None } },size);
                encoder.resolve_query_set(&queries, 0..2, &query_results, 0);
                encoder.copy_buffer_to_buffer(&query_results, 0, &query_readback, 0, 16);
                queue.submit([encoder.finish()]);
                let counters = read(&device, &query_readback);
                assert!(u64::from_le_bytes(counters[..8].try_into().unwrap()) > 0);
                assert_eq!(u64::from_le_bytes(counters[8..16].try_into().unwrap()), 0);
                let bytes = read(&device,&readback);
                for row in bytes.chunks_exact(256) { for pixel in row[..32].chunks_exact(4) { assert_eq!(pixel,[255,0,255,255],"samples={samples} indirect={indirect_draw}"); } }
            }
        }
        device.destroy();
    });
}

#[test]
#[ignore = "required separately in CI with the isolated Mesa software Vulkan driver"]
fn linux_vulkan_plane_format_mip_and_array_transfers_preserve_every_byte() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
                ..Default::default()
            })
            .await
            .unwrap();
        for (format, pixel_size) in [
            (wgpu::TextureFormat::R8Unorm, 1u32),
            (wgpu::TextureFormat::Rg8Unorm, 2),
            (wgpu::TextureFormat::R16Unorm, 2),
            (wgpu::TextureFormat::Rg16Unorm, 4),
            (wgpu::TextureFormat::Rgba8Uint, 4),
            (wgpu::TextureFormat::Rgba8Sint, 4),
            (wgpu::TextureFormat::Rgba16Float, 8),
        ] {
            let descriptor = wgpu::TextureDescriptor {
                label: Some("Synthetic plane-compatible transfer"),
                size: wgpu::Extent3d {
                    width: 8,
                    height: 8,
                    depth_or_array_layers: 2,
                },
                mip_level_count: 2,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            };
            let source = device.create_texture(&descriptor);
            let destination = device.create_texture(&descriptor);
            let _layer_view = source.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: 1,
                mip_level_count: Some(1),
                base_array_layer: 1,
                array_layer_count: Some(1),
                ..Default::default()
            });
            let _array_view = source.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
            let expected: Vec<u8> = (0..4 * 4 * pixel_size)
                .map(|i| ((i * 37 + 11) % 256) as u8)
                .collect();
            let size = wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            };
            let src = wgpu::TexelCopyTextureInfo {
                texture: &source,
                mip_level: 1,
                origin: wgpu::Origin3d { x: 0, y: 0, z: 1 },
                aspect: wgpu::TextureAspect::All,
            };
            let dst = wgpu::TexelCopyTextureInfo {
                texture: &destination,
                mip_level: 1,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            };
            queue.write_texture(
                src,
                &expected,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * pixel_size),
                    rows_per_image: Some(4),
                },
                size,
            );
            let staging = buffer(
                &device,
                4 * 256,
                wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            );
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_texture(src, dst, size);
            encoder.copy_texture_to_buffer(
                dst,
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(4),
                    },
                },
                size,
            );
            queue.submit([encoder.finish()]);
            let actual = read(&device, &staging);
            for row in 0..4usize {
                let width = (4 * pixel_size) as usize;
                assert_eq!(
                    &actual[row * 256..row * 256 + width],
                    &expected[row * width..(row + 1) * width],
                    "format={format:?} row={row}"
                );
            }
        }
        // 1D and 3D images have different Vulkan layer/extent semantics.
        for (dimension, size) in [
            (
                wgpu::TextureDimension::D1,
                wgpu::Extent3d {
                    width: 8,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            ),
            (
                wgpu::TextureDimension::D3,
                wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 4,
                },
            ),
        ] {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let _view = texture.create_view(&Default::default());
            let expected: Vec<u8> = (0..size.width * size.height * size.depth_or_array_layers * 4)
                .map(|i| ((i * 13) % 256) as u8)
                .collect();
            queue.write_texture(
                texture.as_image_copy(),
                &expected,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: Some(size.height),
                },
                size,
            );
            let staging = buffer(
                &device,
                u64::from(size.height * size.depth_or_array_layers) * 256,
                wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            );
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(size.height),
                    },
                },
                size,
            );
            queue.submit([encoder.finish()]);
            let actual = read(&device, &staging);
            for row in 0..(size.height * size.depth_or_array_layers) as usize {
                let width = (size.width * 4) as usize;
                assert_eq!(
                    &actual[row * 256..row * 256 + width],
                    &expected[row * width..(row + 1) * width],
                    "dimension={dimension:?} row={row}"
                );
            }
        }
        device.destroy();
    });
}

#[test]
#[ignore = "required separately in CI with the isolated Mesa software Vulkan driver"]
fn linux_vulkan_dynamic_hal_copy_clear_and_fence_reuse_match_typed_backend_contract() {
    use std::num::NonZeroU64;
    use wgpu::hal;
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..Default::default()
    });
    // All raw resources belong to this independent test device. No resource from
    // wgpu or a live decoder is submitted to the dynamic interface.
    unsafe {
        let native = instance.as_hal::<hal::api::Vulkan>().unwrap();
        let dynamic: &dyn hal::DynInstance = native;
        let exposed = dynamic
            .enumerate_adapters(None)
            .into_iter()
            .find(|a| a.info.device_type == wgpu::DeviceType::Cpu)
            .expect("CI requires the isolated software Vulkan adapter");
        assert_eq!(exposed.backend(), wgpu::Backend::Vulkan);
        let opened = exposed
            .adapter
            .open(
                wgpu::Features::empty(),
                &wgpu::Limits::downlevel_defaults(),
                &wgpu::MemoryHints::MemoryUsage,
            )
            .unwrap();
        let device = &opened.device;
        let queue = &opened.queue;
        let source = device
            .create_buffer(&hal::BufferDescriptor {
                label: None,
                size: 2048,
                usage: wgpu::BufferUses::MAP_WRITE | wgpu::BufferUses::COPY_SRC,
                memory_flags: hal::MemoryFlags::PREFER_COHERENT,
            })
            .unwrap();
        let destination = device
            .create_buffer(&hal::BufferDescriptor {
                label: None,
                size: 2048,
                usage: wgpu::BufferUses::MAP_READ | wgpu::BufferUses::COPY_DST,
                memory_flags: hal::MemoryFlags::PREFER_COHERENT,
            })
            .unwrap();
        let expected: Vec<u8> = (0..2048).map(|i| ((i * 19 + 3) % 256) as u8).collect();
        let mapping = device.map_buffer(&*source, 0..2048).unwrap();
        std::ptr::copy_nonoverlapping(expected.as_ptr(), mapping.ptr.as_ptr(), expected.len());
        device.flush_mapped_ranges(&*source, &[0..2048]);
        device.unmap_buffer(&*source);
        let mut fence = device.create_fence().unwrap();
        let mut encoder = device
            .create_command_encoder(&hal::CommandEncoderDescriptor {
                label: Some("Synthetic dynamic dispatch"),
                queue: &**queue,
            })
            .unwrap();
        encoder.begin_encoding(None).unwrap();
        encoder.transition_buffers(&[
            hal::BufferBarrier {
                buffer: &*source,
                usage: hal::StateTransition {
                    from: wgpu::BufferUses::MAP_WRITE,
                    to: wgpu::BufferUses::COPY_SRC,
                },
            },
            hal::BufferBarrier {
                buffer: &*destination,
                usage: hal::StateTransition {
                    from: wgpu::BufferUses::empty(),
                    to: wgpu::BufferUses::COPY_DST,
                },
            },
        ]);
        encoder.copy_buffer_to_buffer(
            &*source,
            &*destination,
            &[hal::BufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: NonZeroU64::new(2048).unwrap(),
            }],
        );
        encoder.transition_buffers(&[hal::BufferBarrier {
            buffer: &*destination,
            usage: hal::StateTransition {
                from: wgpu::BufferUses::COPY_DST,
                to: wgpu::BufferUses::MAP_READ,
            },
        }]);
        let command = encoder.end_encoding().unwrap();
        queue.submit(&[&*command], &[], (&mut *fence, 1)).unwrap();
        assert!(
            device
                .wait(&*fence, 1, Some(Duration::from_secs(10)))
                .unwrap()
        );
        assert!(device.get_fence_value(&*fence).unwrap() >= 1);
        let mapping = device.map_buffer(&*destination, 0..2048).unwrap();
        device.invalidate_mapped_ranges(&*destination, &[0..2048]);
        assert_eq!(
            std::slice::from_raw_parts(mapping.ptr.as_ptr(), 2048),
            expected
        );
        device.unmap_buffer(&*destination);
        encoder.reset_all(vec![command]);
        encoder.begin_encoding(None).unwrap();
        encoder.transition_buffers(&[hal::BufferBarrier {
            buffer: &*destination,
            usage: hal::StateTransition {
                from: wgpu::BufferUses::MAP_READ,
                to: wgpu::BufferUses::COPY_DST,
            },
        }]);
        encoder.clear_buffer(&*destination, 0..2048);
        encoder.transition_buffers(&[hal::BufferBarrier {
            buffer: &*destination,
            usage: hal::StateTransition {
                from: wgpu::BufferUses::COPY_DST,
                to: wgpu::BufferUses::MAP_READ,
            },
        }]);
        let command = encoder.end_encoding().unwrap();
        queue.submit(&[&*command], &[], (&mut *fence, 2)).unwrap();
        assert!(
            device
                .wait(&*fence, 2, Some(Duration::from_secs(10)))
                .unwrap()
        );
        let mapping = device.map_buffer(&*destination, 0..2048).unwrap();
        device.invalidate_mapped_ranges(&*destination, &[0..2048]);
        assert_eq!(
            std::slice::from_raw_parts(mapping.ptr.as_ptr(), 2048),
            [0; 2048]
        );
        device.unmap_buffer(&*destination);
        encoder.reset_all(vec![command]);
        let size = wgpu::Extent3d {
            width: 8,
            height: 8,
            depth_or_array_layers: 1,
        };
        let texture = device
            .create_texture(&hal::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUses::COLOR_TARGET | wgpu::TextureUses::COPY_SRC,
                memory_flags: hal::MemoryFlags::empty(),
                view_formats: vec![],
            })
            .unwrap();
        let range = wgpu::ImageSubresourceRange {
            aspect: wgpu::TextureAspect::All,
            base_mip_level: 0,
            mip_level_count: Some(1),
            base_array_layer: 0,
            array_layer_count: Some(1),
        };
        let view = device
            .create_texture_view(
                &*texture,
                &hal::TextureViewDescriptor {
                    label: None,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    dimension: wgpu::TextureViewDimension::D2,
                    usage: wgpu::TextureUses::COLOR_TARGET,
                    range,
                },
            )
            .unwrap();
        encoder.begin_encoding(None).unwrap();
        encoder.transition_textures(&[hal::TextureBarrier {
            texture: &*texture,
            range,
            usage: hal::StateTransition {
                from: wgpu::TextureUses::UNINITIALIZED,
                to: wgpu::TextureUses::COLOR_TARGET,
            },
        }]);
        encoder
            .begin_render_pass(&hal::RenderPassDescriptor {
                label: None,
                extent: size,
                sample_count: 1,
                color_attachments: &[Some(hal::ColorAttachment {
                    target: hal::Attachment {
                        view: &*view,
                        usage: wgpu::TextureUses::COLOR_TARGET,
                    },
                    depth_slice: None,
                    resolve_target: None,
                    ops: hal::AttachmentOps::STORE,
                    clear_value: wgpu::Color {
                        r: 1.,
                        g: 0.,
                        b: 1.,
                        a: 1.,
                    },
                })],
                depth_stencil_attachment: None,
                multiview: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            })
            .unwrap();
        encoder.end_render_pass();
        encoder.transition_textures(&[hal::TextureBarrier {
            texture: &*texture,
            range,
            usage: hal::StateTransition {
                from: wgpu::TextureUses::COLOR_TARGET,
                to: wgpu::TextureUses::COPY_SRC,
            },
        }]);
        encoder.transition_buffers(&[hal::BufferBarrier {
            buffer: &*destination,
            usage: hal::StateTransition {
                from: wgpu::BufferUses::MAP_READ,
                to: wgpu::BufferUses::COPY_DST,
            },
        }]);
        encoder.copy_texture_to_buffer(
            &*texture,
            wgpu::TextureUses::COPY_SRC,
            &*destination,
            &[hal::BufferTextureCopy {
                buffer_layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(8),
                },
                texture_base: hal::TextureCopyBase {
                    mip_level: 0,
                    array_layer: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: hal::FormatAspects::COLOR,
                },
                size: hal::CopyExtent {
                    width: 8,
                    height: 8,
                    depth: 1,
                },
            }],
        );
        encoder.transition_buffers(&[hal::BufferBarrier {
            buffer: &*destination,
            usage: hal::StateTransition {
                from: wgpu::BufferUses::COPY_DST,
                to: wgpu::BufferUses::MAP_READ,
            },
        }]);
        let command = encoder.end_encoding().unwrap();
        queue.submit(&[&*command], &[], (&mut *fence, 3)).unwrap();
        assert!(
            device
                .wait(&*fence, 3, Some(Duration::from_secs(10)))
                .unwrap()
        );
        let mapping = device.map_buffer(&*destination, 0..2048).unwrap();
        device.invalidate_mapped_ranges(&*destination, &[0..2048]);
        for row in std::slice::from_raw_parts(mapping.ptr.as_ptr(), 2048).chunks_exact(256) {
            for pixel in row[..32].chunks_exact(4) {
                assert_eq!(pixel, [255, 0, 255, 255]);
            }
        }
        device.unmap_buffer(&*destination);
        encoder.reset_all(vec![command]);
        // Discarding an unsubmitted recording must leave the encoder reusable.
        encoder.begin_encoding(None).unwrap();
        encoder.discard_encoding();
        device.check_if_oom().unwrap();
        drop(encoder);
        device.destroy_texture_view(view);
        device.destroy_texture(texture);
        device.destroy_fence(fence);
        device.destroy_buffer(destination);
        device.destroy_buffer(source);
    }
}

#[test]
#[ignore = "required separately in CI with the isolated Mesa software Vulkan driver"]
fn linux_vulkan_advertised_texture_usages_are_backed_by_native_format_properties() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        use wgpu::TextureFormat as T;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            })
            .await
            .unwrap();
        let mut formats = vec![
            T::R8Unorm,
            T::R8Snorm,
            T::R8Uint,
            T::R8Sint,
            T::R16Uint,
            T::R16Sint,
            T::R16Unorm,
            T::R16Snorm,
            T::R16Float,
            T::Rg8Unorm,
            T::Rg8Snorm,
            T::Rg8Uint,
            T::Rg8Sint,
            T::R32Uint,
            T::R32Sint,
            T::R32Float,
            T::R64Uint,
            T::Rg16Uint,
            T::Rg16Sint,
            T::Rg16Unorm,
            T::Rg16Snorm,
            T::Rg16Float,
            T::Rgba8Unorm,
            T::Rgba8UnormSrgb,
            T::Rgba8Snorm,
            T::Rgba8Uint,
            T::Rgba8Sint,
            T::Bgra8Unorm,
            T::Bgra8UnormSrgb,
            T::Rgb10a2Uint,
            T::Rgb10a2Unorm,
            T::Rg11b10Ufloat,
            T::Rgb9e5Ufloat,
            T::Rg32Uint,
            T::Rg32Sint,
            T::Rg32Float,
            T::Rgba16Uint,
            T::Rgba16Sint,
            T::Rgba16Unorm,
            T::Rgba16Snorm,
            T::Rgba16Float,
            T::Rgba32Uint,
            T::Rgba32Sint,
            T::Rgba32Float,
            T::Stencil8,
            T::Depth16Unorm,
            T::Depth24Plus,
            T::Depth24PlusStencil8,
            T::Depth32Float,
            T::Depth32FloatStencil8,
            T::NV12,
            T::P010,
            T::Bc1RgbaUnorm,
            T::Bc1RgbaUnormSrgb,
            T::Bc2RgbaUnorm,
            T::Bc2RgbaUnormSrgb,
            T::Bc3RgbaUnorm,
            T::Bc3RgbaUnormSrgb,
            T::Bc4RUnorm,
            T::Bc4RSnorm,
            T::Bc5RgUnorm,
            T::Bc5RgSnorm,
            T::Bc6hRgbUfloat,
            T::Bc6hRgbFloat,
            T::Bc7RgbaUnorm,
            T::Bc7RgbaUnormSrgb,
            T::Etc2Rgb8Unorm,
            T::Etc2Rgb8UnormSrgb,
            T::Etc2Rgb8A1Unorm,
            T::Etc2Rgb8A1UnormSrgb,
            T::Etc2Rgba8Unorm,
            T::Etc2Rgba8UnormSrgb,
            T::EacR11Unorm,
            T::EacR11Snorm,
            T::EacRg11Unorm,
            T::EacRg11Snorm,
        ];
        for block in [
            wgpu::AstcBlock::B4x4,
            wgpu::AstcBlock::B5x4,
            wgpu::AstcBlock::B5x5,
            wgpu::AstcBlock::B6x5,
            wgpu::AstcBlock::B6x6,
            wgpu::AstcBlock::B8x5,
            wgpu::AstcBlock::B8x6,
            wgpu::AstcBlock::B8x8,
            wgpu::AstcBlock::B10x5,
            wgpu::AstcBlock::B10x6,
            wgpu::AstcBlock::B10x8,
            wgpu::AstcBlock::B10x10,
            wgpu::AstcBlock::B12x10,
            wgpu::AstcBlock::B12x12,
        ] {
            for channel in [
                wgpu::AstcChannel::Unorm,
                wgpu::AstcChannel::UnormSrgb,
                wgpu::AstcChannel::Hdr,
            ] {
                formats.push(T::Astc { block, channel });
            }
        }
        let native = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }.unwrap();
        for format in formats {
            let raw_format = native.texture_format_as_raw(format);
            let properties = unsafe {
                native
                    .shared_instance()
                    .raw_instance()
                    .get_physical_device_format_properties(native.raw_physical_device(), raw_format)
            };
            let advertised = adapter.get_texture_format_features(format);
            for (usage, required) in [
                (
                    wgpu::TextureUsages::COPY_SRC,
                    ash::vk::FormatFeatureFlags::TRANSFER_SRC,
                ),
                (
                    wgpu::TextureUsages::COPY_DST,
                    ash::vk::FormatFeatureFlags::TRANSFER_DST,
                ),
                (
                    wgpu::TextureUsages::TEXTURE_BINDING,
                    ash::vk::FormatFeatureFlags::SAMPLED_IMAGE,
                ),
                (
                    wgpu::TextureUsages::STORAGE_BINDING,
                    ash::vk::FormatFeatureFlags::STORAGE_IMAGE,
                ),
            ] {
                if advertised.allowed_usages.contains(usage) {
                    assert!(
                        properties.optimal_tiling_features.contains(required),
                        "unsupported {usage:?} advertised for {format:?}"
                    );
                }
            }
            if advertised
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            {
                let required = if format.is_depth_stencil_format() {
                    ash::vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
                } else {
                    ash::vk::FormatFeatureFlags::COLOR_ATTACHMENT
                };
                assert!(
                    properties.optimal_tiling_features.contains(required),
                    "unsupported render attachment advertised for {format:?}"
                );
            }
            if advertised
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE)
            {
                assert!(
                    properties
                        .optimal_tiling_features
                        .contains(ash::vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR),
                    "unsupported filtering advertised for {format:?}"
                );
            }
        }
    });
}

// A library-backend contract, isolated from the application's live renderer.
// This does not enable ray queries in the product or change its feature set.
#[test]
#[ignore = "required separately in CI with the isolated Mesa software Vulkan driver"]
fn linux_vulkan_geometry_build_rebuild_and_masks_match_known_intersections() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        assert!(
            adapter
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        );
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: wgpu::Features::EXPERIMENTAL_RAY_QUERY,
                required_limits: wgpu::Limits::default()
                    .using_minimum_supported_acceleration_structure_values(),
                // SAFETY: explicit opt-in to upstream's experimental API in this
                // offline process only. Geometry, masks, transforms and resources
                // are fixed, valid and retained until each submission retires.
                experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
                ..Default::default()
            })
            .await
            .unwrap();
        let vertices = [-1f32, -1., 0., 1., -1., 0., 0., 1., 0.];
        let bytes = vertices
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Known triangle"),
            contents: &bytes,
            usage: wgpu::BufferUsages::BLAS_INPUT,
        });
        let size = wgpu::BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: 3,
            index_format: None,
            index_count: None,
            flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
        };
        let blas = device.create_blas(
            &wgpu::CreateBlasDescriptor {
                label: None,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                    | wgpu::AccelerationStructureFlags::ALLOW_COMPACTION,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            },
            wgpu::BlasGeometrySizeDescriptors::Triangles {
                descriptors: vec![size.clone()],
            },
        );
        let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: None,
            max_instances: 1,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                r#"
                @group(0) @binding(0) var scene: acceleration_structure;
                @group(0) @binding(1) var<storage, read_write> output: array<u32>;
                @compute @workgroup_size(1)
                fn main(@builtin(global_invocation_id) id: vec3<u32>) {
                    var query: ray_query;
                    rayQueryInitialize(&query, scene, RayDesc(0u, 255u, 0.01, 10.0,
                        vec3<f32>(f32(id.x) * 4.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, -1.0)));
                    while rayQueryProceed(&query) {}
                    let hit = rayQueryGetCommittedIntersection(&query);
                    output[id.x * 4u] = hit.kind;
                    if hit.kind != 0u {
                        output[id.x * 4u + 1u] = hit.instance_custom_data;
                        output[id.x * 4u + 2u] = bitcast<u32>(hit.t);
                        output[id.x * 4u + 3u] = hit.primitive_index;
                    }
                }
            "#
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let output = buffer(
            &device,
            32,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        );
        let staging = buffer(
            &device,
            32,
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let mut compacted = None;
        for (index, (translation, mask, expected)) in [
            (0., 255, [1u32, 7, 0x3f800000, 0, 0, 0, 0, 0]),
            (4., 255, [0, 0, 0, 0, 1, 7, 0x3f800000, 0]),
            (0., 0, [0; 8]),
        ]
        .into_iter()
        .enumerate()
        {
            *tlas.get_mut_single(0).unwrap() = Some(wgpu::TlasInstance::new(
                compacted.as_ref().unwrap_or(&blas),
                [1., 0., 0., translation, 0., 1., 0., 0., 0., 0., 1., 0.],
                7,
                mask,
            ));
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: tlas.as_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: output.as_entire_binding(),
                    },
                ],
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            let builds = if index == 0 {
                vec![wgpu::BlasBuildEntry {
                    blas: &blas,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![
                        wgpu::BlasTriangleGeometry {
                            size: &size,
                            vertex_buffer: &vertices,
                            first_vertex: 0,
                            vertex_stride: 12,
                            index_buffer: None,
                            first_index: None,
                            transform_buffer: None,
                            transform_buffer_offset: None,
                        },
                    ]),
                }]
            } else {
                vec![]
            };
            encoder.build_acceleration_structures(builds.iter(), std::iter::once(&tlas));
            encoder.clear_buffer(&output, 0, None);
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(2, 1, 1);
            }
            encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, 32);
            queue.submit([encoder.finish()]);
            let actual = read(&device, &staging)
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "geometry transform/mask case {index}");
            if index == 0 {
                let (tx, rx) = mpsc::channel();
                blas.prepare_compaction_async(move |result| tx.send(result).unwrap());
                device
                    .poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: Some(Duration::from_secs(10)),
                    })
                    .unwrap();
                rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
                assert!(blas.ready_for_compaction());
                compacted = Some(queue.compact_blas(&blas));
                // Subsequent TLAS builds reference the compacted BLAS and must
                // retain the same exact geometry/visibility results.
            }
        }
    });
}
