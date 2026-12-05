//! Headless desktop contracts: real widgets and models, synthetic channel replies.
use super::*;
use std::sync::{Arc, mpsc};

fn fixture(run: impl FnOnce(&mut Desktop, &egui::Context)) {
    let ctx = egui::Context::default();
    let (commands, _receive) = mpsc::channel();
    let (_send, replies) = mpsc::channel();
    let path = std::env::temp_dir().join(format!(
        "evoparseq-ui-contract-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let settings = crate::connection_settings::Manager::open(path.clone());
    let mut app = Desktop {
        commands,
        replies,
        settings,
        remember_login: false,
        service: crate::account::Service::Parsec,
        email: String::new(),
        password: Default::default(),
        tfa: Default::default(),
        picker: Default::default(),
        peer: String::new(),
        transport: crate::connection::Mode::WebRtc,
        logo: ctx.load_texture(
            "synthetic-logo",
            egui::ColorImage::filled([1, 1], egui::Color32::WHITE),
            Default::default(),
        ),
        desktop_input: crate::desktop_linux::DesktopInput::new(Arc::new(Default::default())),
        shortcuts: None,
        drag: None,
        signed_in: false,
        busy: false,
        status_text: crate::app_style::LOGIN_NOTICE,
        error: None,
        show_video: true,
        ui_state: Default::default(),
        badge: Default::default(),
        fitted_stream: None,
        video_context: None,
        video_gpus: Vec::new(),
        video_error: None,
        output_format: wgpu::TextureFormat::Bgra8Unorm,
        decoder: None,
        playback: None,
        telemetry: None,
        metrics: Default::default(),
        screens: Default::default(),
    };
    run(&mut app, &ctx);
    assert!(
        !path.exists(),
        "drawing or consuming a synthetic reply must not persist settings"
    );
}
fn render(app: &mut Desktop, ctx: &egui::Context) -> Vec<String> {
    fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().into()),
            egui::Shape::Vec(children) => {
                for child in children {
                    collect(child, out)
                }
            }
            _ => {}
        }
    }
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200., 2100.),
            )),
            ..Default::default()
        },
        |ctx| {
            app.menu_bar(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                if app.ui_state.stats {
                    app.statistics_contents(ui);
                } else {
                    app.settings(ui);
                }
            });
        },
    );
    let mut text = Vec::new();
    for shape in output.shapes {
        collect(&shape.shape, &mut text);
    }
    text
}

#[test]
fn linux_settings_all_service_tabs_use_canonical_text_without_mutating_saved_options() {
    fixture(|app, ctx| {
        let saved = serde_json::to_value(app.settings.view().0).unwrap();
        for service in [
            crate::account::Service::Parsec,
            crate::account::Service::Phaze,
        ] {
            app.service = service;
            for provider in ["custom", "cloudflare"] {
                for tab in 0..4 {
                    app.ui_state.tab = tab;
                    let mut values = app.settings.view().0;
                    values.provider = provider.into();
                    app.ui_state.network = Some(crate::network_settings::Draft::new(values));
                    let _ = render(app, ctx);
                    let text = render(app, ctx);
                    assert!(
                        text.iter().any(|text| text.contains(s::TITLE)),
                        "missing canonical Settings title, tab={tab}"
                    );
                    for caption in crate::app_style::SETTINGS_TABS {
                        assert!(
                            text.iter().any(|text| text.contains(caption)),
                            "missing canonical tab {caption}"
                        );
                    }
                    assert_eq!(
                        serde_json::to_value(app.settings.view().0).unwrap(),
                        saved,
                        "rendering must not commit a draft"
                    );
                    assert!(
                        app.ui_state.saving.is_none(),
                        "rendering must not start a keyring worker"
                    );
                    assert!(app.ui_state.network.as_ref().unwrap().password.is_empty());
                    assert!(app.ui_state.network.as_ref().unwrap().token.is_empty());
                }
            }
        }
    });
}

