use std::path::{Path, PathBuf};

use gpui_kit::{App, Context, Global, Subscription};
use serde::{Deserialize, Serialize};

use crate::settings_file;

const MAX_RECENT: usize = 20;
const ELLIPSIS_PREFIX_COLS: usize = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecentFolder {
    path: PathBuf,
    #[serde(default)]
    pinned: bool,
}

impl RecentFolder {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct FolderList {
    folders: Vec<RecentFolder>,
}

impl FolderList {
    fn record(&mut self, path: &Path) {
        let pinned = self.take(path).is_some_and(|folder| folder.pinned);
        self.folders.insert(
            0,
            RecentFolder {
                path: path.to_path_buf(),
                pinned,
            },
        );
        let mut unpinned = 0;
        self.folders.retain(|folder| {
            unpinned += usize::from(!folder.pinned);
            folder.pinned || unpinned <= MAX_RECENT
        });
    }

    fn set_pinned(&mut self, path: &Path, pinned: bool) {
        if let Some(folder) = self.folders.iter_mut().find(|folder| folder.path == path) {
            folder.pinned = pinned;
        }
    }

    fn take(&mut self, path: &Path) -> Option<RecentFolder> {
        let ix = self.folders.iter().position(|folder| folder.path == path)?;
        Some(self.folders.remove(ix))
    }

    fn clear_unpinned(&mut self) {
        self.folders.retain(|folder| folder.pinned);
    }

    fn ordered(&self) -> Vec<RecentFolder> {
        let mut pinned: Vec<_> = self
            .folders
            .iter()
            .filter(|folder| folder.pinned)
            .cloned()
            .collect();
        pinned.sort_by_cached_key(|folder| {
            (
                folder_name(&folder.path).to_lowercase(),
                folder.path.clone(),
            )
        });
        pinned
            .into_iter()
            .chain(self.folders.iter().filter(|folder| !folder.pinned).cloned())
            .collect()
    }
}

struct RecentFoldersFile {
    path: PathBuf,
    list: FolderList,
}

impl Global for RecentFoldersFile {}

pub fn load(cx: &mut App) {
    let Some(path) = settings_file::config_dir().map(|dir| dir.join("recent_folders.json")) else {
        return;
    };
    let list = settings_file::read(&path);
    cx.set_global(RecentFoldersFile { path, list });
}

pub fn recent(cx: &App) -> Vec<RecentFolder> {
    cx.try_global::<RecentFoldersFile>()
        .map(|file| file.list.ordered())
        .unwrap_or_default()
}

pub fn observe(cx: &mut App, changed: impl FnMut(&mut App) + 'static) -> Subscription {
    cx.observe_global::<RecentFoldersFile>(changed)
}

pub(crate) fn observe_in<T: 'static>(
    cx: &mut Context<T>,
    changed: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_global::<RecentFoldersFile>(changed)
}

pub(crate) fn record(path: &Path, cx: &mut App) {
    update(cx, |list| list.record(path));
}

pub(crate) fn set_pinned(path: &Path, pinned: bool, cx: &mut App) {
    update(cx, |list| list.set_pinned(path, pinned));
}

pub(crate) fn remove(path: &Path, cx: &mut App) {
    update(cx, |list| {
        list.take(path);
    });
}

pub(crate) fn clear(cx: &mut App) {
    update(cx, FolderList::clear_unpinned);
}

fn update(cx: &mut App, change: impl FnOnce(&mut FolderList)) {
    let Some(file) = cx.try_global::<RecentFoldersFile>() else {
        return;
    };
    let mut list = file.list.clone();
    change(&mut list);
    if list == file.list {
        return;
    }
    let file = cx.global_mut::<RecentFoldersFile>();
    file.list = list;
    if let Err(error) = settings_file::write(&file.path, &file.list) {
        eprintln!(
            "Couldn’t save recent folders to {}: {error}",
            file.path.display()
        );
    }
}

pub fn labels(folders: &[RecentFolder]) -> Vec<String> {
    label_parts(folders).iter().map(Label::to_string).collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Label {
    pub name: String,
    pub parents: Option<String>,
}

impl std::fmt::Display for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.parents {
            Some(parents) => write!(f, "{} — {parents}", self.name),
            None => f.write_str(&self.name),
        }
    }
}

