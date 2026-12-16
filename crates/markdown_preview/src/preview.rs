use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarHandle};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Theme};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ListAlignment, ListOffset, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, Size,
    StyleRefinement, Styled as _, Subscription, Task, WeakEntity, Window, canvas, div, list,
    prelude::FluentBuilder as _, px,
};
use markdown::MarkdownDocument;

use crate::KEY_CONTEXT;
use crate::blocks::{
    BlockLayout, InlineFamilies, inline_code_family, note_reference_family, render_block,
};
use crate::code_highlight::{CodeHighlights, Highlighters};
use crate::image_cache::PreviewImageCache;
use crate::rows::PreviewRows;

gpui_kit::actions!(
    markdown_preview,
    [
        ScrollUp,
        ScrollDown,
        ScrollPageUp,
        ScrollPageDown,
        ScrollToTop,
        ScrollToBottom
    ]
);

/// Show a Markdown file that a link in the preview points at, such as a
/// `[[wikilink]]`, in Neon rather than in another app. The window handles it.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = markdown_preview, no_json)]
pub struct OpenLinkedFile {
    /// The file beside the document, or the link as written when the
    /// document has not been saved yet.
    pub path: std::path::PathBuf,
    /// The link as written, such as `Note.md` or `sub/Note.md`, so the
    /// window can look for the note elsewhere in its folder, as Obsidian
    /// resolves `[[Note]]` by name.
    pub link: std::path::PathBuf,
    /// The heading the link names after its `#`, as in `Note.md#setup` or
    /// `[[Note#Setup]]`, to show once the note is open.
    pub heading: Option<String>,
}

/// How far beyond the viewport blocks are laid out ahead of scrolling, so fast
/// scrolling does not reveal blocks that are still being measured. Runtime
/// geometry, not design spacing.
const OVERDRAW: Pixels = px(1200.);

/// Frames that may correct a source anchor after layout measures the blocks
/// it fell among, before leaving the view where it is.
const ANCHOR_STEPS: u8 = 4;

/// Space above the first block, in rems. The source anchor counts it as part
/// of the first block, so the start of the source maps to the very top.
const TOP_PADDING_REMS: f32 = 2.5;
const SPLIT_TOP_PADDING_REMS: f32 = 0.5;

/// Space below the last block, in rems.
const BOTTOM_PADDING_REMS: f32 = 4.;

/// A 0-based source line, with a fraction for the way through it, and the
/// height below the viewport's top it is shown at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceAnchor {
    pub line: f32,
    pub y: Pixels,
}

/// Minimum time between the starts of two parses while typing. An isolated
/// edit parses at once; a burst parses at most this often, so preview frames
/// do not compete with the editor's frames for every keystroke. Zed's
/// Markdown preview waits 200 ms.
const PARSE_INTERVAL: Duration = Duration::from_millis(200);
/// Blocks past which a replaced document is freed on a background thread.
/// Freeing one allocation per piece of text takes about 0.2 ms for 3,000
/// blocks; below this, freeing costs less than handing it off.
const FREE_OFF_UI_THREAD_BLOCKS: usize = 500;

/// Emitted after a parse result has been applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownPreviewEvent {
    DocumentChanged,
}

/// A rendered, scrollable view of Markdown source.
///
/// The owner supplies source text with [`Self::set_source`] or
/// [`Self::load_source`]; the preview owns parsing, the block list and its
/// scroll position.
pub struct MarkdownPreview {
    document: Arc<MarkdownDocument>,
    rows: Arc<PreviewRows>,
    /// Once a document needs list chunks, keep their boundaries through edits
    /// and suspension. Merging them at the threshold loses row-local scroll.
    chunk_lists: bool,
    active: bool,
    source: Rope,
    /// The source `document` was parsed from, for source lines.
    parsed_source: Rope,
    /// A fractional source line kept at a height below the viewport's top,
    /// set by [`Self::scroll_to_source_line`] and dropped when the reader
    /// scrolls the preview.
    source_anchor: Option<SourceAnchor>,
    anchor_steps: u8,
    /// The list's maximum scroll offset and viewport size when the anchor
    /// last settled. A change means blocks were measured anew, as after a
    /// font change, an image load or a resize, so the anchor settles again.
    anchor_geometry: Option<(Pixels, Size<Pixels>)>,
    top_padding: Pixels,
    bottom_padding: Pixels,
    image_cache: Option<Entity<PreviewImageCache>>,
    suspended_scroll: Option<(usize, Pixels)>,
    pending_reveal_offset: Option<usize>,
    font_family: Option<gpui_kit::SharedString>,
    /// The families code inside text and note references are set in, for
    /// the text and monospace families they were chosen for.
    inline_families: Option<(
        gpui_kit::SharedString,
        gpui_kit::SharedString,
        InlineFamilies,
    )>,
    font_scale: f32,
    /// Leading and trailing insets that replace the centered reading column.
    column_insets: Option<(Pixels, Pixels)>,
    /// Whether blocks keep to the reading column's width or fill the pane.
    readable_line_length: bool,
    split_view: bool,
    list_state: ListState,
    scrollbar: Entity<PreviewScrollbar>,
    focus_handle: FocusHandle,
    /// Directory that relative image paths and links resolve against.
    base_dir: Option<Arc<Path>>,
    /// The parse in flight, or the wait before the next one. At most one
    /// runs; newer source waits in `pending_source` and only the latest is
    /// kept.
    parse_task: Option<Task<()>>,
    parse_cancel: Option<Arc<AtomicBool>>,
    pending_source: Option<Rope>,
    last_parse_at: Option<Instant>,
    /// The next applied parse replaces the document instead of patching it.
    replace_on_next_parse: bool,
    /// Height hint for blocks that have not been measured yet.
    estimated_block_height: Pixels,
    /// Syntax colors for the document's code blocks, in the current theme.
    code_highlights: Arc<CodeHighlights>,
    highlighters: Arc<Highlighters>,
    /// Recoloring code blocks after a theme change, and how to stop it.
    highlight_task: Option<Task<()>>,
    highlight_cancel: Option<Arc<AtomicBool>>,
    _theme_changed: Subscription,
}

