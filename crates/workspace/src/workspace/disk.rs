//! Following files that other apps write while they are open in a tab, such
//! as a sync from another device, `git pull` or an agent editing a note.
//!
//! A watcher on the folders that hold open files, and the window becoming
//! active, both ask for one check of every open file: a stat each, and a
//! read only for a file whose time or length changed; see
//! [`document_file::check_disk`]. What a check finds is then applied:
//!
//! - A tab with no edits of its own takes in the new text as one edit, which
//!   undoes in a step, keeping its selection and scroll position. Zed
//!   reloads a buffer the same way.
//! - A tab with edits keeps them, and says once that the file changed.
//!   Saving it then asks before replacing the file.
//! - A file rewritten unchanged only has its stamp updated.
//!
//! Saving checks the file again on its own; see [`Workspace::save_to`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::notification::Notification;
use gpui_kit::{AppContext as _, Context, Window};
use notify::Watcher as _;

use super::{Workspace, file_name};
use crate::document_file::{self, DiskCheck, DiskStamp};

/// How long file events may keep arriving, as while a sync writes several
/// files, before the open files are checked once for all of them.
const SETTLE: Duration = Duration::from_millis(100);

/// How long to wait before checking again when a read or save was in
/// flight, as either may change what a tab holds.
const BUSY_RETRY: Duration = Duration::from_millis(500);

pub(super) struct FileWatcher {
    watcher: notify::RecommendedWatcher,
    /// The folders watched: those holding an open file. A folder rather
    /// than the file, so a file replaced by renaming another over it, as
    /// many editors and sync tools save, is still followed.
    folders: HashSet<PathBuf>,
}

