//! Editable Settings state and rules without window/control APIs.
use crate::connection_settings::{full_chroma_vendor_allowed, GpuPreference, Manager, Settings};
use anyhow::{Context, Result};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiUpscaler {
    Unavailable,
    Nvidia,
    Intel,
}
impl AiUpscaler {
    pub fn for_vendor(vendor: Option<u32>) -> Self {
        match vendor {
            Some(0x10de) if cfg!(windows) => Self::Nvidia,
            Some(0x8086) if cfg!(feature = "vendor-video") => Self::Intel,
            _ => Self::Unavailable,
        }
    }
    pub fn labels(self) -> &'static [&'static str] {
        match self {
            Self::Nvidia => &["Off", "On"],
            Self::Intel => &["Off", "On"],
            Self::Unavailable => &["Unavailable for selected GPU"],
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::Nvidia => "Request RTX VSR from the NVIDIA driver when upscaling.\nEnable Super Resolution and select quality in NVIDIA App.\nGPU processing may increase latency. Reconnect after changing.",
            Self::Intel => "Experimental Intel VPL AI; hardware support unverified.\n8-bit SDR, normal GPU rendering; may increase latency.\nRequires driver support; reconnect after changing.",
            Self::Unavailable => "AI upscaling is unavailable for the selected GPU.\nNVIDIA RTX and supported Intel GPU/driver combinations only.\nNormal GPU rendering remains available.",
        }
    }
    pub fn enabled(self, settings: &Settings) -> bool {
        match self {
            Self::Nvidia => true,
            Self::Intel => !settings.experimental_ten_bit && !settings.experimental_chroma_444,
            Self::Unavailable => false,
        }
    }
    pub fn selection(self, settings: &Settings) -> usize {
        match self {
            Self::Nvidia => usize::from(settings.nvidia_vsr != 0),
            Self::Intel => usize::from(settings.intel_ai_vsr),
            Self::Unavailable => 0,
        }
    }
    pub fn apply(self, settings: &mut Settings, selection: usize) {
        if selection >= self.labels().len() {
            return;
        }
        match self {
            Self::Nvidia => settings.nvidia_vsr = selection as u8,
            Self::Intel => settings.intel_ai_vsr = selection == 1,
            Self::Unavailable => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Network,
    Video,
    Audio,
    Input,
}
impl Tab {
    pub fn heading(self) -> &'static str {
        match self {
            Self::Network => "NETWORK",
            Self::Video => "VIDEO",
            Self::Audio => "AUDIO",
            Self::Input => "INPUT",
        }
    }
    pub fn notice(self) -> &'static str {
        match self {
            Self::Network => crate::network_settings::NOTICE,
            Self::Video => "Video options are requests/preferences, not guaranteed results; compatibility fallback may apply.\nCheck Connection stats for the actual stream format, decoder and fallback.\nVideo changes apply to your next connection.",
            Self::Audio => "Audio changes apply on your next connection.",
            Self::Input => "Enable LOWLAT on the Network tab to use HID input.\nInput changes apply to your next connection.",
        }
    }
}

/// Settings rows whose protocol support differs between services.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Feature {
    #[default]
    Common,
    ParsecNetwork,
    RawAudio,
    SurroundAudio,
    Hid,
}

pub use crate::connection_settings::BinaryChoice;
pub use crate::connection_settings::InputMode;
pub use crate::connection_settings::RouteMode;
pub use crate::connection_settings::VideoFormat;

pub struct Availability {
    pub lowlat: bool,
    pub audio_limits: bool,
    pub ai_upscale: bool,
    pub chroma_444: bool,
    pub zero_copy: bool,
    pub relay: bool,
    pub custom_turn: bool,
    pub cloudflare_turn: bool,
}

