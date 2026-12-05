//! Disposable Wayland + software Vulkan lifecycle. Generated clear colors only.
use std::{sync::Arc, time::Duration};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    platform::wayland::EventLoopBuilderExtWayland,
    window::{Window, WindowId},
};

struct Graphics {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    window: Arc<Window>,
    config: wgpu::SurfaceConfiguration,
    modes: Vec<wgpu::PresentMode>,
    _instance: wgpu::Instance,
}
#[derive(Default)]
struct Fixture {
    graphics: Option<Graphics>,
    frames: usize,
    resized: bool,
    attempts: usize,
}
impl ApplicationHandler for Fixture {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.graphics.is_some() {
            return;
        }
        let window = Arc::new(
            events
                .create_window(
                    Window::default_attributes()
                        .with_title("EvoParseq synthetic Vulkan surface")
                        .with_inner_size(winit::dpi::PhysicalSize::new(320, 180))
                        .with_decorations(false),
                )
                .unwrap(),
        );
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let surface = instance.create_surface(window.clone()).unwrap();
        let (device, queue, config, modes) =
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                let adapter = instance
                    .request_adapter(&wgpu::RequestAdapterOptions {
                        force_fallback_adapter: true,
                        compatible_surface: Some(&surface),
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                assert_eq!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
                let caps = surface.get_capabilities(&adapter);
                assert!(!caps.formats.is_empty());
                let modes = [
                    wgpu::PresentMode::Fifo,
                    wgpu::PresentMode::Mailbox,
                    wgpu::PresentMode::Immediate,
                ]
                .into_iter()
                .filter(|mode| caps.present_modes.contains(mode))
                .collect::<Vec<_>>();
                assert!(!modes.is_empty());
                let (device, queue) = adapter.request_device(&Default::default()).await.unwrap();
                let size = window.inner_size();
                let mut config = surface
                    .get_default_config(&adapter, size.width.max(1), size.height.max(1))
                    .unwrap();
                config.present_mode = modes[0];
                config.desired_maximum_frame_latency = 2;
                surface.configure(&device, &config);
                (device, queue, config, modes)
            });
        window.request_redraw();
        self.graphics = Some(Graphics {
            surface,
            device,
            queue,
            window,
            config,
            modes,
            _instance: instance,
        });
    }
    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(g) = self.graphics.as_mut() else {
            return;
        };
        match event {
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                if (size.width, size.height) != (g.config.width, g.config.height) {
                    g.config.width = size.width;
                    g.config.height = size.height;
                    g.surface.configure(&g.device, &g.config);
                }
                g.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                self.attempts += 1;
                assert!(
                    self.attempts <= 24,
                    "surface did not complete resize/presentation: frames={}, resized={}",
                    self.frames,
                    self.resized
                );
                let frame = match g.surface.get_current_texture() {
                    Ok(frame) => frame,
                    Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                        g.surface.configure(&g.device, &g.config);
                        g.window.request_redraw();
                        return;
                    }
                    Err(error) => panic!("synthetic surface acquisition failed: {error}"),
                };
                assert_eq!(frame.texture.width(), g.config.width);
                assert_eq!(frame.texture.height(), g.config.height);
                assert_eq!(frame.texture.format(), g.config.format);
                self.resized |= (frame.texture.width(), frame.texture.height()) == (480, 270);
                let view = frame.texture.create_view(&Default::default());
                let mut encoder = g.device.create_command_encoder(&Default::default());
                {
                    let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Synthetic surface clear"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 0.25,
                                    g: 0.5,
                                    b: 0.75,
                                    a: 1.,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                }
                g.queue.submit([encoder.finish()]);
                g.window.pre_present_notify();
                frame.present();
                g.device
                    .poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: Some(Duration::from_secs(10)),
                    })
                    .unwrap();
                drop(view);
                self.frames += 1;
                if self.frames == 1 {
                    // Wayland compositor window-size requests are advisory. Verify
                    // the explicit Vulkan swapchain extent contract instead.
                    g.config.width = 480;
                    g.config.height = 270;
                    g.surface.configure(&g.device, &g.config);
                }
                if self.frames >= 6 && self.resized {
                    events.exit();
                    return;
                }
                let mode = g.modes[self.frames % g.modes.len()];
                if mode != g.config.present_mode {
                    g.config.present_mode = mode;
                    g.surface.configure(&g.device, &g.config);
                }
                g.window.request_redraw();
            }
            WindowEvent::CloseRequested => {
                panic!("synthetic surface was closed before lifecycle checks completed")
            }
            _ => {}
        }
    }
}

#[test]
#[ignore = "required separately in CI with the disposable compositor and software Vulkan"]
fn linux_wayland_vulkan_acquire_present_resize_and_retirement_use_supported_lifetimes() {
    let mut builder = EventLoop::builder();
    builder.with_any_thread(true).with_wayland();
    let events = builder.build().unwrap();
    let mut fixture = Fixture::default();
    events.run_app(&mut fixture).unwrap();
    assert!(fixture.frames >= 6);
    assert!(fixture.resized);
    // Dropping the surface releases its retained native window only after all
    // acquired frames have been submitted, presented and retired by the API.
    drop(fixture.graphics.take());
}
