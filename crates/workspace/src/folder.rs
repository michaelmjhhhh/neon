use gpui_kit::SharedString;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gpui_kit::component::tree::TreeItem;

const EMPTY_PLACEHOLDER: &str = ".empty";

pub(super) struct FolderEntry {
    path: PathBuf,
    is_dir: bool,
    children: Vec<FolderEntry>,
    has_visible: bool,
}

impl FolderEntry {
    pub(super) fn into_tree_item(self, expanded: &HashSet<SharedString>) -> TreeItem {
        let label = self
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let id: SharedString = self.path.to_string_lossy().into_owned().into();
        let is_expanded = expanded.contains(&id);
        // EXTERNAL(gpui-kit): TreeItem only treats items with children as folders, so empty folders get a disabled placeholder child.
        let placeholder = (self.is_dir && self.children.is_empty()).then(|| {
            let id = self
                .path
                .join(EMPTY_PLACEHOLDER)
                .to_string_lossy()
                .into_owned();
            let label = if self.has_visible {
                "No Markdown files"
            } else {
                "Empty"
            };
            TreeItem::new(id, label).disabled(true)
        });
        TreeItem::new(id, label)
            .expanded(is_expanded)
            .children(
                self.children
                    .into_iter()
                    .map(|entry| entry.into_tree_item(expanded)),
            )
            .children(placeholder)
    }

    pub(super) fn collect_notes(&self, paths: &mut Vec<PathBuf>) {
        if self.is_dir {
            for child in &self.children {
                child.collect_notes(paths);
            }
        } else if is_markdown(&self.path) {
            paths.push(self.path.clone());
        }
    }

    pub(super) fn count_files(&self, counts: &mut HashMap<SharedString, usize>) -> usize {
        if !self.is_dir {
            return usize::from(is_markdown(&self.path));
        }
        let count = self
            .children
            .iter()
            .map(|child| child.count_files(counts))
            .sum();
        counts.insert(self.path.to_string_lossy().into_owned().into(), count);
        count
    }
}

struct DirScan {
    entries: Vec<FolderEntry>,
    has_visible: bool,
}

pub(super) fn scan_folder(path: &Path) -> std::io::Result<Vec<FolderEntry>> {
    scan_dir(path).map(|scan| scan.entries)
}

fn cmp_name_ascii_ci(a: Option<&OsStr>, b: Option<&OsStr>) -> Ordering {
    let a = a.unwrap_or_default().as_encoded_bytes();
    let b = b.unwrap_or_default().as_encoded_bytes();
    a.iter()
        .map(u8::to_ascii_lowercase)
        .cmp(b.iter().map(u8::to_ascii_lowercase))
}

fn scan_dir(path: &Path) -> std::io::Result<DirScan> {
    let mut entries = Vec::new();
    let mut has_visible = false;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        has_visible = true;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let path = entry.path();
            let child_scan = scan_dir(&path)?;
            entries.push(FolderEntry {
                path,
                is_dir: true,
                children: child_scan.entries,
                has_visible: child_scan.has_visible,
            });
        } else if kind.is_file() && file_kind(Path::new(&name)).is_some() {
            entries.push(FolderEntry {
                path: entry.path(),
                is_dir: false,
                children: Vec::new(),
                has_visible: false,
            });
        }
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| cmp_name_ascii_ci(a.path.file_name(), b.path.file_name()))
    });
    Ok(DirScan {
        entries,
        has_visible,
    })
}

pub(super) fn markdown_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    fn walk(dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
        let mut dirs = Vec::new();
        let mut notes = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() && is_markdown(Path::new(&name)) {
                notes.push(entry.path());
            }
        }
        dirs.sort_by(|a, b| cmp_name_ascii_ci(a.file_name(), b.file_name()));
        notes.sort_by(|a, b| cmp_name_ascii_ci(a.file_name(), b.file_name()));
        for sub in dirs {
            walk(&sub, files)?;
        }
        files.extend(notes);
        Ok(())
    }
    let mut files = Vec::new();
    walk(folder, &mut files)?;
    Ok(files)
}

