//! Following files that other apps write while they are open in a tab, such
//! as a sync from another device, `git pull` or an agent editing a note.
//!
//! A watcher on the folders that hold open files, and the window becoming
//! active, both ask for one check of every open file: a stat each, and a
//! read only for a file whose time or length changed; see
//! [`document_file::check_disk`]. What a check finds is then applied:
//!
//! - A tab with no edits of its own takes in the new text as one edit, which
//!   undoes in a step. The cursor and the line at the top of the view stay
//!   where they were. Zed reloads a buffer the same way.
//! - A tab with edits keeps them, and says once that the file changed.
//!   Saving it then asks whether to replace the file or take its text.
//! - A file rewritten unchanged only has its stamp updated.
//!
//! Saving checks the file again on its own; see [`Workspace::save_to`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{AppContext as _, Context, ParentElement as _, Styled as _, Window, point, px};
use notify::Watcher as _;

use super::{Workspace, file_name};
use crate::document_file::{self, DiskCheck, DiskStamp};
use crate::scroll_anchor::ScrollAnchor;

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

/// The one edit that brings a tab's text to the file's, worked out off the
/// main thread.
struct Diff {
    edit: lint::Edit,
    /// Lines the edit adds, or removes when negative.
    line_delta: isize,
}

impl Workspace {
    /// Start following the open files lazily once a tab holds a file on disk.
    /// Without a watcher, the files are still checked each time the window
    /// becomes active.
    fn ensure_file_watcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The test scheduler fails a test woken from the watcher's thread;
        // tests check files through the window's activation instead.
        if cx.is_test() || self.file_watcher.is_some() {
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
    }

