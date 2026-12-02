//! Actual Vulkan Video decoder + production presentation pipeline, when the
//! machine advertises the required decode extension. Mesa's renderer-only test
//! remains required separately; absent decode hardware is reported explicitly.
use super::*;
use ash::vk;
use std::{ffi::CStr, time::Duration};

#[test]
fn linux_known_hevc_clips_use_the_actual_decoder_and_shared_pixel_reference() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let native =
            unsafe { instance.as_hal::<wgpu::hal::api::Vulkan>() }.expect("Vulkan instance");
        let capable = instance
            .enumerate_adapters(wgpu::Backends::VULKAN)
            .into_iter()
            .any(|adapter| {
                let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }.unwrap();
                let extensions = unsafe {
                    native
                        .shared_instance()
                        .raw_instance()
                        .enumerate_device_extension_properties(hal.raw_physical_device())
                }
                .expect("native extension query");
                [
                    ash::khr::video_queue::NAME,
                    ash::khr::video_decode_queue::NAME,
                    ash::khr::video_decode_h264::NAME,
                ]
                .iter()
                .all(|required| {
                    extensions
                        .iter()
                        .any(|e| unsafe { CStr::from_ptr(e.extension_name.as_ptr()) } == *required)
                })
            });
        drop(native);
        if !capable {
            eprintln!(
                "UNSUPPORTED: this machine does not advertise the required Vulkan Video baseline"
            );
            return;
        }
        // Once the device advertises the baseline, setup errors are failures.
        let (_, context) = create(&instance, None).expect("advertised Vulkan Video device");
        for clip in crate::video_clips::CLIPS {
            if !context.hevc
                || (clip.ten_bit && !context.hevc10)
                || (clip.full_chroma && !context.formats.full_chroma(clip.ten_bit))
            {
                eprintln!("UNSUPPORTED decoded reference {}", clip.name);
                continue;
            }
            let mut decoder = Decoder::new(context.clone(), wgpu::TextureFormat::Rgba8Unorm);
            for (index, unit) in clip.units().unwrap().into_iter().enumerate() {
                decoder
                    .submit_oriented(unit, crate::video_stream::Codec::Hevc, 0)
                    .expect("actual reference decode");
                decoder
                    .session
                    .as_mut()
                    .expect("decoded session")
                    .finish()
                    .expect("native reference completion");
                decoder.available().unwrap();
                let frame = decoder
                    .frame
                    .as_ref()
                    .expect("actual decoded frame")
                    .clone();
                let report = capture(&context, &frame, clip, index).await;
                assert_eq!(
                    report.mismatches, 0,
                    "{} frame {index}: {report:?}",
                    clip.name
                );
                eprintln!("decoded reference {} frame {index}: {report:?}", clip.name);
            }
            assert_eq!(decoder.decoded, 3);
        }
    });
}

async fn capture(
    context: &Arc<Context>,
    frame: &Arc<Frame>,
    clip: crate::video_clips::Clip,
    index: usize,
) -> crate::video_reference::Comparison {
    let size = wgpu::Extent3d {
        width: clip.width,
        height: clip.height,
        depth_or_array_layers: 1,
    };
    let output = context.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Offline decoded reference"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = output.create_view(&Default::default());
    let pitch = (clip.width * 4).div_ceil(256) * 256;
    let buffer = context.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Offline synthetic readback"),
        size: u64::from(pitch) * u64::from(clip.height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = context.device.create_command_encoder(&Default::default());
    if let Some(sync) = &frame.sync {
        sync.prepare_submit(frame.surface);
    }
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&frame.pipeline);
        pass.set_bind_group(0, &frame.bindings, &[]);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        size,
    );
    if let Some(sync) = &frame.sync {
        sync.before_submit(&context.queue);
    }
    context.queue.submit([encoder.finish()]);
    if let Some(sync) = &frame.sync {
        sync.after_submit();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    context
        .device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    let pixels = buffer.slice(..).get_mapped_range();
    let report = clip
        .check(index, |x, y| {
            pixels
                .get(y * pitch as usize + x * 4..)?
                .get(..4)?
                .try_into()
                .ok()
        })
        .unwrap();
    drop(pixels);
    buffer.unmap();
    report
}
