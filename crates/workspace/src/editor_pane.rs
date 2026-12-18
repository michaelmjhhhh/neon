use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{
    Editor, EditorState, Escape, MoveDown, MoveUp, Redo, Replace, Rope, RopeExt as _, Search, Undo,
};
use gpui_kit::{
    AppContext as _, Bounds, Context, DispatchPhase, Div, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, Focusable as _, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, Render, SharedString,
    Styled as _, Subscription, TextRun, UTF16Selection, Window, canvas, div, fill, point,
    prelude::FluentBuilder as _, size,
};
use markdown_preview::{MarkdownPreview, SourceAnchor};

use crate::find_bar::{FindBar, VimSearchSubmitted};
use crate::input_source;
use crate::list_guides;
use crate::preview_sync::{self, LayoutKey};
use crate::scroll_anchor::{ScrollAnchor, laid_out_rows};
use crate::slash_commands::SlashMenu;
use crate::slash_menu;
use crate::typography::Typography;
use crate::vim::motion::{self, Motion, Target};
use crate::vim::normal::{self, Outcome};
use crate::vim::object::Object;
use crate::vim::repeat::{Change, Command, InsertKind, Inserted, TargetKind, VisualExtent};
use crate::vim::search::{self, Search as VimSearch};
use crate::vim::{self, InsertStart, Mode, Operator, Vim, Waiting};

/// Takes a paste the editor would insert as text, such as an image, and
/// returns whether it did; see [`Editor::on_paste`].
pub(crate) type PasteHandler =
    Rc<dyn Fn(&gpui_kit::ClipboardItem, &mut Window, &mut gpui_kit::App) -> bool>;

/// The source editor as its own view, so the workspace can cache it: a
/// keystroke re-renders this view alone, and a preview update or status
/// change reuses the editor's last frame instead of laying it out again.
///
/// It also stands in for the editor as the window's text input handler, to
/// place the input method's candidate window; see
/// [`EditorPane::bounds_for_range`].
pub(crate) struct EditorPane {
    editor: Entity<EditorState>,
    typography: Entity<Typography>,
    find_bar: Entity<FindBar>,
    slash_menu: Entity<SlashMenu>,
    on_paste: PasteHandler,
    readonly: bool,
    /// The editor's text as of its last layout.
    laid_out_text: Rc<RefCell<Rope>>,
    /// The text size of the editor's last layout; zero before the first.
    laid_out_size: Rc<Cell<f32>>,
    /// The line to keep in place while a typography change takes effect.
    scroll_anchor: Rc<Cell<Option<ScrollAnchor>>>,
    /// The preview of the same document, which follows the editor's scroll
    /// while `sync_preview` is on, as in Split.
    preview: Entity<MarkdownPreview>,
    sync_preview: bool,
    /// The layout the anchor was last computed for and the anchor sent to
    /// the preview, so a paint that did not move the editor neither
    /// recomputes it nor moves a preview the reader scrolled alone.
    synced: Rc<Cell<Option<(LayoutKey, SourceAnchor)>>>,
    /// A double-click asked to bring the preview beside the caret's line.
    align_caret: Rc<Cell<bool>>,
    /// Vim keys, while they are on in Settings; see [`crate::vim`].
    vim: Option<Vim>,
    /// The mode indicator's state last sent to the window, so moves that
    /// leave it alone do not redraw the status bar.
    shown_status: Option<(Mode, SharedString)>,
    /// Keys typed toward a binding of several, such as the `g` of `gg`, for
    /// the mode indicator.
    pending_keys: String,
    /// The selection Visual mode last gave the editor, to tell it from one
    /// made otherwise.
    visual_shown: Option<Range<usize>>,
    /// Undo is running, and the text it selects is not a Visual selection.
    collapsing: bool,
    /// Where the caret was when `/` opened the find bar.
    search_origin: Option<usize>,
    _slash_menu_changed: Subscription,
    _find_bar_search: Subscription,
    _editor_changed: Subscription,
    _pending_input_changed: Subscription,
    _focus_changes: [Subscription; 3],
}

/// The pane's Vim mode or count changed, for the status bar.
pub(crate) struct VimChanged;

impl EventEmitter<VimChanged> for EditorPane {}

impl EditorPane {
    pub(crate) fn new(
        editor: Entity<EditorState>,
        preview: Entity<MarkdownPreview>,
        typography: Entity<Typography>,
        slash_menu: Entity<SlashMenu>,
        on_paste: PasteHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let find_bar = cx.new(|cx| FindBar::new(editor.clone(), window, cx));
        let slash_menu_changed = cx.observe(&slash_menu, |_, _, cx| cx.notify());
        let find_bar_search = cx.subscribe_in(
            &find_bar,
            window,
            |this, _, search: &VimSearchSubmitted, window, cx| {
                this.submit_search(search, window, cx)
            },
        );
        // Normal mode keeps the caret on a character, and Visual mode
        // follows selections made with the mouse.
        let editor_changed = cx.observe(&editor, |this, _, cx| this.sync_selection(cx));
        // Keys typed toward a binding of several, for the mode indicator.
        // Each tab's pane hears every key in the window; only the one with
        // the keys shows them.
        let pending_input_changed = cx.observe_pending_input(window, |this, window, cx| {
            if this.vim.is_none() {
                return;
            }
            let keys = if this.has_keys(window, cx) {
                window
                    .pending_input_keystrokes()
                    .map(vim::keystrokes_text)
                    .unwrap_or_default()
            } else {
                String::new()
            };
            if this.pending_keys != keys {
                this.pending_keys = keys;
                this.vim_changed(cx);
            }
        });
        // Normal mode types on an English keyboard while the editor has the
        // keys, and gives the user's input method back when it does not.
        // Only the pane with the keys switches, so another tab's pane cannot
        // undo it.
        let focus = editor.read(cx).focus_handle(cx);
        let focus_changes = [
            cx.on_focus_in(&focus, window, |this, window, cx| {
                this.sync_input_source(window, cx)
            }),
            cx.on_blur(&focus, window, |this, _, cx| {
                // As in Zed, an operator does not wait across a focus change.
                this.clear_operators(cx);
                input_source::restore();
            }),
            cx.observe_window_activation(window, move |this, window, cx| {
                if focus.is_focused(window) {
                    this.sync_input_source(window, cx);
                }
            }),
        ];
        Self {
            editor,
            typography,
            find_bar,
            slash_menu,
            on_paste,
            readonly: false,
            laid_out_text: Rc::default(),
            laid_out_size: Rc::default(),
            scroll_anchor: Rc::default(),
            preview,
            sync_preview: false,
            synced: Rc::default(),
            align_caret: Rc::default(),
            vim: None,
            shown_status: None,
            pending_keys: String::new(),
            visual_shown: None,
            collapsing: false,
            search_origin: None,
            _slash_menu_changed: slash_menu_changed,
            _find_bar_search: find_bar_search,
            _editor_changed: editor_changed,
            _pending_input_changed: pending_input_changed,
            _focus_changes: focus_changes,
        }
    }

