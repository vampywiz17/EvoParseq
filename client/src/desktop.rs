//! Shared desktop policy, labels and geometry. No widget or OS handles.
use crate::{
    model::{Book, Host},
    network,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
pub const FONT_FAMILY: &str = "Segoe UI";
pub const WIDTH: f32 = 1240.0;
pub const HEIGHT: f32 = 520.0;
pub const SIDEBAR: f32 = 240.0;
pub const BODY: f32 = 15.0;
pub const HEADING: f32 = 34.0;
pub const OVERLAY_WIDTH: f32 = 700.0;
pub const OVERLAY_COLLAPSED: f32 = 66.0;
pub const OVERLAY_EXPANDED: f32 = 370.0;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Light,
    #[default]
    Dark,
}
impl Appearance {
    pub const ALL: [Self; 2] = [Self::Light, Self::Dark];
}
impl std::fmt::Display for Appearance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
        })
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Hosts,
    Settings,
    Diagnostics,
    Identity,
    Add,
    Details,
}
pub const NAVIGATION: [(Page, &str); 3] = [
    (Page::Hosts, "Hosts"),
    (Page::Settings, "Settings"),
    (Page::Diagnostics, "Diagnostics"),
];
pub const INPUTS: [&str; 4] = [
    "Off",
    "Windows absolute",
    "Alluno VHID relative",
    "Windows relative",
];
pub const DISPLAYS: [&str; 3] = ["Physical", "Virtual 720p", "Virtual stream size"];
pub const ROUTES: [&str; 4] = network::Route::LABELS;
#[derive(Clone)]
pub struct VideoDraft {
    pub width: String,
    pub height: String,
    pub fps: String,
    pub bitrate: String,
}
impl VideoDraft {
    pub fn new(book: &Book) -> Self {
        Self {
            width: book.video.width.to_string(),
            height: book.video.height.to_string(),
            fps: book.video.fps.to_string(),
            bitrate: (book.video.bitrate / 1_000_000).to_string(),
        }
    }
    pub fn video(&self) -> Result<evoparseq_host::config::Video> {
        evoparseq_host::config::Video {
            width: self
                .width
                .trim()
                .parse()
                .context("Enter a width in pixels")?,
            height: self
                .height
                .trim()
                .parse()
                .context("Enter a height in pixels")?,
            fps: self.fps.trim().parse().context("Enter a frame rate")?,
            bitrate: self
                .bitrate
                .trim()
                .parse::<u32>()
                .context("Enter a bitrate in Mbps")?
                .checked_mul(1_000_000)
                .context("Bitrate exceeds limits")?,
        }
        .validate()
    }
}
pub struct Editor {
    pub page: Page,
    pub selected: Option<usize>,
    pub name: String,
    pub key: String,
    pub video: VideoDraft,
    pub network: network::Draft,
    pub error: Option<String>,
}
impl Editor {
    pub fn new(book: &Book) -> Self {
        Self {
            page: Page::Hosts,
            selected: None,
            name: String::new(),
            key: String::new(),
            video: VideoDraft::new(book),
            network: network::Draft::new(&book.network),
            error: None,
        }
    }
    pub fn add(&mut self, book: &Book) -> Result<Book> {
        let host = Host::new(&self.name, &self.key)?;
        let mut next = book.clone();
        next.add(host)?;
        Ok(next)
    }
    pub fn remove(&self, book: &Book) -> Result<Book> {
        let mut next = book.clone();
        ensure!(
            next.remove(self.selected.context("Select a saved computer")?),
            "Computer is no longer available"
        );
        Ok(next)
    }
    pub fn settings(
        &mut self,
        book: &Book,
        protect: impl FnOnce(&[u8]) -> Result<Vec<u8>>,
    ) -> Result<Book> {
        let mut next = book.clone();
        next.video = self.video.video()?;
        let draft = std::mem::replace(&mut self.network, network::Draft::new(&book.network));
        next.network = book.network.updated(draft, protect)?;
        next.validate()?;
        Ok(next)
    }
}
pub fn compact_key(key: &str) -> String {
    if key.chars().count() <= 13 {
        return key.into();
    }
    let end: String = key
        .chars()
        .rev()
        .take(5)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{}…{end}", key.chars().take(5).collect::<String>())
}
pub fn short_key(key: &str) -> String {
    if key.len() <= 26 {
        return key.into();
    }
    let start: String = key.chars().take(12).collect();
    let end: String = key
        .chars()
        .rev()
        .take(10)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{start}…{end}")
}
/// Windows UI rendering uses the supported DX12 backend unless explicitly overridden.
pub fn renderer_default(has_override: bool) -> Option<&'static str> {
    if has_override {
        None
    } else {
        Some("dx12")
    }
}
pub fn overlay_size(expanded: bool) -> (f32, f32) {
    (
        if expanded { 420. } else { OVERLAY_WIDTH },
        if expanded {
            OVERLAY_EXPANDED
        } else {
            OVERLAY_COLLAPSED
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn themes_geometry_and_unknown_key_are_shared() {
        assert_eq!(renderer_default(false), Some("dx12"));
        assert_eq!(renderer_default(true), None);
        assert_eq!(Appearance::default(), Appearance::Dark);
        for t in Appearance::ALL {
            assert_eq!(
                serde_json::from_str::<Appearance>(&serde_json::to_string(&t).unwrap()).unwrap(),
                t
            );
            assert!(!t.to_string().is_empty());
        }
        assert_eq!(overlay_size(false), (700., 66.));
        assert_eq!(overlay_size(true), (420., 370.));
        assert_eq!(short_key("N/A"), "N/A");
        assert!(short_key(&"a".repeat(64)).contains('…'));
        assert!(NAVIGATION.iter().all(|(_, label)| !label.is_empty()));
    }
    #[test]
    fn edits_validate_and_do_not_mutate_saved_settings_on_failure() {
        let mut book = Book::default();
        let mut edit = Editor::new(&book);
        assert!(edit.add(&book).is_err());
        assert!(edit.remove(&book).is_err());
        edit.name = "Studio".into();
        edit.key = nostr::prelude::Keys::generate().public_key().to_hex();
        let added = edit.add(&book).unwrap();
        assert_eq!(added.hosts.len(), 1);
        assert!(book.hosts.is_empty());
        edit.selected = Some(0);
        assert!(edit.remove(&added).unwrap().hosts.is_empty());
        assert!(edit.add(&added).is_err());
        edit.selected = Some(99);
        assert!(edit.remove(&added).is_err());
        edit.video.width = "bad".into();
        assert!(edit
            .settings(&book, |_| panic!("invalid video must not protect"))
            .is_err());
        edit.video = VideoDraft::new(&book);
        edit.video.width = "101".into();
        assert!(edit.video.video().is_err());
        edit.video = VideoDraft::new(&book);
        edit.video.bitrate = u32::MAX.to_string();
        assert!(edit.video.video().is_err());
        edit.video = VideoDraft::new(&book);
        edit.video.fps = "0".into();
        assert!(edit.video.video().is_err());
        edit.video = VideoDraft::new(&book);
        edit.network.route = network::Route::TurnTls;
        assert!(edit.settings(&book, |_| Ok(vec![1])).is_err());
        edit.network = network::Draft::new(&book.network);
        edit.video.fps = "120".into();
        book = edit
            .settings(&book, |_| panic!("blank token must stay unchanged"))
            .unwrap();
        assert_eq!(book.video.fps, 120);
    }
}
