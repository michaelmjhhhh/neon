use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, FontWeight, IntoElement, ParentElement as _, Render,
    ScrollStrategy, SharedString, Styled as _, Task, UniformListScrollHandle, WeakEntity, Window,
    div, prelude::FluentBuilder as _, uniform_list,
};
use markdown::Outline;

use super::{Workspace, sidebar_empty_state};

const READ_DELAY: Duration = Duration::from_millis(150);

const FOLLOW_INTERVAL: Duration = Duration::from_millis(120);

const HEADING_TOP_MARGIN_LINES: f32 = 1.;

pub(super) struct OutlineView {
    outline: Arc<Outline>,
    depths: Arc<[usize]>,
    pending: Option<Rope>,
    urgent: bool,
    wait_for_preview: bool,
    task: Option<Task<()>>,
    cancel: Option<Arc<AtomicBool>>,
    shown: bool,
    read: bool,
    position: Option<usize>,
    active: Option<usize>,
    follow_task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    workspace: WeakEntity<Workspace>,
}

impl OutlineView {
    pub(super) fn new(workspace: WeakEntity<Workspace>) -> Self {
        Self {
            outline: Arc::default(),
            depths: Arc::default(),
            pending: None,
            urgent: false,
            wait_for_preview: false,
            task: None,
            cancel: None,
            shown: false,
            read: false,
            position: None,
            active: None,
            follow_task: None,
            scroll: UniformListScrollHandle::new(),
            workspace,
        }
    }

    pub(super) fn set_source(
        &mut self,
        source: Rope,
        new_document: bool,
        wait_for_preview: bool,
        cx: &mut Context<Self>,
    ) {
        self.pending = Some(source);
        self.wait_for_preview = wait_for_preview;
        if new_document {
            self.cancel_read();
            self.urgent = true;
            self.read = false;
            self.position = None;
            self.active = None;
            if !self.outline.is_empty() {
                self.outline = Arc::default();
                self.depths = Arc::default();
                cx.notify();
            }
        } else if wait_for_preview {
            self.cancel_read();
        }
        if !wait_for_preview && self.shown && self.task.is_none() {
            self.start_read(cx);
        }
    }

    pub(super) fn apply_from_preview(
        &mut self,
        outline: Outline,
        new_document: bool,
        cx: &mut Context<Self>,
    ) {
        self.cancel_read();
        self.pending = None;
        self.wait_for_preview = false;
        self.urgent = false;
        if new_document {
            self.read = false;
            self.position = None;
            self.active = None;
        }
        self.apply(outline, cx);
    }

    pub(super) fn resume_if_pending(&mut self, cx: &mut Context<Self>) {
        if !self.wait_for_preview {
            return;
        }
        self.wait_for_preview = false;
        if self.shown && self.pending.is_some() && self.task.is_none() {
            self.urgent = true;
            self.start_read(cx);
        }
    }

    pub(super) fn current(&self) -> Option<Arc<Outline>> {
        (self.read && self.pending.is_none() && self.task.is_none()).then(|| self.outline.clone())
    }

    pub(super) fn is_shown(&self) -> bool {
        self.shown
    }