pub(super) fn is_markdown(path: &Path) -> bool {
    file_kind(path) == Some(FileKind::Markdown)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileKind {
    Markdown,
    Image,
    Attachment(AttachmentKind),
}

// EXTERNAL(gpui): image formats supported by GPUI's image decoder.
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "tif", "tiff", "ico",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AttachmentKind {
    Image,
    Pdf,
    Media,
    Document,
}

fn attachment_kind(ext: &str) -> Option<AttachmentKind> {
    let listed = |names: &[&str]| names.iter().any(|name| ext.eq_ignore_ascii_case(name));
    if listed(&["heic", "heif", "avif"]) {
        Some(AttachmentKind::Image)
    } else if ext.eq_ignore_ascii_case("pdf") {
        Some(AttachmentKind::Pdf)
    } else if listed(&[
        "mp3", "m4a", "wav", "aac", "flac", "ogg", "mp4", "mov", "m4v", "webm",
    ]) {
        Some(AttachmentKind::Media)
    } else if listed(&[
        "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages", "numbers", "key", "csv",
    ]) {
        Some(AttachmentKind::Document)
    } else {
        None
    }
}

pub(super) fn file_kind(path: &Path) -> Option<FileKind> {
    let ext = path.extension()?.to_str()?;
    let listed = |list: &[&str]| list.iter().any(|known| known.eq_ignore_ascii_case(ext));
    if listed(&["md", "markdown"]) {
        Some(FileKind::Markdown)
    } else if listed(IMAGE_EXTENSIONS) {
        Some(FileKind::Image)
    } else {
        attachment_kind(ext).map(FileKind::Attachment)
    }
}

pub(super) fn markdown_link(from_dir: &Path, target: &Path) -> String {
    let from_dir = match target.parent() {
        Some(parent) if !from_dir.is_absolute() => parent,
        _ => from_dir,
    };
    // EXTERNAL(commonmark): escape URL fragment, query, percent, and scheme characters in link destinations.
    let path = relative_path(from_dir, target)
        .replace('%', "%25")
        .replace('#', "%23")
        .replace('?', "%3F")
        .replace(':', "%3A");
    let destination = if path.contains([' ', '(', ')', '<', '>']) {
        format!("<{}>", path.replace('<', "\\<").replace('>', "\\>"))
    } else {
        path
    };
    let kind = file_kind(target);
    let text = match kind {
        Some(FileKind::Markdown | FileKind::Image) => target.file_stem(),
        _ => target.file_name(),
    }
    .unwrap_or_default()
    .to_string_lossy()
    .replace(['[', ']'], "");
    let embed = if kind == Some(FileKind::Image) {
        "!"
    } else {
        ""
    };
    format!("{embed}[{text}]({destination})")
}

pub(super) fn embed_padding(
    before: &str,
    after: &str,
    above: Option<bool>,
    below: Option<bool>,
) -> (&'static str, &'static str) {
    let padding = |beside: &str, next: Option<bool>| {
        if !beside.trim().is_empty() {
            "\n\n"
        } else if next == Some(true) {
            "\n"
        } else {
            ""
        }
    };
    // EXTERNAL(commonmark): four leading spaces start an indented code block, so start the link on the next line.
    let before = if !before.is_empty() && before.trim().is_empty() {
        "\n"
    } else {
        padding(before, above)
    };
    (before, padding(after, below))
}

fn relative_path(from_dir: &Path, target: &Path) -> String {
    let from: Vec<_> = from_dir.components().collect();
    let to: Vec<_> = target.components().collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    std::iter::repeat_n("..".to_string(), from.len() - shared)
        .chain(
            to[shared..]
                .iter()
                .map(|part| part.as_os_str().to_string_lossy().into_owned()),
        )
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn find_note(folder: &Path, link: &Path) -> Option<PathBuf> {
    fn lowercase(path: &Path) -> Vec<String> {
        path.components()
            .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    }
    let wanted = lowercase(link);
    if wanted.is_empty() {
        return None;
    }
    markdown_files(folder)
        .ok()?
        .into_iter()
        .filter(|path| {
            let relative = path.strip_prefix(folder).unwrap_or(path);
            lowercase(relative).ends_with(&wanted)
        })
        .min_by_key(|path| path.components().count())
}

pub(super) fn name_error(name: &str, is_dir: bool) -> Option<&'static str> {
    if name.is_empty() {
        Some(if is_dir {
            "Enter a name for the folder."
        } else {
            "Enter a name for the file."
        })
    } else if name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        Some("Names can’t contain “/” or be “.” or “..”.")
    } else if name.starts_with('.') {
        Some(if is_dir {
            "Names starting with “.” are hidden, so the folder wouldn’t appear."
        } else {
            "Names starting with “.” are hidden, so the file wouldn’t appear."
        })
    } else {
        None
    }
}

