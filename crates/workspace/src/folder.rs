use gpui_kit::SharedString;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gpui_kit::component::tree::TreeItem;

/// The name of the row an empty folder shows. Hidden names are never listed,
/// so it cannot collide with a real entry, and its parent is the folder.
const EMPTY_PLACEHOLDER: &str = ".empty";

/// Filesystem snapshots cross the background/UI boundary without GPUI state.
pub(super) struct FolderEntry {
    path: PathBuf,
    is_dir: bool,
    children: Vec<FolderEntry>,
    /// Whether a folder holds any visible entry, listed or not.
    has_visible: bool,
}

impl FolderEntry {
    /// The tree item for this entry. A folder with nothing to list gets a
    /// disabled child, "Empty" or "No Markdown files": the tree treats only
    /// items with children as folders.
    pub(super) fn into_tree_item(self, expanded: &HashSet<SharedString>) -> TreeItem {
        let label = self
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let id: SharedString = self.path.to_string_lossy().into_owned().into();
        let is_expanded = expanded.contains(&id);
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

    /// Record how many Markdown files each folder holds, at any depth, and
    /// return this entry's count. Attachments are listed but not counted:
    /// the count says how many notes a folder holds.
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

/// Skip hidden directories and symlinks; never follow cycles or leave the folder.
///
/// Every visible directory is listed, so a folder of only images, such as
/// `assets`, shows up beside the notes that link into it. Files are listed
/// when Moonlit opens them: notes, images and other attachments.
pub(super) fn scan_folder(path: &Path) -> std::io::Result<Vec<FolderEntry>> {
    scan_dir(path).map(|(entries, _)| entries)
}

/// ASCII case-insensitive comparison of two file names without allocating.
/// Matches `OsStr::to_ascii_lowercase` ordering byte-for-byte.
fn cmp_name_ascii_ci(a: Option<&OsStr>, b: Option<&OsStr>) -> Ordering {
    let a = a.unwrap_or_default().as_encoded_bytes();
    let b = b.unwrap_or_default().as_encoded_bytes();
    a.iter()
        .map(u8::to_ascii_lowercase)
        .cmp(b.iter().map(u8::to_ascii_lowercase))
}

/// The directory's listed entries, and whether it has any visible entry.
fn scan_dir(path: &Path) -> std::io::Result<(Vec<FolderEntry>, bool)> {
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
            let (children, has_visible) = scan_dir(&path)?;
            entries.push(FolderEntry {
                path,
                is_dir: true,
                children,
                has_visible,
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
    Ok((entries, has_visible))
}

/// Every Markdown file the sidebar lists for `folder`, in its order:
/// folders before files, each by name.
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

/// What a listed file is, which decides how it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileKind {
    /// A note, opened in a tab.
    Markdown,
    /// An image Moonlit can draw, shown in the image viewer.
    Image,
    /// Any other attachment, opened in its default app.
    Attachment(AttachmentKind),
}

/// Images GPUI decodes, so the viewer can show them.
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "tif", "tiff", "ico",
];

/// Attachments open externally, even when their icon represents an image.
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

/// How the sidebar treats the file at `path`, or `None` if it does not
/// list it. Decided by extension, without case.
pub(super) fn file_kind(path: &Path) -> Option<FileKind> {
    // Runs for every sidebar row as it draws, so it compares in place
    // rather than lowercasing a copy.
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

/// A Markdown link from a note in `from_dir` to the file at `target`:
/// `![name](path)` for an image, which embeds it, `[name](path)` for
/// anything else. The path is relative, with `/` between parts, so the
/// link works wherever the folder goes, on GitHub and in exports. A path
/// with spaces or brackets is written as `<path>`, which CommonMark reads
/// as it is. `from_dir` that is not absolute, as for an untitled note with
/// no folder open, links from beside the target.
pub(super) fn markdown_link(from_dir: &Path, target: &Path) -> String {
    let from_dir = match target.parent() {
        Some(parent) if !from_dir.is_absolute() => parent,
        _ => from_dir,
    };
    // Readers cut a link at `#` or `?`, decode `%XX` and take `name:` as
    // a scheme, so those characters in a file name are escaped.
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
    // Brackets in the text would end it early.
    .replace(['[', ']'], "");
    let embed = if kind == Some(FileKind::Image) {
        "!"
    } else {
        ""
    };
    format!("{embed}[{text}]({destination})")
}

/// What goes before and after an image link inserted at a cursor, so the
/// image is a paragraph of its own: the preview, like GitHub, draws an
/// image there and shows only its name inside a sentence. `before` and
/// `after` are the cursor's line on each side of it; `above` and `below`
/// say whether the lines next to it have text, if there are any.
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
    // Indentation before the cursor would make four spaces a code block;
    // the link starts the next line, and the spaces leave a blank line.
    let before = if !before.is_empty() && before.trim().is_empty() {
        "\n"
    } else {
        padding(before, above)
    };
    (before, padding(after, below))
}

/// `target` as seen from `from_dir`, both absolute: `img/a.png`,
/// `../assets/a.png`.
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

/// The Markdown file in `folder` that a link such as `Note.md` or
/// `sub/Note.md` names, the way Obsidian resolves `[[Note]]`: a file whose
/// path ends with the link, compared without case, and of several, the one
/// nearest the top of the folder.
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

/// Why `name` cannot name a file or folder the sidebar lists, if it cannot.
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

/// Rename `source` to `name` in the folder it is in and return the new
/// path. An entry that already has the name is never replaced. A change of
/// case alone, `plan.md` to `Plan.md`, finds the entry itself under the new
/// name on a case-insensitive volume, and goes ahead.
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

/// `path`'s metadata, or an error that reads as a reason if it is gone: a
/// sidebar row can outlive its entry, deleted or renamed in Finder.
fn existing_entry(path: &Path) -> io::Result<fs::Metadata> {
    fs::symlink_metadata(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => io::Error::new(error.kind(), "it no longer exists"),
        _ => error,
    })
}

/// Move `path`, a file or a folder with everything in it, to the Trash, from
/// which Finder can restore it. As VS Code and Zed do on macOS, this asks
/// `NSFileManager`, which picks a free name in the Trash and needs no
/// permission to script Finder. A volume with no Trash, such as some network
/// shares, fails with [`io::ErrorKind::Unsupported`].
pub(super) fn trash_entry(path: &Path) -> io::Result<()> {
    existing_entry(path)?;
    move_to_trash(path)
}

/// Delete `path`, a file or a folder with everything in it, for good: for a
/// volume with no Trash, as Finder's Delete Immediately. A link goes, not
/// what it points to.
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
    // Background threads have no pool of their own to release Foundation's
    // temporary objects into.
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| {
                let cocoa = *error.domain() == *unsafe { NSCocoaErrorDomain };
                if cocoa && error.code() == NSFeatureUnsupportedError {
                    io::Error::new(io::ErrorKind::Unsupported, "its volume has no Trash")
                } else if cocoa && error.code() == NSFileNoSuchFileError {
                    io::Error::new(io::ErrorKind::NotFound, "it no longer exists")
                } else {
                    // The reason alone, "You don’t have permission.": the
                    // description repeats the name and the failed move.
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

/// Whether `name`, beside `path`, names an entry other than `path` itself.
/// A change of case or of Unicode normalization alone finds `path` itself
/// on macOS's default volumes, so it is not taken; on a case-sensitive
/// volume it may be.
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

/// `path` with its leading `from` swapped for `to`: where something at
/// `path` is once `from` is renamed to `to`. `None` if `path` is not `from`
/// or inside it.
pub(super) fn renamed_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    // `to.join("")` would add a trailing separator.
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

/// Copy `source`, a file or a folder, into `directory` and return the copy's
/// path. The copy keeps its name where that is free, else takes the first
/// free one of `name copy`, `name copy 2`, and so on, as in Finder. Nothing
/// is ever overwritten.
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
        // Copying `notes` into `notes/daily` would copy its own copy over
        // and over, a level deeper each time.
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

/// The folder pasted and dropped files go in for a note in `note_dir`:
/// `assets` beside the note, or the note's own folder.
pub(super) fn attachment_folder(note_dir: &Path, in_assets: bool) -> PathBuf {
    if in_assets {
        note_dir.join("assets")
    } else {
        note_dir.to_path_buf()
    }
}

/// Copy the file at `source` into `directory`, made first if it is not
/// there yet, under the first free name as [`copy_entry`] picks it.
pub(super) fn copy_attachment(source: &Path, directory: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    copy_entry(source, directory)
}

/// Write `bytes` into `directory`, made first if it is not there yet, as
/// `stem.extension`, or if that is taken `stem-2.extension` and so on, and
/// return the new file's path. Nothing is ever overwritten.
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
        // Creating the file claims its name, as in `copy_file`.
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

/// Whether `path` is in `folder` or below it, after resolving links, so a
/// file reached through `/tmp` is found in `/private/tmp`.
pub(super) fn is_inside(path: &Path, folder: &Path) -> bool {
    let resolve = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolve(path).starts_with(resolve(folder))
}

fn copy_file(source: &Path, directory: &Path, name: &str) -> io::Result<PathBuf> {
    for candidate in copy_names(name, false) {
        let target = directory.join(candidate);
        // Creating the file claims its name, so a file that appeared there
        // since the name was chosen is never written over.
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

/// Build the copy under a hidden name, which the sidebar never lists, then
/// rename it into place: a half-made copy never shows, and a failed one
/// leaves nothing behind.
fn copy_folder(source: &Path, directory: &Path, name: &str) -> io::Result<PathBuf> {
    let staging = (1..)
        // Not named after the source: a name near the length limit would
        // leave no room for a suffix.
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
            // A rename replaces an empty folder, so check first. One made in
            // the moment between is empty, and losing it loses nothing.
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

/// Copy everything in `from` into the existing folder `to`: hidden files and
/// files the sidebar does not list too, since notes link to their images.
/// Links are copied as links, not followed, so a link to an enclosing folder
/// cannot loop.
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
        // Sockets and pipes have no contents to copy.
    }
    Ok(())
}

/// The names a copy of `name` may take, best first: `name` itself, then
/// `name copy`, `name copy 2`, and so on, before a file's extension. A copy
/// of a copy counts on from its base name rather than reading `copy copy`.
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

/// `plan` from `plan copy` or `plan copy 3`; any other stem as it is.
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
        // Folder search and the counts see notes alone.
        assert_eq!(notes, [root.join("notes/a.md"), root.join("b.md")]);
        // A folder of only code shows its placeholder; a hidden file
        // leaves a folder empty.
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
        // Mid-sentence: the line splits around it.
        assert_eq!(
            embed_padding("Some ", "text", Some(false), None),
            ("\n\n", "\n\n")
        );
        // On an empty line between paragraphs: a blank line each side.
        assert_eq!(embed_padding("", "", Some(true), Some(true)), ("\n", "\n"));
        // Already apart, or at either end of the note: nothing to add.
        assert_eq!(embed_padding("", "", Some(false), Some(false)), ("", ""));
        assert_eq!(embed_padding("", "", None, None), ("", ""));
        assert_eq!(embed_padding("End.", "", Some(true), None), ("\n\n", ""));
        // After indentation, which would make it code.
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
        // Spaces and brackets keep the path whole; brackets leave the text.
        assert_eq!(
            markdown_link(root, Path::new("/notes/my files/shot (2) [x].png")),
            "![shot (2) x](<my files/shot (2) [x].png>)"
        );
        // Characters readers take for an anchor, a query, an escape or
        // a scheme are escaped.
        assert_eq!(
            markdown_link(root, Path::new("/notes/what? #2 100%:a.png")),
            "![what? #2 100%:a](<what%3F %232 100%25%3Aa.png>)"
        );
        // With nowhere to link from, the link starts beside the file.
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

        // By name, the shallowest match wins, whatever its case.
        assert_eq!(
            find_note(root, Path::new("plan.md")),
            Some(root.join("projects/Plan.md"))
        );
        // A path narrows the match to that folder.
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
        // `plan copy 2.md` is taken, and is left as it was.
        assert_eq!(
            copy_entry(&source, root).unwrap(),
            root.join("plan copy 3.md")
        );
        assert_eq!(fs::read(root.join("plan copy 2.md")).unwrap(), b"keep");
        // A copy of a copy counts on instead of reading `copy copy`.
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
        // A link to the folder it is in would loop if followed.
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
        // No staging folder is left behind.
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
        // The source stays where it was.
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
        // The same folder through a link still counts as inside.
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

        // `name copy` is 255 bytes, at the limit; a staging name built from
        // `name` would be past it.
        let copy = copy_entry(&root.join(&name), root).unwrap();
        assert_eq!(copy, root.join(format!("{name} copy")));
        assert!(copy.join("a.md").is_file());
    }

    #[test]
    fn names_copies_before_the_extension() {
        let names = |name, is_dir| copy_names(name, is_dir).take(3).collect::<Vec<_>>();
        assert_eq!(names("a.md", false), ["a.md", "a copy.md", "a copy 2.md"]);
        assert_eq!(names("a copy 7.md", false)[1], "a copy.md");
        // Folders and dotfiles have no extension to keep last.
        assert_eq!(names("v1.2", true)[1], "v1.2 copy");
        assert_eq!(names(".env", false)[1], ".env copy");
        // `copy` alone or with a non-number after it is part of the name.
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
        // A plain rename would replace an empty folder.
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

    // Only a missing entry is tried: a test that succeeded would fill the
    // real Trash.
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
        // A name that only starts the same is another entry.
        assert_eq!(renamed_path(Path::new("/n/notes-old/a.md"), from, to), None);
    }
}