impl EventEmitter<MarkdownPreviewEvent> for MarkdownPreview {}

impl MarkdownPreview {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let list_state = ListState::new(0, ListAlignment::Top, OVERDRAW);
        let preview = cx.weak_entity();
        // Called for wheel and trackpad scrolls only, not for scrolls in code.
        list_state.set_scroll_handler({
            let preview = preview.clone();
            move |_, _, cx| {
                preview
                    .update(cx, |preview, _| preview.source_anchor = None)
                    .ok();
            }
        });
        let scrollbar = cx.new(|_| PreviewScrollbar {
            handle: PreviewScrollHandle {
                list_state: list_state.clone(),
                moved: Rc::default(),
            },
            preview,
        });
        Self {
            document: Arc::default(),
            rows: Arc::default(),
            chunk_lists: false,
            active: true,
            source: Rope::new(),
            parsed_source: Rope::new(),
            source_anchor: None,
            anchor_steps: 0,
            anchor_geometry: None,
            top_padding: px(40.),
            bottom_padding: px(64.),
            image_cache: Some(PreviewImageCache::new(cx)),
            suspended_scroll: None,
            pending_reveal_offset: None,
            font_family: None,
            inline_families: None,
            font_scale: 1.,
            column_insets: None,
            readable_line_length: false,
            split_view: false,
            list_state,
            scrollbar,
            focus_handle: cx.focus_handle(),
            base_dir: None,
            parse_task: None,
            parse_cancel: None,
            pending_source: None,
            last_parse_at: None,
            replace_on_next_parse: false,
            estimated_block_height: px(48.),
            code_highlights: Arc::default(),
            highlighters: Arc::default(),
            highlight_task: None,
            highlight_cancel: None,
            _theme_changed: cx.observe_global::<Theme>(Self::refresh_code_highlights),
        }
    }

    /// Suspend hidden previews without retaining their parsed text or images.
    /// Source updates still replace the latest shared rope; showing the preview
    /// parses that source once and restores its source-relative scroll anchor.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        self.cancel_parse();
        self.last_parse_at = None;
        if active {
            self.reset_image_cache(cx);
            self.replace_on_next_parse = true;
            self.pending_source = Some(self.source.clone());
            self.schedule_parse(cx);
        } else {
            let top = self.list_state.logical_scroll_top();
            if top.item_ix < self.rows.len(&self.document) {
                self.suspended_scroll = Some((
                    self.rows.source_range(top.item_ix, &self.document).start,
                    top.offset_in_item,
                ));
            }
            self.pending_source = None;
            let blocks = self.document.blocks().len();
            let previous = (
                std::mem::take(&mut self.document),
                std::mem::take(&mut self.rows),
                std::mem::take(&mut self.code_highlights),
                std::mem::take(&mut self.highlighters),
            );
            free_off_ui_thread(previous, blocks, cx);
            self.parsed_source = Rope::new();
            self.cancel_highlight();
            self.list_state.reset(0);
            self.reset_image_cache(cx);
        }
        cx.notify();
    }

    /// Change document typography and invalidate cached block heights.
    pub fn set_typography(
        &mut self,
        family: gpui_kit::SharedString,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        self.font_family = Some(family);
        // Only guards against nonsense; the host decides the sizes it offers.
        self.font_scale = scale.clamp(0.5, 4.);
        self.list_state
            .remeasure_items(0..self.rows.len(&self.document));
        cx.notify();
    }

    /// Lay blocks across the preview's full width, between these leading and
    /// trailing insets, instead of in the centered reading column; `None`
    /// returns to the column. For a host that sets the width itself.
    pub fn set_column_insets(&mut self, insets: Option<(Pixels, Pixels)>, cx: &mut Context<Self>) {
        if self.column_insets == insets {
            return;
        }
        self.column_insets = insets;
        self.list_state
            .remeasure_items(0..self.rows.len(&self.document));
        cx.notify();
    }

    /// Leave more room for text beside the editor, keeping the same reading
    /// width limit when the split is wide.
    pub fn set_split_view(&mut self, split: bool, cx: &mut Context<Self>) {
        if self.split_view != split {
            self.split_view = split;
            self.list_state
                .remeasure_items(0..self.rows.len(&self.document));
            cx.notify();
        }
    }

    /// Keep blocks to a readable line length, centered in a wide pane, or
    /// let them fill it.
    pub fn set_readable_line_length(&mut self, readable: bool, cx: &mut Context<Self>) {
        if self.readable_line_length == readable {
            return;
        }
        self.readable_line_length = readable;
        self.list_state
            .remeasure_items(0..self.rows.len(&self.document));
        cx.notify();
    }

    /// Update relative resources after Save As without moving the reader.
    pub fn set_base_dir(&mut self, base_dir: Option<Arc<Path>>, cx: &mut Context<Self>) {
        if self.base_dir != base_dir && self.active {
            self.reset_image_cache(cx);
        }
        self.base_dir = base_dir;
        self.list_state
            .remeasure_items(0..self.rows.len(&self.document));
        cx.notify();
    }

    /// The preview with its scrollbar, both as cached views.
    ///
    /// The scrollbar notifies its view for hover, fades and idle timers.
    /// Inside the preview, each of those would lay out the visible blocks
    /// again; as a sibling view it redraws alone, and the blocks are laid
    /// out only when the preview itself changes.
    pub fn pane(preview: &Entity<Self>, cx: &App) -> impl IntoElement + use<> {
        let style = || StyleRefinement::default().size_full();
        let preview_ref = preview.read(cx);
        let show_scrollbar = !preview_ref.document.blocks().is_empty();
        let scrollbar = preview_ref.scrollbar.clone();
        div()
            .relative()
            .size_full()
            .child(preview.clone().cached(style()))
            .when(show_scrollbar, |this| {
                this.child(div().absolute().inset_0().child(scrollbar.cached(style())))
            })
    }

    /// Scroll by `distance`; positive moves toward the end.
    pub fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        self.source_anchor = None;
        self.list_state.scroll_by(distance);
        cx.notify();
    }

    /// The most recently applied parse.
    pub fn document(&self) -> &Arc<MarkdownDocument> {
        &self.document
    }

    /// Number of variable-height scroll rows, including chunks of large lists.
    pub fn row_count(&self) -> usize {
        self.rows.len(&self.document)
    }

    /// Vertical scroll distance from the top, using the scrollbar's measured offset.
    pub fn scroll_offset(&self) -> Pixels {
        (-self.list_state.scroll_px_offset_for_scrollbar().y).max(px(0.))
    }

    /// Fraction of the source reached by the bottom of the viewport.
    /// Source ranges keep progress independent of unmeasured block heights.
    pub fn viewed_fraction(&self) -> f32 {
        let count = self.row_count();
        if count == 0 {
            return 1.;
        }
        let total = self.rows.source_range(count - 1, &self.document).end.max(1) as f32;
        let viewport_bottom = self.list_state.viewport_bounds().bottom();
        let first = self.list_state.logical_scroll_top().item_ix;
        let mut viewed = if first < count {
            self.rows.source_range(first, &self.document).start as f32
        } else {
            0.
        };
        for ix in first..count {
            let Some(bounds) = self.list_state.bounds_for_item(ix) else {
                break;
            };
            if bounds.top() >= viewport_bottom {
                break;
            }
            let fraction = if bounds.size.height > px(0.) {
                ((viewport_bottom - bounds.top()) / bounds.size.height).clamp(0., 1.)
            } else {
                1.
            };
            let range = self.rows.source_range(ix, &self.document);
            viewed = range.start as f32 + range.len() as f32 * fraction;
            if fraction < 1. {
                break;
            }
        }
        (viewed / total).clamp(0., 1.)
    }

    /// Whether the preview is currently on screen and parsing source changes.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether source is still waiting to be parsed.
    pub fn is_parsing(&self) -> bool {
        self.parse_task.is_some() || self.pending_source.is_some()
    }

    /// Update the preview after an edit. Unchanged blocks keep their layout
    /// and the scroll position is preserved. During a burst of edits the
    /// preview catches up at most every [`PARSE_INTERVAL`].
    pub fn set_source(&mut self, source: Rope, cx: &mut Context<Self>) {
        self.source = source.clone();
        if !self.active {
            return;
        }
        self.pending_source = Some(source);
        if self.parse_task.is_none() {
            self.schedule_parse(cx);
        }
    }

    /// Show a different document, scrolled to its start.
    pub fn load_source(
        &mut self,
        source: Rope,
        base_dir: Option<Arc<Path>>,
        cx: &mut Context<Self>,
    ) {
        self.base_dir = base_dir;
        self.cancel_parse();
        self.suspended_scroll = None;
        self.pending_reveal_offset = None;
        self.source_anchor = None;
        let blocks = self.document.blocks().len();
        let previous = (
            std::mem::take(&mut self.document),
            std::mem::take(&mut self.rows),
        );
        free_off_ui_thread(previous, blocks, cx);
        self.chunk_lists = false;
        self.list_state.reset(0);
        self.reset_image_cache(cx);
        self.replace_on_next_parse = true;
        // A new document shows at once; only typing is throttled.
        self.last_parse_at = None;
        self.pending_source = None;
        self.set_source(source, cx);
        cx.notify();
    }

    /// Scroll so the block rendered from the source byte `offset` is visible.
    pub fn reveal_offset(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.source_anchor = None;
        let Some(ix) = self.rows.row_for_offset(offset, &self.document) else {
            self.pending_reveal_offset = Some(offset);
            return;
        };
        let before = self.list_state.logical_scroll_top();
        self.list_state.scroll_to_reveal_item(ix);
        let after = self.list_state.logical_scroll_top();
        // Typing inside a visible block moves nothing; skip the re-render.
        if (before.item_ix, before.offset_in_item) != (after.item_ix, after.offset_in_item) {
            cx.notify();
        }
    }

    /// Scroll so the row rendered from the source byte `offset` starts at
    /// the top of the viewport, as for a heading picked in an outline. While
    /// newer source waits to be parsed, the row is found again once it is.
    pub fn scroll_to_offset(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.source_anchor = None;
        match self.rows.row_for_offset(offset, &self.document) {
            Some(item_ix) => {
                self.list_state.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: px(0.),
                });
                self.pending_reveal_offset = self.is_parsing().then_some(offset);
            }
            None => self.pending_reveal_offset = Some(offset),
        }
        cx.notify();
    }

    /// Scroll to the heading a link's `fragment` names, such as
    /// `getting-started` for `[Setup](#getting-started)`; see
    /// [`markdown::Outline::find`]. Returns whether there is one.
    pub fn reveal_heading(&mut self, fragment: &str, cx: &mut Context<Self>) -> bool {
        let outline = self.document.outline();
        let Some(ix) = outline.find(fragment) else {
            return false;
        };
        let offset = outline.headings()[ix].source_range().start;
        self.scroll_to_offset(offset, cx);
        true
    }

    /// The source byte offset where the reader is: the start of the row at
    /// a reading line just below the viewport's top, as deep as the space
    /// above the first block, so a heading brought to the top is where the
    /// reader is even when its section is short. Once scrolled to the end,
    /// the last row in view, so a short last section counts as read; a
    /// document that fits unscrolled reads from its top. `None` before
    /// anything is laid out.
    pub fn reading_offset(&self) -> Option<usize> {
        let count = self.rows.len(&self.document);
        if count == 0 {
            return None;
        }
        let viewport = self.list_state.viewport_bounds();
        let top = self.list_state.logical_scroll_top();
        let scrolled = top.item_ix > 0 || top.offset_in_item > px(0.);
        let at_end = scrolled
            && self
                .list_state
                .bounds_for_item(count - 1)
                .is_some_and(|last| last.bottom() <= viewport.bottom() + px(1.));
        let reading_line = if at_end {
            viewport.bottom() - px(1.)
        } else {
            viewport.top() + self.top_padding
        };
        let first = top.item_ix.min(count - 1);
        let mut found = None;
        for ix in first..count {
            let Some(bounds) = self.list_state.bounds_for_item(ix) else {
                break;
            };
            if bounds.top() > reading_line {
                break;
            }
            found = Some(ix);
            if bounds.bottom() > reading_line {
                break;
            }
        }
        Some(self.rows.source_range(found?, &self.document).start)
    }

    /// Scroll so the source at `anchor.line` sits `anchor.y` below the
    /// viewport's top, as in an editor beside the preview; see
    /// [`source_position`].
    ///
    /// The preview holds the line there as blocks are measured and the
    /// document is re-parsed, until the reader scrolls the preview.
    pub fn scroll_to_source_line(&mut self, anchor: SourceAnchor, cx: &mut Context<Self>) {
        self.source_anchor = Some(SourceAnchor {
            line: anchor.line.max(0.),
            ..anchor
        });
        self.anchor_steps = ANCHOR_STEPS;
        if self.apply_source_anchor() {
            cx.notify();
        }
    }

    /// Move the list to the source anchor with the heights known now.
    /// Returns whether the list moved.
    fn apply_source_anchor(&mut self) -> bool {
        let Some(SourceAnchor { line, y }) = self.source_anchor else {
            return false;
        };
        let Some((ix, fraction)) =
            source_position(&self.parsed_source, &self.rows, &self.document, line)
        else {
            return false;
        };
        let before = self.list_state.logical_scroll_top();
        self.list_state.scroll_to(ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
        let height = self
            .list_state
            .bounds_for_item(ix)
            .map_or(self.estimated_block_height, |bounds| bounds.size.height);
        // The top padding counts as part of the first block, so the source's
        // start maps to the list's top.
        let (lead, span) = if ix == 0 {
            (px(0.), height + self.top_padding)
        } else {
            (self.top_padding, height)
        };
        self.list_state.scroll_by(lead + span * fraction - y);
        // Stop at the end as layout would. Past it, layout pulls the list
        // back, and the anchor would never settle.
        let max =
            self.list_state.max_offset_for_scrollbar().y + self.top_padding + self.bottom_padding;
        let overshoot = -self.list_state.scroll_px_offset_for_scrollbar().y - max;
        if overshoot > px(0.) {
            self.list_state.scroll_by(-overshoot);
        }
        let after = self.list_state.logical_scroll_top();
        before.item_ix != after.item_ix
            || (before.offset_in_item - after.offset_in_item).abs() > px(0.5)
    }

    /// After a layout, move to the source anchor again with the heights it
    /// measured, for a few frames after the anchor or the list's geometry
    /// changed.
    fn settle_source_anchor(&mut self, cx: &mut Context<Self>) {
        if self.source_anchor.is_none() {
            return;
        }
        let geometry = (
            self.list_state.max_offset_for_scrollbar().y,
            self.list_state.viewport_bounds().size,
        );
        if self.anchor_geometry.replace(geometry) != Some(geometry) {
            self.anchor_steps = ANCHOR_STEPS;
        }
        if self.anchor_steps == 0 {
            return;
        }
        self.anchor_steps -= 1;
        if self.apply_source_anchor() {
            cx.notify();
        }
    }

    /// Parse `pending_source` now, or once [`PARSE_INTERVAL`] has passed
    /// since the previous parse started.
    fn schedule_parse(&mut self, cx: &mut Context<Self>) {
        // The executor's clock, so tests can advance it.
        let now = cx.background_executor().now();
        let wait = self.last_parse_at.map_or(Duration::ZERO, |at| {
            PARSE_INTERVAL.saturating_sub(now.saturating_duration_since(at))
        });
        if wait.is_zero() {
            if let Some(source) = self.pending_source.take() {
                self.start_parse(source, cx);
            }
            return;
        }
        self.parse_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.parse_task = None;
                this.schedule_parse(cx);
            })
            .ok();
        }));
    }

    fn start_parse(&mut self, source: Rope, cx: &mut Context<Self>) {
        self.last_parse_at = Some(cx.background_executor().now());
        let cancel = Arc::new(AtomicBool::new(false));
        self.parse_cancel = Some(cancel.clone());
        let chunk_lists = self.chunk_lists;
        let replace = self.replace_on_next_parse;
        let previous_document = self.document.clone();
        let previous_source = self.parsed_source.clone();
        let previous_highlights = self.code_highlights.clone();
        let highlighters = self.highlighters.clone();
        let theme = cx.theme().highlight_theme.clone();
        let parse = cx.background_spawn(async move {
            let cancelled = || cancel.load(Ordering::Relaxed);
            if cancelled() {
                return None;
            }
            if !replace && !previous_document.blocks().is_empty() {
                match rope_diff_ranges(&previous_source, &source) {
                    None => {
                        let rows = PreviewRows::new(&previous_document, chunk_lists);
                        let highlights = if previous_highlights.is_for(&theme) {
                            previous_highlights
                        } else {
                            Arc::new(CodeHighlights::compute(
                                &previous_document,
                                &previous_highlights,
                                &highlighters,
                                theme,
                                cancelled,
                            )?)
                        };
                        return (!cancelled()).then_some((
                            source,
                            previous_document,
                            rows,
                            highlights,
                        ));
                    }
                    Some((edit_old, edit_new)) => {
                        if let Some(updated) = previous_document.try_update_incremental(
                            edit_old,
                            edit_new,
                            previous_source.len(),
                            source.len(),
                            |range| rope_slice_string(&previous_source, range),
                            |range| rope_slice_string(&source, range),
                        ) {
                            if cancelled() {
                                return None;
                            }
                            let rows = PreviewRows::new(&updated.document, chunk_lists);
                            let highlights = CodeHighlights::update_incremental(
                                &previous_document,
                                &updated.document,
                                updated.old_blocks,
                                updated.new_blocks,
                                &previous_highlights,
                                &highlighters,
                                theme,
                                cancelled,
                            )?;
                            return (!cancelled()).then_some((
                                source,
                                Arc::new(updated.document),
                                rows,
                                highlights,
                            ));
                        }
                    }
                }
            }
            let text = source.to_string();
            let document = MarkdownDocument::parse_with_cancellation(&text, cancelled)?;
            let rows = PreviewRows::new(&document, chunk_lists);
            let highlights = Arc::new(CodeHighlights::compute(
                &document,
                &previous_highlights,
                &highlighters,
                theme,
                cancelled,
            )?);
            (!cancelled()).then_some((source, Arc::new(document), rows, highlights))
        });
        self.parse_task = Some(cx.spawn(async move |this, cx| {
            let document = parse.await;
            this.update(cx, |this, cx| {
                this.parse_task = None;
                this.parse_cancel = None;
                if let Some((source, document, rows, highlights)) = document {
                    this.parsed_source = source;
                    this.apply_document(document, rows, highlights, cx);
                }
                if this.pending_source.is_some() {
                    this.schedule_parse(cx);
                }
            })
            .ok();
        }));
    }

    fn cancel_parse(&mut self) {
        if let Some(cancel) = self.parse_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.parse_task = None;
    }

    fn reset_image_cache(&mut self, cx: &mut Context<Self>) {
        if let Some(cache) = self.image_cache.take() {
            cache.update(cx, |cache, cx| cache.clear(cx));
        }
        self.image_cache = self.active.then(|| PreviewImageCache::new(cx));
    }

    fn apply_document(
        &mut self,
        document: Arc<MarkdownDocument>,
        rows: PreviewRows,
        highlights: Arc<CodeHighlights>,
        cx: &mut Context<Self>,
    ) {
        let row_count = rows.len(&document);
        self.chunk_lists |= rows.is_expanded();
        let mut splice_scroll = None;
        if std::mem::take(&mut self.replace_on_next_parse) {
            self.list_state
                .reset_with_uniform_height(row_count, self.estimated_block_height);
        } else if let Some((old_range, new_range)) =
            self.rows.changed_range(&self.document, &rows, &document)
        {
            if old_range.len() == new_range.len() {
                // Same shape: keep the old heights as hints until remeasured,
                // so the scrollbar does not jump for the frame in between.
                self.list_state.remeasure_items(old_range);
            } else {
                let top = self.list_state.logical_scroll_top();
                if old_range.contains(&top.item_ix) {
                    // Splice normally resets an affected scroll row to the
                    // replacement's beginning. Keep its identity or source
                    // anchor when list chunk boundaries change instead.
                    let id = self.rows.id(top.item_ix, &self.document);
                    let offset = self.rows.source_range(top.item_ix, &self.document).start;
                    splice_scroll = rows
                        .row_for_id(id, &document)
                        .or_else(|| rows.row_for_offset(offset, &document))
                        .map(|item_ix| ListOffset {
                            item_ix,
                            offset_in_item: top.offset_in_item,
                        });
                }
                self.list_state.splice(old_range, new_range.len());
            }
        }
        let blocks = self.document.blocks().len();
        let previous = (
            std::mem::replace(&mut self.document, document),
            std::mem::replace(&mut self.rows, Arc::new(rows)),
            std::mem::replace(&mut self.code_highlights, highlights),
        );
        free_off_ui_thread(previous, blocks, cx);
        // The theme may have changed while the parse ran.
        self.refresh_code_highlights(cx);
        if let Some(scroll) = splice_scroll {
            self.list_state.scroll_to(scroll);
        }
        if let Some((offset, offset_in_item)) = self.suspended_scroll.take()
            && let Some(item_ix) = self.rows.row_for_offset(offset, &self.document)
        {
            self.list_state.scroll_to(ListOffset {
                item_ix,
                offset_in_item,
            });
        }
        // Blocks around the anchor may have changed height.
        self.anchor_steps = ANCHOR_STEPS;
        self.apply_source_anchor();
        if let Some(offset) = self.pending_reveal_offset.take() {
            if let Some(item_ix) = self.rows.row_for_offset(offset, &self.document) {
                // Fresh rows only have height hints. Anchor the target directly:
                // reveal-item can mistake tall unmeasured rows for visible ones.
                self.list_state.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: px(0.),
                });
            } else {
                // An empty parse can precede a newer queued source update.
                self.pending_reveal_offset = Some(offset);
            }
        }
        cx.emit(MarkdownPreviewEvent::DocumentChanged);
        cx.notify();
    }

    /// Recolor the code blocks if the theme's syntax colors are not the ones
    /// they were colored with. Highlighting runs in the background; until it
    /// finishes, blocks keep their old colors.
    fn refresh_code_highlights(&mut self, cx: &mut Context<Self>) {
        self.cancel_highlight();
        let theme = cx.theme().highlight_theme.clone();
        if !self.active || self.code_highlights.is_for(&theme) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.highlight_cancel = Some(cancel.clone());
        let document = self.document.clone();
        let previous = self.code_highlights.clone();
        let highlighters = self.highlighters.clone();
        let highlight = cx.background_spawn(async move {
            CodeHighlights::compute(&document, &previous, &highlighters, theme, || {
                cancel.load(Ordering::Relaxed)
            })
        });
        let document = self.document.clone();
        self.highlight_task = Some(cx.spawn(async move |this, cx| {
            let highlights = highlight.await;
            this.update(cx, |this, cx| {
                this.highlight_task = None;
                this.highlight_cancel = None;
                // A parse that finished meanwhile brought its own colors.
                if Arc::ptr_eq(&this.document, &document)
                    && let Some(highlights) = highlights
                {
                    let previous =
                        std::mem::replace(&mut this.code_highlights, Arc::new(highlights));
                    free_off_ui_thread(previous, this.document.blocks().len(), cx);
                    cx.notify();
                }
                this.refresh_code_highlights(cx);
            })
            .ok();
        }));
    }

    fn cancel_highlight(&mut self) {
        if let Some(cancel) = self.highlight_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.highlight_task = None;
    }

    fn scroll_up(&mut self, _: &ScrollUp, window: &mut Window, cx: &mut Context<Self>) {
        self.source_anchor = None;
        self.list_state.scroll_by(-window.line_height() * 3.);
        cx.notify();
    }

    fn scroll_down(&mut self, _: &ScrollDown, window: &mut Window, cx: &mut Context<Self>) {
        self.source_anchor = None;
        self.list_state.scroll_by(window.line_height() * 3.);
        cx.notify();
    }

    fn scroll_page_up(&mut self, _: &ScrollPageUp, window: &mut Window, cx: &mut Context<Self>) {
        self.source_anchor = None;
        self.list_state.scroll_by(-self.page_height(window));
        cx.notify();
    }

    fn scroll_page_down(
        &mut self,
        _: &ScrollPageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.source_anchor = None;
        self.list_state.scroll_by(self.page_height(window));
        cx.notify();
    }

    fn scroll_to_top(&mut self, _: &ScrollToTop, _: &mut Window, cx: &mut Context<Self>) {
        self.source_anchor = None;
        self.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    fn scroll_to_bottom(&mut self, _: &ScrollToBottom, _: &mut Window, cx: &mut Context<Self>) {
        self.source_anchor = None;
        self.list_state.scroll_to_end();
        cx.notify();
    }

    /// One viewport, less a line of overlap to keep the reader's place.
    fn page_height(&self, window: &Window) -> Pixels {
        let viewport = self.list_state.viewport_bounds().size.height;
        (viewport - window.line_height()).max(window.line_height())
    }
}