pub(super) fn rename_entry(source: &Path, name: &str) -> io::Result<PathBuf> {
    let source_metadata = existing_entry(source)?;
    let directory = source
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "it has no folder"))?;
    let target = directory.join(name);
    match fs::symlink_metadata(&target) {
        Ok(existing) if !same_entry(&source_metadata, &existing) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("“{name}” already exists here"),
            ));
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::rename(source, &target)?;
    Ok(target)
}

fn existing_entry(path: &Path) -> io::Result<fs::Metadata> {
    fs::symlink_metadata(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => io::Error::new(error.kind(), "it no longer exists"),
        _ => error,
    })
}

pub(super) fn trash_entry(path: &Path) -> io::Result<()> {
    existing_entry(path)?;
    move_to_trash(path)
}

pub(super) fn delete_entry(path: &Path) -> io::Result<()> {
    if existing_entry(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(target_os = "macos")]
fn move_to_trash(path: &Path) -> io::Result<()> {
    use objc2_foundation::{
        NSCocoaErrorDomain, NSFeatureUnsupportedError, NSFileManager, NSFileNoSuchFileError,
        NSString, NSURL,
    };

    let path = path
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "its name isn’t valid UTF-8"))?;
    // EXTERNAL(objc): background threads have no autorelease pool for temporary Foundation objects.
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| {
                // SAFETY: NSCocoaErrorDomain is an immutable static Foundation constant.
                let cocoa = *error.domain() == *unsafe { NSCocoaErrorDomain };
                if cocoa && error.code() == NSFeatureUnsupportedError {
                    io::Error::new(io::ErrorKind::Unsupported, "its volume has no Trash")
                } else if cocoa && error.code() == NSFileNoSuchFileError {
                    io::Error::new(io::ErrorKind::NotFound, "it no longer exists")
                } else {
                    // EXTERNAL(cocoa): localizedDescription includes the path and operation, whereas localizedFailureReason holds the cause.
                    let reason = error
                        .localizedFailureReason()
                        .unwrap_or_else(|| error.localizedDescription());
                    io::Error::other(reason.to_string())
                }
            })
    })
}

#[cfg(not(target_os = "macos"))]
fn move_to_trash(_: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "there is no Trash on this system",
    ))
}

// EXTERNAL(macos): default APFS volumes are case-insensitive and normalization-preserving, so compare dev/ino to allow case-only renames.
pub(super) fn is_taken(path: &Path, name: &str) -> bool {
    let Ok(target) = fs::symlink_metadata(path.with_file_name(name)) else {
        return false;
    };
    fs::symlink_metadata(path).map_or(true, |source| !same_entry(&source, &target))
}

#[cfg(unix)]
fn same_entry(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_entry(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    false
}

pub(super) fn renamed_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    // EXTERNAL(rust-std): Path::join("") appends a trailing path separator.
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

pub(super) fn copy_entry(source: &Path, directory: &Path) -> io::Result<PathBuf> {
    let metadata = fs::symlink_metadata(source).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => io::Error::new(error.kind(), "it no longer exists"),
        _ => error,
    })?;
    let name = source
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "it has no name"))?
        .to_string_lossy()
        .into_owned();
    if !directory.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the folder to paste into no longer exists",
        ));
    }
    if metadata.is_dir() {
        if fs::canonicalize(directory)?.starts_with(fs::canonicalize(source)?) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a folder can’t be pasted into itself",
            ));
        }
        copy_folder(source, directory, &name)
    } else {
        copy_file(source, directory, &name)
    }
}

