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
        let (device, queue) = adapter.request_device(&Default::default()).await.unwrap();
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
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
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
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: storage.as_entire_binding(),
            }],
        });
        for indirect_dispatch in [false, true] {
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
            for indirect_draw in [false,true] {
                let mut encoder = device.create_command_encoder(&Default::default());
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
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
                    if indirect_draw { pass.draw_indexed_indirect(&indirect,0); } else { pass.draw_indexed(0..3,0,0..1); }
                }
                encoder.copy_texture_to_buffer(output.as_image_copy(),wgpu::TexelCopyBufferInfo { buffer: &readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: None } },size);
                queue.submit([encoder.finish()]);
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
