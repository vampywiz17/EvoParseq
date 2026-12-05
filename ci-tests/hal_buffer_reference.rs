//! CPU buffer oracle for Vulkan copy/clear contracts. Never a production fallback.
use crate::*;
use core::num::NonZeroU64;

#[test]
fn evoparseq_contract_cpu_reference_requires_explicit_opt_in_and_preserves_deferred_copy_clear() {
    unsafe {
        let mut descriptor = InstanceDescriptor {
            name: "isolated CPU reference",
            flags: wgt::InstanceFlags::empty(),
            memory_budget_thresholds: Default::default(),
            backend_options: Default::default(),
        };
        assert!(
            <noop::Context as Instance>::init(&descriptor).is_err(),
            "the CPU backend must never become an implicit fallback"
        );
        descriptor.backend_options.noop.enable = true;
        let instance = <noop::Context as Instance>::init(&descriptor).unwrap();
        let dynamic: &dyn DynInstance = &instance;
        let mut adapters = dynamic.enumerate_adapters(None);
        assert_eq!(adapters.len(), 1);
        let exposed = adapters.pop().unwrap();
        assert_eq!(exposed.backend(), wgt::Backend::Noop);
        assert_eq!(exposed.info.device_type, wgt::DeviceType::Cpu);
        let opened = exposed
            .adapter
            .open(
                wgt::Features::empty(),
                &wgt::Limits::downlevel_defaults(),
                &wgt::MemoryHints::MemoryUsage,
            )
            .unwrap();
        let device = &opened.device;
        let queue = &opened.queue;
        let source = device
            .create_buffer(&BufferDescriptor {
                label: None,
                size: 256,
                usage: wgt::BufferUses::MAP_WRITE | wgt::BufferUses::COPY_SRC,
                memory_flags: MemoryFlags::empty(),
            })
            .unwrap();
        let target = device
            .create_buffer(&BufferDescriptor {
                label: None,
                size: 256,
                usage: wgt::BufferUses::MAP_READ | wgt::BufferUses::COPY_DST,
                memory_flags: MemoryFlags::empty(),
            })
            .unwrap();
        assert!(source.as_any().is::<noop::Buffer>());
        let expected: Vec<u8> = (0..256).map(|i| ((i * 17 + 5) % 256) as u8).collect();
        let mapping = device.map_buffer(&*source, 0..256).unwrap();
        assert!(mapping.is_coherent);
        core::ptr::copy_nonoverlapping(expected.as_ptr(), mapping.ptr.as_ptr(), 256);
        device.flush_mapped_ranges(&*source, &[0..256]);
        device.unmap_buffer(&*source);
        let mut fence = device.create_fence().unwrap();
        assert_eq!(device.get_fence_value(&*fence).unwrap(), 0);
        let mut encoder = device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: None,
                queue: &**queue,
            })
            .unwrap();
        encoder.begin_encoding(None).unwrap();
        encoder.transition_buffers(&[
            BufferBarrier {
                buffer: &*source,
                usage: StateTransition {
                    from: wgt::BufferUses::MAP_WRITE,
                    to: wgt::BufferUses::COPY_SRC,
                },
            },
            BufferBarrier {
                buffer: &*target,
                usage: StateTransition {
                    from: wgt::BufferUses::MAP_READ,
                    to: wgt::BufferUses::COPY_DST,
                },
            },
        ]);
        encoder.copy_buffer_to_buffer(
            &*source,
            &*target,
            &[
                BufferCopy {
                    src_offset: 0,
                    dst_offset: 32,
                    size: NonZeroU64::new(16).unwrap(),
                },
                BufferCopy {
                    src_offset: 32,
                    dst_offset: 128,
                    size: NonZeroU64::new(32).unwrap(),
                },
            ],
        );
        encoder.transition_buffers(&[BufferBarrier {
            buffer: &*target,
            usage: StateTransition {
                from: wgt::BufferUses::COPY_DST,
                to: wgt::BufferUses::MAP_READ,
            },
        }]);
        let command = encoder.end_encoding().unwrap();
        // Recording must not mutate bytes. No commands are in flight yet.
        let mapping = device.map_buffer(&*target, 0..256).unwrap();
        assert_eq!(
            core::slice::from_raw_parts(mapping.ptr.as_ptr(), 256),
            [0; 256]
        );
        device.unmap_buffer(&*target);
        queue.submit(&[&*command], &[], (&mut *fence, 1)).unwrap();
        assert!(device.wait(&*fence, 1, None).unwrap());
        assert_eq!(device.get_fence_value(&*fence).unwrap(), 1);
        let mut copied = vec![0; 256];
        copied[32..48].copy_from_slice(&expected[..16]);
        copied[128..160].copy_from_slice(&expected[32..64]);
        let mapping = device.map_buffer(&*target, 0..256).unwrap();
        device.invalidate_mapped_ranges(&*target, &[0..256]);
        assert_eq!(
            core::slice::from_raw_parts(mapping.ptr.as_ptr(), 256),
            copied
        );
        device.unmap_buffer(&*target);
        encoder.reset_all(vec![command]);
        encoder.begin_encoding(None).unwrap();
        encoder.clear_buffer(&*target, 0..256);
        encoder.discard_encoding();
        let mapping = device.map_buffer(&*target, 0..256).unwrap();
        assert_eq!(
            core::slice::from_raw_parts(mapping.ptr.as_ptr(), 256),
            copied
        );
        device.unmap_buffer(&*target);
        encoder.begin_encoding(None).unwrap();
        encoder.transition_buffers(&[BufferBarrier {
            buffer: &*target,
            usage: StateTransition {
                from: wgt::BufferUses::MAP_READ,
                to: wgt::BufferUses::COPY_DST,
            },
        }]);
        encoder.clear_buffer(&*target, 136..144);
        encoder.transition_buffers(&[BufferBarrier {
            buffer: &*target,
            usage: StateTransition {
                from: wgt::BufferUses::COPY_DST,
                to: wgt::BufferUses::MAP_READ,
            },
        }]);
        let command = encoder.end_encoding().unwrap();
        queue.submit(&[&*command], &[], (&mut *fence, 2)).unwrap();
        assert!(device.wait(&*fence, 2, None).unwrap());
        assert_eq!(device.get_fence_value(&*fence).unwrap(), 2);
        copied[136..144].fill(0);
        let mapping = device.map_buffer(&*target, 0..256).unwrap();
        assert_eq!(
            core::slice::from_raw_parts(mapping.ptr.as_ptr(), 256),
            copied
        );
        device.unmap_buffer(&*target);
        encoder.reset_all(vec![command]);
        device.check_if_oom().unwrap();
        drop(encoder);
        device.destroy_fence(fence);
        device.destroy_buffer(target);
        device.destroy_buffer(source);
    }
}
