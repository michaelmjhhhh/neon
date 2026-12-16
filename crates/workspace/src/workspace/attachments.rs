//! Attachments in the sidebar: images, PDFs and other files beside the
//! notes. An image opens in the image viewer, anything else in its default
//! app, and either goes into a note as a Markdown link.
//!
//! An image pasted into a note, or a file pasted or dropped from Finder,
//! is saved in the note's attachment folder and linked at the cursor.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogAction, DialogFooter};
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _,
};
use gpui_kit::{
    AppContext as _, ClipboardEntry, ClipboardItem, Context, ExternalPaths, Focusable as _,
    ImageFormat, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, prelude::FluentBuilder as _,
};

use super::panes::DraggedFile;
use super::{CopyEntryLink, ViewEntry, Workspace, file_name, sentence};
use crate::folder::{
    FileKind, attachment_folder, copy_attachment, embed_padding, file_kind, is_inside,
    markdown_link, write_new_file,
};
use crate::image_viewer::{self, ImageViewer, NextImage, PreviousImage};

impl Workspace {
    /// Open a file picked in the sidebar the way its kind opens: a note in
    /// a tab, an image in the viewer, anything else in its default app.
    pub(super) fn open_entry(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match file_kind(&path) {
            Some(FileKind::Markdown) => self.open_tree_file(path, window, cx),
            Some(FileKind::Image) => self.view_image(path, window, cx),
            Some(FileKind::Attachment(_)) => cx.open_with_system(&path),
            None => {}
        }
    }

    /// Space in the sidebar, as Quick Look in Finder: show the selected
    /// image, or open the selected attachment. A note opens as soon as it
    /// is selected, so Space leaves it be.
    pub(super) fn view_selected_entry(
        &mut self,
        _: &ViewEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((path, false)) = self.selected_entry(cx)
            && file_kind(&path) != Some(FileKind::Markdown)
        {
            self.open_entry(path, window, cx);
        }
    }

    pub(super) fn copy_selected_entry_link(
        &mut self,
        _: &CopyEntryLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((path, false)) = self.selected_entry(cx) {
            self.copy_link(&path, window, cx);
        }
    }