    /// Have the preview follow the editor's scroll, and a double-click
    /// bring the preview's text beside the clicked line. Turning it on
    /// matches the preview to the editor on the next paint.
    pub(crate) fn set_sync_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.sync_preview != on {
            self.sync_preview = on;
            self.synced.set(None);
            cx.notify();
        }
    }

    /// Match the preview to the editor again on the next paint, even if the
    /// editor did not move, as after the caret moved: editing brings back a
    /// preview the reader scrolled elsewhere.
    pub(crate) fn resync(&self) {
        self.synced.set(None);
    }

    /// Keep the line at the top of the editor in place after a typography
    /// change. Call before the editor lays out with the new typography.
    pub(crate) fn anchor_scroll(&mut self, cx: &mut Context<Self>) {
        let laid_out_size = self.laid_out_size.get();
        if laid_out_size == 0. {
            return;
        }
        // Changes since the last layout keep the line found before them.
        let Some(anchor) = self
            .scroll_anchor
            .get()
            .or_else(|| ScrollAnchor::capture(self.editor.read(cx), laid_out_size))
        else {
            return;
        };
        let size = self.typography.read(cx).editor_size(cx);
        let anchor = anchor.estimate(&self.editor, laid_out_size, size, cx);
        self.scroll_anchor.set(Some(anchor));
    }

    /// Bring buffer `row` to `lines` line heights below the editor's top,
    /// over the next few frames as the rows around it are laid out.
    pub(crate) fn scroll_row_to_top(&mut self, row: usize, lines: f32, cx: &mut Context<Self>) {
        let size = self.typography.read(cx).editor_size(cx);
        self.scroll_anchor
            .set(Some(ScrollAnchor::to_row(row, lines, size)));
        cx.notify();
    }

    pub(crate) fn set_readonly(&mut self, readonly: bool, cx: &mut Context<Self>) {
        if self.readonly != readonly {
            self.readonly = readonly;
            self.find_bar
                .update(cx, |find_bar, cx| find_bar.set_readonly(readonly, cx));
            cx.notify();
        }
    }

    /// Turn Vim keys on, starting in Normal mode, or off.
    pub(crate) fn set_vim(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on == self.vim.is_some() {
            return;
        }
        self.vim = on.then(Vim::new);
        self.visual_shown = None;
        if self.has_keys(window, cx) {
            self.sync_input_source(window, cx);
        }
        self.vim_changed(cx);
    }

    /// Whether this pane's editor takes the keys: focused, in the window in
    /// front.
    fn has_keys(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        window.is_window_active() && self.editor.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Whether the editor is in Vim's Normal mode, where keys do not type.
    pub(crate) fn in_normal_mode(&self) -> bool {
        self.is_normal()
    }

    /// Whether Vim keys are on and in Insert mode, where keys type.
    pub(crate) fn in_insert_mode(&self) -> bool {
        self.vim
            .as_ref()
            .is_some_and(|vim| vim.mode == Mode::Insert)
    }

    /// Where the status bar's line and column are: the caret, or in Visual
    /// mode, the selection's moving end, where the block caret is, rather
    /// than the editor's caret past the selection.
    pub(crate) fn caret_offset(&self, cx: &gpui_kit::App) -> usize {
        self.head(cx).1
    }

    /// The Vim mode and the keys typed toward a command, while Vim keys are
    /// on, for the mode indicator.
    pub(crate) fn vim_status(&self) -> Option<(Mode, SharedString)> {
        let vim = self.vim.as_ref()?;
        let pending = format!("{}{}", vim.status(), self.pending_keys);
        Some((vim.mode, pending.into()))
    }

    /// Redraw the pane, whose key context and caret follow the Vim state,
    /// and the status bar, once the mode indicator would change. A plain
    /// `j` changes neither.
    fn vim_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_line_origin(cx);
        self.sync_caret(cx);
        let status = self.vim_status();
        if self.shown_status != status {
            self.shown_status = status;
            cx.emit(VimChanged);
            cx.notify();
        }
    }

    /// Relative line numbers count from the block caret. In Visual mode
    /// that is the selection's moving end, while the editor's cursor sits
    /// at the selection's end: after `Vkkk` from line 20, `5k` moves from
    /// line 17, not 20.
    fn sync_line_origin(&self, cx: &mut Context<Self>) {
        let origin = self
            .vim
            .as_ref()
            .filter(|vim| vim.mode.is_visual())
            .map(|vim| vim.head);
        self.editor.update(cx, |editor, cx| {
            let text = editor.text();
            let origin = origin.map(|head| motion::row(text, head.min(text.len())));
            editor.set_relative_line_origin(origin, cx)
        });
    }

    /// The editor's thin caret only in Insert mode or without Vim keys. The
    /// block caret drawn in its place has rounded corners, which would show
    /// the thin caret's ends at its left edge.
    fn sync_caret(&self, cx: &mut Context<Self>) {
        let hidden = self
            .vim
            .as_ref()
            .is_some_and(|vim| vim.mode != Mode::Insert);
        self.editor
            .update(cx, |editor, cx| editor.set_caret_hidden(hidden, cx));
    }

    /// An English keyboard while Normal mode has the keys, else the input
    /// method the user had.
    fn sync_input_source(&self, window: &Window, cx: &gpui_kit::App) {
        if self.is_normal() && self.has_keys(window, cx) {
            input_source::use_ascii();
        } else {
            input_source::restore();
        }
    }

    /// Follow the editor's selection, as Zed's `local_selections_changed`
    /// does. In Normal mode, bring a caret past the end of a line back
    /// onto its last character, as Zed's `clip_at_line_ends`, and switch to
    /// Visual mode when text gets selected, as by dragging over it. In
    /// Visual mode, take a selection made otherwise, as by ⌘B, or go back
    /// to Normal mode when a click clears it.
    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = self.vim.as_ref().map(|vim| vim.mode) else {
            return;
        };
        if self.collapsing || mode == Mode::Insert {
            return;
        }
        let editor = self.editor.read(cx);
        let selected = editor.selected_range();
        let cursor = editor.cursor();
        let single_selection = editor.has_single_selection();
        let text = editor.text().clone();
        if mode.is_visual() && self.visual_shown.as_ref() == Some(&selected) {
            return;
        }
        if selected.is_empty() {
            let caret = motion::clamp(&text, selected.start);
            if mode.is_visual() {
                self.leave_visual(cx);
            }
            if caret != selected.start || mode.is_visual() {
                self.move_caret(caret, cx);
            }
            return;
        }
        let last = motion::prev_char(&text, selected.end);
        let (anchor, head) = if cursor == selected.start {
            (last, selected.start)
        } else {
            (selected.start, last)
        };
        if let Some(vim) = &mut self.vim {
            vim.clear_operators();
            vim.mode = Mode::Visual;
            vim.anchor = anchor;
            vim.head = head;
        }
        // A single selection already is the Visual one, so keep it as the
        // editor made it. Setting it again would scroll to its start and
        // drop its direction: while dragging with the start scrolled off the
        // top, every step pulled the view back there, against auto-scroll.
        // Several selections, as from a block drag, collapse to the active
        // one, the only one Vim acts on.
        if single_selection {
            self.visual_shown = Some(selected);
        } else {
            self.show_visual(cx);
        }
        self.vim_changed(cx);
    }

    /// Normal or Visual mode, where keys do not type.
    fn is_normal(&self) -> bool {
        self.vim
            .as_ref()
            .is_some_and(|vim| vim.mode != Mode::Insert)
    }

    /// Zed's `switch_mode`: a new mode drops any waiting operator and count.
    fn switch_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(vim) = &mut self.vim else {
            return;
        };
        vim.clear_operators();
        vim.set_goal(0, None);
        if vim.mode != mode {
            vim.mode = mode;
            if self.has_keys(window, cx) {
                self.sync_input_source(window, cx);
            }
        }
        self.vim_changed(cx);
    }

    fn caret(&self, cx: &gpui_kit::App) -> (Rope, usize) {
        let editor = self.editor.read(cx);
        (editor.text().clone(), editor.cursor())
    }

    /// Where motions start: the caret, or in Visual mode, the end of the
    /// selection that moves.
    fn head(&self, cx: &gpui_kit::App) -> (Rope, usize) {
        let (text, caret) = self.caret(cx);
        match &self.vim {
            Some(vim) if vim.mode.is_visual() => {
                let head = motion::snap(&text, vim.head);
                (text, head)
            }
            _ => (text, caret),
        }
    }

    fn move_caret(&mut self, caret: usize, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_selected_range(caret..caret, cx));
    }

    /// A motion key: move the caret or the selection's end, or with an
    /// operator waiting, run it over the text the motion covers.
    fn vim_motion(&mut self, motion: Motion, window: &mut Window, cx: &mut Context<Self>) {
        let times = self.vim.as_mut().and_then(Vim::take_count);
        self.motion_with(motion, times, window, cx);
    }

    fn motion_with(
        &mut self,
        motion: Motion,
        times: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, caret) = self.head(cx);
        let Some(vim) = &mut self.vim else {
            return;
        };
        let goal = vim.goal_at(caret);
        if vim.mode.is_visual() {
            vim.operator = None;
            if let Some((head, goal)) = motion.move_point(&text, caret, goal, times) {
                // As in Zed, whose Visual mode does not clip at line ends,
                // `$` takes the line break too, so `v$d` joins the lines;
                // `j` and `k` after it keep doing so.
                let head = if goal == Some(motion::Goal::EndOfLine) {
                    text.line_end_offset(motion::row(&text, head))
                } else {
                    head
                };
                vim.set_goal(head, goal);
                vim.head = head;
                self.show_visual(cx);
            }
            self.vim_changed(cx);
            return;
        }
        match vim.operator.take() {
            None => {
                if let Some((caret, goal)) = motion.move_point(&text, caret, goal, times) {
                    vim.set_goal(caret, goal);
                    self.move_caret(caret, cx);
                }
            }
            Some(operator) => {
                vim.set_goal(0, None);
                self.operate(
                    operator,
                    TargetKind::Motion(motion),
                    times,
                    goal,
                    window,
                    cx,
                );
            }
        }
        self.vim_changed(cx);
    }

    /// Run `operator` over the text `target` covers from the caret, and
    /// keep it for `.`.
    fn operate(
        &mut self,
        operator: Operator,
        target: TargetKind,
        times: Option<usize>,
        goal: Option<motion::Goal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.readonly && operator != Operator::Yank {
            return;
        }
        let (text, caret) = self.caret(cx);
        let covered = match target {
            TargetKind::Motion(motion) => motion.range(&text, caret, goal, times, operator),
            TargetKind::Object { object, around } => {
                object.range(&text, caret, around, times.unwrap_or(1), Some(operator))
            }
            TargetKind::Visual(extent) => {
                let covered = extent.target(&text, motion::clamp(&text, caret));
                let outcome = visual_outcome(&text, covered, operator, times);
                self.apply_outcome(outcome, window, cx);
                self.record(Command::Operate { operator, target }, times, cx);
                return;
            }
        };
        let Some(covered) = covered else {
            return;
        };
        let outcome = normal::operate(&text, caret, covered, operator);
        self.apply_outcome(outcome, window, cx);
        if operator != Operator::Yank {
            self.record(Command::Operate { operator, target }, times, cx);
        }
    }

    /// Keep a change for `.`. One that switched to Insert mode is kept once
    /// Insert mode ends, with what it typed.
    fn record(&mut self, command: Command, count: Option<usize>, cx: &mut Context<Self>) {
        let (text, caret) = self.caret(cx);
        let Some(vim) = &mut self.vim else {
            return;
        };
        if vim.replaying {
            return;
        }
        let change = Change {
            command,
            count,
            inserted: None,
        };
        if vim.mode == Mode::Insert {
            vim.insert_start = Some(InsertStart {
                change,
                text,
                caret,
            });
        } else {
            vim.insert_start = None;
            vim.last_change = Some(change);
        }
    }

    /// `.`: make the last change again at the caret, with the count typed
    /// before it in place of its own.
    fn repeat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(vim) = &mut self.vim else {
            return;
        };
        let typed = vim.take_count();
        vim.clear_operators();
        let Some(change) = vim.last_change.clone() else {
            self.vim_changed(cx);
            return;
        };
        let count = typed.or(change.count);
        vim.replaying = true;
        match change.command {
            Command::Operate { operator, target } => {
                self.operate(operator, target, count, None, window, cx)
            }
            Command::Paste { before } => self.paste_times(before, count, window, cx),
            Command::Replace(ch) => self.replace_char(ch, count, window, cx),
            Command::ToggleCase => self.toggle_case(count, window, cx),
            Command::Insert(kind) => self.insert_kind(kind, window, cx),
        }
        let in_insert = self
            .vim
            .as_ref()
            .is_some_and(|vim| vim.mode == Mode::Insert);
        if let Some(inserted) = change.inserted.as_ref().filter(|_| in_insert) {
            // As in Vim and Zed, `3.` after `ifoo` Esc types `foo` three
            // times; a count after an operator went to the operator.
            let times = match change.command {
                Command::Insert(
                    InsertKind::Before
                    | InsertKind::After
                    | InsertKind::FirstNonWhitespace
                    | InsertKind::EndOfLine,
                ) => count.unwrap_or(1),
                _ => 1,
            };
            let (text, caret) = self.caret(cx);
            let (range, insert) = inserted.at(&text, caret, times);
            let cursor = range.start + insert.len();
            self.editor.update(cx, |editor, cx| {
                if !(range.is_empty() && insert.is_empty()) {
                    editor.set_selected_range(range, cx);
                    editor.replace(insert, window, cx);
                }
                editor.set_selected_range(cursor..cursor, cx);
            });
            self.normal_before(window, cx);
        }
        if let Some(vim) = &mut self.vim {
            vim.replaying = false;
            vim.last_change = Some(Change { count, ..change });
        }
        self.vim_changed(cx);
    }

    /// `x`, `D`, `J` and the like: an operator and its motion in one key.
    fn operator_motion(
        &mut self,
        operator: Operator,
        motion: Motion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(vim) = &mut self.vim {
            vim.push_operator(operator);
        }
        self.vim_motion(motion, window, cx);
    }

    fn push_operator(&mut self, operator: Operator, cx: &mut Context<Self>) {
        if let Some(vim) = &mut self.vim {
            vim.push_operator(operator);
        }
        self.vim_changed(cx);
    }

    /// `f`, `r`, `i` and the like: wait for the next key.
    fn push_waiting(&mut self, waiting: Waiting, cx: &mut Context<Self>) {
        if let Some(vim) = &mut self.vim {
            vim.waiting = Some(waiting);
        }
        self.vim_changed(cx);
    }

    /// The character typed after `f`, `t`, `r` and the like.
    fn waiting_input(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = self.vim.as_mut().and_then(|vim| vim.waiting.take());
        let Some(ch) = typed.chars().next() else {
            return;
        };
        match waiting {
            Some(Waiting::Find { forward, till }) => {
                let motion = if forward {
                    Motion::FindForward {
                        before: till,
                        char: ch,
                        repeat: false,
                    }
                } else {
                    Motion::FindBackward {
                        after: till,
                        char: ch,
                        repeat: false,
                    }
                };
                if let Some(vim) = &mut self.vim {
                    vim.last_find = Some(motion);
                }
                self.vim_motion(motion, window, cx);
            }
            Some(Waiting::Replace) if self.is_visual() => self.replace_selection(ch, window, cx),
            Some(Waiting::Replace) => {
                let count = self.vim.as_mut().and_then(Vim::take_count);
                self.replace_char(ch, count, window, cx);
                self.vim_changed(cx);
            }
            _ => {
                self.clear_operators(cx);
            }
        }
    }

    /// `;` and `,`: the last `f`, `t`, `F` or `T` again, or the other way.
    fn repeat_find(&mut self, reversed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.vim.as_ref().and_then(|vim| vim.last_find) else {
            self.clear_operators(cx);
            return;
        };
        let motion = match last {
            Motion::FindForward { before, char, .. } if reversed => Motion::FindBackward {
                after: before,
                char,
                repeat: true,
            },
            Motion::FindForward { before, char, .. } => Motion::FindForward {
                before,
                char,
                repeat: true,
            },
            Motion::FindBackward { after, char, .. } if reversed => Motion::FindForward {
                before: after,
                char,
                repeat: true,
            },
            Motion::FindBackward { after, char, .. } => Motion::FindBackward {
                after,
                char,
                repeat: true,
            },
            other => other,
        };
        self.vim_motion(motion, window, cx);
    }

    /// The key after `i` or `a`: run the waiting operator over the object,
    /// or in Visual mode, select it.
    fn object(&mut self, object: Object, window: &mut Window, cx: &mut Context<Self>) {
        let (text, head) = self.head(cx);
        let Some(vim) = &mut self.vim else {
            return;
        };
        let Some(Waiting::Object { around }) = vim.waiting.take() else {
            return;
        };
        let times = vim.take_count();
        if vim.mode.is_visual() {
            match object.range(&text, head, around, times.unwrap_or(1), None) {
                Some(Target::Lines(rows)) => {
                    vim.mode = Mode::VisualLine;
                    vim.anchor = text.line_start_offset(*rows.start());
                    vim.head = text.line_start_offset(*rows.end());
                }
                Some(Target::Chars(range)) if !range.is_empty() => {
                    vim.mode = Mode::Visual;
                    vim.anchor = range.start;
                    vim.head = motion::prev_char(&text, range.end);
                }
                _ => {}
            }
            self.show_visual(cx);
        } else if let Some(operator) = vim.operator.take() {
            self.operate(
                operator,
                TargetKind::Object { object, around },
                times,
                None,
                window,
                cx,
            );
        }
        self.vim_changed(cx);
    }

    /// Drop a waiting operator and count. Returns whether there was one.
    fn clear_operators(&mut self, cx: &mut Context<Self>) -> bool {
        let cleared = self.vim.as_mut().is_some_and(Vim::clear_operators);
        if cleared {
            self.vim_changed(cx);
        }
        cleared
    }

    /// `gj` and `gk`: the editor's own move down or up a row on screen,
    /// which follows wrapped lines.
    fn display_motion(
        &mut self,
        action: impl gpui_kit::Action + Clone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(vim) = &mut self.vim else {
            return;
        };
        // The editor's move would drop a Visual selection, which moves by
        // lines through the text instead.
        if vim.mode.is_visual() {
            let motion = if action.partial_eq(&MoveDown) {
                Motion::Down
            } else {
                Motion::Up
            };
            self.vim_motion(motion, window, cx);
            return;
        }
        let times = vim.take_count().unwrap_or(1);
        // Operators take text by lines through the text, not the screen.
        if vim.operator.take().is_none() {
            for _ in 0..times {
                window.dispatch_action(action.boxed_clone(), cx);
            }
        }
        self.vim_changed(cx);
    }

    /// The first and last line wholly on screen, from the editor's last
    /// layout.
    fn visible_rows(&self, cx: &gpui_kit::App) -> Option<(usize, usize)> {
        let editor = self.editor.read(cx);
        let text_top = editor.text_bounds()?.top();
        let view = editor.input_bounds();
        let (top, bottom) = (view.top() - text_top, view.bottom() - text_top);
        let slack = gpui_kit::px(1.);
        let rows: Vec<_> = laid_out_rows(editor)
            .filter(|&(_, row_top, row_bottom)| {
                row_bottom > top + slack && row_top < bottom - slack
            })
            .collect();
        let first = rows
            .iter()
            .find(|&&(_, row_top, _)| row_top >= top - slack)
            .or(rows.first())?
            .0;
        let last = rows
            .iter()
            .rev()
            .find(|&&(_, _, row_bottom)| row_bottom <= bottom + slack)
            .or(rows.last())?
            .0;
        Some((first, last.max(first)))
    }

    /// `H`, `M` and `L`: the line at the top, middle or bottom of the
    /// screen, or with a count, that many lines from the top or bottom.
    fn window_motion(&mut self, place: f32, window: &mut Window, cx: &mut Context<Self>) {
        let times = self.vim.as_mut().and_then(Vim::take_count);
        let Some((first, last)) = self.visible_rows(cx) else {
            self.clear_operators(cx);
            return;
        };
        let back = times.unwrap_or(1) - 1;
        let row = if place <= 0. {
            (first + back).min(last)
        } else if place >= 1. {
            last.saturating_sub(back).max(first)
        } else {
            (first + last) / 2
        };
        self.motion_with(Motion::Row(row), None, window, cx);
    }

    /// Ctrl-D, Ctrl-U, Ctrl-F and Ctrl-B: scroll half a screen or a screen,
    /// and move the caret as many lines.
    fn scroll_by(&mut self, down: bool, page: bool, window: &mut Window, cx: &mut Context<Self>) {
        let times = self.vim.as_mut().and_then(Vim::take_count);
        let Some((first, last)) = self.visible_rows(cx) else {
            self.clear_operators(cx);
            return;
        };
        let screen = last - first + 1;
        let lines = if page {
            screen.saturating_sub(2).max(1) * times.unwrap_or(1)
        } else {
            times.unwrap_or(screen / 2).max(1)
        };
        let size = self.typography.read(cx).editor_size(cx);
        if let Some(anchor) = ScrollAnchor::capture(self.editor.read(cx), size) {
            let last_row = motion::last_row(self.editor.read(cx).text());
            let top = if down {
                (anchor.row() + lines).min(last_row)
            } else {
                anchor.row().saturating_sub(lines)
            };
            self.scroll_row_to_top(top, anchor.lines(), cx);
        }
        let motion = if down { Motion::Down } else { Motion::Up };
        self.motion_with(motion, Some(lines), window, cx);
    }

    /// `zt`, `zz` and `zb`: scroll the caret's line to the top, middle or
    /// bottom of the screen.
    fn scroll_caret_to(&mut self, place: f32, cx: &mut Context<Self>) {
        self.clear_operators(cx);
        let (text, head) = self.head(cx);
        let editor = self.editor.read(cx);
        let Some(line_height) = editor.line_height() else {
            return;
        };
        let screen_lines = editor.input_bounds().size.height / line_height;
        let lines = ((screen_lines - 1.) * place).max(0.);
        self.scroll_row_to_top(motion::row(&text, head), lines, cx);
    }

    /// `/` and `?`: type the search in the find bar.
    fn start_search(&mut self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_operators(cx);
        self.search_origin = Some(self.head(cx).1);
        self.find_bar.update(cx, |find_bar, cx| {
            find_bar.show_for_vim(backward, window, cx)
        });
    }

    /// Enter in the find bar after `/` or `?`: go to the first match from
    /// where the caret was.
    fn submit_search(
        &mut self,
        search: &VimSearchSubmitted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.search_origin.take();
        let Some(vim) = &mut self.vim else {
            return;
        };
        let search = VimSearch {
            query: search.query.clone(),
            whole_word: false,
            backward: search.backward,
        };
        vim.last_search = Some(search.clone());
        let (text, head) = self.head(cx);
        if let Some(to) = search.find(&text, origin.unwrap_or(head), 1, false) {
            self.motion_with(Motion::Offset(to), None, window, cx);
        }
    }

    /// `n` and `N`: the next match of the last search, or the one before.
    fn search_again(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (text, head) = self.head(cx);
        let Some(vim) = &mut self.vim else {
            return;
        };
        let times = vim.take_count();
        let found = vim
            .last_search
            .as_ref()
            .and_then(|search| search.find(&text, head, times.unwrap_or(1), reverse));
        match found {
            Some(to) => self.motion_with(Motion::Offset(to), None, window, cx),
            None => {
                self.clear_operators(cx);
            }
        }
    }

    /// `*` and `#`: search for the word under the caret, down or up.
    fn search_word(&mut self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (text, head) = self.head(cx);
        let Some(vim) = &mut self.vim else {
            return;
        };
        let times = vim.take_count();
        let Some(word) = search::word_at(&text, head) else {
            self.clear_operators(cx);
            return;
        };
        let search = VimSearch {
            query: text.slice(word.clone()).to_string(),
            whole_word: true,
            backward,
        };
        let found = search.find(&text, word.start, times.unwrap_or(1), false);
        vim.last_search = Some(search);
        match found {
            Some(to) => self.motion_with(Motion::Offset(to), None, window, cx),
            None => {
                self.clear_operators(cx);
            }
        }
    }

    /// Run an editor action as many times as the count, as `u` runs undo.
    /// Once they have run, put the caret at the start of what they
    /// selected: undo selects the text it brings back, and Normal mode has
    /// no selection.
    fn repeat_and_collapse(
        &mut self,
        action: impl gpui_kit::Action + Clone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let times = self.vim.as_mut().and_then(Vim::take_count).unwrap_or(1);
        for _ in 0..times {
            window.dispatch_action(action.boxed_clone(), cx);
        }
        // Until then, the selection undo makes is not a Visual one.
        self.collapsing = true;
        cx.defer_in(window, |this, _, cx| {
            this.collapsing = false;
            let (text, _) = this.caret(cx);
            let selected = this.editor.read(cx).selected_range();
            // Undoing `dd` selects from the newline before the line.
            let start = if !selected.is_empty() && text.char(selected.start) == '\n' {
                selected.start + 1
            } else {
                selected.start
            };
            this.move_caret(motion::clamp(&text, start), cx);
        });
        self.vim_changed(cx);
    }

    fn apply_outcome(&mut self, outcome: Outcome, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = outcome.yank {
            vim::write_register(text, cx);
        }
        self.editor.update(cx, |editor, cx| {
            if let Some((range, text)) = outcome.edit
                && !(range.is_empty() && text.is_empty())
            {
                editor.set_selected_range(range, cx);
                editor.replace(text, window, cx);
            }
            editor.set_selected_range(outcome.cursor..outcome.cursor, cx);
        });
        if outcome.insert {
            self.switch_mode(Mode::Insert, window, cx);
        }
    }

    /// `i`, `a`, `o` and the rest.
    fn insert_kind(&mut self, kind: InsertKind, window: &mut Window, cx: &mut Context<Self>) {
        match kind {
            InsertKind::Before => self.insert_at(normal::insert_before, kind, window, cx),
            InsertKind::After => self.insert_at(normal::insert_after, kind, window, cx),
            InsertKind::FirstNonWhitespace => {
                self.insert_at(normal::insert_first_non_whitespace, kind, window, cx)
            }
            InsertKind::EndOfLine => self.insert_at(normal::insert_end_of_line, kind, window, cx),
            InsertKind::LineBelow => self.insert_line(false, window, cx),
            InsertKind::LineAbove => self.insert_line(true, window, cx),
        }
    }

    /// `i`, `a`, `I`, `A`: put the caret where `place` says, then type.
    fn insert_at(
        &mut self,
        place: fn(&Rope, usize) -> usize,
        kind: InsertKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.readonly {
            self.clear_operators(cx);
            return;
        }
        let (text, caret) = self.caret(cx);
        self.move_caret(place(&text, caret), cx);
        self.switch_mode(Mode::Insert, window, cx);
        self.record(Command::Insert(kind), None, cx);
    }

    /// `o` and `O`.
    fn insert_line(&mut self, above: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.readonly {
            self.clear_operators(cx);
            return;
        }
        let (text, caret) = self.caret(cx);
        self.apply_outcome(normal::insert_line(&text, caret, above), window, cx);
        let kind = if above {
            InsertKind::LineAbove
        } else {
            InsertKind::LineBelow
        };
        self.record(Command::Insert(kind), None, cx);
    }

    /// `p` and `P`, or in Visual mode, paste over the selection.
    fn paste(&mut self, before: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.vim.as_mut().and_then(Vim::take_count);
        if self.is_visual() {
            self.paste_over(before, window, cx);
        } else {
            self.paste_times(before, count, window, cx);
        }
        self.vim_changed(cx);
    }

    fn paste_times(
        &mut self,
        before: bool,
        count: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, caret) = self.caret(cx);
        let outcome = vim::read_register(cx)
            .filter(|_| !self.readonly)
            .and_then(|content| normal::paste(&text, caret, &content, before, count.unwrap_or(1)));
        if let Some(outcome) = outcome {
            self.apply_outcome(outcome, window, cx);
            self.record(Command::Paste { before }, count, cx);
        }
    }

    /// `r`: put `ch` in place of the characters under the caret.
    fn replace_char(
        &mut self,
        ch: char,
        count: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, caret) = self.caret(cx);
        let outcome = normal::replace_chars(&text, caret, ch, count.unwrap_or(1));
        if let Some(outcome) = outcome.filter(|_| !self.readonly) {
            self.apply_outcome(outcome, window, cx);
            self.record(Command::Replace(ch), count, cx);
        }
    }

    /// `~`: switch the case of the characters under the caret.
    fn toggle_case(&mut self, count: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let (text, caret) = self.caret(cx);
        let outcome = normal::toggle_case_forward(&text, caret, count.unwrap_or(1));
        if let Some(outcome) = outcome.filter(|_| !self.readonly) {
            self.apply_outcome(outcome, window, cx);
            self.record(Command::ToggleCase, count, cx);
        }
    }

    /// Insert mode's Ctrl-T and Ctrl-D: indent the line or take it back.
    fn insert_shift(&mut self, outdent: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (text, caret) = self.caret(cx);
        let outcome = normal::shift_line_keeping_caret(&text, caret, outdent);
        if !self.readonly {
            self.apply_outcome(outcome, window, cx);
        }
    }

    /// Esc in Insert mode, Zed's `NormalBefore`: close the `/` menu, then
    /// back to Normal mode on the character before the caret. What Insert
    /// mode typed goes with the change that started it, for `.`.
    fn normal_before(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.slash_menu.update(cx, |menu, cx| {
            if menu.close() {
                cx.notify();
            }
        });
        let (text, caret) = self.caret(cx);
        if let Some(vim) = &mut self.vim
            && let Some(start) = vim.insert_start.take()
        {
            let inserted = Inserted::between(&start.text, &text, start.caret);
            vim.last_change = Some(Change {
                inserted: Some(inserted),
                ..start.change
            });
        }
        self.move_caret(normal::normal_before(&text, caret), cx);
        self.switch_mode(Mode::Normal, window, cx);
    }

    fn is_visual(&self) -> bool {
        self.vim.as_ref().is_some_and(|vim| vim.mode.is_visual())
    }

    /// Select the Visual selection in the editor: from the anchor's
    /// character to the head's, or their whole lines.
    fn show_visual(&mut self, cx: &mut Context<Self>) {
        let Some(vim) = &self.vim else {
            return;
        };
        let text = self.editor.read(cx).text().clone();
        let (anchor, head) = (vim.anchor.min(text.len()), vim.head.min(text.len()));
        let range = visual_target(&text, vim.mode, anchor, head).offsets(&text);
        self.visual_shown = Some(range.clone());
        self.editor
            .update(cx, |editor, cx| editor.set_selected_range(range, cx));
        self.sync_line_origin(cx);
        // The editor keeps the selection's end in view, and GPUI Kit sets
        // no selection that ends at its start; bring a head above the
        // anchor into view here.
        if head < anchor {
            self.reveal_row(motion::row(&text, head), cx);
        }
    }

    /// Scroll `row` into view if it is off screen, to the top or bottom.
    fn reveal_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some((first, last)) = self.visible_rows(cx) else {
            return;
        };
        if row < first {
            self.scroll_row_to_top(row, 0., cx);
        } else if row > last {
            let editor = self.editor.read(cx);
            let Some(line_height) = editor.line_height() else {
                return;
            };
            let screen_lines = editor.input_bounds().size.height / line_height;
            self.scroll_row_to_top(row, (screen_lines - 1.).max(0.), cx);
        }
    }

    /// Back to Normal mode from Visual mode, keeping the selection for
    /// `gv`. The caller places the caret.
    fn leave_visual(&mut self, cx: &mut Context<Self>) {
        let Some(vim) = &mut self.vim else {
            return;
        };
        if vim.mode.is_visual() {
            vim.last_visual = Some((vim.mode, vim.anchor, vim.head));
        }
        vim.clear_operators();
        vim.mode = Mode::Normal;
        self.visual_shown = None;
        self.vim_changed(cx);
    }

    /// `v` and `V`: start selecting, switch between characters and lines,
    /// or with the same key again, stop.
    fn toggle_visual(&mut self, mode: Mode, cx: &mut Context<Self>) {
        let (text, head) = self.head(cx);
        let Some(vim) = &mut self.vim else {
            return;
        };
        vim.clear_operators();
        if vim.mode == mode {
            self.leave_visual(cx);
            self.move_caret(motion::clamp(&text, head), cx);
            return;
        }
        if vim.mode == Mode::Normal {
            let caret = motion::clamp(&text, head);
            vim.anchor = caret;
            vim.head = caret;
        }
        vim.mode = mode;
        self.show_visual(cx);
        self.vim_changed(cx);
    }

    /// Esc in Visual mode: back to Normal mode on the selection's head.
    fn exit_visual(&mut self, cx: &mut Context<Self>) {
        let (text, head) = self.head(cx);
        self.leave_visual(cx);
        self.move_caret(motion::clamp(&text, head), cx);
    }

    /// `gv`: select the last Visual selection again.
    fn restore_visual(&mut self, cx: &mut Context<Self>) {
        let len = self.editor.read(cx).text().len();
        let Some(vim) = &mut self.vim else {
            return;
        };
        vim.clear_operators();
        let Some((mode, anchor, head)) = vim.last_visual else {
            self.vim_changed(cx);
            return;
        };
        vim.mode = mode;
        vim.anchor = anchor.min(len);
        vim.head = head.min(len);
        vim.set_goal(0, None);
        self.show_visual(cx);
        self.vim_changed(cx);
    }

    /// `o` in Visual mode: move the other end instead.
    fn other_end(&mut self, cx: &mut Context<Self>) {
        if let Some(vim) = &mut self.vim {
            std::mem::swap(&mut vim.anchor, &mut vim.head);
            vim.set_goal(0, None);
        }
        self.show_visual(cx);
    }

    /// `d`, `c`, `y`, `>` and the rest in Visual mode: run the operator
    /// over the selection, or its whole lines with `line`, and go back to
    /// Normal mode.
    fn visual_operate(
        &mut self,
        operator: Operator,
        line: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.editor.read(cx).text().clone();
        let Some(vim) = &mut self.vim else {
            return;
        };
        if !vim.mode.is_visual() {
            return;
        }
        let count = vim.take_count();
        let mode = if line { Mode::VisualLine } else { vim.mode };
        let (anchor, head) = (vim.anchor.min(text.len()), vim.head.min(text.len()));
        let covered = visual_target(&text, mode, anchor, head);
        self.leave_visual(cx);
        if self.readonly && operator != Operator::Yank {
            self.move_caret(motion::clamp(&text, head), cx);
            return;
        }
        let extent = VisualExtent::of(&text, &covered);
        let outcome = visual_outcome(&text, covered, operator, count);
        self.apply_outcome(outcome, window, cx);
        if operator != Operator::Yank {
            let target = TargetKind::Visual(extent);
            self.record(Command::Operate { operator, target }, count, cx);
        }
    }

    /// `r` in Visual mode: `ch` in place of each selected character.
    fn replace_selection(&mut self, ch: char, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().clone();
        let Some(vim) = &self.vim else {
            return;
        };
        let covered = visual_target(&text, vim.mode, vim.anchor, vim.head);
        let head = vim.head;
        self.leave_visual(cx);
        if self.readonly {
            self.move_caret(motion::clamp(&text, head), cx);
            return;
        }
        self.apply_outcome(normal::replace_selection(&text, covered, ch), window, cx);
    }

    /// `p` and `P` in Visual mode: the clipboard in place of the selection,
    /// which `p` then puts on the clipboard.
    fn paste_over(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().clone();
        let Some(vim) = &self.vim else {
            return;
        };
        let covered = visual_target(&text, vim.mode, vim.anchor, vim.head);
        let head = vim.head;
        self.leave_visual(cx);
        let content = vim::read_register(cx).filter(|_| !self.readonly);
        let Some(content) = content else {
            self.move_caret(motion::clamp(&text, head), cx);
            return;
        };
        let outcome = normal::paste_over(&text, covered, &content, keep);
        self.apply_outcome(outcome, window, cx);
    }

    /// `I` and `A` in Visual mode: type before the selection or after it.
    fn visual_insert(&mut self, after: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().clone();
        let Some(vim) = &self.vim else {
            return;
        };
        let range = visual_target(&text, vim.mode, vim.anchor, vim.head).offsets(&text);
        self.leave_visual(cx);
        if self.readonly {
            return;
        }
        // After `v$`, the selection ends past the line break; type before it.
        let last = motion::prev_char(&text, range.end);
        let end = if range.end > range.start && text.char(last) == '\n' {
            last
        } else {
            range.end
        };
        self.move_caret(if after { end } else { range.start }, cx);
        self.switch_mode(Mode::Insert, window, cx);
        self.record(Command::Insert(InsertKind::Before), None, cx);
    }

    /// The keys of Vim's Normal and Visual modes and its operators, while
    /// Vim keys are on. The bindings that send them are live only in those
    /// modes; see [`vim::bindings`].
    fn on_vim_actions(div: Div, cx: &mut Context<Self>) -> Div {
        macro_rules! on {
            ($div:expr, $action:ty, |$this:ident, $window:ident, $cx:ident| $body:expr) => {
                $div.on_action(cx.listener(|$this, _: &$action, $window, $cx| {
                    $body;
                }))
            };
        }
        macro_rules! motion {
            ($div:expr, $action:ty, $motion:expr) => {
                on!($div, $action, |this, window, cx| this
                    .vim_motion($motion, window, cx))
            };
        }
        macro_rules! operator_motion {
            ($div:expr, $action:ty, $operator:expr, $motion:expr) => {
                on!($div, $action, |this, window, cx| this
                    .operator_motion($operator, $motion, window, cx))
            };
        }
        macro_rules! push_operator {
            ($div:expr, $action:ty, $operator:expr) => {
                on!($div, $action, |this, _window, cx| this
                    .push_operator($operator, cx))
            };
        }
        macro_rules! visual {
            ($div:expr, $action:ty, $operator:expr, $line:expr) => {
                on!($div, $action, |this, window, cx| this
                    .visual_operate($operator, $line, window, cx))
            };
        }
        macro_rules! object {
            ($div:expr, $action:ty, $object:expr) => {
                on!($div, $action, |this, window, cx| this
                    .object($object, window, cx))
            };
        }
        let div = motion!(div, vim::Left, Motion::Left);
        let div = motion!(div, vim::Right, Motion::Right);
        let div = motion!(div, vim::WrappingLeft, Motion::WrappingLeft);
        let div = motion!(div, vim::WrappingRight, Motion::WrappingRight);
        let div = motion!(div, vim::Down, Motion::Down);
        let div = motion!(div, vim::Up, Motion::Up);
        let div = motion!(div, vim::StartOfLine, Motion::StartOfLine);
        let div = motion!(div, vim::FirstNonWhitespace, Motion::FirstNonWhitespace);
        let div = motion!(div, vim::EndOfLine, Motion::EndOfLine);
        let div = motion!(div, vim::StartOfDocument, Motion::StartOfDocument);
        let div = motion!(div, vim::EndOfDocument, Motion::EndOfDocument);
        let div = motion!(div, vim::NextLineStart, Motion::NextLineStart);
        let div = motion!(div, vim::PreviousLineStart, Motion::PreviousLineStart);
        let div = motion!(div, vim::CurrentLine, Motion::CurrentLine);
        let div = motion!(div, vim::Matching, Motion::Matching);
        let div = motion!(div, vim::GoToPercentage, Motion::Percentage);
        let div = motion!(div, vim::StartOfParagraph, Motion::StartOfParagraph);
        let div = motion!(div, vim::EndOfParagraph, Motion::EndOfParagraph);
        let div = motion!(div, vim::SentenceBackward, Motion::SentenceBackward);
        let div = motion!(div, vim::SentenceForward, Motion::SentenceForward);
        let div = motion!(div, vim::PreviousHeading, Motion::PreviousHeading);
        let div = motion!(div, vim::NextHeading, Motion::NextHeading);
        let div = on!(div, vim::RepeatFind, |this, window, cx| this
            .repeat_find(false, window, cx));
        let div = on!(div, vim::RepeatFindReversed, |this, window, cx| this
            .repeat_find(true, window, cx));
        let div = on!(div, vim::WindowTop, |this, window, cx| this
            .window_motion(0., window, cx));
        let div = on!(div, vim::WindowMiddle, |this, window, cx| this
            .window_motion(0.5, window, cx));
        let div = on!(div, vim::WindowBottom, |this, window, cx| this
            .window_motion(1., window, cx));
        let div = on!(div, vim::ScrollDown, |this, window, cx| this
            .scroll_by(true, false, window, cx));
        let div = on!(div, vim::ScrollUp, |this, window, cx| this
            .scroll_by(false, false, window, cx));
        let div = on!(div, vim::PageDown, |this, window, cx| this
            .scroll_by(true, true, window, cx));
        let div = on!(div, vim::PageUp, |this, window, cx| this
            .scroll_by(false, true, window, cx));
        let div = on!(div, vim::ScrollCursorTop, |this, _window, cx| this
            .scroll_caret_to(0., cx));
        let div = on!(div, vim::ScrollCursorCenter, |this, _window, cx| this
            .scroll_caret_to(0.5, cx));
        let div = on!(div, vim::ScrollCursorBottom, |this, _window, cx| this
            .scroll_caret_to(1., cx));
        let div = on!(div, vim::MoveToNextMatch, |this, window, cx| this
            .search_again(false, window, cx));
        let div = on!(div, vim::MoveToPreviousMatch, |this, window, cx| this
            .search_again(true, window, cx));
        let div = on!(div, vim::MoveToNext, |this, window, cx| this
            .search_word(false, window, cx));
        let div = on!(div, vim::MoveToPrevious, |this, window, cx| this
            .search_word(true, window, cx));
        let div = operator_motion!(div, vim::DeleteRight, Operator::Delete, Motion::Right);
        let div = operator_motion!(div, vim::DeleteLeft, Operator::Delete, Motion::Left);
        let div = operator_motion!(
            div,
            vim::DeleteToEndOfLine,
            Operator::Delete,
            Motion::EndOfLine
        );
        let div = operator_motion!(
            div,
            vim::ChangeToEndOfLine,
            Operator::Change,
            Motion::EndOfLine
        );
        let div = operator_motion!(div, vim::Substitute, Operator::Change, Motion::Right);
        let div = operator_motion!(
            div,
            vim::SubstituteLine,
            Operator::Change,
            Motion::CurrentLine
        );
        let div = operator_motion!(div, vim::YankLine, Operator::Yank, Motion::CurrentLine);
        let div = operator_motion!(div, vim::JoinLines, Operator::Join, Motion::CurrentLine);
        let div = operator_motion!(
            div,
            vim::JoinLinesNoWhitespace,
            Operator::JoinNoSpace,
            Motion::CurrentLine
        );
        let div = push_operator!(div, vim::PushDelete, Operator::Delete);
        let div = push_operator!(div, vim::PushChange, Operator::Change);
        let div = push_operator!(div, vim::PushYank, Operator::Yank);
        let div = push_operator!(div, vim::PushIndent, Operator::Indent);
        let div = push_operator!(div, vim::PushOutdent, Operator::Outdent);
        let div = push_operator!(div, vim::PushLowercase, Operator::Lowercase);
        let div = push_operator!(div, vim::PushUppercase, Operator::Uppercase);
        let div = push_operator!(div, vim::PushOppositeCase, Operator::OppositeCase);
        let div = visual!(div, vim::VisualDelete, Operator::Delete, false);
        let div = visual!(div, vim::VisualDeleteLine, Operator::Delete, true);
        let div = visual!(div, vim::VisualYank, Operator::Yank, false);
        let div = visual!(div, vim::VisualYankLine, Operator::Yank, true);
        let div = visual!(div, vim::VisualChange, Operator::Change, false);
        let div = visual!(div, vim::VisualChangeLine, Operator::Change, true);
        let div = visual!(div, vim::VisualIndent, Operator::Indent, false);
        let div = visual!(div, vim::VisualOutdent, Operator::Outdent, false);
        let div = visual!(div, vim::ConvertToLowerCase, Operator::Lowercase, false);
        let div = visual!(div, vim::ConvertToUpperCase, Operator::Uppercase, false);
        let div = visual!(div, vim::VisualToggleCase, Operator::OppositeCase, false);
        let div = visual!(div, vim::VisualJoinLines, Operator::Join, true);
        let div = visual!(
            div,
            vim::VisualJoinLinesNoWhitespace,
            Operator::JoinNoSpace,
            true
        );
        let div = object!(div, vim::Sentence, Object::Sentence);
        let div = object!(div, vim::Paragraph, Object::Paragraph);
        let div = object!(div, vim::Quotes, Object::Quotes('\''));
        let div = object!(div, vim::DoubleQuotes, Object::Quotes('"'));
        let div = object!(div, vim::BackQuotes, Object::Quotes('`'));
        let div = object!(div, vim::Parentheses, Object::Brackets('(', ')'));
        let div = object!(div, vim::SquareBrackets, Object::Brackets('[', ']'));
        let div = object!(div, vim::CurlyBrackets, Object::Brackets('{', '}'));
        let div = object!(div, vim::AngleBrackets, Object::Brackets('<', '>'));
        let div = object!(div, vim::EntireFile, Object::EntireFile);
        let div = object!(div, vim::Section, Object::Section);
        let div = object!(div, vim::ListItem, Object::ListItem);
        let div = object!(div, vim::CodeBlock, Object::CodeBlock);
        let div = on!(div, vim::PushReplace, |this, _window, cx| {
            if this.readonly {
                this.clear_operators(cx);
            } else {
                this.push_waiting(Waiting::Replace, cx);
            }
        });
        let div = on!(div, vim::ChangeCase, |this, window, cx| {
            let count = this.vim.as_mut().and_then(Vim::take_count);
            this.toggle_case(count, window, cx);
            this.vim_changed(cx);
        });
        let div = on!(div, vim::Repeat, |this, window, cx| this.repeat(window, cx));
        let div = on!(div, vim::ToggleVisual, |this, _window, cx| this
            .toggle_visual(Mode::Visual, cx));
        let div = on!(div, vim::ToggleVisualLine, |this, _window, cx| this
            .toggle_visual(Mode::VisualLine, cx));
        let div = on!(div, vim::RestoreVisualSelection, |this, _window, cx| this
            .restore_visual(cx));
        let div = on!(div, vim::SwitchToNormalMode, |this, _window, cx| this
            .exit_visual(cx));
        let div = on!(div, vim::OtherEnd, |this, _window, cx| this.other_end(cx));
        let div = on!(div, vim::InsertIndent, |this, window, cx| this
            .insert_shift(false, window, cx));
        let div = on!(div, vim::InsertOutdent, |this, window, cx| this
            .insert_shift(true, window, cx));
        let div = on!(div, vim::ReplaceWithNewline, |this, window, cx| this
            .waiting_input("\n", window, cx));
        let div = on!(div, vim::ClearOperators, |this, _window, cx| this
            .clear_operators(cx));
        let div = on!(div, vim::Tab, |this, _window, cx| this.clear_operators(cx));
        let div = on!(div, vim::InsertBefore, |this, window, cx| {
            if this.is_visual() {
                this.visual_insert(false, window, cx);
            } else {
                this.insert_kind(InsertKind::Before, window, cx);
            }
        });
        let div = on!(div, vim::InsertAfter, |this, window, cx| {
            if this.is_visual() {
                this.visual_insert(true, window, cx);
            } else {
                this.insert_kind(InsertKind::After, window, cx);
            }
        });
        let div = on!(div, vim::InsertFirstNonWhitespace, |this, window, cx| this
            .insert_kind(InsertKind::FirstNonWhitespace, window, cx));
        let div = on!(div, vim::InsertEndOfLine, |this, window, cx| this
            .insert_kind(InsertKind::EndOfLine, window, cx));
        let div = on!(div, vim::InsertLineBelow, |this, window, cx| this
            .insert_kind(InsertKind::LineBelow, window, cx));
        let div = on!(div, vim::InsertLineAbove, |this, window, cx| this
            .insert_kind(InsertKind::LineAbove, window, cx));
        let div = on!(div, vim::Undo, |this, window, cx| this
            .repeat_and_collapse(Undo, window, cx));
        let div = on!(div, vim::Redo, |this, window, cx| this
            .repeat_and_collapse(Redo, window, cx));
        let div = on!(div, vim::NormalBefore, |this, window, cx| this
            .normal_before(window, cx));
        let div = on!(div, vim::DisplayDown, |this, window, cx| this
            .display_motion(MoveDown, window, cx));
        let div = on!(div, vim::DisplayUp, |this, window, cx| this
            .display_motion(MoveUp, window, cx));
        div.on_action(
            cx.listener(|this, action: &vim::NextWordStart, window, cx| {
                let ignore_punctuation = action.ignore_punctuation;
                this.vim_motion(Motion::NextWordStart { ignore_punctuation }, window, cx)
            }),
        )
        .on_action(cx.listener(|this, action: &vim::NextWordEnd, window, cx| {
            let ignore_punctuation = action.ignore_punctuation;
            this.vim_motion(Motion::NextWordEnd { ignore_punctuation }, window, cx)
        }))
        .on_action(
            cx.listener(|this, action: &vim::PreviousWordStart, window, cx| {
                let ignore_punctuation = action.ignore_punctuation;
                this.vim_motion(Motion::PreviousWordStart { ignore_punctuation }, window, cx)
            }),
        )
        .on_action(cx.listener(|this, action: &vim::FindForward, _, cx| {
            let till = action.before;
            this.push_waiting(
                Waiting::Find {
                    forward: true,
                    till,
                },
                cx,
            )
        }))
        .on_action(cx.listener(|this, action: &vim::FindBackward, _, cx| {
            let till = action.after;
            this.push_waiting(
                Waiting::Find {
                    forward: false,
                    till,
                },
                cx,
            )
        }))
        .on_action(cx.listener(|this, action: &vim::PushObject, _, cx| {
            let around = action.around;
            this.push_waiting(Waiting::Object { around }, cx)
        }))
        .on_action(cx.listener(|this, action: &vim::Word, window, cx| {
            let ignore_punctuation = action.ignore_punctuation;
            this.object(Object::Word { ignore_punctuation }, window, cx)
        }))
        .on_action(cx.listener(|this, action: &vim::Search, window, cx| {
            this.start_search(action.backward, window, cx)
        }))
        .on_action(cx.listener(|this, digit: &vim::Number, _, cx| {
            if let Some(vim) = &mut this.vim {
                vim.push_digit(digit.0);
            }
            this.vim_changed(cx);
        }))
        .on_action(
            cx.listener(|this, paste: &vim::Paste, window, cx| {
                this.paste(paste.before, window, cx)
            }),
        )
    }

    /// Where `offset` in the editor's current text is drawn, and the line
    /// height there, even when the last layout predates the latest edit.
    ///
    /// The last layout is still right for the offset's line up to the first
    /// character that changed, so the editor places that point; the text
    /// after it is measured by shaping it in the editor's font. Returns
    /// `None` when lines above the offset changed since the layout.
    fn current_origin(
        &self,
        offset: usize,
        editor_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Point<Pixels>, Pixels)> {
        let text = self.editor.read(cx).text().clone();
        let laid_out = self.laid_out_text.borrow().clone();
        let row = text.offset_to_point(offset).row;
        let line_start = text.line_start_offset(row);
        if row >= laid_out.lines_len() || laid_out.line_start_offset(row) != line_start {
            return None;
        }
        let unchanged: usize = text
            .slice_line(row)
            .chars()
            .zip(laid_out.slice_line(row).chars())
            .take_while(|(current, laid_out)| current == laid_out)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        let anchor = line_start + unchanged.min(offset - line_start);
        let anchor_utf16 = text.offset_to_offset_utf16(anchor);
        let anchor_bounds = self.editor.update(cx, |editor, cx| {
            editor.bounds_for_range(anchor_utf16..anchor_utf16, editor_bounds, window, cx)
        })?;
        let mut origin = anchor_bounds.origin;
        if offset > anchor {
            let typography = self.typography.read(cx);
            let font = gpui_kit::font(typography.editor_font(cx));
            let size = window.rem_size() * (typography.editor_size(cx) / 16.);
            let typed = SharedString::from(text.slice(anchor..offset).to_string());
            let run = TextRun {
                len: typed.len(),
                font,
                color: gpui_kit::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            origin.x += window
                .text_system()
                .shape_line(typed, size, &[run], None)
                .width;
        }
        Some((origin, anchor_bounds.size.height))
    }
}

