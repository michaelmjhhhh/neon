//! Color is confined to file identities, including matching paths in Changes.
use crate::folder::{FileKind, file_kind};
use std::path::Path;

macro_rules! icons {
    ($($id:ident => $file:literal),+ $(,)?) => {
        $(pub(crate) const $id: &str = concat!("file_icons/", $file, ".svg");)+
        pub(crate) const ICONS: &[(&str, &[u8])] = &[
            $(($id, include_bytes!(concat!("../assets/file_icons/", $file, ".svg"))),)+
        ];
    };
}

icons! {
    FOLDER => "folder", OPEN => "open", NOTE => "note", IMAGE => "image",
    PDF => "pdf", MEDIA => "media", FILE => "file",
}

pub(crate) fn asset(path: &str) -> Option<&'static [u8]> {
    ICONS
        .iter()
        .find(|(key, _)| *key == path)
        .map(|(_, bytes)| *bytes)
}

pub(crate) fn for_path(path: &Path) -> &'static str {
    match file_kind(path) {
        Some(FileKind::Markdown) => NOTE,
        Some(FileKind::Image) => IMAGE,
        Some(FileKind::Attachment) => {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let matches = |names: &[&str]| names.iter().any(|name| ext.eq_ignore_ascii_case(name));
            if matches(&["heic", "heif", "avif"]) {
                IMAGE
            } else if ext.eq_ignore_ascii_case("pdf") {
                PDF
            } else if matches(&[
                "mp3", "m4a", "wav", "aac", "flac", "ogg", "mp4", "mov", "m4v", "webm",
            ]) {
                MEDIA
            } else {
                FILE
            }
        }
        None => FILE,
    }
}