/// The row holding source `line`, and how far through the row it falls,
/// from 0 at its first line to 1 at the next row's first line, so the blank
/// lines after a block count as part of it and the gap moves smoothly. The
/// first row also covers any lines before it, so line 0 maps to the top.
/// `text` is the source `document` was parsed from.
fn source_position(
    text: &Rope,
    rows: &PreviewRows,
    document: &MarkdownDocument,
    line: f32,
) -> Option<(usize, f32)> {
    let count = rows.len(document);
    if count == 0 {
        return None;
    }
    let line_of = |offset: usize| text.offset_to_point(offset.min(text.len())).row as f32;
    let row = (line as usize).min(text.lines_len().saturating_sub(1));
    let ix = rows
        .row_for_offset(text.line_start_offset(row), document)
        .unwrap_or(0);
    let start = if ix == 0 {
        0.
    } else {
        line_of(rows.source_range(ix, document).start)
    };
    let end = if ix + 1 < count {
        line_of(rows.source_range(ix + 1, document).start)
    } else {
        // The last row ends after its last line.
        let end = text.offset_to_point(rows.source_range(ix, document).end.min(text.len()));
        end.row as f32 + if end.column > 0 { 1. } else { 0. }
    };
    let fraction = ((line - start) / (end - start).max(1.)).clamp(0., 1.);
    Some((ix, fraction))
}