    pub(super) fn set_shown(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        if !shown {
            self.follow_task = None;
            return;
        }
        if self.pending.is_some() && !self.wait_for_preview {
            self.cancel_read();
            self.urgent = true;
            self.start_read(cx);
        }
        self.follow_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(FOLLOW_INTERVAL).await;
                let Ok(workspace) = this.read_with(cx, |this, _| this.workspace.clone()) else {
                    break;
                };
                let Ok(position) =
                    workspace.read_with(cx, |workspace, cx| workspace.outline_position(cx))
                else {
                    break;
                };
                if this
                    .update(cx, |this, cx| this.set_position(position, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        cx.notify();
    }

    pub(super) fn set_position(&mut self, position: Option<usize>, cx: &mut Context<Self>) {
        self.position = position;
        self.light_section(cx);
    }

    fn light_section(&mut self, cx: &mut Context<Self>) {
        let active = self
            .position
            .and_then(|position| self.outline.section_at(position));
        if active != self.active {
            self.active = active;
            if let Some(ix) = active {
                self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
            cx.notify();
        }
    }

    fn heading_start(
        &mut self,
        ix: usize,
        current: &Rope,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let picked = self.outline.headings().get(ix)?.clone();
        if self.pending.is_none() && self.task.is_none() {
            return Some(picked.source_range().start);
        }
        self.cancel_read();
        self.pending = None;
        let outline = Outline::parse(&current.to_string());
        let same_text = |heading: &&markdown::OutlineHeading| heading.text() == picked.text();
        let occurrence = self.outline.headings()[..ix]
            .iter()
            .filter(same_text)
            .count();
        let start = outline
            .headings()
            .iter()
            .filter(same_text)
            .nth(occurrence)
            .or_else(|| outline.headings().get(ix))
            .map(|heading| heading.source_range().start);
        self.apply(outline, cx);
        start
    }

    fn start_read(&mut self, cx: &mut Context<Self>) {
        let urgent = std::mem::take(&mut self.urgent);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.task = Some(cx.spawn(async move |this, cx| {
            if !urgent {
                cx.background_executor().timer(READ_DELAY).await;
            }
            let Ok(Some(source)) = this.update(cx, |this, _| this.pending.take()) else {
                return;
            };
            let outline = cx
                .background_spawn(async move {
                    let text = source.to_string();
                    Outline::parse_with_cancellation(&text, || cancel.load(Ordering::Relaxed))
                })
                .await;
            this.update(cx, |this, cx| {
                this.task = None;
                this.cancel = None;
                if let Some(outline) = outline {
                    this.apply(outline, cx);
                }
                if this.shown && this.pending.is_some() {
                    this.start_read(cx);
                }
            })
            .ok();
        }));
    }

    fn cancel_read(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.task = None;
    }

    fn apply(&mut self, outline: Outline, cx: &mut Context<Self>) {
        let first_read = !std::mem::replace(&mut self.read, true);
        let shown = |heading: &markdown::OutlineHeading| (heading.level(), heading.text().clone());
        let changed = !self
            .outline
            .headings()
            .iter()
            .map(shown)
            .eq(outline.headings().iter().map(shown));
        if changed {
            self.depths =
                markdown::indent_levels(outline.headings().iter().map(|h| h.level())).into();
        }
        self.outline = Arc::new(outline);
        if changed || first_read {
            cx.notify();
        }
        self.light_section(cx);
    }
}

impl Drop for OutlineView {
    fn drop(&mut self) {
        self.cancel_read();
    }
}

impl Render for OutlineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let container = div().flex().flex_col().flex_1().min_h_0().pt_1();
        if self.outline.is_empty() {
            if !self.read {
                return container;
            }
            return container.child(sidebar_empty_state(
                AssetIcon::TableOfContents,
                "No headings",
                "Start a line with # and a space to add a heading. Headings show here as you \
                 write.",
            ));
        }
        let theme = cx.theme();
        let guide = theme.sidebar_border;
        let lit_guide = theme.muted_foreground.opacity(0.5);
        let radius = theme.radius;
        let count = self.outline.headings().len();
        let rem = window.rem_size();
        let outline = self.outline.clone();
        let depths = self.depths.clone();
        let active = self.active;
        let lit_spans = active.map_or_else(Vec::new, |ix| section_spans(&self.depths, ix));
        let workspace = self.workspace.clone();
        let list = uniform_list("outline-headings", count, move |range, _, cx| {
            let muted = cx.theme().muted_foreground;
            range
                .map(|ix| {
                    let heading = &outline.headings()[ix];
                    let text = SharedString::from(heading.text().clone());
                    let depth = depths[ix];
                    let selected = active == Some(ix);
                    let workspace = workspace.clone();
                    let guides = (0..depth).map(|level| {
                        let lit = lit_spans.get(level).is_some_and(|span| span.contains(&ix));
                        div()
                            .flex_none()
                            .w(rem * 0.875)
                            .h_7()
                            .pl(rem * 0.125)
                            .child(div().w(gpui_kit::px(1.)).h_full().bg(if lit {
                                lit_guide
                            } else {
                                guide
                            }))
                    });
                    let item = ListItem::new(("outline-heading", ix))
                        .h_7()
                        .px_0()
                        .py_0()
                        .pl(rem * 0.25)
                        .pr(rem * 0.5)
                        .rounded(radius)
                        .text_size(crate::chrome::label_size())
                        .selected(selected)
                        .accessibility_label(text.clone())
                        .on_click(move |_, window, cx| {
                            workspace
                                .update(cx, |this, cx| this.go_to_outline_heading(ix, window, cx))
                                .ok();
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .w_full()
                                .min_w_0()
                                .children(guides)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .when(depth == 0, |this| {
                                            this.font_weight(FontWeight::MEDIUM)
                                        })
                                        .when(depth >= 2 && !selected, |this| {
                                            this.text_color(muted)
                                        })
                                        .child(text),
                                ),
                        );
                    // EXTERNAL(gpui): uniform_list lays out each item at the full list width; inset via wrapper padding instead of margin.
                    div().px_2().child(item).into_any_element()
                })
                .collect::<Vec<AnyElement>>()
        })
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        container.child(list)
    }
}

fn section_spans(depths: &[usize], active: usize) -> Vec<std::ops::Range<usize>> {
    debug_assert!(depths.windows(2).all(|pair| pair[1] <= pair[0] + 1));
    let mut spans = vec![0..0; depths[active] + 1];
    let mut row = active;
    for depth in (0..=depths[active]).rev() {
        while depths[row] != depth {
            row -= 1;
        }
        let end = depths[row + 1..]
            .iter()
            .position(|&below| below <= depth)
            .map_or(depths.len(), |len| row + 1 + len);
        spans[depth] = row + 1..end;
    }
    spans
}

impl Workspace {
    pub(super) fn outline_shown(&self) -> bool {
        self.sidebar_visible
            && self.sidebar_view == super::SidebarView::Outline
            && !self.settings_open
    }

