use std::fs::{File, Metadata};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Default)]
pub struct DocumentFile {
    path: Option<PathBuf>,
    edit_revision: u64,
    saved_revision: u64,
    disk: Option<DiskStamp>,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskCheck {
    Unchanged(DiskStamp),
    Changed(ChangedFile),
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub stamp: Option<DiskStamp>,
    pub contents: Vec<u8>,
}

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

#[derive(Debug)]
pub enum WriteError {
    ChangedOnDisk,
    Io(io::Error),
}

impl From<io::Error> for WriteError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn read_with_stamp(path: &Path) -> io::Result<(String, Option<DiskStamp>)> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let stamp = DiskStamp::new(&metadata, text.as_bytes());
    Ok((text, stamp))
}

pub fn create_new(path: &Path) -> io::Result<Option<DiskStamp>> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    Ok(DiskStamp::new(&file.metadata()?, b""))
}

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
    // EXTERNAL(posix): truncating in place preserves inode permissions, extended attributes, and hard links.
    let mut file = File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.flush()?;
    Ok(DiskStamp::new(&file.metadata()?, text.as_bytes()))
}

impl DocumentFile {
    pub fn saved(path: PathBuf, disk: Option<DiskStamp>) -> Self {
        Self {
            path: Some(path),
            disk,
            ..Self::default()
        }
    }

    pub fn disk_stamp(&self) -> Option<DiskStamp> {
        self.disk
    }

    pub fn set_disk_stamp(&mut self, disk: Option<DiskStamp>) {
        self.disk = disk;
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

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

    pub fn record_edit(&mut self) -> u64 {
        self.edit_revision += 1;
        self.edit_revision
    }

    pub fn edit_revision(&self) -> u64 {
        self.edit_revision
    }

    pub fn moved_to(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    pub fn record_saved_revision(&mut self, revision: u64) {
        self.saved_revision = revision;
    }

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

    fn touch(path: &Path, seconds: u64) {
        let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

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

        write_unless_changed(&path, "# Notes\n", Some(written)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Notes\n");
    }

    #[test]
    fn a_file_another_app_wrote_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "# Notes\n");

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

        std::fs::write(&path, "much longer").unwrap();
        touch(&path, 1_000);
        let result = write_unless_changed(&path, "mine", Some(stamp));
        assert!(matches!(result, Err(WriteError::ChangedOnDisk)));
    }

    #[test]
    fn a_rewrite_with_the_same_contents_is_no_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let (path, stamp) = opened(dir.path(), "# Notes\n");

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
        let path = dir.path().join("notes.md");
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            write_unless_changed(&path, "mine", None),
            Err(WriteError::Io(_))
        ));
    }
}
