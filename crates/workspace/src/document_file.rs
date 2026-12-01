use std::fs::{File, Metadata};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Where the open document lives and whether it has unsaved edits.
///
/// Edits and saves are counted rather than flagged, so a save that finishes
/// after further typing still leaves the document marked as edited.
#[derive(Debug, Default)]
pub struct DocumentFile {
    path: Option<PathBuf>,
    edit_revision: u64,
    saved_revision: u64,
    /// The file as of the last read or save, to tell whether another app
    /// wrote it since. `None` for a document never saved, or a file whose
    /// details could not be read.
    disk: Option<DiskStamp>,
}

/// A file's modification time and length, and a hash of its contents, as of
/// the last read or save.
///
/// A file with the same time and length is taken as unchanged without
/// reading it. One with a different time or length is read and hashed: tools
/// such as `git stash pop` or another editor's save rewrite files without
/// changing them, and that is no conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskStamp {
    modified: SystemTime,
    len: u64,
    hash: u64,
}

impl DiskStamp {
    fn new(metadata: &Metadata, contents: &[u8]) -> Option<Self> {
        Some(Self {
            modified: metadata.modified().ok()?,
            len: metadata.len(),
            hash: hash(contents),
        })
    }

    fn same_metadata(&self, metadata: &Metadata) -> bool {
        metadata.modified().ok() == Some(self.modified) && metadata.len() == self.len
    }
}

fn hash(contents: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    contents.hash(&mut hasher);
    hasher.finish()
}

/// How the file at a path compares with a [`DiskStamp`]; see
/// [`check_disk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskCheck {
    /// The file has the stamp's contents, under this stamp now.
    Unchanged(DiskStamp),
    /// Another app wrote different contents.
    Changed(ChangedFile),
    /// There is no file at the path.
    Missing,
}

/// What another app left in a file: its contents, read to compare them, and
/// their stamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub stamp: Option<DiskStamp>,
    pub contents: Vec<u8>,
}

/// Compare the file at `path` with `expected`, reading it only if its time
/// or length differ.
pub fn check_disk(path: &Path, expected: DiskStamp) -> io::Result<DiskCheck> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(DiskCheck::Missing),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if expected.same_metadata(&metadata) {
        return Ok(DiskCheck::Unchanged(expected));
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    Ok(match DiskStamp::new(&metadata, &contents) {
        Some(current) if current.hash == expected.hash => DiskCheck::Unchanged(current),
        stamp => DiskCheck::Changed(ChangedFile { stamp, contents }),
    })
}

/// Why [`write_unless_changed`] did not write.
#[derive(Debug)]
pub enum WriteError {
    /// Another app wrote the file after the document last read or saved it.
    ChangedOnDisk,
    Io(io::Error),
}

impl From<io::Error> for WriteError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Read the file at `path` and its stamp. Both come from one open file, so
/// the stamp describes the text read.
pub fn read_with_stamp(path: &Path) -> io::Result<(String, Option<DiskStamp>)> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let stamp = DiskStamp::new(&metadata, text.as_bytes());
    Ok((text, stamp))
}

/// Create an empty file at `path`, failing if one exists, and return its
/// stamp.
pub fn create_new(path: &Path) -> io::Result<Option<DiskStamp>> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    Ok(DiskStamp::new(&file.metadata()?, b""))
}

/// Write `text` to `path` and return the file's new stamp.
///
/// With `expected`, the write happens only if the file still has the
/// stamp's contents or no longer exists, so edits another app saved
/// meanwhile are not silently replaced. Without it, the file is written
/// regardless, as for a new document or after the user agreed to replace
/// the file.
pub fn write_unless_changed(
    path: &Path,
    text: &str,
    expected: Option<DiskStamp>,
) -> Result<Option<DiskStamp>, WriteError> {
    if let Some(expected) = expected
        && let DiskCheck::Changed(_) = check_disk(path, expected)?
    {
        return Err(WriteError::ChangedOnDisk);
    }
    // Write in place, as Zed does, so the file keeps its permissions,
    // extended attributes and hard links.
    let mut file = File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.flush()?;
    Ok(DiskStamp::new(&file.metadata()?, text.as_bytes()))
}

impl DocumentFile {
    /// A document freshly read from, or written to, `path`, whose file had
    /// `disk` as its stamp.
    pub fn saved(path: PathBuf, disk: Option<DiskStamp>) -> Self {
        Self {
            path: Some(path),
            disk,
            ..Self::default()
        }
    }

    /// The file's stamp as of the last read or save.
    pub fn disk_stamp(&self) -> Option<DiskStamp> {
        self.disk
    }