    pub(super) fn sync_outline_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.outline_shown();
        self.outline
            .update(cx, |outline, cx| outline.set_shown(shown, window, cx));
    }

    pub(super) fn update_outline(&mut self, new_document: bool, cx: &mut Context<Self>) {
        let preview = self.tab().preview.read(cx);
        if preview.is_active() {
            if !preview.is_parsing() {
                let outline = preview.document().outline().clone();
                self.outline.update(cx, |view, cx| {
                    view.apply_from_preview(outline, new_document, cx);
                });
                return;
            }
            let source = self.tab().editor.read(cx).text().clone();
            self.outline.update(cx, |outline, cx| {
                outline.set_source(source, new_document, true, cx)
            });
            return;
        }
        let source = self.tab().editor.read(cx).text().clone();
        self.outline.update(cx, |outline, cx| {
            outline.set_source(source, new_document, false, cx)
        });
    }

    pub(super) fn outline_position(&self, cx: &App) -> Option<usize> {
        if !self.layout.shows_editor() {
            return self.tab().preview.read(cx).reading_offset();
        }
        let editor = self.tab().editor.read(cx);
        let rows = editor_rows_in_view(editor)?;
        Some(
            self.caret_in_view(cx)
                .unwrap_or_else(|| editor.text().line_start_offset(rows.start)),
        )
    }

    pub(super) fn caret_in_view(&self, cx: &App) -> Option<usize> {
        if !self.layout.shows_editor() {
            return None;
        }
        let editor = self.tab().editor.read(cx);
        let caret = editor.cursor();
        let row = editor.text().offset_to_point(caret).row;
        editor_rows_in_view(editor)?.contains(&row).then_some(caret)
    }

    fn go_to_outline_heading(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.tab().editor.read(cx).text().clone();
        let start = self
            .outline
            .update(cx, |outline, cx| outline.heading_start(ix, &current, cx));
        if let Some(start) = start {
            self.go_to_source_offset(start, window, cx);
        }
    }

    pub(super) fn go_to_heading(
        &mut self,
        fragment: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = {
            let preview = self.tab().preview.read(cx);
            if preview.is_active() && !preview.is_parsing() {
                let outline = preview.document().outline();
                outline
                    .find(fragment)
                    .map(|ix| outline.headings()[ix].source_range().start)
            } else {
                let text = self.tab().editor.read(cx).text().to_string();
                let outline = Outline::parse(&text);
                outline
                    .find(fragment)
                    .map(|ix| outline.headings()[ix].source_range().start)
            }
        };
        match start {
            Some(start) => self.go_to_source_offset(start, window, cx),
            None => {
                let heading = markdown::percent_decoded(fragment);
                let message = match self.tab().document.path() {
                    Some(path) => {
                        format!("“{}” has no heading “{heading}”.", super::file_name(path))
                    }
                    None => format!("This note has no heading “{heading}”."),
                };
                window.push_notification(Notification::info(message), cx);
            }
        }
    }

    pub(super) fn go_to_source_offset(
        &mut self,
        offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = self.tab();
        let (editor, editor_pane, preview) = (
            tab.editor.clone(),
            tab.editor_pane.clone(),
            tab.preview.clone(),
        );
        let offset = offset.min(editor.read(cx).text().len());
        if self.layout.shows_editor() {
            let row = editor.read(cx).text().offset_to_point(offset).row;
            editor.update(cx, |editor, cx| {
                editor.set_selected_range(offset..offset, cx)
            });
            editor_pane.update(cx, |pane, cx| {
                pane.scroll_row_to_top(row, HEADING_TOP_MARGIN_LINES, cx)
            });
        } else {
            preview.update(cx, |preview, cx| preview.scroll_to_offset(offset, cx));
        }
        self.focus_content(window, cx);
        self.outline
            .update(cx, |outline, cx| outline.set_position(Some(offset), cx));
    }

    pub(super) fn reveal_pending_heading(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fragment) = self.pending_heading.take() else {
            return;
        };
        // EXTERNAL(gpui): layout metrics for a newly loaded document are unavailable until after the next frame.
        cx.on_next_frame(window, move |this, window, cx| {
            this.go_to_heading(&fragment, window, cx);
        });
    }
}

// EXTERNAL(gpui-kit): EditorState::visible_row_range includes one overscan row past the bottom edge.
fn editor_rows_in_view(
    editor: &gpui_kit::component::input::EditorState,
) -> Option<std::ops::Range<usize>> {
    let rows = editor.visible_row_range()?;
    let end = rows.end.saturating_sub(1).max(rows.start + 1);
    (!rows.is_empty()).then_some(rows.start..end)
}