    /// Put a Markdown link to `target`, from the active note, on the
    /// clipboard.
    pub(super) fn copy_link(&self, target: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let link = markdown_link(&self.link_base(self.tab().id), target);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(link));
        window.push_notification(
            Notification::info(format!("Copied a link to “{}”.", file_name(target))),
            cx,
        );
    }

    /// The folder links in the note with tab id `tab_id` start from: its
    /// own, or for an untitled note the open folder, where new files go.
    fn link_base(&self, tab_id: u64) -> PathBuf {
        self.tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| tab.document.path())
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.folder.clone())
            .unwrap_or_default()
    }

    /// Insert a Markdown link to `target` at the cursor of the note with
    /// tab id `tab_id`, after any selection, and put focus there.
    pub(super) fn insert_link(
        &mut self,
        tab_id: u64,
        target: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Any other file can be linked from within a sentence.
        let block = file_kind(target) == Some(FileKind::Image);
        let targets = [target.to_path_buf()];
        self.insert_links(
            tab_id,
            &targets,
            block,
            Placement::AfterSelection,
            window,
            cx,
        );
    }

    /// Insert Markdown links to `targets` at the cursor of the note with
    /// tab id `tab_id`, placed as `placement` says, and put focus there.
    /// With `block`, or more than one, they go in as paragraphs of their own.
    fn insert_links(
        &mut self,
        tab_id: u64,
        targets: &[PathBuf],
        block: bool,
        placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_loading() || targets.is_empty() {
            return;
        }
        let Some(editor) = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.editor.clone())
        else {
            return;
        };
        let base = self.link_base(tab_id);
        let links: Vec<String> = targets
            .iter()
            .map(|target| markdown_link(&base, target))
            .collect();
        let block = block || targets.len() > 1;
        let links = links.join("\n\n");
        editor.update(cx, |editor, cx| {
            let selected = editor.selected_range();
            let mut range = match placement {
                Placement::AfterSelection => selected.end..selected.end,
                Placement::ReplaceSelection => selected,
            };
            let (before, after) = if block {
                let text = editor.text();
                let (row, end_row) = (
                    text.offset_to_point(range.start).row,
                    text.offset_to_point(range.end).row,
                );
                let line_start = text.line_start_offset(row);
                let ahead = text.slice(line_start..range.start).to_string();
                let behind = text
                    .slice(range.end..text.line_end_offset(end_row))
                    .to_string();
                // A link that splits a sentence takes the spaces beside it,
                // so neither half keeps a stray one at its edge.
                let ahead = if ahead.trim().is_empty() {
                    ahead.as_str()
                } else {
                    let kept = ahead.trim_end_matches([' ', '\t']);
                    range.start = line_start + kept.len();
                    kept
                };
                let behind = if behind.trim().is_empty() {
                    behind.as_str()
                } else {
                    let kept = behind.trim_start_matches([' ', '\t']);
                    range.end += behind.len() - kept.len();
                    kept
                };
                let line_has_text = |row: usize| {
                    let line = text.slice(text.line_start_offset(row)..text.line_end_offset(row));
                    !line.to_string().trim().is_empty()
                };
                embed_padding(
                    ahead,
                    behind,
                    row.checked_sub(1).map(line_has_text),
                    (end_row + 1 < text.lines_len()).then(|| line_has_text(end_row + 1)),
                )
            } else {
                ("", "")
            };
            let at = range.start;
            editor.set_selected_range(range, cx);
            editor.replace(format!("{before}{links}{after}"), window, cx);
            // The cursor goes after the link, not the space below it.
            let end = at + before.len() + links.len();
            editor.set_selected_range(end..end, cx);
        });
        if tab_id != self.tab().id {
            self.focus_other_pane(window, cx);
        }
        self.focus_content(window, cx);
    }

    /// Take a paste into the note with tab id `tab_id` when it holds files
    /// copied in Finder or an image, as a screenshot does; return whether
    /// it did. Text is left for the editor to insert.
    pub(super) fn paste_into_note(
        &mut self,
        tab_id: u64,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        for entry in item.entries() {
            match entry {
                // Copied folders have nothing to link; their names paste
                // as text, as before.
                ClipboardEntry::ExternalPaths(paths)
                    if paths.paths().iter().any(|path| path.is_file()) =>
                {
                    let paths = paths.paths().to_vec();
                    self.attach_files(tab_id, paths, Placement::ReplaceSelection, window, cx);
                    return true;
                }
                ClipboardEntry::Image(image) => {
                    self.attach_image(tab_id, image.format, image.bytes.clone(), window, cx);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// The folder new attachments of the note with tab id `tab_id` go in,
    /// or `None`, with the reason shown, for an untitled note with no
    /// folder open, which has nowhere to keep them.
    fn attachment_folder(
        &self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        let base = self.link_base(tab_id);
        if !base.is_absolute() {
            window.push_notification(
                Notification::info("Save the note first, so the attachment has a folder to go in."),
                cx,
            );
            return None;
        }
        Some(attachment_folder(
            &base,
            crate::settings_file::attachments_in_assets(cx),
        ))
    }

    /// The path of the note with tab id `tab_id`, if it is saved.
    fn note_path(&self, tab_id: u64) -> Option<PathBuf> {
        self.tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| tab.document.path())
            .map(Path::to_path_buf)
    }

    /// Link the files at `paths` from the note with tab id `tab_id`. A file
    /// already in the note's home, the open folder if the note is in it or
    /// else the note's own folder, is linked where it is; any other is
    /// copied into the note's attachment folder first, off the main thread.
    /// Folders are skipped.
    pub(super) fn attach_files(
        &mut self,
        tab_id: u64,
        paths: Vec<PathBuf>,
        placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_loading() || paths.is_empty() {
            return;
        }
        let Some(directory) = self.attachment_folder(tab_id, window, cx) else {
            return;
        };
        let note_dir = self.link_base(tab_id);
        let home = match &self.folder {
            Some(folder) if note_dir.starts_with(folder) => folder.clone(),
            _ => note_dir,
        };
        let note = self.note_path(tab_id);
        let copy = cx.background_spawn(async move {
            let mut copied = false;
            let results: Vec<_> = paths
                .into_iter()
                .filter(|path| path.is_file())
                .map(|path| {
                    if is_inside(&path, &home) {
                        return Ok(path);
                    }
                    let copy = copy_attachment(&path, &directory).map_err(|error| (path, error));
                    copied |= copy.is_ok();
                    copy
                })
                .collect();
            (results, copied)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (results, copied) = copy.await;
            this.update_in(cx, |this, window, cx| {
                if copied {
                    this.reload_folder_tree(window, cx);
                }
                // The tab may show another file by now, which the links,
                // relative to this one, would not fit.
                if this.note_path(tab_id) != note {
                    return;
                }
                let mut targets = Vec::new();
                for result in results {
                    match result {
                        Ok(path) => targets.push(path),
                        Err((path, error)) => window.push_notification(
                            Notification::error(format!(
                                "Couldn’t copy “{}”. {}",
                                file_name(&path),
                                sentence(&error.to_string())
                            )),
                            cx,
                        ),
                    }
                }
                // A pasted or dropped file is a paragraph of its own, so a
                // link after a pasted image leaves that image on its line.
                this.insert_links(tab_id, &targets, true, placement, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Save an image pasted into the note with tab id `tab_id` in its
    /// attachment folder, named for the time, `image-20261202-143015.png`,
    /// and link it at the cursor.
    fn attach_image(
        &mut self,
        tab_id: u64,
        format: ImageFormat,
        bytes: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_loading() {
            return;
        }
        let Some(directory) = self.attachment_folder(tab_id, window, cx) else {
            return;
        };
        let note = self.note_path(tab_id);
        let stem = chrono::Local::now()
            .format("image-%Y%m%d-%H%M%S")
            .to_string();
        let write = cx.background_spawn(async move {
            let (bytes, extension) = image_file(format, bytes);
            write_new_file(&directory, &stem, extension, &bytes)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = write.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(path) => {
                    this.reload_folder_tree(window, cx);
                    if this.note_path(tab_id) == note {
                        let placement = Placement::ReplaceSelection;
                        this.insert_links(tab_id, &[path], true, placement, window, cx);
                    }
                }
                Err(error) => window.push_notification(
                    Notification::error(format!(
                        "Couldn’t save the pasted image. {}",
                        sentence(&error.to_string())
                    )),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    /// List the open folder again, so a new attachment shows in the sidebar.
    fn reload_folder_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder.clone() {
            self.load_folder(folder, false, None, window, cx);
        }
    }

    /// Show the image at `path`, with the other images in its folder a
    /// step away, as the sidebar lists them.
    fn view_image(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let directory = path.parent().map(Path::to_path_buf);
        let images: Vec<PathBuf> = {
            let tree = self.tree.read(cx);
            (0..)
                .map_while(|ix| tree.entry(ix))
                .filter(|entry| !entry.is_folder() && !entry.is_disabled())
                .map(|entry| PathBuf::from(entry.item().id.as_ref()))
                .filter(|image| {
                    image.parent().map(Path::to_path_buf) == directory
                        && file_kind(image) == Some(FileKind::Image)
                })
                .collect()
        };
        let (images, index) = match images.iter().position(|image| *image == path) {
            Some(index) => (images, index),
            None => (vec![path], 0),
        };
        let viewer = cx.new(|cx| ImageViewer::new(images, index, cx));
        let handle = viewer.read(cx).focus_handle(cx);
        let tab_id = self.tab().id;
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            let state = viewer.read(cx);
            let path = state.path().to_path_buf();
            let (position, count) = state.position();
            let muted = cx.theme().muted_foreground;
            let step = |id: &'static str,
                        icon: IconName,
                        label: &'static str,
                        action: &dyn gpui_kit::Action,
                        disabled: bool,
                        step: fn(&mut ImageViewer, &mut Window, &mut Context<ImageViewer>)| {
                let viewer = viewer.clone();
                Button::new(id)
                    .ghost()
                    .small()
                    .icon(icon)
                    .accessibility_label(label)
                    .tooltip_with_action(label, action, Some(image_viewer::KEY_CONTEXT))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        viewer.update(cx, |viewer, cx| {
                            step(viewer, window, cx);
                            // The press focused the button; Left and
                            // Right work only on the image.
                            viewer.focus_handle.focus(window, cx);
                        })
                    })
            };
            // A note still loading takes no link; the viewer stays open
            // rather than closing on nothing.
            let can_insert = this
                .upgrade()
                .is_some_and(|this| !this.read(cx).is_loading());
            let on_ok = {
                let this = this.clone();
                let path = path.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    if !can_insert {
                        return false;
                    }
                    // Closed first, so focus goes back to where it was
                    // before the link moves it into the note.
                    window.close_dialog(cx);
                    this.update(cx, |this, cx| this.insert_link(tab_id, &path, window, cx))
                        .ok();
                    false
                }
            };
            let open = {
                let path = path.clone();
                move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                    cx.open_with_system(&path)
                }
            };
            dialog
                .title(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(file_name(&path))),
                )
                .w(window.rem_size() * 60.)
                .margin_top(window.viewport_size().height * 0.06)
                .child(viewer.clone())
                .footer(
                    DialogFooter::new()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                // One image needs no way to the next.
                                .when(count > 1, |row| {
                                    row.child(step(
                                        "previous-image",
                                        IconName::ChevronLeft,
                                        "Previous Image",
                                        &PreviousImage,
                                        position == 1,
                                        ImageViewer::previous,
                                    ))
                                    .child(step(
                                        "next-image",
                                        IconName::ChevronRight,
                                        "Next Image",
                                        &NextImage,
                                        position == count,
                                        ImageViewer::next,
                                    ))
                                    .child(
                                        div()
                                            .pl_1()
                                            .text_sm()
                                            .text_color(muted)
                                            .child(format!("{position} of {count}")),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("open-default-app")
                                        .outline()
                                        .label("Open in Default App")
                                        .on_click(open),
                                )
                                .child(
                                    DialogAction::new().child(
                                        Button::new("insert-link")
                                            .primary()
                                            .label("Insert Link")
                                            .disabled(!can_insert),
                                    ),
                                ),
                        ),
                )
                .on_ok(on_ok)
        });
        // The dialog takes focus as it opens; hand it to the image, where
        // Left and Right step through the folder.
        handle.focus(window, cx);
    }

    /// Where an attachment dragged from the sidebar, or files dragged from
    /// Finder, can land: anywhere on the pane showing the note with tab id
    /// `tab_id`, which takes a link to them at its cursor.
    pub(super) fn link_drop_zone(&self, tab_id: u64, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let tint = theme.drop_target;
        div()
            .flex_1()
            .h_full()
            .flex()
            .items_end()
            .justify_center()
            .pb_6()
            .drag_over::<DraggedFile>(move |style, _, _, _| style.bg(tint))
            .on_drop(cx.listener(move |this, file: &DraggedFile, window, cx| {
                this.dragging_file.set(None);
                this.insert_link(tab_id, &file.path.clone(), window, cx);
            }))
            // Files from Finder are copied in first, unless already here.
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(tint))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                this.dragging_paths.set(false);
                let paths = paths.paths().to_vec();
                this.attach_files(tab_id, paths, Placement::AfterSelection, window, cx);
            }))
            // The link goes in at the cursor, not where the file drops.
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .text_xs()
                    .child("Drop to insert a link at the cursor"),
            )
    }
}