impl Drop for MarkdownPreview {
    fn drop(&mut self) {
        self.cancel_parse();
        self.cancel_highlight();
    }
}

impl Focusable for MarkdownPreview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MarkdownPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Track the rem size so unmeasured blocks get a proportional hint.
        self.estimated_block_height = window.rem_size() * 3.;
        self.top_padding = window.rem_size()
            * if self.split_view {
                SPLIT_TOP_PADDING_REMS
            } else {
                TOP_PADDING_REMS
            };
        self.bottom_padding = window.rem_size() * BOTTOM_PADDING_REMS;
        let (top_padding, bottom_padding) = (self.top_padding, self.bottom_padding);

        let document = self.document.clone();
        let rows = self.rows.clone();
        let font_family = self
            .font_family
            .clone()
            .unwrap_or_else(|| cx.theme().font_family.clone());
        let mono_family = cx.theme().mono_font_family.clone();
        let inline_families = match &self.inline_families {
            Some((text, mono, chosen)) if *text == font_family && *mono == mono_family => {
                chosen.clone()
            }
            _ => {
                let chosen = InlineFamilies {
                    code: inline_code_family(&font_family, &mono_family, cx),
                    note: note_reference_family(&font_family, cx),
                };
                self.inline_families = Some((font_family.clone(), mono_family, chosen.clone()));
                chosen
            }
        };
        let layout = BlockLayout {
            font_family,
            inline_code_family: inline_families.code,
            note_reference_family: inline_families.note,
            font_scale: self.font_scale,
            column_insets: self.column_insets,
            split_view: self.split_view,
            readable_line_length: self.readable_line_length,
            code_highlights: self.code_highlights.clone(),
            preview: cx.weak_entity(),
        };
        let base_dir = self.base_dir.clone();
        let is_empty = document.blocks().is_empty() && !self.is_parsing();
        let cache = self.image_cache.clone();
        if let Some(cache) = &cache {
            cache.update(cx, |cache, _| cache.begin_frame());
        }
        let finish_cache = cache.clone();
        let preview = cx.weak_entity();
        let theme = cx.theme();
        let content = div()
            .id("markdown-preview")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::scroll_up))
            .on_action(cx.listener(Self::scroll_down))
            .on_action(cx.listener(Self::scroll_page_up))
            .on_action(cx.listener(Self::scroll_page_down))
            .on_action(cx.listener(Self::scroll_to_top))
            .on_action(cx.listener(Self::scroll_to_bottom))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.focus_handle.focus(window, cx)),
            )
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .when(is_empty, |this| {
                this.flex().child(
                    Empty::new().header(
                        EmptyHeader::new()
                            .media(
                                EmptyMedia::new()
                                    .with_variant(EmptyMediaVariant::Icon)
                                    .child(Icon::new(IconName::BookOpen).small()),
                            )
                            .title(EmptyTitle::new().child("Nothing to preview"))
                            .description(
                                EmptyDescription::new()
                                    .child("Markdown you write appears here as you type."),
                            ),
                    ),
                )
            })
            .when(!is_empty, |this| {
                this.child(
                    list(self.list_state.clone(), move |ix, _, cx| {
                        let Some(cache) = &cache else {
                            return div().into_any_element();
                        };
                        render_block(
                            &document.blocks()[rows.block_ix(ix)],
                            rows.id(ix, &document),
                            rows.list_items(ix),
                            base_dir.as_ref(),
                            cache,
                            &layout,
                            cx,
                        )
                    })
                    .size_full()
                    .pt(top_padding)
                    .pb(bottom_padding),
                )
            });
        content
            .when_some(finish_cache, |this, cache| {
                this.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, cx| {
                            cache.update(cx, |cache, cx| cache.finish_frame(window, cx));
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
            .when(self.source_anchor.is_some(), |this| {
                this.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, _, cx| {
                            // Not while painting: the move applies next frame.
                            cx.defer(move |cx| {
                                preview
                                    .update(cx, |preview, cx| preview.settle_source_anchor(cx))
                                    .ok();
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
    }
}

/// The preview's scrollbar; see [`MarkdownPreview::pane`].
pub struct PreviewScrollbar {
    handle: PreviewScrollHandle,
    preview: WeakEntity<MarkdownPreview>,
}

impl Render for PreviewScrollbar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let moved = self.handle.moved.clone();
        let preview = self.preview.clone();
        div()
            .size_full()
            // The scrollbar notifies only this view when it scrolls the list.
            // Redraw the blocks in the same event. Painted before the
            // scrollbar, so these run after its own listeners.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let notify_if_moved = {
                            let moved = moved.clone();
                            let preview = preview.clone();
                            move |cx: &mut App| {
                                if moved.take() {
                                    preview
                                        .update(cx, |preview, cx| {
                                            preview.source_anchor = None;
                                            cx.notify();
                                        })
                                        .ok();
                                }
                            }
                        };
                        let on_move = notify_if_moved.clone();
                        window.on_mouse_event(move |_: &MouseMoveEvent, _, _, cx| on_move(cx));
                        let on_down = notify_if_moved.clone();
                        window.on_mouse_event(move |_: &MouseDownEvent, _, _, cx| on_down(cx));
                        window
                            .on_mouse_event(move |_: &MouseUpEvent, _, _, cx| notify_if_moved(cx));
                    },
                )
                .absolute()
                .size_0(),
            )
            .child(
                Scrollbar::vertical(&self.handle)
                    .id("markdown-preview-scrollbar")
                    .viewport_from_layout(),
            )
    }
}