impl Workspace {
    /// Start following the open files. Call once, as the window opens.
    /// Without a watcher, the files are still checked each time the window
    /// becomes active.
    pub(super) fn watch_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The test scheduler fails a test woken from the watcher's thread;
        // tests check files through the window's activation instead.
        if cx.is_test() {
            return;
        }
        let (sender, mut events) = mpsc::unbounded::<()>();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok() {
                sender.unbounded_send(()).ok();
            }
        });
        let Ok(watcher) = watcher else {
            return;
        };
        self.file_watcher = Some(FileWatcher {
            watcher,
            folders: HashSet::new(),
        });
        self.watch_task = Some(cx.spawn_in(window, async move |this, cx| {
            while events.next().await.is_some() {
                cx.background_executor().timer(SETTLE).await;
                while events.try_recv().is_ok() {}
                let checked =
                    this.update_in(cx, |this, window, cx| this.check_open_files(window, cx));
                if checked.is_err() {
                    break;
                }
            }
        }));
        self.watch_open_files();
    }

    /// Watch exactly the folders that hold an open file. Call after a tab
    /// opens, closes or moves to another file.
    pub(super) fn watch_open_files(&mut self) {
        let Some(file_watcher) = &mut self.file_watcher else {
            return;
        };
        let folders: HashSet<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|tab| Some(tab.document.path()?.parent()?.to_path_buf()))
            .collect();
        for folder in file_watcher.folders.difference(&folders) {
            file_watcher.watcher.unwatch(folder).ok();
        }
        for folder in folders.difference(&file_watcher.folders) {
            file_watcher
                .watcher
                .watch(folder, notify::RecursiveMode::NonRecursive)
                .ok();
        }
        file_watcher.folders = folders;
    }

    /// Compare every open file with its file on disk, off the main thread,
    /// and apply what changed. A check still running is dropped for this
    /// one.
    pub(super) fn check_open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files: Vec<(u64, PathBuf, DiskStamp)> = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let path = tab.document.path()?.to_path_buf();
                Some((tab.id, path, tab.document.disk_stamp()?))
            })
            .collect();
        if files.is_empty() {
            self.disk_check = None;
            return;
        }
        let check = cx.background_spawn(async move {
            files
                .into_iter()
                .filter_map(|(id, path, stamp)| {
                    let found = document_file::check_disk(&path, stamp).ok()?;
                    (found != DiskCheck::Unchanged(stamp)).then_some((id, path, stamp, found))
                })
                .collect::<Vec<_>>()
        });
        self.disk_check = Some(cx.spawn_in(window, async move |this, cx| {
            let found = check.await;
            this.update_in(cx, |this, window, cx| {
                this.disk_check = None;
                if this.is_busy() {
                    this.check_open_files_later(window, cx);
                    return;
                }
                for (id, path, stamp, found) in found {
                    this.apply_disk_check(id, &path, stamp, found, window, cx);
                }
            })
            .ok();
        }));
    }

    fn check_open_files_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.disk_check = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(BUSY_RETRY).await;
            this.update_in(cx, |this, window, cx| this.check_open_files(window, cx))
                .ok();
        }));
    }

    /// Apply what a check found in the file of the tab with `id`, when the
    /// tab still holds the file as it was when the check began.
    fn apply_disk_check(
        &mut self,
        id: u64,
        path: &Path,
        stamp: DiskStamp,
        found: DiskCheck,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let tab = &mut self.tabs[ix];
        // Saved, reloaded or pointed at another file since.
        if tab.document.path() != Some(path) || tab.document.disk_stamp() != Some(stamp) {
            return;
        }
        match found {
            DiskCheck::Unchanged(current) => tab.document.set_disk_stamp(Some(current)),
            DiskCheck::Changed(changed) => {
                let edited = tab.document.is_dirty();
                let text = String::from_utf8(changed.contents);
                if !edited && let Ok(text) = text {
                    self.take_in(ix, text, changed.stamp, window, cx);
                } else if tab.noticed_change != changed.stamp {
                    tab.noticed_change = changed.stamp;
                    let name = file_name(path);
                    let message = if edited {
                        format!(
                            "“{name}” was changed by another app. Your unsaved edits are \
                             kept; saving asks before replacing the file."
                        )
                    } else {
                        format!(
                            "“{name}” was changed by another app, but is no longer UTF-8 \
                             text, so Neon still shows what it read before."
                        )
                    };
                    window.push_notification(Notification::warning(message), cx);
                }
            }
            // Saving writes it again.
            DiskCheck::Missing => {}
        }
    }

    /// Bring the tab at `ix`, which has no edits of its own, to `text`, read
    /// from its file with stamp `stamp`. The change is one edit, so it
    /// undoes in a step; the selection and scroll position stay.
    fn take_in(
        &mut self,
        ix: usize,
        text: String,
        stamp: Option<DiskStamp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &mut self.tabs[ix];
        tab.noticed_change = None;
        // Recorded first, so a check finishing before the edit is counted
        // compares the file with what the tab is taking in.
        tab.document.set_disk_stamp(stamp);
        let (id, editor) = (tab.id, tab.editor.clone());
        let old = editor.read(cx).text().to_string();
        let Some(edit) = lint::minimal_edit(&old, &text) else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let selection = editor.selected_range();
            let scroll = editor.scroll_offset();
            editor.set_selected_range(edit.range.clone(), cx);
            editor.replace(edit.text.clone(), window, cx);
            let map = |offset| map_through(offset, &edit);
            editor.set_selected_range(map(selection.start)..map(selection.end), cx);
            editor.set_scroll_offset(scroll, cx);
        });
        // The edit is counted once its change event is handled, after this
        // update; the tab is marked saved after that.
        cx.spawn_in(window, async move |this, cx| {
            this.update_in(cx, |this, window, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == id) else {
                    return;
                };
                // Typing that landed meanwhile stays unsaved.
                let editor = tab.editor.read(cx);
                if *editor.text() == text {
                    let revision = tab.document.edit_revision();
                    tab.document.record_saved_revision(revision);
                }
                this.update_window_title(window);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Handle a save that found `path` written by another app since the tab
    /// with `tab_id` last read or saved it. A tab with no edits of its own
    /// takes in the new text, as replacing the file would only undo the
    /// other app's changes; a tab with edits asks first.
    pub(super) fn resolve_conflict(
        &mut self,
        tab_id: u64,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edited = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .is_some_and(|tab| tab.document.is_dirty());
        if edited {
            self.confirm_replace(tab_id, path, window, cx);
        } else {
            self.reload(tab_id, path, window, cx);
        }
    }

    /// Read `path` again into the tab with `tab_id`, which has no edits of
    /// its own, and say so: the user asked to save and got the other app's
    /// text instead.
    fn reload(&mut self, tab_id: u64, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.background_spawn({
            let path = path.clone();
            async move { document_file::read_with_stamp(&path) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                let name = file_name(&path);
                let Some(ix) = this.tabs.iter().position(|tab| tab.id == tab_id) else {
                    return;
                };
                match result {
                    // Left alone if edited, or saved elsewhere, meanwhile.
                    Ok((text, stamp))
                        if !this.tabs[ix].document.is_dirty()
                            && this.tabs[ix].document.path() == Some(path.as_path()) =>
                    {
                        this.take_in(ix, text, stamp, window, cx);
                        window.push_notification(
                            Notification::info(format!(
                                "“{name}” was changed by another app. Neon now shows that \
                                 version."
                            )),
                            cx,
                        );
                    }
                    Ok(_) => {}
                    Err(error) => window.push_notification(
                        Notification::error(format!("Couldn’t reload “{name}”. {error}.")),
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Ask whether to replace `path`, which another app wrote since the tab
    /// last read or saved it, with the tab's text.
    fn confirm_replace(
        &mut self,
        tab_id: u64,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.weak_entity();
        let title = format!("“{}” changed on disk", file_name(&path));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, path) = (this.clone(), path.clone());
            alert
                .title(title.clone())
                .description(
                    "Another app changed this file after Neon opened or saved it. \
                     Saving replaces those changes with yours.",
                )
                .confirm()
                .ok_text("Replace")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        // The answer is for the tab the alert named.
                        if this.return_to_tab(tab_id, window, cx) {
                            this.save_to(path.clone(), false, window, cx);
                        }
                    })
                    .ok();
                    true
                })
        });
    }
}

/// Where `offset` in the text before `edit` lands after it. An offset inside
/// the replaced range moves to the end of the new text.
fn map_through(offset: usize, edit: &lint::Edit) -> usize {
    if offset <= edit.range.start {
        offset
    } else if offset >= edit.range.end {
        offset - edit.range.len() + edit.text.len()
    } else {
        edit.range.start + edit.text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(range: std::ops::Range<usize>, text: &str) -> lint::Edit {
        lint::Edit {
            range,
            text: text.to_string(),
        }
    }

    #[test]
    fn offsets_follow_an_edit() {
        // "one two three" -> "one 2 three"
        let edit = edit(4..7, "2");
        assert_eq!(map_through(0, &edit), 0);
        assert_eq!(map_through(4, &edit), 4);
        assert_eq!(map_through(5, &edit), 5);
        assert_eq!(map_through(7, &edit), 5);
        assert_eq!(map_through(13, &edit), 11);
    }

    #[test]
    fn offsets_follow_an_insertion() {
        let edit = edit(3..3, "abc");
        assert_eq!(map_through(3, &edit), 3);
        assert_eq!(map_through(4, &edit), 7);
    }
}