pub(crate) fn label_parts(folders: &[RecentFolder]) -> Vec<Label> {
    let mut depths = vec![0; folders.len()];
    loop {
        let labels: Vec<Label> = folders
            .iter()
            .zip(&depths)
            .map(|(folder, depth)| label(&folder.path, *depth))
            .collect();
        let mut deeper = false;
        for (ix, folder) in folders.iter().enumerate() {
            let shared = labels.iter().filter(|other| **other == labels[ix]).count() > 1;
            if shared && depths[ix] < parent_names(&folder.path).len() {
                depths[ix] += 1;
                deeper = true;
            }
        }
        if !deeper {
            return labels;
        }
    }
}

fn label(path: &Path, depth: usize) -> Label {
    let name = folder_name(path);
    let parents = parent_names(path);
    if depth == 0 || parents.is_empty() {
        return Label {
            name,
            parents: None,
        };
    }
    let tail = &parents[parents.len() - depth.min(parents.len())..];
    Label {
        name,
        parents: Some(tail.join("/")),
    }
}

pub(crate) fn location(
    path: &Path,
    parents: Option<&str>,
    home: Option<&Path>,
) -> (String, String) {
    let Some(parent) = path.parent() else {
        return (display_path(path, home), String::new());
    };
    let shown = display_path(parent, home);
    match parents.and_then(|parents| Some((shown.strip_suffix(parents)?, parents))) {
        Some((rest, parents)) => (rest.to_string(), parents.to_string()),
        None => (shown, String::new()),
    }
}

pub(crate) fn compact_location(
    path: &Path,
    parents: Option<&str>,
    home: Option<&Path>,
    max_cols: usize,
) -> (String, String) {
    let (rest, parents) = location(path, parents, home);
    let rest_budget = max_cols.saturating_sub(display_width(&parents));
    let shortened = shorten_prefix(&rest, !parents.is_empty(), rest_budget);
    (shortened, parents)
}

fn shorten_prefix(rest: &str, has_parents: bool, budget: usize) -> String {
    if display_width(rest) <= budget {
        return rest.to_string();
    }
    let (root, body) = if let Some(after) = rest.strip_prefix("~/") {
        ("~/", after)
    } else if let Some(after) = rest.strip_prefix('/') {
        ("/", after)
    } else {
        ("", rest)
    };
    let body = if has_parents {
        body.strip_suffix('/').unwrap_or(body)
    } else {
        body
    };
    let segments: Vec<&str> = body.split('/').filter(|part| !part.is_empty()).collect();
    if segments.is_empty() || (!has_parents && segments.len() == 1) {
        return rest.to_string();
    }

    let suffix = if has_parents { "/" } else { "" };
    let base_cols = display_width(root) + ELLIPSIS_PREFIX_COLS + usize::from(has_parents);
    let mut kept_cols = 0usize;
    let mut start = segments.len();

    for ix in (1..segments.len()).rev() {
        let seg_cols = display_width(segments[ix]);
        let added = seg_cols + usize::from(start < segments.len());
        let must_keep = !has_parents && start == segments.len();
        if must_keep || base_cols + kept_cols + added <= budget {
            kept_cols += added;
            start = ix;
        } else {
            break;
        }
    }

    let kept = &segments[start..];
    let candidate = if kept.is_empty() {
        format!("{root}…/")
    } else {
        format!("{root}…/{}{suffix}", kept.join("/"))
    };
    if display_width(&candidate) < display_width(rest) {
        candidate
    } else {
        rest.to_string()
    }
}

fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            if matches!(
                ch as u32,
                0x1100..=0x115F
                    | 0x2E80..=0xA4CF
                    | 0xAC00..=0xD7A3
                    | 0xF900..=0xFAFF
                    | 0xFE10..=0xFE6F
                    | 0xFF00..=0xFF60
                    | 0xFFE0..=0xFFE6
                    | 0x20000..=0x3FFFD
            ) {
                2
            } else {
                1
            }
        })
        .sum()
}