// Deliberately no Debug/Serialize: plaintext replacement secrets are transient.
pub struct Form {
    pub phaze: bool,
    pub active_tab: Tab,
    pub values: Settings,
    pub gpu_choices: Vec<Option<GpuPreference>>,
    pub default_gpu_vendor: Option<u32>,
    pub gpu_selection: Option<usize>,
    pub audio_min: String,
    pub audio_max: String,
    pub ttl: String,
    pub stun_urls: String,
    pub turn_urls: String,
    pub password: Zeroizing<String>,
    pub token: Zeroizing<String>,
    pub forget_password: bool,
    pub forget_token: bool,
    pub feedback: String,
}
impl Form {
    pub fn new(values: Settings, default_gpu_vendor: Option<u32>) -> Self {
        Self {
            phaze: false,
            active_tab: Tab::Network,
            audio_min: values.audio_min_buffer_ms.to_string(),
            audio_max: values.audio_max_buffer_ms.to_string(),
            ttl: values.ttl.to_string(),
            stun_urls: values.stun_urls.join("\r\n"),
            turn_urls: values.turn_urls.join("\r\n"),
            values,
            gpu_choices: vec![None],
            default_gpu_vendor,
            gpu_selection: Some(0),
            password: Zeroizing::new(String::new()),
            token: Zeroizing::new(String::new()),
            forget_password: false,
            forget_token: false,
            feedback: String::new(),
        }
    }
    pub fn supports(&self, feature: Feature) -> bool {
        !self.phaze
            || matches!(feature, Feature::Common | Feature::RawAudio)
            || (cfg!(any(windows, target_os = "linux")) && feature == Feature::Hid)
    }
    pub fn notice(&self) -> &'static str {
        if self.phaze {
            match self.active_tab {
                Tab::Network => crate::interop_session::ROUTE_NOTICE,
                Tab::Video => "Video changes apply on your next connection. Check Connection stats for the actual format and decoder.",
                Tab::Audio => "Phaze supports stereo AAC-LC or PCM. Audio changes apply on your next connection.",
                Tab::Input if cfg!(any(windows, target_os = "linux")) => "USB HID is experimental and requires permission on the Phaze host. Reconnect after changing the input mode.",
                Tab::Input => "Phaze supports keyboard, mouse and scrolling.",
            }
        } else {
            self.active_tab.notice()
        }
    }
    pub fn video_formats(&self) -> &'static [VideoFormat] {
        if self.phaze {
            &VideoFormat::ALL[..2]
        } else {
            &VideoFormat::ALL
        }
    }
    pub fn video_format_help(&self) -> &'static str {
        if self.phaze {
            "Request H.264 or HEVC 8-bit.\nThe host may select H.264; reconnect after changing."
        } else {
            crate::app_style::forms::VIDEO_FORMAT.help
        }
    }
    pub fn chroma_help(&self) -> &'static str {
        if self.phaze {
            "HEVC 8-bit; requires compatible host and GPU.\nNormal GPU rendering; host may send 4:2:0 instead."
        } else {
            crate::app_style::forms::CHROMA.help
        }
    }
    pub fn presentation_help(&self) -> &'static str {
        if self.phaze {
            "HEVC 4:2:0: original NV12 (8-bit) surfaces.\nDriver support required; reconnect after changing."
        } else {
            crate::app_style::forms::VIDEO_PRESENTATION.help
        }
    }
    pub fn audio_buffer_help(&self) -> &'static str {
        if self.phaze {
            "Default: 50 / 100 ms.\nCustom limits apply only when enabled."
        } else {
            crate::app_style::forms::PLAYBACK_BUFFER.help
        }
    }
    pub fn audio_format_labels(&self) -> [&'static str; 2] {
        if self.phaze {
            crate::app_style::settings::PHAZE_AUDIO_FORMATS
        } else {
            BinaryChoice::AudioCodec.labels()
        }
    }
    pub fn audio_format_help(&self) -> &'static str {
        if self.phaze {
            "48 kHz stereo: AAC-LC or uncompressed PCM.\nPCM uses about 1.54 Mbps before overhead.\nThe actual codec is shown in Connection stats."
        } else {
            crate::app_style::forms::AUDIO_FORMAT.help
        }
    }
    pub fn route_labels(&self) -> &'static [&'static str] {
        if self.phaze {
            &crate::app_style::settings::PHAZE_ROUTES
        } else {
            &RouteMode::LABELS
        }
    }
    pub fn route_help(&self) -> &'static str {
        if self.phaze {
            crate::interop_session::ROUTE_HELP
        } else {
            crate::app_style::forms::CONNECTION_ROUTE.help
        }
    }
    pub fn provider_help(&self) -> &'static str {
        if self.phaze {
            crate::interop_session::PROVIDER_HELP
        } else {
            crate::app_style::forms::TURN_PROVIDER.help
        }
    }
    pub fn cloudflare(&self) -> bool {
        self.values.provider == "cloudflare"
    }
    fn gpu_vendor(&self) -> Option<u32> {
        self.gpu_selection
            .and_then(|i| self.gpu_choices.get(i))
            .and_then(|gpu| {
                gpu.as_ref()
                    .map(|g| g.vendor_id)
                    .or(self.default_gpu_vendor)
            })
    }
    pub fn ai_upscaler(&self) -> AiUpscaler {
        AiUpscaler::for_vendor(self.gpu_vendor())
    }
    pub fn availability(&mut self) -> Availability {
        let vendor = self.gpu_vendor();
        let chroma_allowed = vendor.is_some_and(full_chroma_vendor_allowed);
        if !chroma_allowed {
            self.values.experimental_chroma_444 = false;
        }
        let relay = !self.values.stun_only;
        Availability {
            lowlat: !self.phaze && {
                #[cfg(feature = "lowlat")]
                {
                    self.values.lowlat
                }
                #[cfg(not(feature = "lowlat"))]
                {
                    false
                }
            },
            audio_limits: self.values.custom_audio_buffer,
            chroma_444: self.values.prefer_hevc && chroma_allowed,
            ai_upscale: self.ai_upscaler().enabled(&self.values),
            zero_copy: self.values.prefer_hevc
                && !self.values.experimental_chroma_444
                && self.values.ai_upscale_quality(vendor) == 0,
            relay,
            custom_turn: relay && !self.cloudflare(),
            cloudflare_turn: relay && self.cloudflare(),
        }
    }
    fn candidate(&self) -> Result<Settings> {
        let mut settings = self.values.clone();
        settings.nvidia_vsr = settings.nvidia_vsr.min(4);
        // Preserve the existing parse order and validation even for inactive
        // numeric fields. Domain/secret validation remains in Manager::save.
        {
            crate::network_settings::apply_audio_fields(
                &mut settings,
                &self.audio_min,
                &self.audio_max,
            )?;
            settings.video_gpu = self
                .gpu_selection
                .and_then(|i| self.gpu_choices.get(i))
                .context("Choose Automatic or an available video GPU")?
                .clone();
        }
        crate::network_settings::apply_fields(
            &mut settings,
            &self.stun_urls,
            &self.turn_urls,
            &self.ttl,
        )?;
        Ok(settings)
    }
    pub fn save(&mut self, manager: &Manager) -> bool {
        let result = self.candidate().and_then(|settings| {
            manager.save(
                settings,
                &self.password,
                &self.token,
                self.forget_password,
                self.forget_token,
            )
        });
        match result {
            Ok(()) => {
                self.values = manager.view().0;
                self.password = Zeroizing::new(String::new());
                self.token = Zeroizing::new(String::new());
                self.forget_password = false;
                self.forget_token = false;
                self.feedback = crate::network_settings::SAVED.into();
                true
            }
            Err(error) => {
                self.feedback = error.to_string();
                false
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn form() -> Form {
        Form::new(
            Settings {
                provider: "custom".into(),
                ..Settings::default()
            },
            Some(0x10de),
        )
    }
    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let mut bytes = [0; 8];
            getrandom::fill(&mut bytes).unwrap();
            let dir = std::env::temp_dir()
                .join(format!("evoparseq-form-{:x}", u64::from_le_bytes(bytes)));
            std::fs::create_dir(&dir).unwrap();
            Self(dir.join("settings.json"))
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_dir(self.0.parent().unwrap());
        }
    }
    #[test]
    fn media_dependencies_preserve_dormant_preferences_and_do_not_infer_capabilities() {
        let mut form = form();
        form.values.experimental_ten_bit = true;
        form.values.experimental_chroma_444 = true;
        #[cfg(feature = "vendor-video")]
        {
            form.values.zero_copy = true;
        }
        for vendor in [Some(0x10de), Some(0x8086), Some(0x1002), None] {
            for hevc in [false, true] {
                form.default_gpu_vendor = vendor;
                form.values.prefer_hevc = hevc;
                form.values.experimental_chroma_444 = true;
                let eligible = matches!(vendor, Some(0x10de | 0x8086));
                let enabled = form.availability();
                assert_eq!(enabled.chroma_444, hevc && eligible);
                assert_eq!(enabled.zero_copy, hevc && !eligible);
                assert_eq!(form.values.experimental_chroma_444, eligible);
                assert!(form.values.experimental_ten_bit);
                #[cfg(feature = "vendor-video")]
                assert!(form.values.zero_copy);
            }
        }
        // A selected adapter overrides Automatic's vendor; a missing list
        // selection must not borrow the default adapter's eligibility.
        form.default_gpu_vendor = Some(0x10de);
        form.gpu_choices.push(Some(GpuPreference {
            name: "Synthetic AMD".into(),
            vendor_id: 0x1002,
            device_id: 1,
            subsystem_id: 0,
            revision: 0,
            luid: 1,
        }));
        form.gpu_selection = Some(1);
        assert!(!form.availability().chroma_444);
        form.gpu_selection = None;
        assert!(!form.availability().chroma_444);
    }
    #[test]
    fn network_audio_and_hid_dependencies_preserve_hidden_edits() {
        let mut form = form();
        form.values.allow_raw_audio = true;
        form.values.experimental_surround_audio = true;
        #[cfg(feature = "lowlat")]
        {
            form.values.hid_mouse = true;
            form.values.hid_keyboard = true;
        }
        form.turn_urls = "turns:example.invalid:443?transport=tcp".into();
        for cloudflare in [false, true] {
            form.values.provider = if cloudflare { "cloudflare" } else { "custom" }.into();
            for stun_only in [false, true] {
                (if stun_only {
                    RouteMode::DirectOnly
                } else {
                    RouteMode::Automatic
                })
                .apply(&mut form.values);
                let enabled = form.availability();
                assert_eq!(enabled.relay, !stun_only);
                assert_eq!(enabled.custom_turn, !stun_only && !cloudflare);
                assert_eq!(enabled.cloudflare_turn, !stun_only && cloudflare);
                assert!(!enabled.audio_limits);
                assert!(!enabled.lowlat);
            }
        }
        form.values.custom_audio_buffer = true;
        assert!(form.availability().audio_limits);
        form.values.force_relay = true;
        RouteMode::DirectOnly.apply(&mut form.values);
        assert!(!form.values.force_relay);
        RouteMode::Automatic.apply(&mut form.values);
        assert!(!form.values.force_relay); // No implicit re-enable.
        #[cfg(feature = "lowlat")]
        {
            form.values.lowlat = true;
            assert!(form.availability().lowlat);
            assert!(form.values.hid_mouse);
            assert!(form.values.hid_keyboard);
        }
        assert!(form.values.allow_raw_audio && form.values.experimental_surround_audio);
        assert!(form.turn_urls.ends_with("transport=tcp"));
    }
    #[test]
    fn parsing_keeps_existing_limits_error_order_and_url_transport_details() {
        let mut form = form();
        form.audio_min = "wrong".into();
        form.audio_max = "wrong".into();
        form.gpu_selection = None;
        assert_eq!(
            form.candidate().err().unwrap().to_string(),
            "Enter an audio minimum in milliseconds"
        );
        form.audio_min = "0".into();
        assert_eq!(
            form.candidate().err().unwrap().to_string(),
            "Enter an audio maximum in milliseconds"
        );
        form.audio_max = "100".into();
        assert!(form
            .candidate()
            .err()
            .unwrap()
            .to_string()
            .starts_with("Choose Automatic"));
        form.gpu_selection = Some(0);
        form.ttl = "bad".into();
        assert_eq!(
            form.candidate().err().unwrap().to_string(),
            "Enter a valid credential lifetime"
        );
        form.ttl = "86400".into();
        form.stun_urls = " STUN:stun.example.invalid:3478 \r\n\n".into();
        form.turn_urls = " TURNS:relay.example.invalid:443?transport=tcp \nTURN:relay.example.invalid:80?transport=tcp".into();
        form.values.custom_username = " fixture-user ".into();
        let parsed = form.candidate().unwrap();
        assert_eq!(parsed.custom_username, "fixture-user");
        assert_eq!(parsed.stun_urls, ["stun:stun.example.invalid:3478"]);
        assert_eq!(
            parsed.turn_urls,
            [
                "turns:relay.example.invalid:443?transport=tcp",
                "turn:relay.example.invalid:80?transport=tcp"
            ]
        );
    }
    #[test]
    fn failed_save_preserves_edits_success_encrypts_and_blank_edits_keep_secrets() {
        let fixture = Fixture::new();
        let manager = Manager::open(fixture.0.clone());
        let mut form = form();
        form.values.custom_audio_buffer = true;
        form.audio_min = "101".into();
        form.audio_max = "100".into();
        form.password = Zeroizing::new("fixture-password-sentinel".into());
        form.token = Zeroizing::new("fixture-token-sentinel".into());
        assert!(!form.save(&manager));
        assert!(form.feedback.starts_with("Audio buffer must satisfy"));
        assert_eq!(form.audio_min, "101");
        assert!(!form.feedback.contains("sentinel"));
        assert!(!fixture.0.exists());
        form.audio_min = "20".into();
        form.turn_urls = "turns:relay.example.invalid:443?transport=tcp".into();
        form.values.custom_username = "fixture-user".into();
        form.values
            .extra
            .insert("futureOption".into(), serde_json::json!({"keep":true}));
        // An unrelated profile edit while Settings is open must survive Save.
        manager
            .update_native(|p| p.email = "concurrent@example.invalid".into())
            .unwrap();
        form.values.native_core.hide_session_button = true;
        assert!(form.save(&manager));
        assert!(form.feedback.starts_with("Settings saved"));
        assert!(form.password.is_empty() && form.token.is_empty());
        let saved = manager.view().0;
        assert_eq!(saved.secret().unwrap(), "fixture-password-sentinel");
        assert_eq!(saved.native_core.email, "concurrent@example.invalid");
        assert!(saved.native_core.hide_session_button);
        assert_eq!(saved.extra["futureOption"]["keep"], true);
        let raw = std::fs::read_to_string(&fixture.0).unwrap();
        assert!(!raw.contains("fixture-password-sentinel"));
        assert!(!raw.contains("fixture-token-sentinel"));
        assert!(form.save(&manager));
        assert_eq!(
            manager.view().0.encrypted_custom_password,
            saved.encrypted_custom_password
        );
        assert_eq!(
            manager.view().0.encrypted_api_token,
            saved.encrypted_api_token
        );
        RouteMode::DirectOnly.apply(&mut form.values);
        form.forget_password = true;
        form.forget_token = true;
        assert!(form.save(&manager));
        assert!(manager.view().0.encrypted_custom_password.is_empty());
        assert!(manager.view().0.encrypted_api_token.is_empty());
        assert!(!form.forget_password && !form.forget_token);
    }
    #[test]
    fn disk_failure_keeps_the_draft_and_reports_failure_instead_of_success() {
        let fixture = Fixture::new();
        // A file in place of the parent directory gives a deterministic write
        // failure without changing permissions or requiring administrator rights.
        std::fs::write(&fixture.0, b"offline-blocker").unwrap();
        let manager = Manager::open(fixture.0.join("settings.json"));
        let mut form = form();
        form.values.prefer_hevc = true;
        form.password = Zeroizing::new("fixture-unsaved-sentinel".into());
        form.forget_token = true;
        assert!(!form.save(&manager));
        assert!(form.feedback.starts_with("Cannot write settings"));
        assert!(!form.feedback.contains("sentinel"));
        assert!(form.values.prefer_hevc && form.forget_token);
        assert_eq!(form.password.as_str(), "fixture-unsaved-sentinel");
        assert_eq!(std::fs::read(&fixture.0).unwrap(), b"offline-blocker");
    }
    #[test]
    fn compound_choices_round_trip_legacy_flags_without_changing_effective_behavior() {
        for hevc in [false, true] {
            for depth in [false, true] {
                let mut s = Settings {
                    prefer_hevc: hevc,
                    experimental_ten_bit: depth,
                    ..Settings::default()
                };
                let mode = VideoFormat::current(&s);
                mode.apply(&mut s);
                assert_eq!((s.prefer_hevc, s.experimental_ten_bit), (hevc, depth));
            }
        }
        for mode in RouteMode::ALL {
            let mut s = Settings::default();
            mode.apply(&mut s);
            assert_eq!(RouteMode::current(&s), mode);
            assert!(!(s.stun_only && s.force_relay));
        }
        for mode in VideoFormat::ALL {
            let mut s = Settings::default();
            mode.apply(&mut s);
            assert_eq!(VideoFormat::current(&s), mode);
        }
        #[cfg(feature = "lowlat")]
        for mode in InputMode::ALL {
            let mut s = Settings::default();
            mode.apply(&mut s);
            assert_eq!(InputMode::current(&s), mode);
            let restored: Settings =
                serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
            assert_eq!(InputMode::current(&restored), mode);
        }
    }
}