    /// Record that the file now has stamp `disk`, as after another app
    /// rewrote it unchanged, or after the document took in its new text.
    pub fn set_disk_stamp(&mut self, disk: Option<DiskStamp>) {
        self.disk = disk;
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The file name, or `Untitled` for a document never saved.
    pub fn display_name(&self) -> String {
        self.path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".to_string())
    }

    pub fn is_dirty(&self) -> bool {
        self.edit_revision != self.saved_revision
    }

    /// Record an edit and return the revision it produced.
    pub fn record_edit(&mut self) -> u64 {
        self.edit_revision += 1;
        self.edit_revision
    }

    /// The revision a save started now would write.
    pub fn edit_revision(&self) -> u64 {
        self.edit_revision
    }

    /// Follow the file to `path` after it was renamed on disk. Edits not yet
    /// saved stay, and the next save writes them there.
    pub fn moved_to(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    /// Record that the text as of `revision` matches the file, as after the
    /// document took in what another app wrote to it.
    pub fn record_saved_revision(&mut self, revision: u64) {
        self.saved_revision = revision;
    }

    /// Record that the text as of `revision` was written to `path`, leaving
    /// the file with stamp `disk`.
    pub fn record_save(&mut self, path: PathBuf, revision: u64, disk: Option<DiskStamp>) {
        self.path = Some(path);
        self.saved_revision = revision;
        self.disk = disk;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untitled_until_saved() {
        let mut document = DocumentFile::default();
        assert_eq!(document.display_name(), "Untitled");
        assert!(!document.is_dirty());

        let revision = document.record_edit();
        assert!(document.is_dirty());
        document.record_save(PathBuf::from("/notes/today.md"), revision, None);
        assert_eq!(document.display_name(), "today.md");
        assert!(!document.is_dirty());
    }

    #[test]
    fn edits_during_a_save_keep_the_document_dirty() {
        let mut document = DocumentFile::saved(PathBuf::from("a.md"), None);
        document.record_edit();
        let saving = document.edit_revision();
        document.record_edit();
        document.record_save(PathBuf::from("a.md"), saving, None);
        assert!(document.is_dirty());
    }

    /// Give `path` a modification time of its own, so tests do not depend
    /// on two writes landing at different instants.
    fn touch(path: &Path, seconds: u64) {
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    /// Write `text` to a fresh file and read it back as a document would.
    fn opened(dir: &Path, text: &str) -> (PathBuf, DiskStamp) {
        let path = dir.join("notes.md");
        std::fs::write(&path, text).unwrap();
        touch(&path, 1_000);
        let (read, stamp) = read_with_stamp(&path).unwrap();
        assert_eq!(read, text);
        (path, stamp.unwrap())
    }

    #[test]
    fn saving_over_an_unchanged_file_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "# Notes\n");

        let written = write_unless_changed(&path, "# Notes\n\nMore.\n", Some(stamp))
            .unwrap()
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# Notes\n\nMore.\n"
        );
        assert_eq!(read_with_stamp(&path).unwrap().1, Some(written));
        assert_eq!(
            check_disk(&path, written).unwrap(),
            DiskCheck::Unchanged(written)
        );

        // The stamp of a save lets the next save through.
        write_unless_changed(&path, "# Notes\n", Some(written)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Notes\n");
    }

    #[test]
    fn a_file_another_app_wrote_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "# Notes\n");

        // Another app saves a longer version.
        std::fs::write(&path, "# Notes\n\nFrom my phone.\n").unwrap();
        let DiskCheck::Changed(changed) = check_disk(&path, stamp).unwrap() else {
            panic!("another app's text is a change");
        };
        assert_eq!(changed.contents, b"# Notes\n\nFrom my phone.\n");
        assert_eq!(changed.stamp, read_with_stamp(&path).unwrap().1);
        let result = write_unless_changed(&path, "# Mine\n", Some(stamp));
        assert!(matches!(result, Err(WriteError::ChangedOnDisk)));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# Notes\n\nFrom my phone.\n"
        );
    }

    #[test]
    fn a_same_length_change_is_caught_by_its_time() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "aaaa");

        std::fs::write(&path, "bbbb").unwrap();
        touch(&path, 2_000);
        let result = write_unless_changed(&path, "cccc", Some(stamp));
        assert!(matches!(result, Err(WriteError::ChangedOnDisk)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "bbbb");
    }

    #[test]
    fn a_change_of_length_is_caught_at_the_same_time() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "short");

        // A tool that restores the time after writing, as some sync tools do.
        std::fs::write(&path, "much longer").unwrap();
        touch(&path, 1_000);
        let result = write_unless_changed(&path, "mine", Some(stamp));
        assert!(matches!(result, Err(WriteError::ChangedOnDisk)));
    }

    #[test]
    fn a_rewrite_with_the_same_contents_is_no_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "# Notes\n");

        // Another editor saves the file without changing it.
        std::fs::write(&path, "# Notes\n").unwrap();
        touch(&path, 2_000);
        let DiskCheck::Unchanged(current) = check_disk(&path, stamp).unwrap() else {
            panic!("an identical rewrite is not a change");
        };
        assert_ne!(current, stamp);
        assert_eq!(read_with_stamp(&path).unwrap().1, Some(current));

        write_unless_changed(&path, "# Mine\n", Some(stamp)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Mine\n");
    }

    #[test]
    fn an_unchanged_file_is_not_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "# Notes\n");

        // Same time and length: taken as unchanged, without hashing, so a
        // stamp whose hash no longer matches still passes.
        let stale = DiskStamp { hash: 0, ..stamp };
        assert_eq!(
            check_disk(&path, stale).unwrap(),
            DiskCheck::Unchanged(stale)
        );
    }

    #[test]
    fn replacing_without_a_stamp_writes_regardless() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        std::fs::write(&path, "theirs").unwrap();

        write_unless_changed(&path, "mine", None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
    }

    #[test]
    fn a_deleted_file_is_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "# Notes\n");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(check_disk(&path, stamp).unwrap(), DiskCheck::Missing);

        let written = write_unless_changed(&path, "# Notes\n", Some(stamp)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Notes\n");
        assert!(written.is_some());
    }

    #[test]
    fn a_created_file_saves_without_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.md");
        let stamp = create_new(&path).unwrap();
        assert_eq!(stamp, read_with_stamp(&path).unwrap().1);
        assert!(create_new(&path).is_err());

        write_unless_changed(&path, "# New\n", stamp).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# New\n");
    }

    #[test]
    fn a_failed_write_reports_the_error() {
        let dir = tempfile::tempdir().unwrap();
        // A folder where the file should be cannot be written as a file.
        let path = dir.path().join("notes.md");
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            write_unless_changed(&path, "mine", None),
            Err(WriteError::Io(_))
        ));
    }
}