impl Render for EditorPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let typography = self.typography.read(cx);
        let pane = cx.entity();
        let editor = self.editor.clone();
        let typography_entity = self.typography.clone();
        let laid_out_text = self.laid_out_text.clone();
        let laid_out_size = self.laid_out_size.clone();
        let scroll_anchor = self.scroll_anchor.clone();
        let sync = self.sync_preview.then(|| PreviewSync {
            preview: self.preview.clone(),
            synced: self.synced.clone(),
            align_caret: self.align_caret.clone(),
        });
        let size = typography.editor_size(cx);
        // A block in Normal and Visual mode, on the selection's moving end,
        // and an underline while an operator waits.
        let block_caret = self
            .vim
            .as_ref()
            .filter(|vim| vim.mode != Mode::Insert)
            .map(|vim| BlockCaret {
                offset: vim.mode.is_visual().then_some(vim.head),
                font: typography.editor_font(cx),
                size: window.rem_size() * (size / 16.),
                color: cx.theme().caret,
                fill: cx
                    .theme()
                    .background
                    .blend(cx.theme().caret.opacity(BLOCK_CARET_TINT)),
                text_color: cx.theme().foreground,
                underline: vim.operator.is_some() || vim.waiting.is_some(),
            });
        let on_paste = self.on_paste.clone();
        let slash_menu = slash_menu::render(
            &self.slash_menu,
            &self.editor,
            typography.editor_font(cx),
            window.rem_size() * (size / 16.),
            cx,
        );
        let vim_on = self.vim.is_some();
        let pane = div()
            .size_full()
            .relative()
            // From the editor or the find bar itself.
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.find_bar
                    .update(cx, |find_bar, cx| find_bar.show(false, window, cx));
            }))
            .on_action(cx.listener(|this, _: &Replace, window, cx| {
                this.find_bar
                    .update(cx, |find_bar, cx| find_bar.show(true, window, cx));
            }))
            // Escape the editor had no use for, such as with no menu open,
            // closes the find bar too, then drops a Vim count being typed.
            // Only after that does it reach the window, to leave a diff.
            // Vim's Insert mode binds Escape itself; see [`vim::bindings`].
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if !this
                    .find_bar
                    .update(cx, |find_bar, cx| find_bar.dismiss(window, cx))
                    && !this.clear_operators(cx)
                {
                    cx.propagate();
                }
            }))
            .child(
                // Vim's key context wraps the editor alone: the find bar's
                // field is an `Input` too, and `VimControl > Input` would
                // take its keys.
                div()
                    .size_full()
                    .when_some(self.vim.as_ref().map(Vim::key_context), |this, context| {
                        this.key_context(context)
                    })
                    .child(
                        Editor::new(&self.editor)
                            .readonly(self.readonly)
                            .font_family(typography.editor_font(cx))
                            .text_size(gpui_kit::rems(typography.editor_size(cx) / 16.))
                            // The workspace sheet draws the boundary; the editor stays flat.
                            .bordered(false)
                            .on_paste(move |item, window, cx| on_paste(item, window, cx))
                            .size_full(),
                    ),
            )
            .child(
                // Paints after the editor, so this handler replaces the one
                // the editor registered for the frame, and the list guides
                // use the editor's layout for this frame.
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        list_guides::paint(&editor, &typography_entity, bounds, window, cx);
                        *laid_out_text.borrow_mut() = editor.read(cx).text().clone();
                        laid_out_size.set(size);
                        if let Some(anchor) = scroll_anchor.take() {
                            scroll_anchor.set(anchor.restore(&editor, cx));
                        }
                        if let Some(sync) = &sync {
                            sync.paint(&editor, window, cx);
                        }
                        if let Some(block_caret) = &block_caret {
                            block_caret.paint(&editor, window, cx);
                        }
                        let focus = editor.read(cx).focus_handle(cx);
                        window.handle_input(&focus, ElementInputHandler::new(bounds, pane), cx);
                    },
                )
                // Pinned over the editor: without an inset it sits below it,
                // and the guides it clips to its bounds show only past the
                // editor's bottom edge.
                .absolute()
                .inset_0(),
            )
            .child(self.find_bar.clone())
            .children(slash_menu);
        if vim_on {
            Self::on_vim_actions(pane, cx)
        } else {
            pane
        }
    }
}

