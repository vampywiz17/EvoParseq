//! Adapter shared by the Wayland and Android session loops.
use crate::{
    audio_stream::DecodedPcm,
    desktop_input::{Action, Engine, Event},
    interop_session::{self, Stream},
    video_stream::PacketInfo,
};
use anyhow::Result;
use evoparseq_host_interop::{
    AudioCodec, ClientControl, Input, InputBatch, Keyboard, Output, Sink, VideoConfig,
};
use std::time::{Duration, Instant};

pub trait Platform {
    fn stage(&mut self, _stage: &'static str) {}
    fn outputs(&mut self, _outputs: &[Output]) {}
    fn stream_request_sent(&mut self, _output: u32, _config: VideoConfig) {}
    fn video(&mut self, encoded: &[u8], info: PacketInfo) -> Result<()>;
    fn reset_video(&mut self);
    fn display_command(&mut self) -> Option<evoparseq_host_interop::DisplayCommand> {
        None
    }
    fn secondary_video(&mut self, _output: u32, _encoded: &[u8], _reset: bool) {}
    fn secondary_lost(&mut self, _output: u32) {}
    fn secondary_cursor_mode(&mut self, _output: u32, _relative: bool, _visible: bool) {}
    fn take_recovery(&mut self) -> bool;
    fn poll(
        &mut self,
        session: &mut State,
        output: Option<u32>,
        input: &mut InputBatch,
        controls: &mut Vec<ClientControl>,
    ) -> Result<bool>;
    fn cursor_mode(&mut self, relative: bool, visible: bool);
    fn cursor_image(&mut self, _image: evoparseq_host_interop::CursorImage<'_>) {}
    fn clipboard(&mut self, _text: &str) {}
    fn control_sent(&mut self, _control: &ClientControl, _sent: bool) {}
    fn peer_state(&mut self, _local_id: u32, _state: evoparseq_host_interop::PeerState) {}
}

pub struct State {
    pub stream: Stream,
    pub received: u64,
    pub sent: u64,
    pub rtt: Option<Duration>,
    pub fec: Option<evoparseq_host_interop::FecDelivery>,
    pub audio_bytes: u64,
    pub routing: interop_session::RouteState,
    /// Selected virtual USB devices, independent of the normal Parsec LOWLAT profile.
    pub hid_devices: (bool, bool),
}

pub struct Client<P> {
    pub platform: P,
    state: State,
    pcm: DecodedPcm,
    raw_audio: bool,
    display_layout: evoparseq_host_interop::display_layout::DisplayLayout,
}

impl<P: Platform> Client<P> {
    pub fn new(
        platform: P,
        config: VideoConfig,
        pcm: DecodedPcm,
        raw_audio: bool,
        display_layout: evoparseq_host_interop::display_layout::DisplayLayout,
    ) -> Self {
        Self {
            platform,
            pcm,
            raw_audio,
            display_layout,
            state: State {
                stream: Stream::new(config),
                received: 0,
                sent: 0,
                rtt: None,
                fec: None,
                audio_bytes: 0,
                routing: Default::default(),
                hid_devices: (false, false),
            },
        }
    }

    /// Opt in to the shared Phaze virtual USB state machine for this session.
    pub fn with_hid_devices(mut self, devices: (bool, bool)) -> Self {
        self.state.hid_devices = devices;
        self
    }

    pub async fn connect<F, Fut>(
        &mut self,
        token: &str,
        peer: &str,
        mode: evoparseq_host_interop::route::Mode,
        resolve: F,
        roots: impl Fn() -> Vec<Vec<u8>>,
    ) -> Result<()>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<
            Output = Result<Vec<webrtc::ice_transport::ice_server::RTCIceServer>>,
        >,
    {
        self.state.routing = Default::default();
        self.state.fec = None;
        let remote = evoparseq_host_interop::Session::from_token(token)?;
        interop_session::connect_route(
            &remote,
            peer,
            self,
            mode,
            resolve,
            roots,
            |client, name, allocated| {
                client.state.routing.select(name, allocated);
            },
        )
        .await
    }
}

impl<P: Platform> Sink for Client<P> {
    fn usb_hid_devices(&self) -> (bool, bool) {
        self.state.hid_devices
    }

    fn raw_audio(&self) -> bool {
        self.raw_audio
    }
    fn display_layout(&self) -> evoparseq_host_interop::display_layout::DisplayLayout {
        self.display_layout
    }
    fn fec_delivery(&mut self, delivery: evoparseq_host_interop::FecDelivery) {
        self.state.fec = Some(delivery);
    }
    fn network_event(&mut self, event: &evoparseq_host_interop::NetworkEvent) {
        crate::interop_session::log_network_event(event);
    }
    fn display_refresh_diagnostic(
        &mut self,
        event: &evoparseq_host_interop::display_refresh::Diagnostic<'_>,
    ) {
        interop_session::log_display_refresh(event);
    }
    fn video_config(&self) -> VideoConfig {
        self.state.stream.config()
    }
    fn stream_request(&mut self) -> Option<(u32, VideoConfig)> {
        self.state.stream.take_request()
    }
    fn take_video_recovery(&mut self) -> bool {
        self.platform.take_recovery()
    }
    fn stream_request_sent(&mut self, output: u32, config: VideoConfig) {
        self.state.stream.request_sent(output, config);
        self.platform.stream_request_sent(output, config);
    }
    fn bandwidth_feedback_started(&mut self, lower_rate: f64, upper_rate: f64) {
        interop_session::log_bandwidth_feedback(lower_rate, upper_rate);
    }
    fn stage(&mut self, stage: &'static str) {
        self.state.routing.stage(stage);
        self.platform.stage(stage);
    }
    fn outputs(&mut self, outputs: &[Output]) {
        self.platform.outputs(outputs);
    }
    fn display_video_header_observed(&mut self, output: u32, match_mask: u8) {
        interop_session::log_display_video_header(output, match_mask);
    }

    fn parallel_display_probe(&mut self, status: &'static str) {
        crate::interop_session::log_parallel_display_probe(status);
    }

    fn video(&mut self, encoded: &[u8], reset: bool) -> Result<()> {
        if reset {
            self.platform.reset_video();
        }
        if let Some(info) = self.state.stream.inspect(encoded, reset) {
            self.platform.video(encoded, info)?;
        }
        Ok(())
    }
    fn display_command(&mut self) -> Option<evoparseq_host_interop::DisplayCommand> {
        self.platform.display_command()
    }
    fn secondary_video(&mut self, output: u32, encoded: &[u8], reset: bool) {
        self.platform.secondary_video(output, encoded, reset);
    }
    fn secondary_cursor_mode(&mut self, output: u32, relative: bool, visible: bool) {
        self.platform
            .secondary_cursor_mode(output, relative, visible);
    }

    fn secondary_lost(&mut self, output: u32) {
        self.platform.secondary_lost(output);
    }
    fn audio(&mut self, pcm: &[i16], codec: AudioCodec, payload_bytes: usize) -> Result<()> {
        self.state.audio_bytes = self.state.audio_bytes.saturating_add(payload_bytes as u64);
        self.pcm.submit(pcm, codec.label());
        Ok(())
    }
    fn traffic(&mut self, received: u64, sent: u64) {
        self.state.received = received;
        self.state.sent = sent;
    }
    fn rtt(&mut self, elapsed: Option<Duration>) {
        self.state.rtt = elapsed;
    }
    fn poll(
        &mut self,
        output: Option<u32>,
        input: &mut InputBatch,
        controls: &mut Vec<ClientControl>,
    ) -> Result<bool> {
        self.platform.poll(&mut self.state, output, input, controls)
    }
    fn cursor_mode(&mut self, relative: bool, visible: bool) {
        self.platform.cursor_mode(relative, visible);
    }
    fn cursor_image(&mut self, image: evoparseq_host_interop::CursorImage<'_>) {
        self.platform.cursor_image(image);
    }
    fn clipboard_text(&mut self, text: &str) {
        self.platform.clipboard(text);
    }
    fn control_sent(&mut self, control: &ClientControl, sent: bool) {
        self.platform.control_sent(control, sent);
    }
    fn peer_state(&mut self, local_id: u32, state: evoparseq_host_interop::PeerState) {
        self.platform.peer_state(local_id, state);
    }
}

#[derive(Default)]
pub struct DesktopInput {
    pub engine: Engine,
    keys: Keyboard,
}

impl DesktopInput {
    pub fn cursor_mode(&mut self, relative: bool, visible: bool) {
        self.engine.pointer_mode(relative, !visible);
    }

    pub fn event(
        &mut self,
        event: Event,
        size: (u32, u32),
        input: &mut impl Extend<Input>,
    ) -> Result<()> {
        self.engine.geometry(size);
        let keys = &mut self.keys;
        self.engine.event_action(event, Instant::now(), |action| {
            translate(action, keys, size, input);
            Ok(())
        })
    }

    #[cfg(target_os = "android")]
    pub fn tick(&mut self, size: (u32, u32), input: &mut InputBatch) -> Result<()> {
        let keys = &mut self.keys;
        self.engine.tick_action(Instant::now(), |action| {
            translate(action, keys, size, input);
            Ok(())
        })
    }
}

fn translate(
    action: Action,
    keys: &mut Keyboard,
    size: (u32, u32),
    commands: &mut impl Extend<Input>,
) {
    match action {
        Action::Key(usage, mods, down) => commands.extend(keys.key(usage as u16, mods, down)),
        Action::Motion(x, y, true) => commands.extend([Input::Motion {
            x,
            y,
            relative: true,
        }]),
        Action::Motion(x, y, false) => commands.extend([Input::Motion {
            x: interop_session::normalized_axis(i64::from(x), size.0),
            y: interop_session::normalized_axis(i64::from(y), size.1),
            relative: false,
        }]),
        Action::Button(button, down, x, y) => commands.extend([Input::Button {
            button: button as u8,
            down,
            x,
            y,
        }]),
        Action::Scroll(x, y) => commands.extend([Input::Scroll {
            x,
            y: y.saturating_neg(),
        }]),
        Action::Release => {
            keys.reset();
            commands.extend([Input::Release]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shared_client_preserves_input_and_routes_only_after_authentication() {
        #[derive(Default)]
        struct Offline {
            cursor: Option<Vec<u8>>,
        }
        impl Platform for Offline {
            fn video(&mut self, _: &[u8], _: PacketInfo) -> Result<()> {
                Ok(())
            }
            fn reset_video(&mut self) {}
            fn take_recovery(&mut self) -> bool {
                false
            }
            fn poll(
                &mut self,
                _: &mut State,
                _: Option<u32>,
                _: &mut InputBatch,
                _: &mut Vec<ClientControl>,
            ) -> Result<bool> {
                Ok(false)
            }
            fn cursor_mode(&mut self, _: bool, _: bool) {}
            fn cursor_image(&mut self, image: evoparseq_host_interop::CursorImage<'_>) {
                assert_eq!(image.size, (1, 1));
                assert_eq!(image.hotspot, (0, 0));
                assert_eq!(image.format, evoparseq_host_interop::CursorFormat::Rgba);
                self.cursor = Some(image.bytes.to_vec());
            }
        }
        for devices in [(false, false), (true, false), (false, true), (true, true)] {
            let pcm = DecodedPcm::stereo(50);
            let receiver = pcm.receiver();
            let mut client = Client::new(
                Offline::default(),
                VideoConfig::default(),
                pcm,
                false,
                Default::default(),
            )
            .with_hid_devices(devices);
            assert_eq!(Sink::usb_hid_devices(&client), devices);
            Sink::audio(&mut client, &[42, -42, 73, -73], AudioCodec::Pcm, 4).unwrap();
            let handoff = receiver.take_native_pcm().unwrap();
            assert_eq!(handoff.pcm, [42, -42, 73, -73]);
            assert!(receiver.take_native_pcm().is_none());
            Sink::cursor_image(
                &mut client,
                evoparseq_host_interop::CursorImage {
                    format: evoparseq_host_interop::CursorFormat::Rgba,
                    size: (1, 1),
                    hotspot: (0, 0),
                    bytes: &[1, 2, 3, 255],
                },
            );
            assert_eq!(client.platform.cursor, Some(vec![1, 2, 3, 255]));
            let delivery = evoparseq_host_interop::FecDelivery {
                recovered: 7,
                ..Default::default()
            };
            Sink::fec_delivery(&mut client, delivery);
            assert_eq!(client.state.fec, Some(delivery));
            let before = client.state.stream.config();
            Sink::display_refresh_diagnostic(
                &mut client,
                &evoparseq_host_interop::display_refresh::Diagnostic::Requested {
                    slot: 1,
                    descriptor_id: 0x4556_5032,
                    size: [1920, 1200],
                    physical_size: [60, 1],
                    fields: evoparseq_host_interop::display_refresh::Fields {
                        refresh_scaled: 1_200_000,
                        native_refresh_scaled: 1_200_000,
                    },
                    intended_hz: 120,
                    probe_override: true,
                },
            );
            assert_eq!(
                client.state.stream.config(),
                before,
                "display diagnostics must not change encoder requests"
            );
            use evoparseq_host_interop::route::Mode;
            assert_eq!(client.state.routing.route(), "Unknown");
            for mode in [Mode::Automatic, Mode::DirectOnly] {
                assert!(client
                    .connect(
                        "offline-fixture",
                        "",
                        mode,
                        || async { panic!("direct validation cannot provision TURN") },
                        Vec::new
                    )
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("Invalid Phaze host"));
                assert_eq!(client.state.routing.route(), "Unknown");
            }
            assert!(client
                .connect(
                    "offline-fixture",
                    "",
                    Mode::ForceRelay,
                    || async { Ok(Vec::new()) },
                    Vec::new
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("No configured TURN server"));
            client.state.routing.select("direct UDP", false);
            Sink::stage(&mut client, "dtls_authenticated");
            assert_eq!(client.state.routing.route(), "Direct");
            client.state.routing.select("TURN / TLS", true);
            Sink::stage(&mut client, "dtls_authenticated");
            assert_eq!(client.state.routing.route(), "TURN");
        }
    }

    #[test]
    fn linux_phaze_host_mode_switches_captured_motion_and_preserves_focus_release() -> Result<()> {
        let mut desktop = DesktopInput::default();
        let size = (101, 101);
        let mut commands = Vec::new();
        desktop.event(Event::Focus(true), size, &mut commands)?;
        let pointer = crate::desktop_input::Pointer {
            x: -3.,
            y: 4.,
            relative: true,
            moved: true,
            viewport: size,
            buttons: 0,
            wheel: (0, 0),
        };
        desktop.cursor_mode(true, true);
        desktop.event(Event::Pointer(pointer), size, &mut commands)?;
        assert_eq!(
            commands,
            [Input::Motion {
                x: -3,
                y: 4,
                relative: true
            }]
        );

        desktop.cursor_mode(false, false);
        commands.clear();
        desktop.event(Event::Pointer(pointer), size, &mut commands)?;
        assert!(matches!(
            commands.as_slice(),
            [Input::Motion {
                relative: false,
                ..
            }]
        ));
        desktop.event(Event::Focus(false), size, &mut commands)?;
        assert_eq!(commands.last(), Some(&Input::Release));
        Ok(())
    }

    #[test]
    fn linux_phaze_physical_buttons_keep_their_coordinates_without_extra_motion() -> Result<()> {
        let mut desktop = DesktopInput::default();
        let mut commands = Vec::new();
        let size = (101, 101);
        desktop.event(Event::Focus(true), size, &mut commands)?;
        for (mask, button) in [(2, 2), (4, 3)] {
            commands.clear();
            let pointer = crate::desktop_input::Pointer {
                x: 50.,
                y: 25.,
                relative: false,
                moved: true,
                viewport: size,
                buttons: 0,
                wheel: (0, 0),
            };
            desktop.event(Event::Pointer(pointer), size, &mut commands)?;
            commands.clear();
            desktop.event(
                Event::Pointer(crate::desktop_input::Pointer {
                    buttons: mask,
                    moved: false,
                    ..pointer
                }),
                size,
                &mut commands,
            )?;
            desktop.event(
                Event::Pointer(crate::desktop_input::Pointer {
                    moved: false,
                    ..pointer
                }),
                size,
                &mut commands,
            )?;
            assert_eq!(
                commands,
                [
                    Input::Button {
                        button,
                        x: 50,
                        y: 25,
                        down: true
                    },
                    Input::Button {
                        button,
                        x: 50,
                        y: 25,
                        down: false
                    },
                ]
            );
        }
        Ok(())
    }
}