/// The list's scroll handle, noting when the scrollbar moves it.
#[derive(Clone)]
struct PreviewScrollHandle {
    list_state: ListState,
    moved: Rc<Cell<bool>>,
}

impl ScrollbarHandle for PreviewScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        ScrollbarHandle::viewport_bounds(&self.list_state)
    }

    fn offset(&self) -> Point<Pixels> {
        ScrollbarHandle::offset(&self.list_state)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        ScrollbarHandle::set_offset(&self.list_state, offset);
        self.moved.set(true);
    }

    fn content_size(&self) -> Size<Pixels> {
        ScrollbarHandle::content_size(&self.list_state)
    }

    fn start_drag(&self) {
        ScrollbarHandle::start_drag(&self.list_state);
    }

    fn end_drag(&self) {
        ScrollbarHandle::end_drag(&self.list_state);
    }
}

/// Drop `previous`, what a document of `blocks` blocks held, on a background
/// thread when it is long enough for freeing it to hold up the UI thread.
fn free_off_ui_thread<T: Send + 'static>(previous: T, blocks: usize, cx: &App) {
    if blocks > FREE_OFF_UI_THREAD_BLOCKS {
        cx.background_spawn(async move { drop(previous) }).detach();
    }
}

/// Slice `range` from `rope` into a `String`, widening/clamping safely on char
/// boundaries only if needed (ranges from parsed blocks are always char
/// boundaries).
fn rope_slice_string(rope: &Rope, range: std::ops::Range<usize>) -> String {
    let start = rope.floor_char_boundary(range.start.min(rope.len()));
    let end = rope.ceil_char_boundary(range.end.min(rope.len())).max(start);
    rope.slice(start..end).to_string()
}

