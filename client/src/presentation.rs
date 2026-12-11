//! Canonical product copy/layout. Adapters never invent capability or metrics.
pub const HOST_ACTIONS: [[i32; 4]; 4] = [
    [32, 420, 140, 40],
    [184, 420, 140, 40],
    [336, 420, 140, 40],
    [490, 420, 206, 40],
];
pub const ADD_TITLE: &str = "Add host";
pub const HOST_NAME: &str = "Name";
pub const STATS_TITLE: &str = "Connection stats";
pub const SETTINGS_TITLE: &str = "Settings";
pub const MENU: [&str; 5] = [
    "Settings",
    "Connection stats",
    "Help",
    "About EvoParseq",
    "Check for updates",
];
pub const STATS:&str="NETWORK\r\nRoute: N/A\r\nRTT: N/A\r\nRX: N/A\r\n\r\nVIDEO\r\nCodec: N/A\r\nDecode: N/A\r\nPresentation: N/A\r\n\r\nAUDIO\r\nOutput: N/A";
pub const SESSION_METRICS: &str =
    "Decode CPU N/A | Encode N/A\r\nRTT N/A | RX N/A | D/P N/A/N/A fps";
/// Fixed implemented policy. Editing these settings is not integrated yet.
pub fn tab_rows(tab: usize) -> Vec<(&'static str, &'static str)> {
    use crate::app_style::forms as f;
    match tab {
        0 => vec![
            ("Protocol", "EvoParseq"),
            (
                f::CONNECTION_ROUTE.label,
                "Automatic (direct preferred; TURN fallback)",
            ),
            ("Signaling", "Automatic public relay discovery"),
            (f::TURN_PROVIDER.label, "Cloudflare"),
        ],
        1 => vec![
            (f::VIDEO_GPU.label, "Automatic"),
            (f::VIDEO_FORMAT.label, "H.264"),
            (
                f::VIDEO_PRESENTATION.label,
                "Low latency (one queued presentation)",
            ),
            (f::CHROMA.label, "4:2:0"),
            (f::AI_UPSCALING_EXPERIMENTAL.label, "Disabled"),
            (f::MIRROR_DISPLAY.label, "Disabled"),
        ],
        2 => vec![
            (f::PLAYBACK_BUFFER.label, "Unavailable"),
            (f::AUDIO_FORMAT.label, "Unavailable"),
            (f::SPEAKER_LAYOUT.label, "Unavailable"),
        ],
        3 => vec![(f::INPUT_MODE.label, "Unavailable")],
        _ => Vec::new(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn product_descriptors_are_protocol_specific_and_unknown_metrics_stay_unknown() {
        for tab in 0..4 {
            let rows = tab_rows(tab);
            assert!(!rows.is_empty());
            for (label, value) in rows {
                assert!(!label.is_empty() && !value.is_empty());
                assert!(
                    !value.contains("Parsec")
                        && !value.contains("Phaze")
                        && !value.contains("WebRTC")
                );
            }
        }
        assert!(tab_rows(4).is_empty());
        assert!(STATS.contains("N/A"));
        assert_eq!(HOST_ACTIONS[3], crate::app_style::desktop::ACTIONS[2]);
    }
}