pub(super) fn attachment_folder(note_dir: &Path, in_assets: bool) -> PathBuf {
    if in_assets {
        note_dir.join("assets")
    } else {
        note_dir.to_path_buf()
    }
}

pub(super) fn copy_attachment(source: &Path, directory: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    copy_entry(source, directory)
}

pub(super) fn write_new_file(
    directory: &Path,
    stem: &str,
    extension: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    use std::io::Write as _;
    fs::create_dir_all(directory)?;
    for n in 1u64.. {
        let name = match n {
            1 => format!("{stem}.{extension}"),
            n => format!("{stem}-{n}.{extension}"),
        };
        let target = directory.join(name);
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        return match file.write_all(bytes) {
            Ok(()) => Ok(target),
            Err(error) => {
                drop(file);
                let _ = fs::remove_file(&target);
                Err(error)
            }
        };
    }
    unreachable!("file names never run out")
}

pub(super) fn is_inside(path: &Path, folder: &Path) -> bool {
    let resolve = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolve(path).starts_with(resolve(folder))
}

fn copy_file(source: &Path, directory: &Path, name: &str) -> io::Result<PathBuf> {
    for candidate in copy_names(name, false) {
        let target = directory.join(candidate);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
        return match fs::copy(source, &target) {
            Ok(_) => Ok(target),
            Err(error) => {
                let _ = fs::remove_file(&target);
                Err(error)
            }
        };
    }
    unreachable!("copy names never run out")
}