/// The minimal byte ranges `(old_range, new_range)` where `old` and `new`
/// differ, or `None` when identical. Skips shared B-tree leaf chunks by
/// pointer equality so single edits in huge documents diff in microseconds.
fn rope_diff_ranges(
    old: &Rope,
    new: &Rope,
) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let min_len = old.len().min(new.len());
    let prefix = rope_common_run(
        old.chunks().map(str::as_bytes),
        new.chunks().map(str::as_bytes),
        false,
    );
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let max_suffix = min_len - prefix;
    let suffix = rope_common_run(rope_backward_chunks(old), rope_backward_chunks(new), true)
        .min(max_suffix);
    Some((prefix..old.len() - suffix, prefix..new.len() - suffix))
}

fn rope_backward_chunks(rope: &Rope) -> impl Iterator<Item = &[u8]> {
    let mut chunks = rope.chunks_at(rope.len()).0;
    std::iter::from_fn(move || chunks.prev()).map(str::as_bytes)
}

fn rope_common_run<'a>(
    mut a: impl Iterator<Item = &'a [u8]>,
    mut b: impl Iterator<Item = &'a [u8]>,
    reversed: bool,
) -> usize {
    let (mut left, mut right): (&[u8], &[u8]) = (&[], &[]);
    let mut equal = 0;
    loop {
        if left.is_empty() {
            match a.next() {
                Some(chunk) => left = chunk,
                None => return equal,
            }
            continue;
        }
        if right.is_empty() {
            match b.next() {
                Some(chunk) => right = chunk,
                None => return equal,
            }
            continue;
        }
        let len = left.len().min(right.len());
        let (l, r) = if reversed {
            (&left[left.len() - len..], &right[right.len() - len..])
        } else {
            (&left[..len], &right[..len])
        };
        let same = if std::ptr::eq(l.as_ptr(), r.as_ptr()) {
            len
        } else if reversed {
            let mut s = 0;
            while s + 8 <= len && l[len - s - 8..len - s] == r[len - s - 8..len - s] {
                s += 8;
            }
            while s < len && l[len - s - 1] == r[len - s - 1] {
                s += 1;
            }
            s
        } else {
            let mut s = 0;
            while s + 8 <= len && l[s..s + 8] == r[s..s + 8] {
                s += 8;
            }
            while s < len && l[s] == r[s] {
                s += 1;
            }
            s
        };
        equal += same;
        if same < len {
            return equal;
        }
        if reversed {
            left = &left[..left.len() - len];
            right = &right[..right.len() - len];
        } else {
            left = &left[len..];
            right = &right[len..];
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    fn rope(text: &str) -> Rope {
        Rope::from(text)
    }

    /// Where each source line falls, for the document `text`.
    fn positions(text: &str, lines: &[f32]) -> Vec<(usize, f32)> {
        let document = MarkdownDocument::parse(text);
        let rows = PreviewRows::new(&document, false);
        lines
            .iter()
            .map(|&line| source_position(&rope(text), &rows, &document, line).unwrap())
            .collect()
    }

    #[test]
    fn source_lines_map_through_blocks_and_the_gaps_after_them() {
        // Lines: 0 heading, 1 blank, 2-3 paragraph, 4 blank, 5 heading.
        let text = "# Title\n\nfirst line\nsecond line\n\n## Next\n";
        assert_eq!(
            positions(text, &[0., 1., 2., 3., 4., 5., 5.5]),
            [
                (0, 0.),
                (0, 0.5),
                (1, 0.),
                (1, 1. / 3.),
                (1, 2. / 3.),
                (2, 0.),
                (2, 0.5)
            ]
        );
    }

    #[test]
    fn the_first_block_covers_the_lines_before_it() {
        let text = "\n\n# Title\n\nbody\n";
        // Line 0 is the source's start, so the preview's top.
        assert_eq!(positions(text, &[0.])[0], (0, 0.));
        assert_eq!(positions(text, &[2.])[0], (0, 0.5));
    }

    #[test]
    fn lines_past_the_end_stay_at_the_last_block_end() {
        let text = "one\n\ntwo\n";
        assert_eq!(positions(text, &[40.]), [(1, 1.)]);
    }

    #[test]
    fn an_empty_document_has_no_position() {
        let document = MarkdownDocument::parse("");
        let rows = PreviewRows::new(&document, false);
        assert_eq!(source_position(&rope(""), &rows, &document, 0.), None);
    }

    #[gpui_kit::test]
    async fn applies_the_latest_source_after_a_burst_of_edits(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|_, cx| MarkdownPreview::new(cx));
        let preview = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(*window, cx);

        preview.update(cx, |preview, cx| {
            preview.load_source(rope("# One\n\nbody"), None, cx);
            preview.set_source(rope("# One\n\nbody\n\nmore"), cx);
            preview.set_source(rope("# One\n\nbody\n\nmore\n\nlast"), cx);
        });
        cx.run_until_parked();
        // Edits right after a parse wait out the throttle.
        assert!(preview.read_with(cx, |preview, _| preview.is_parsing()));
        cx.executor().advance_clock(PARSE_INTERVAL);
        cx.run_until_parked();

        preview.read_with(cx, |preview, _| {
            assert!(!preview.is_parsing());
            assert_eq!(preview.document().blocks().len(), 4);
            assert_eq!(preview.list_state.item_count(), 4);
        });
    }

    #[gpui_kit::test]
    async fn an_edit_keeps_the_list_in_step_with_the_document(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|_, cx| MarkdownPreview::new(cx));
        let preview = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(*window, cx);

        preview.update(cx, |preview, cx| {
            preview.load_source(rope("a\n\nb\n\nc"), None, cx);
        });
        cx.run_until_parked();
        preview.update(cx, |preview, cx| preview.set_source(rope("a\n\nc"), cx));
        cx.executor().advance_clock(PARSE_INTERVAL);
        cx.run_until_parked();

        preview.read_with(cx, |preview, _| {
            assert_eq!(preview.document().blocks().len(), 2);
            assert_eq!(preview.list_state.item_count(), 2);
        });
    }
}