#[cfg(test)]
mod vsr_tests {
    use super::*;
    #[test]
    fn intel_ai_is_opt_in_and_never_changes_precision_or_other_gpu_policy() {
        let mut settings = Settings::default();
        assert!(!settings.intel_ai_vsr);
        settings.prefer_hevc = true;
        settings.intel_ai_vsr = true;
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(restored.intel_ai_vsr);
        for vendor in [0x8086, 0x1002, 0x10de] {
            let mut form = Form::new(restored.clone(), Some(vendor));
            let available = form.availability();
            let allowed = vendor == 0x8086 && cfg!(feature = "vendor-video");
            assert_eq!(
                available.ai_upscale,
                (cfg!(windows) && vendor == 0x10de)
                    || (cfg!(feature = "vendor-video") && vendor == 0x8086)
            );
            assert_eq!(available.zero_copy, !allowed);
            assert_eq!(
                form.values.ai_upscale_quality(Some(vendor)),
                u8::from(allowed)
            );
        }
        // The rendered backend owns the edit even if the GPU selector has just
        // changed. Switching providers preserves each provider's preferences.
        settings.nvidia_vsr = 4;
        assert_eq!(AiUpscaler::Nvidia.selection(&settings), 1);
        AiUpscaler::Nvidia.apply(&mut settings, 1);
        assert!(settings.intel_ai_vsr);
        AiUpscaler::Intel.apply(&mut settings, 0);
        assert_eq!(settings.nvidia_vsr, 1);
        assert!(!settings.intel_ai_vsr);
        AiUpscaler::Unavailable.apply(&mut settings, 0);
        assert_eq!(settings.nvidia_vsr, 1);
        assert_eq!(AiUpscaler::Nvidia.selection(&settings), 1);
        assert_eq!(AiUpscaler::Intel.selection(&settings), 0);
        assert_eq!(AiUpscaler::Nvidia.labels().len(), 2);
        assert_eq!(AiUpscaler::Intel.labels().len(), 2);
        settings.intel_ai_vsr = true;
        for ten_bit in [false, true] {
            settings.experimental_ten_bit = ten_bit;
            settings.experimental_chroma_444 = !ten_bit;
            assert_eq!(settings.ai_upscale_quality(Some(0x8086)), 0);
            let mut form = Form::new(settings.clone(), Some(0x8086));
            assert!(!form.availability().ai_upscale);
            assert_eq!(form.values.experimental_ten_bit, ten_bit);
        }
    }
    #[test]
    fn vsr_defaults_off_and_preserves_legacy_enabled_settings() {
        let settings = Settings::default();
        assert_eq!(settings.nvidia_vsr, 0);
        for quality in 0..=4 {
            let mut settings = settings.clone();
            settings.prefer_hevc = true;
            settings.nvidia_vsr = quality;
            let restored: Settings =
                serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
            assert_eq!(restored.nvidia_vsr, quality);
            for vendor in [0x10de, 0x1002, 0x8086] {
                let mut form = Form::new(restored.clone(), Some(vendor));
                let available = form.availability();
                assert_eq!(
                    available.ai_upscale,
                    (cfg!(windows) && vendor == 0x10de)
                        || (cfg!(feature = "vendor-video") && vendor == 0x8086)
                );
                assert_eq!(
                    available.zero_copy,
                    quality == 0 || vendor != 0x10de || !cfg!(windows)
                );
            }
        }
    }
    #[test]
    fn phaze_automatic_route_uses_shared_labels_and_keeps_relay_controls_available() {
        let mut form = Form::new(Settings::default(), None);
        form.phaze = true;
        for mode in RouteMode::ALL {
            mode.apply(&mut form.values);
            assert_eq!(form.route_labels(), RouteMode::LABELS);
            assert_eq!(
                form.values.phaze_route(),
                match mode {
                    RouteMode::Automatic => evoparseq_host_interop::route::Mode::Automatic,
                    RouteMode::DirectOnly => evoparseq_host_interop::route::Mode::DirectOnly,
                    RouteMode::ForceRelay => evoparseq_host_interop::route::Mode::ForceRelay,
                }
            );
            assert_eq!(form.availability().relay, mode != RouteMode::DirectOnly);
        }
        assert_eq!(form.route_help(), crate::interop_session::ROUTE_HELP);
        assert_eq!(form.provider_help(), crate::interop_session::PROVIDER_HELP);
        assert!(crate::interop_session::ROUTE_NOTICE.contains("Automatic"));
    }
    #[test]
    fn service_policy_keeps_local_media_controls_and_excludes_unwired_protocols() {
        let mut form = Form::new(Settings::default(), Some(0x10de));
        for phaze in [false, true] {
            form.phaze = phaze;
            assert!(form.supports(Feature::Common));
            assert!(form.supports(Feature::RawAudio));
            assert_eq!(
                form.supports(Feature::Hid),
                !phaze || cfg!(any(windows, target_os = "linux"))
            );
            for feature in [Feature::ParsecNetwork, Feature::SurroundAudio] {
                assert_eq!(form.supports(feature), !phaze);
            }
            assert_eq!(form.video_formats().len(), if phaze { 2 } else { 3 });
            if phaze {
                assert_eq!(form.audio_format_labels(), ["AAC-LC", "Uncompressed PCM"]);
                assert!(form.audio_format_help().contains("AAC-LC"));
                assert!(!form.availability().lowlat);
                assert!(!form.video_formats().contains(&VideoFormat::Hevc10));
            } else {
                assert_eq!(
                    form.audio_format_labels(),
                    BinaryChoice::AudioCodec.labels()
                );
            }
        }
    }
    #[test]
    fn phaze_settings_validate_shared_gpu_and_audio_options() {
        let saved = Settings {
            video_gpu: Some(GpuPreference {
                name: "Offline fixture GPU".into(),
                vendor_id: 0x1002,
                device_id: 7,
                subsystem_id: 0,
                revision: 0,
                luid: 9,
            }),
            prefer_hevc: true,
            experimental_chroma_444: true,
            ..Default::default()
        };
        let mut form = Form::new(saved.clone(), Some(0x1002));
        form.phaze = true;
        form.gpu_choices.push(saved.video_gpu.clone());
        form.gpu_selection = Some(1);
        form.audio_min = "30".into();
        form.audio_max = "90".into();
        form.availability();
        form.turn_urls = "turn:127.0.0.1:3478?transport=udp".into();
        form.values.force_relay = true;
        let actual = form.candidate().unwrap();
        assert_eq!(
            serde_json::to_value(&actual.video_gpu).unwrap(),
            serde_json::to_value(&saved.video_gpu).unwrap()
        );
        assert_eq!(actual.audio_min_buffer_ms, 30);
        assert!(!actual.experimental_chroma_444);
        assert!(actual.force_relay);
        assert_eq!(actual.turn_urls.len(), 1);
    }
}