/// The text a Visual selection from `anchor` to `head` covers: their
/// characters and those between, or in Visual Line mode, their lines.
fn visual_target(text: &Rope, mode: Mode, anchor: usize, head: usize) -> Target {
    let (anchor, head) = (motion::snap(text, anchor), motion::snap(text, head));
    let (start, end) = (anchor.min(head), anchor.max(head));
    if mode == Mode::VisualLine {
        Target::Lines(motion::row(text, start)..=motion::row(text, end))
    } else {
        Target::Chars(start..motion::next_char(text, end))
    }
}

/// A Visual mode operator over `covered`, from its start. A count before
/// `>` or `<` shifts that many levels, as in Vim.
fn visual_outcome(
    text: &Rope,
    covered: Target,
    operator: Operator,
    count: Option<usize>,
) -> Outcome {
    match operator {
        Operator::Indent | Operator::Outdent => normal::shift_lines(
            text,
            &covered,
            operator == Operator::Outdent,
            count.unwrap_or(1),
        ),
        _ => {
            let start = covered.offsets(text).start;
            normal::operate(text, start, covered, operator)
        }
    }
}

/// How much of the caret's color tints the block caret's fill.
const BLOCK_CARET_TINT: f32 = 0.3;

/// Normal mode's caret: a rounded block, tinted with the caret's color, with
/// the character it is on drawn over it in the text color. It is as tall as
/// the editor's own thin caret, which GPUI Kit centers in the line at 85% of
/// its height, so switching modes keeps the caret's height. The thin caret
/// is hidden meanwhile; see [`EditorPane::sync_caret`].
struct BlockCaret {
    /// The character the block is on, when it is not the editor's caret.
    offset: Option<usize>,
    font: SharedString,
    size: Pixels,
    /// The underline's color.
    color: gpui_kit::Hsla,
    /// The block's color, opaque.
    fill: gpui_kit::Hsla,
    text_color: gpui_kit::Hsla,
    /// A bar under the character instead.
    underline: bool,
}

