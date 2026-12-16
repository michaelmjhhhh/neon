//! Color is confined to file identities, including matching paths in Changes.
use crate::folder::{AttachmentKind, FileKind, file_kind};
use std::path::Path;

pub(crate) const FOLDER: &str = "file_icons/folder.svg";
pub(crate) const OPEN: &str = "file_icons/open.svg";
pub(crate) const NOTE: &str = "file_icons/note.svg";
pub(crate) const IMAGE: &str = "file_icons/image.svg";
pub(crate) const PDF: &str = "file_icons/pdf.svg";
pub(crate) const MEDIA: &str = "file_icons/media.svg";
pub(crate) const FILE: &str = "file_icons/file.svg";

pub(crate) const ICONS: &[&str] = &[FOLDER, OPEN, NOTE, IMAGE, PDF, MEDIA, FILE];

pub(crate) fn asset(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        FOLDER => include_bytes!("../assets/file_icons/folder.svg"),
        OPEN => include_bytes!("../assets/file_icons/open.svg"),
        NOTE => include_bytes!("../assets/file_icons/note.svg"),
        IMAGE => include_bytes!("../assets/file_icons/image.svg"),
        PDF => include_bytes!("../assets/file_icons/pdf.svg"),
        MEDIA => include_bytes!("../assets/file_icons/media.svg"),
        FILE => include_bytes!("../assets/file_icons/file.svg"),
        _ => return None,
    })
}

pub(crate) fn for_path(path: &Path) -> &'static str {
    match file_kind(path) {
        Some(FileKind::Markdown) => NOTE,
        Some(FileKind::Image | FileKind::Attachment(AttachmentKind::Image)) => IMAGE,
        Some(FileKind::Attachment(AttachmentKind::Pdf)) => PDF,
        Some(FileKind::Attachment(AttachmentKind::Media)) => MEDIA,
        Some(FileKind::Attachment(AttachmentKind::Document)) | None => FILE,
    }
}