    /// Watch exactly the folders that hold an open file. Call after a tab
    /// opens, closes or moves to another file.
    pub(super) fn watch_open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folders: HashSet<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|tab| Some(tab.document.path()?.parent()?.to_path_buf()))
            .collect();
        if !folders.is_empty() {
            self.ensure_file_watcher(window, cx);
        }
        let Some(file_watcher) = &mut self.file_watcher else {
            return;
        };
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
    /// and apply what changed. While a check runs, another is queued to
    /// follow it rather than replacing it, so a stream of file events cannot
    /// keep a slow check from ever finishing.
    pub(super) fn check_open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.disk_check.is_some() {
            self.disk_recheck = true;
            return;
        }
        self.disk_recheck = false;
        let files: Vec<(u64, PathBuf, DiskStamp)> = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let path = tab.document.path()?.to_path_buf();
                Some((tab.id, path, tab.document.disk_stamp()?))
            })
            .collect();
        if files.is_empty() {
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
                if this.disk_recheck {
                    this.check_open_files(window, cx);
                }
            })
            .ok();
        }));
    }

    fn check_open_files_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.disk_check = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(BUSY_RETRY).await;
            this.update_in(cx, |this, window, cx| {
                this.disk_check = None;
                this.check_open_files(window, cx);
            })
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
        // Saved, reloaded or pointed at another file since, or taking in
        // text already; a later change brings another check.
        if tab.document.path() != Some(path)
            || tab.document.disk_stamp() != Some(stamp)
            || tab.take_in.is_some()
        {
            return;
        }
        match found {
            DiskCheck::Unchanged(current) => tab.document.set_disk_stamp(Some(current)),
            DiskCheck::Changed(changed) => {
                let edited = tab.document.is_dirty();
                let text = String::from_utf8(changed.contents);
                if !edited && let Ok(text) = text {
                    self.take_in(ix, text, changed.stamp, false, window, cx);
                } else if tab.noticed_change != changed.stamp {
                    tab.noticed_change = changed.stamp;
                    let name = file_name(path);
                    let message = if edited {
                        format!(
                            "“{name}” was changed by another app. Your unsaved edits are \
                             kept; saving asks what to do."
                        )
                    } else {
                        format!(
                            "“{name}” was changed by another app, but is no longer UTF-8 \
                             text, so Moonlit still shows what it read before."
                        )
                    };
                    window.push_notification(Notification::warning(message), cx);
                }
            }
            // Saving writes it again.
            DiskCheck::Missing => {}
        }
    }

    /// Bring the tab at `ix` to `text`, read from its file with stamp
    /// `stamp`, as one edit that undoes in a step.
    ///
    /// The edit is worked out off the main thread from the tab's text as it
    /// is now, and applied only if the tab has not changed meanwhile. Until
    /// then the tab keeps the stamp it had, so a skipped take-in leaves the
    /// next save to find the change. A tab with edits of its own takes in
    /// the text only with `discard_edits`, which Undo then brings back.
    pub(super) fn take_in(
        &mut self,
        ix: usize,
        text: String,
        stamp: Option<DiskStamp>,
        discard_edits: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &mut self.tabs[ix];
        let (id, version) = (tab.id, tab.text_version);
        let source = tab.editor.read(cx).text().clone();
        let diff = cx.background_spawn(async move {
            let old = source.to_string();
            let edit = lint::minimal_edit(&old, &text)?;
            let lines = |text: &str| text.bytes().filter(|&byte| byte == b'\n').count() as isize;
            let line_delta = lines(&edit.text) - lines(&old[edit.range.clone()]);
            Some(Diff { edit, line_delta })
        });
        tab.take_in = Some(cx.spawn_in(window, async move |this, cx| {
            let diff = diff.await;
            this.update_in(cx, |this, window, cx| {
                let Some(ix) = this.tabs.iter().position(|tab| tab.id == id) else {
                    return;
                };
                let tab = &mut this.tabs[ix];
                tab.take_in = None;
                if tab.text_version != version || (tab.document.is_dirty() && !discard_edits) {
                    return;
                }
                tab.document.set_disk_stamp(stamp);
                tab.noticed_change = None;
                // Edits given up for the file's text, with `discard_edits`.
                let was_dirty = tab.document.is_dirty();
                let revision = tab.document.edit_revision();
                tab.document.record_saved_revision(revision);
                if let Some(diff) = diff {
                    this.apply_diff(ix, diff, window, cx);
                }
                if was_dirty {
                    this.update_window_title(window);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Apply `diff` to the tab at `ix` as a change from outside, which the
    /// tab neither counts as an unsaved edit nor answers as typing. The
    /// selection follows the text, and so does the line at the top of the
    /// view, rather than the pixel offset, so text added above it does not
    /// push what the reader is on out of place.
    fn apply_diff(&mut self, ix: usize, diff: Diff, window: &mut Window, cx: &mut Context<Self>) {
        let size = self.typography.read(cx).editor_size(cx);
        let tab = &mut self.tabs[ix];
        let (id, editor) = (tab.id, tab.editor.clone());
        let state = editor.read(cx);
        // The top line moves only when the edit starts above it.
        let anchor = ScrollAnchor::capture(state, size).filter(|anchor| {
            diff.line_delta != 0
                && diff.edit.range.start < state.text().line_start_offset(anchor.row())
        });
        let line_height = state.line_height();
        let Diff { edit, line_delta } = diff;
        tab.external_edit = Some(state.text().len() - edit.range.len() + edit.text.len());
        editor.update(cx, |editor, cx| {
            let selection = editor.selected_range();
            let scroll = editor.scroll_offset();
            editor.set_selected_range(edit.range.clone(), cx);
            editor.replace(edit.text.clone(), window, cx);
            let map = |offset| map_through(offset, &edit);
            editor.set_selected_range(map(selection.start)..map(selection.end), cx);
            // Moved by whole lines at once, so the first frame is already
            // close; the anchor then corrects for wrapped lines.
            let shift = match (anchor, line_height) {
                (Some(_), Some(line_height)) => line_height * line_delta as f32,
                _ => px(0.),
            };
            editor.set_scroll_offset(point(scroll.x, (scroll.y - shift).min(px(0.))), cx);
        });
        if let Some(anchor) = anchor {
            let row = anchor.row().saturating_add_signed(line_delta);
            tab.editor_pane.update(cx, |pane, cx| {
                pane.scroll_row_to_top(row, anchor.lines(), cx)
            });
        }
        // The change event normally takes the mark; if none came, it must
        // not stay to swallow the next keystroke.
        cx.spawn(async move |this, cx| {
            this.update(cx, |this, _| {
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.external_edit = None;
                }
            })
            .ok();
        })
        .detach();
    }

    /// Handle a save that found `path` written by another app since the tab
    /// with `tab_id` last read or saved it, leaving the stamp `changed` if
    /// known. A tab with no edits of its own takes in the new text, as
    /// replacing the file would only undo the other app's changes; a tab
    /// with edits asks what to do.
    pub(super) fn resolve_conflict(
        &mut self,
        tab_id: u64,
        path: PathBuf,
        changed: Option<DiskStamp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return;
        };
        if tab.document.is_dirty() {
            // The dialog says it; a later check need not again.
            if changed.is_some() {
                tab.noticed_change = changed;
            }
            self.confirm_replace(tab_id, path, window, cx);
        } else {
            self.reload(tab_id, path, false, window, cx);
        }
    }

    /// Read `path` again into the tab with `tab_id`, and say so: the user
    /// asked to save, or to take the file's text, and got the other app's.
    /// With `discard_edits`, the tab's own edits give way; Undo brings them
    /// back.
    fn reload(
        &mut self,
        tab_id: u64,
        path: PathBuf,
        discard_edits: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                let tab = &this.tabs[ix];
                match result {
                    // Left alone if edited, or saved elsewhere, meanwhile.
                    Ok((text, stamp))
                        if (discard_edits || !tab.document.is_dirty())
                            && tab.document.path() == Some(path.as_path()) =>
                    {
                        this.take_in(ix, text, stamp, discard_edits, window, cx);
                        let message = if discard_edits {
                            format!("Moonlit now shows “{name}” as saved by the other app.")
                        } else {
                            format!(
                                "“{name}” was changed by another app. Moonlit now shows that \
                                 version."
                            )
                        };
                        window.push_notification(Notification::info(message), cx);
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

    /// Ask what to do with `path`, which another app wrote since the tab
    /// last read or saved it, while the tab has edits of its own: replace
    /// the file with them, or take the file's text, which Undo can reverse.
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
            let (replace_view, replace_path) = (this.clone(), path.clone());
            let (take_view, take_path) = (this.clone(), path.clone());
            alert
                .title(title.clone())
                .description(
                    "Another app changed this file after Moonlit opened or saved it. \
                     Replace it with your version, or use the file’s version; Undo \
                     brings your edits back.",
                )
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").label("Cancel").outline()),
                        )
                        .child(
                            Button::new("use-file")
                                .label("Use File’s Version")
                                .outline()
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    take_view
                                        .update(cx, |this, cx| {
                                            if this.return_to_tab(tab_id, window, cx) {
                                                this.reload(
                                                    tab_id,
                                                    take_path.clone(),
                                                    true,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        })
                                        .ok();
                                }),
                        )
                        .child(
                            DialogAction::new()
                                .child(Button::new("replace").label("Replace").danger()),
                        ),
                )
                .on_ok(move |_, window, cx| {
                    replace_view
                        .update(cx, |this, cx| {
                            // The answer is for the tab the alert named.
                            if this.return_to_tab(tab_id, window, cx) {
                                this.save_to(replace_path.clone(), false, window, cx);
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