impl BlockCaret {
    fn paint(&self, editor: &Entity<EditorState>, window: &mut Window, cx: &mut gpui_kit::App) {
        let state = editor.read(cx);
        if !state.focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(text_bounds) = state.text_bounds() else {
            return;
        };
        let text = state.text().clone();
        // Visual mode's head may be on a line break, after `v$`.
        let offset = match self.offset {
            Some(offset) => motion::snap(&text, offset),
            None => motion::clamp(&text, state.cursor()),
        };
        let next = motion::next_char(&text, offset);
        let caret_at = |offset: usize, window: &mut Window, cx: &mut gpui_kit::App| {
            let utf16 = text.offset_to_offset_utf16(offset);
            editor.update(cx, |editor, cx| {
                editor.bounds_for_range(utf16..utf16, text_bounds, window, cx)
            })
        };
        let Some(start) = caret_at(offset, window, cx) else {
            return;
        };
        // The character's width, or a space's on an empty line or where
        // the next character wraps to the next row.
        let on_character = next > offset && text.char(offset) != '\n';
        let shape = |text: SharedString, window: &mut Window| {
            let run = TextRun {
                len: text.len(),
                font: gpui_kit::font(self.font.clone()),
                color: self.text_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(text, self.size, &[run], None)
        };
        let width = on_character
            .then(|| caret_at(next, window, cx))
            .flatten()
            .filter(|end| end.origin.y == start.origin.y && end.origin.x > start.origin.x)
            .map(|end| end.origin.x - start.origin.x)
            .unwrap_or_else(|| shape(" ".into(), window).width);
        let line_height = start.size.height;
        let height = line_height * 0.85;
        let top = start.origin.y + (line_height - height) / 2.;
        let radius = gpui_kit::px(3.);
        if self.underline {
            let thickness = gpui_kit::px(2.);
            let origin = point(start.origin.x, top + height - thickness);
            window.paint_quad(
                fill(Bounds::new(origin, size(width, thickness)), self.color)
                    .corner_radii(thickness / 2.),
            );
            return;
        }
        window.paint_quad(
            fill(
                Bounds::new(point(start.origin.x, top), size(width, height)),
                self.fill,
            )
            .corner_radii(radius),
        );
        // Past the last character, as in an empty note, there is none.
        let ch = on_character.then(|| text.char(offset));
        if let Some(ch) = ch.filter(|ch| !ch.is_whitespace()) {
            let glyph = shape(ch.to_string().into(), window);
            let _ = glyph.paint(
                start.origin,
                line_height,
                gpui_kit::TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

/// The pane's state for matching the preview to the editor, for its paint.
struct PreviewSync {
    preview: Entity<MarkdownPreview>,
    synced: Rc<Cell<Option<(LayoutKey, SourceAnchor)>>>,
    align_caret: Rc<Cell<bool>>,
}

impl PreviewSync {
    /// Match the preview to the editor's layout for this frame: beside the
    /// caret's line after a double-click, or else by scroll when the editor
    /// moved. Then listen for the next double-click.
    fn paint(&self, editor: &Entity<EditorState>, window: &mut Window, cx: &mut gpui_kit::App) {
        let state = editor.read(cx);
        let key = LayoutKey::of(state);
        let last = self.synced.get();
        let scroll_anchor = || {
            if last.map(|(key, _)| key) == Some(key) {
                return last.map(|(_, anchor)| anchor);
            }
            preview_sync::scroll_anchor(state)
        };
        let anchor = if self.align_caret.take() {
            // Recorded as sent, so the line stays beside the caret until the
            // editor scrolls.
            self.synced.set(scroll_anchor().map(|anchor| (key, anchor)));
            preview_sync::line_anchor(state, state.cursor())
        } else if last.map(|(key, _)| key) != Some(key) {
            let anchor = scroll_anchor();
            self.synced.set(anchor.map(|anchor| (key, anchor)));
            anchor.filter(|&anchor| last.map(|(_, sent)| sent) != Some(anchor))
        } else {
            None
        };
        if let Some(anchor) = anchor {
            let preview = self.preview.clone();
            // Not while painting: the preview moves on the next frame.
            cx.defer(move |cx| {
                preview.update(cx, |preview, cx| preview.scroll_to_source_line(anchor, cx));
            });
        }

        let editor = editor.clone();
        let align_caret = self.align_caret.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            let state = editor.read(cx);
            // Focus excludes the find bar and menus over the editor: the
            // first click of the pair moved focus there.
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && event.click_count == 2
                && state.input_bounds().contains(&event.position)
                && state.focus_handle(cx).is_focused(window)
            {
                // The next paint aligns, once the click has placed the caret.
                align_caret.set(true);
            }
        });
    }
}

/// Forwards to the editor, except for [`Self::bounds_for_range`].
impl EntityInputHandler for EditorPane {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.editor.update(cx, |editor, cx| {
            editor.text_for_range(range, adjusted_range, window, cx)
        })
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.editor.update(cx, |editor, cx| {
            editor.selected_text_range(ignore_disabled_input, window, cx)
        })
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.editor
            .update(cx, |editor, cx| editor.marked_text_range(window, cx))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.unmark_text(window, cx));
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Normal mode types nothing: a key it has no command for is
        // dropped, and drops a waiting operator, as in Zed. A key such as
        // `f` waiting for a character takes it.
        if self.is_normal() {
            if self.vim.as_ref().is_some_and(|vim| vim.waiting.is_some()) {
                self.waiting_input(text, window, cx);
            } else {
                self.clear_operators(cx);
            }
            return;
        }
        self.editor.update(cx, |editor, cx| {
            editor.replace_text_in_range(range, text, window, cx)
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_normal() {
            self.clear_operators(cx);
            return;
        }
        self.editor.update(cx, |editor, cx| {
            editor.replace_and_mark_text_in_range(range, new_text, new_selected_range, window, cx)
        });
    }

    /// Where the input method puts its candidate window.
    ///
    /// macOS asks right after each change to the text being composed, usually
    /// before the next frame. The editor answers from its last layout, so
    /// typing faster than the frame rate placed the window a few characters
    /// behind the caret, and it jumped forward on the next keystroke. This
    /// answers from the current text instead.
    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let editor_bounds = self.editor.read(cx).text_bounds()?;
        let text = self.editor.read(cx).text().clone();
        let start = text.offset_utf16_to_offset(range_utf16.start);
        let end = text.offset_utf16_to_offset(range_utf16.end);
        let origins = self
            .current_origin(start, editor_bounds, window, cx)
            .zip(self.current_origin(end, editor_bounds, window, cx));
        let Some(((start, line_height), (end, _))) = origins else {
            return self.editor.update(cx, |editor, cx| {
                editor.bounds_for_range(range_utf16, editor_bounds, window, cx)
            });
        };
        // Below the line, like the editor, so the window does not cover it.
        Some(Bounds::from_corners(
            start,
            point(end.x, start.y + line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.editor.update(cx, |editor, cx| {
            editor.character_index_for_point(point, window, cx)
        })
    }
}