/// Where links go at a note's cursor.
#[derive(Clone, Copy)]
pub(super) enum Placement {
    /// After any selection, which stays: a link dropped or picked in the
    /// sidebar adds to the note.
    AfterSelection,
    /// In place of the selection, as a paste replaces it.
    ReplaceSelection,
}

/// The bytes and extension to save a pasted image as. A format other apps
/// and GitHub seldom show, such as the TIFF some Mac apps copy, becomes a
/// PNG; one that fails to decode is kept as it came.
fn image_file(format: ImageFormat, bytes: Vec<u8>) -> (Vec<u8>, &'static str) {
    let decode_as = match format {
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        ImageFormat::Pnm => image::ImageFormat::Pnm,
        _ => return (bytes, format.extension()),
    };
    let png = image::load_from_memory_with_format(&bytes, decode_as)
        .ok()
        .and_then(|decoded| {
            let mut png = std::io::Cursor::new(Vec::new());
            decoded
                .write_to(&mut png, image::ImageFormat::Png)
                .ok()
                .map(|()| png.into_inner())
        });
    match png {
        Some(png) => (png, "png"),
        None => (bytes, format.extension()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn keeps_common_formats_as_they_came() {
        let png = encoded(image::ImageFormat::Png);
        assert_eq!(image_file(ImageFormat::Png, png.clone()), (png, "png"));
        assert_eq!(
            image_file(ImageFormat::Jpeg, b"jpeg".to_vec()),
            (b"jpeg".to_vec(), "jpg")
        );
        assert_eq!(
            image_file(ImageFormat::Gif, b"gif".to_vec()),
            (b"gif".to_vec(), "gif")
        );
    }

    #[test]
    fn turns_tiff_and_bmp_into_png() {
        for (format, encoding) in [
            (ImageFormat::Tiff, image::ImageFormat::Tiff),
            (ImageFormat::Bmp, image::ImageFormat::Bmp),
        ] {
            let (bytes, extension) = image_file(format, encoded(encoding));
            assert_eq!(extension, "png");
            assert_eq!(
                image::guess_format(&bytes).unwrap(),
                image::ImageFormat::Png
            );
        }
    }

    #[test]
    fn keeps_an_image_that_does_not_decode() {
        assert_eq!(
            image_file(ImageFormat::Tiff, b"not a tiff".to_vec()),
            (b"not a tiff".to_vec(), "tiff")
        );
    }
}