fn parent_names(path: &Path) -> Vec<String> {
    path.parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

pub(crate) fn display_path(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[RecentFolder]) -> Vec<&Path> {
        list.iter().map(RecentFolder::path).collect()
    }

    #[test]
    fn opening_a_folder_again_moves_it_to_the_front() {
        let mut list = FolderList::default();
        list.record(Path::new("/fake/a"));
        list.record(Path::new("/fake/b"));
        list.record(Path::new("/fake/a"));
        assert_eq!(
            paths(&list.ordered()),
            [Path::new("/fake/a"), Path::new("/fake/b")]
        );
    }

    #[test]
    fn keeps_twenty_recent_folders_and_every_pinned_one() {
        let mut list = FolderList::default();
        for ix in 0..3 {
            let path = PathBuf::from(format!("/fake/pinned-{ix}"));
            list.record(&path);
            list.set_pinned(&path, true);
        }
        for ix in 0..25 {
            list.record(&PathBuf::from(format!("/fake/recent-{ix}")));
        }
        let ordered = list.ordered();
        assert_eq!(ordered.len(), 3 + MAX_RECENT);
        assert!(ordered[..3].iter().all(RecentFolder::is_pinned));
        assert_eq!(ordered[3].path(), Path::new("/fake/recent-24"));
        assert_eq!(ordered.last().unwrap().path(), Path::new("/fake/recent-5"));
    }

    #[test]
    fn pinned_folders_lead_in_name_order_and_stay_pinned_when_reopened() {
        let mut list = FolderList::default();
        for path in ["/fake/Zeta", "/fake/recent", "/fake/alpha"] {
            list.record(Path::new(path));
        }
        list.set_pinned(Path::new("/fake/Zeta"), true);
        list.set_pinned(Path::new("/fake/alpha"), true);
        list.record(Path::new("/fake/Zeta"));
        let ordered = list.ordered();
        assert_eq!(
            paths(&ordered),
            [
                Path::new("/fake/alpha"),
                Path::new("/fake/Zeta"),
                Path::new("/fake/recent")
            ]
        );
        assert!(ordered[1].is_pinned());

        list.set_pinned(Path::new("/fake/Zeta"), false);
        assert_eq!(
            paths(&list.ordered()),
            [
                Path::new("/fake/alpha"),
                Path::new("/fake/Zeta"),
                Path::new("/fake/recent")
            ]
        );
    }

    #[test]
    fn removing_and_clearing_leave_the_folders_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("c"),
        );
        for path in [&a, &b, &c] {
            std::fs::create_dir(path).unwrap();
        }
        let mut list = FolderList::default();
        for path in [&a, &b, &c] {
            list.record(path);
        }
        list.set_pinned(&a, true);

        list.take(&b);
        assert_eq!(paths(&list.ordered()), [a.as_path(), c.as_path()]);
        list.clear_unpinned();
        assert_eq!(paths(&list.ordered()), [a.as_path()]);
        assert!(a.is_dir() && b.is_dir() && c.is_dir());

        let before = list.clone();
        list.take(Path::new("/fake/missing"));
        list.set_pinned(Path::new("/fake/missing"), true);
        assert_eq!(list, before);
    }

    #[test]
    fn round_trips_and_survives_a_bad_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recent_folders.json");
        let mut list = FolderList::default();
        list.record(Path::new("/fake/notes"));
        list.set_pinned(Path::new("/fake/notes"), true);
        list.record(Path::new("/fake/中文 notes"));
        settings_file::write(&path, &list).unwrap();
        assert_eq!(settings_file::read::<FolderList>(&path), list);

        std::fs::write(&path, r#"{"folders":[{"path":"/fake/old"}]}"#).unwrap();
        let old = settings_file::read::<FolderList>(&path);
        assert_eq!(paths(&old.ordered()), [Path::new("/fake/old")]);
        assert!(!old.folders[0].is_pinned());

        std::fs::write(&path, "not json").unwrap();
        assert_eq!(
            settings_file::read::<FolderList>(&path),
            FolderList::default()
        );
    }

    #[test]
    fn labels_tell_folders_with_one_name_apart() {
        let folders: Vec<_> = ["/fake/work/notes", "/fake/home/notes", "/fake/blog", "/"]
            .into_iter()
            .map(|path| RecentFolder {
                path: PathBuf::from(path),
                pinned: false,
            })
            .collect();
        assert_eq!(
            labels(&folders),
            ["notes — work", "notes — home", "blog", "/"]
        );

        let folders: Vec<_> = [
            "/fake/a/work/notes",
            "/fake/b/work/notes",
            "/fake/c/notes",
            "/notes",
            "/notes",
        ]
        .into_iter()
        .map(|path| RecentFolder {
            path: PathBuf::from(path),
            pinned: false,
        })
        .collect();
        assert_eq!(
            labels(&folders),
            [
                "notes — a/work",
                "notes — b/work",
                "notes — c",
                "notes",
                "notes",
            ]
        );
        let parents: Vec<_> = label_parts(&folders)
            .into_iter()
            .map(|label| (label.name, label.parents))
            .collect();
        assert_eq!(
            parents,
            [
                ("notes".to_string(), Some("a/work".to_string())),
                ("notes".to_string(), Some("b/work".to_string())),
                ("notes".to_string(), Some("c".to_string())),
                ("notes".to_string(), None),
                ("notes".to_string(), None),
            ]
        );
    }

    #[test]
    fn location_keeps_the_parents_that_tell_folders_apart() {
        let home = Some(Path::new("/fake/home/me"));
        let location = |path: &str, parents: Option<&str>| location(Path::new(path), parents, home);
        assert_eq!(
            location("/fake/home/me/work/notes", None),
            ("~/work".to_string(), String::new())
        );
        assert_eq!(
            location("/fake/home/me/notes", None),
            ("~".to_string(), String::new())
        );
        assert_eq!(
            location("/Volumes/USB/notes", None),
            ("/Volumes/USB".to_string(), String::new())
        );
        assert_eq!(
            location("/fake/home/me/work/notes", Some("work")),
            ("~/".to_string(), "work".to_string())
        );
        assert_eq!(
            location(
                "/fake/home/me/Drive-alice@corp.com/My Drive/2024/notes",
                Some("Drive-alice@corp.com/My Drive/2024")
            ),
            (
                "~/".to_string(),
                "Drive-alice@corp.com/My Drive/2024".to_string()
            )
        );
        assert_eq!(
            location("/fake/home/me/notes", Some("me")),
            ("~".to_string(), String::new())
        );
        assert_eq!(location("/", None), ("/".to_string(), String::new()));
    }

    #[test]
    fn compact_location_truncates_on_segment_boundaries() {
        let home = Some(Path::new("/fake/home/me"));
        let compact = |path: &str, parents: Option<&str>, max_cols: usize| {
            compact_location(Path::new(path), parents, home, max_cols)
        };
        assert_eq!(
            compact(
                "/fake/home/me/Desktop/七德/QD G11&G12/Chinese/鲁迅",
                None,
                40
            ),
            (
                "~/Desktop/七德/QD G11&G12/Chinese".to_string(),
                String::new()
            )
        );
        assert_eq!(
            compact(
                "/fake/home/me/Documents/Clients/2026/Enterprise/Q4/Design/notes",
                None,
                36
            ),
            ("~/…/2026/Enterprise/Q4/Design".to_string(), String::new())
        );
        assert_eq!(
            compact(
                "/fake/home/me/Documents/Clients/2026/Drive-alice/Projects/notes",
                Some("Drive-alice/Projects"),
                36
            ),
            ("~/…/2026/".to_string(), "Drive-alice/Projects".to_string())
        );
        assert_eq!(
            compact(
                "/fake/home/me/a/Drive-alice/Projects/notes",
                Some("Drive-alice/Projects"),
                10
            ),
            ("~/a/".to_string(), "Drive-alice/Projects".to_string())
        );
    }

    #[test]
    fn display_path_shortens_the_home_folder() {
        let home = Path::new("/fake/home/me");
        assert_eq!(
            display_path(Path::new("/fake/home/me/notes"), Some(home)),
            "~/notes"
        );
        assert_eq!(display_path(home, Some(home)), "~");
        assert_eq!(
            display_path(Path::new("/Volumes/USB/notes"), Some(home)),
            "/Volumes/USB/notes"
        );
        assert_eq!(
            display_path(Path::new("/fake/home/meow"), Some(home)),
            "/fake/home/meow"
        );
        assert_eq!(display_path(Path::new("/fake/x"), None), "/fake/x");
    }
}