fn copy_folder(source: &Path, directory: &Path, name: &str) -> io::Result<PathBuf> {
    let staging = (1..)
        // EXTERNAL(posix): filenames near NAME_MAX (255 bytes) leave no room for a staging suffix, so use a short fixed prefix.
        .map(|n| directory.join(format!(".moonlit-copy-{n}")))
        .find_map(|path| match fs::create_dir(&path) {
            Ok(()) => Some(Ok(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
            Err(error) => Some(Err(error)),
        })
        .expect("staging names never run out")?;
    let result = copy_dir_contents(source, &staging).and_then(|()| {
        for candidate in copy_names(name, true) {
            let target = directory.join(candidate);
            // EXTERNAL(posix): rename(2) replaces an existing empty target directory, so skip existing paths first.
            if fs::symlink_metadata(&target).is_ok() {
                continue;
            }
            match fs::rename(&staging, &target) {
                Ok(()) => return Ok(target),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AlreadyExists
                            | io::ErrorKind::DirectoryNotEmpty
                            | io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("copy names never run out")
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn copy_dir_contents(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_dir_contents(&entry.path(), &target)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(entry.path())?, &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn copy_names(name: &str, is_dir: bool) -> impl Iterator<Item = String> {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !is_dir && !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let base = without_copy_suffix(stem).to_string();
    std::iter::once(name.to_string()).chain((1u64..).map(move |n| match n {
        1 => format!("{base} copy{extension}"),
        n => format!("{base} copy {n}{extension}"),
    }))
}

fn without_copy_suffix(stem: &str) -> &str {
    if let Some(base) = stem.strip_suffix(" copy") {
        return base;
    }
    match stem.rsplit_once(" copy ") {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit()) => base,
        _ => stem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_every_visible_folder_and_notes_and_attachments() {
        let root = std::env::temp_dir().join(format!("moonlit-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::create_dir_all(root.join("images")).unwrap();
        std::fs::write(root.join("images/photo.png"), b"").unwrap();
        std::fs::write(root.join("images/scan.PDF"), b"").unwrap();
        std::fs::create_dir_all(root.join("code")).unwrap();
        std::fs::write(root.join("code/main.rs"), b"").unwrap();
        std::fs::write(root.join("build.zip"), b"").unwrap();
        std::fs::create_dir_all(root.join("hidden-only")).unwrap();
        std::fs::write(root.join("hidden-only/.DS_Store"), b"").unwrap();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/a.md"), b"").unwrap();
        std::fs::write(root.join("b.md"), b"").unwrap();

        let entries = scan_folder(&root).unwrap();
        let names: Vec<_> = entries
            .iter()
            .map(|entry| {
                entry
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let images: Vec<_> = entries[3]
            .children
            .iter()
            .map(|entry| {
                entry
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let notes = markdown_files(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(
            names,
            ["code", "empty", "hidden-only", "images", "notes", "b.md"]
        );
        assert_eq!(images, ["photo.png", "scan.PDF"]);
        assert_eq!(notes, [root.join("notes/a.md"), root.join("b.md")]);
        let code = &entries[0];
        assert!(code.children.is_empty());
        assert!(code.has_visible);
        assert!(!entries[2].has_visible);
        let mut counts = HashMap::new();
        let total: usize = entries.iter().map(|e| e.count_files(&mut counts)).sum();
        assert_eq!(total, 2);
        assert_eq!(
            counts[&SharedString::from(root.join("images").to_string_lossy().into_owned())],
            0
        );
    }

    #[test]
    fn tells_notes_images_and_attachments_apart() {
        assert_eq!(file_kind(Path::new("a/Note.MD")), Some(FileKind::Markdown));
        assert_eq!(file_kind(Path::new("a/photo.JPG")), Some(FileKind::Image));
        assert_eq!(
            file_kind(Path::new("a/scan.pdf")),
            Some(FileKind::Attachment(AttachmentKind::Pdf))
        );
        assert_eq!(file_kind(Path::new("a/main.rs")), None);
        assert_eq!(file_kind(Path::new("a/README")), None);
    }

    #[test]
    fn gives_an_image_a_paragraph_of_its_own() {
        assert_eq!(
            embed_padding("Some ", "text", Some(false), None),
            ("\n\n", "\n\n")
        );
        assert_eq!(embed_padding("", "", Some(true), Some(true)), ("\n", "\n"));
        assert_eq!(embed_padding("", "", Some(false), Some(false)), ("", ""));
        assert_eq!(embed_padding("", "", None, None), ("", ""));
        assert_eq!(embed_padding("End.", "", Some(true), None), ("\n\n", ""));
        assert_eq!(embed_padding("    ", "", Some(false), None), ("\n", ""));
    }

    #[test]
    fn links_relative_to_the_note() {
        let root = Path::new("/notes");
        assert_eq!(
            markdown_link(root, Path::new("/notes/assets/photo.png")),
            "![photo](assets/photo.png)"
        );
        assert_eq!(
            markdown_link(&root.join("daily"), Path::new("/notes/assets/scan.pdf")),
            "[scan.pdf](../assets/scan.pdf)"
        );
        assert_eq!(
            markdown_link(&root.join("daily"), Path::new("/notes/Ideas.md")),
            "[Ideas](../Ideas.md)"
        );
        assert_eq!(
            markdown_link(root, Path::new("/notes/my files/shot (2) [x].png")),
            "![shot (2) x](<my files/shot (2) [x].png>)"
        );
        assert_eq!(
            markdown_link(root, Path::new("/notes/what? #2 100%:a.png")),
            "![what? #2 100%:a](<what%3F %232 100%25%3Aa.png>)"
        );
        assert_eq!(
            markdown_link(Path::new(""), Path::new("/notes/a.png")),
            "![a](a.png)"
        );
        assert_eq!(
            markdown_link(root, Path::new("/notes/a<b>.png")),
            "![a<b>](<a\\<b\\>.png>)"
        );
    }

    #[test]
    fn finds_linked_notes_anywhere_in_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::create_dir_all(root.join("projects/old")).unwrap();
        std::fs::write(root.join("projects/Plan.md"), b"").unwrap();
        std::fs::write(root.join("projects/old/plan.md"), b"").unwrap();
        std::fs::write(root.join("projects/old/Notes.md"), b"").unwrap();

        assert_eq!(
            find_note(root, Path::new("plan.md")),
            Some(root.join("projects/Plan.md"))
        );
        assert_eq!(
            find_note(root, Path::new("old/Plan.md")),
            Some(root.join("projects/old/plan.md"))
        );
        assert_eq!(
            find_note(root, Path::new("notes.md")),
            Some(root.join("projects/old/Notes.md"))
        );
        assert_eq!(find_note(root, Path::new("Missing.md")), None);
    }

    #[test]
    fn copies_keep_their_name_where_it_is_free() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir(root.join("archive")).unwrap();
        fs::write(root.join("plan.md"), b"# Plan").unwrap();

        let copy = copy_entry(&root.join("plan.md"), &root.join("archive")).unwrap();

        assert_eq!(copy, root.join("archive/plan.md"));
        assert_eq!(fs::read(&copy).unwrap(), b"# Plan");
        assert_eq!(fs::read(root.join("plan.md")).unwrap(), b"# Plan");
    }

    #[test]
    fn copies_beside_a_taken_name_count_up_and_overwrite_nothing() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::write(root.join("plan.md"), b"original").unwrap();
        fs::write(root.join("plan copy 2.md"), b"keep").unwrap();

        let source = root.join("plan.md");
        assert_eq!(
            copy_entry(&source, root).unwrap(),
            root.join("plan copy.md")
        );
        assert_eq!(
            copy_entry(&source, root).unwrap(),
            root.join("plan copy 3.md")
        );
        assert_eq!(fs::read(root.join("plan copy 2.md")).unwrap(), b"keep");
        assert_eq!(
            copy_entry(&root.join("plan copy.md"), root).unwrap(),
            root.join("plan copy 4.md")
        );
        assert_eq!(fs::read(root.join("plan copy 4.md")).unwrap(), b"original");
    }

    #[test]
    fn copies_whole_folders_without_following_links() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let notes = root.join("notes");
        fs::create_dir_all(notes.join("images")).unwrap();
        fs::write(notes.join("a.md"), b"![](images/photo.png)").unwrap();
        fs::write(notes.join("images/photo.png"), b"png").unwrap();
        fs::write(notes.join(".hidden"), b"").unwrap();
        std::os::unix::fs::symlink("..", notes.join("images/up")).unwrap();

        let copy = copy_entry(&notes, root).unwrap();

        assert_eq!(copy, root.join("notes copy"));
        assert_eq!(
            fs::read(copy.join("a.md")).unwrap(),
            b"![](images/photo.png)"
        );
        assert_eq!(fs::read(copy.join("images/photo.png")).unwrap(), b"png");
        assert!(copy.join(".hidden").is_file());
        assert_eq!(
            fs::read_link(copy.join("images/up")).unwrap(),
            Path::new("..")
        );
        let mut names: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["notes", "notes copy"]);
    }

    #[test]
    fn puts_attachments_in_assets_or_beside_the_note() {
        let notes = Path::new("/notes/daily");
        assert_eq!(
            attachment_folder(notes, true),
            Path::new("/notes/daily/assets")
        );
        assert_eq!(attachment_folder(notes, false), notes);
    }

    #[test]
    fn writes_new_files_under_a_free_name_and_makes_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let assets = root.path().join("notes/assets");

        let first = write_new_file(&assets, "image-20261202-143015", "png", b"one").unwrap();
        let second = write_new_file(&assets, "image-20261202-143015", "png", b"two").unwrap();
        fs::write(assets.join("image-20261202-143015-3.png"), b"taken").unwrap();
        let fourth = write_new_file(&assets, "image-20261202-143015", "png", b"four").unwrap();

        assert_eq!(first, assets.join("image-20261202-143015.png"));
        assert_eq!(second, assets.join("image-20261202-143015-2.png"));
        assert_eq!(fourth, assets.join("image-20261202-143015-4.png"));
        assert_eq!(fs::read(&first).unwrap(), b"one");
        assert_eq!(fs::read(&second).unwrap(), b"two");
        assert_eq!(
            fs::read(assets.join("image-20261202-143015-3.png")).unwrap(),
            b"taken"
        );
        assert_eq!(fs::read(&fourth).unwrap(), b"four");
    }

    #[test]
    fn copies_attachments_into_a_new_folder_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let downloads = root.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        fs::write(downloads.join("photo.png"), b"new").unwrap();
        let assets = root.join("notes/assets");

        let first = copy_attachment(&downloads.join("photo.png"), &assets).unwrap();
        let second = copy_attachment(&downloads.join("photo.png"), &assets).unwrap();

        assert_eq!(first, assets.join("photo.png"));
        assert_eq!(second, assets.join("photo copy.png"));
        assert_eq!(fs::read(&first).unwrap(), b"new");
        assert_eq!(fs::read(downloads.join("photo.png")).unwrap(), b"new");
    }

    #[test]
    fn tells_files_inside_a_folder_from_files_beside_it() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("notes/assets")).unwrap();
        fs::create_dir_all(root.join("notes-archive")).unwrap();
        fs::write(root.join("notes/assets/a.png"), b"").unwrap();
        fs::write(root.join("notes-archive/b.png"), b"").unwrap();
        std::os::unix::fs::symlink(root.join("notes"), root.join("link")).unwrap();

        assert!(is_inside(
            &root.join("notes/assets/a.png"),
            &root.join("notes")
        ));
        assert!(is_inside(
            &root.join("link/assets/a.png"),
            &root.join("notes")
        ));
        assert!(!is_inside(
            &root.join("notes-archive/b.png"),
            &root.join("notes")
        ));
    }

    #[test]
    fn refuses_to_paste_a_folder_into_itself() {
        let root = tempfile::tempdir().unwrap();
        let notes = root.path().join("notes");
        fs::create_dir_all(notes.join("daily")).unwrap();

        for directory in [notes.clone(), notes.join("daily")] {
            let error = copy_entry(&notes, &directory).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(fs::read_dir(notes.join("daily")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&notes).unwrap().count(), 1);
    }

    #[test]
    fn pastes_into_a_folder_that_only_shares_a_name_prefix() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::create_dir_all(root.join("notes-archive")).unwrap();

        let copy = copy_entry(&root.join("notes"), &root.join("notes-archive")).unwrap();

        assert_eq!(copy, root.join("notes-archive/notes"));
    }

    #[test]
    fn reports_a_source_or_destination_that_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let error = copy_entry(&root.join("gone.md"), root).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "it no longer exists");

        fs::write(root.join("plan.md"), b"").unwrap();
        let error = copy_entry(&root.join("plan.md"), &root.join("gone")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(
            error.to_string(),
            "the folder to paste into no longer exists"
        );
    }

    #[test]
    fn copies_folders_with_names_near_the_length_limit() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let name = "n".repeat(250);
        fs::create_dir(root.join(&name)).unwrap();
        fs::write(root.join(&name).join("a.md"), b"").unwrap();

        let copy = copy_entry(&root.join(&name), root).unwrap();
        assert_eq!(copy, root.join(format!("{name} copy")));
        assert!(copy.join("a.md").is_file());
    }

    #[test]
    fn names_copies_before_the_extension() {
        let names = |name, is_dir| copy_names(name, is_dir).take(3).collect::<Vec<_>>();
        assert_eq!(names("a.md", false), ["a.md", "a copy.md", "a copy 2.md"]);
        assert_eq!(names("a copy 7.md", false)[1], "a copy.md");
        assert_eq!(names("v1.2", true)[1], "v1.2 copy");
        assert_eq!(names(".env", false)[1], ".env copy");
        assert_eq!(names("hard copy x", true)[1], "hard copy x copy");
    }

    #[test]
    fn rejects_unusable_names() {
        assert!(name_error("Drafts", true).is_none());
        assert!(name_error("草稿.md", false).is_none());
        assert!(name_error("", true).is_some());
        assert!(name_error("..", true).is_some());
        assert!(name_error("a/b", false).is_some());
        assert!(name_error(".git", true).is_some());
        assert!(name_error(".plan.md", false).is_some());
    }

    #[test]
    fn renames_files_and_folders_in_place() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("notes/daily")).unwrap();
        fs::write(root.join("notes/daily/a.md"), b"# A").unwrap();

        let file = rename_entry(&root.join("notes/daily/a.md"), "b.md").unwrap();
        assert_eq!(file, root.join("notes/daily/b.md"));
        assert_eq!(fs::read(&file).unwrap(), b"# A");
        assert!(!root.join("notes/daily/a.md").exists());

        let folder = rename_entry(&root.join("notes"), "journal").unwrap();
        assert_eq!(folder, root.join("journal"));
        assert!(root.join("journal/daily/b.md").is_file());
        assert!(!root.join("notes").exists());
    }

    #[test]
    fn renames_never_replace_a_taken_name() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::write(root.join("a.md"), b"a").unwrap();
        fs::write(root.join("b.md"), b"b").unwrap();
        fs::create_dir(root.join("empty")).unwrap();
        fs::create_dir(root.join("notes")).unwrap();

        let error = rename_entry(&root.join("a.md"), "b.md").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(root.join("a.md")).unwrap(), b"a");
        assert_eq!(fs::read(root.join("b.md")).unwrap(), b"b");
        let error = rename_entry(&root.join("notes"), "empty").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(root.join("notes").is_dir());
    }

    #[test]
    fn renames_a_change_of_case_alone() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::write(root.join("plan.md"), b"plan").unwrap();

        let renamed = rename_entry(&root.join("plan.md"), "Plan.md").unwrap();

        assert_eq!(renamed, root.join("Plan.md"));
        let names: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Plan.md"]);
    }

    #[test]
    fn a_name_is_taken_only_by_another_entry() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::write(root.join("a.md"), b"").unwrap();
        fs::write(root.join("b.md"), b"").unwrap();
        let a = root.join("a.md");

        assert!(is_taken(&a, "b.md"));
        assert!(!is_taken(&a, "a.md"));
        assert!(!is_taken(&a, "c.md"));
    }

    #[test]
    fn reports_a_renamed_entry_that_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let error = rename_entry(&root.path().join("gone.md"), "new.md").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "it no longer exists");
    }

    #[test]
    fn reports_a_trashed_entry_that_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let error = trash_entry(&root.path().join("gone.md")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "it no longer exists");
    }

    #[test]
    fn deletes_files_and_folders_but_not_what_links_point_to() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("notes/daily")).unwrap();
        fs::write(root.join("notes/daily/a.md"), b"# A").unwrap();
        fs::write(root.join("b.md"), b"# B").unwrap();
        fs::write(root.join("kept.md"), b"# Kept").unwrap();
        std::os::unix::fs::symlink(root.join("kept.md"), root.join("link.md")).unwrap();

        delete_entry(&root.join("b.md")).unwrap();
        delete_entry(&root.join("notes")).unwrap();
        delete_entry(&root.join("link.md")).unwrap();

        assert!(!root.join("b.md").exists());
        assert!(!root.join("notes").exists());
        assert!(fs::symlink_metadata(root.join("link.md")).is_err());
        assert_eq!(fs::read(root.join("kept.md")).unwrap(), b"# Kept");
        let error = delete_entry(&root.join("b.md")).unwrap_err();
        assert_eq!(error.to_string(), "it no longer exists");
    }

    #[test]
    fn moves_paths_inside_a_renamed_folder() {
        let (from, to) = (Path::new("/n/notes"), Path::new("/n/journal"));
        assert_eq!(
            renamed_path(Path::new("/n/notes"), from, to),
            Some(PathBuf::from("/n/journal"))
        );
        assert_eq!(
            renamed_path(Path::new("/n/notes/daily/a.md"), from, to),
            Some(PathBuf::from("/n/journal/daily/a.md"))
        );
        assert_eq!(renamed_path(Path::new("/n/notes-old/a.md"), from, to), None);
    }
}