#[test]
fn linux_settings_pending_success_error_and_disconnected_workers_have_truthful_feedback() {
    fixture(|app, ctx| {
        let (send, recv) = mpsc::channel();
        app.ui_state.saving = Some(recv);
        let _ = render(app, ctx);
        assert!(app.ui_state.saving.is_some());
        send.send((
            crate::network_settings::Draft::new(app.settings.view().0),
            Ok(()),
        ))
        .unwrap();
        let _ = render(app, ctx);
        assert!(app.ui_state.saving.is_none());
        assert_eq!(app.ui_state.feedback, crate::network_settings::SAVED);
        let (send, recv) = mpsc::channel();
        app.ui_state.saving = Some(recv);
        app.ui_state.gpu_changed = true;
        send.send((
            crate::network_settings::Draft::new(app.settings.view().0),
            Ok(()),
        ))
        .unwrap();
        let _ = render(app, ctx);
        assert!(app.ui_state.feedback.contains("Restart EvoParseq"));
        let (send, recv) = mpsc::channel();
        app.ui_state.saving = Some(recv);
        send.send((
            crate::network_settings::Draft::new(app.settings.view().0),
            Err("Synthetic storage failure".into()),
        ))
        .unwrap();
        let _ = render(app, ctx);
        assert_eq!(app.ui_state.feedback, "Synthetic storage failure");
        let (send, recv) = mpsc::channel();
        app.ui_state.saving = Some(recv);
        drop(send);
        let _ = render(app, ctx);
        assert!(app.ui_state.saving.is_none());
        assert_eq!(app.ui_state.feedback, "Settings worker is unavailable.");
    });
}

#[test]
fn linux_open_settings_releases_active_stream_input_and_closes_session_panel() {
    fixture(|app, ctx| {
        let playback = crate::playback::Playback::new(ctx.clone());
        playback.set_input_ready(true);
        app.desktop_input.video = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(640., 360.),
        ));
        app.desktop_input.enable(&playback);
        assert!(app.desktop_input.enabled);
        assert!(playback.input_active());
        app.playback = Some(playback.clone());
        app.badge.open = true;
        app.show_video = false;
        app.open_settings(ctx);
        assert!(app.show_video);
        assert!(!app.badge.open);
        assert!(!app.desktop_input.enabled);
        assert!(!playback.input_active());
        let _ = render(app, ctx);
    });
}

#[test]
fn linux_stats_and_session_overlay_keep_missing_telemetry_unknown() {
    fixture(|app, ctx| {
        let playback = crate::playback::Playback::new(ctx.clone());
        let session = crate::telemetry::Session::new(crate::connection::Mode::Phaze);
        session
            .bus
            .visible
            .store(true, std::sync::atomic::Ordering::Release);
        session.bus.publish(
            session.generation,
            crate::stats::Sample {
                phaze: true,
                state: "connecting".into(),
                route: "Unknown",
                ..Default::default()
            },
        );
        app.metrics
            .refresh(&session, &playback, None, false, Some(60.));
        app.playback = Some(playback.clone());
        app.telemetry = Some(session.clone());
        app.ui_state.stats = true;
        for tab in 0..5 {
            app.ui_state.stats_tab = tab;
            let _ = render(app, ctx);
            let text = render(app, ctx);
            assert!(
                text.iter().any(|text| text.contains(f::MENU_STATS)),
                "missing canonical stats title tab={tab}"
            );
            assert!(app.metrics.presentation(tab).is_some());
        }
        assert_eq!(app.metrics.sample.as_ref().unwrap().route, "Unknown");
        assert_eq!(app.metrics.sample.as_ref().unwrap().received, None);
        let saved = serde_json::to_value(app.settings.view().0).unwrap();
        for service in [
            crate::account::Service::Parsec,
            crate::account::Service::Phaze,
        ] {
            app.service = service;
            app.badge.open = true;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200., 1200.),
                    )),
                    ..Default::default()
                },
                |ctx| app.session_overlay(ctx, &playback),
            );
            assert!(app.badge.open);
            assert!(app.desktop_input.controls.is_some());
            assert_eq!(serde_json::to_value(app.settings.view().0).unwrap(), saved);
        }
        app.badge.set_hidden(true);
        let _ = ctx.run(Default::default(), |ctx| {
            app.session_overlay(ctx, &playback)
        });
        assert!(app.desktop_input.controls.is_none());
        assert!(app.desktop_input.badge.is_none());
        // Missing Vulkan context must leave secondary decoder ownership untouched.
        app.additional_displays(ctx);
        assert!(app.screens.iter().all(Option::is_none));
    });
}
