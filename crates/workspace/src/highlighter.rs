//! Syntax highlighting that keeps parsing off the keystroke path.
//!
//! gpui-component's default highlighter tries a synchronous tree-sitter parse
//! (and synchronous injection layer reparses across every code fence) on every
//! edit; in a long document each keystroke stalls the main thread. This
//! follows Zed's `Buffer::reparse` instead, with double-buffered highlighters:
//!
//! - Small documents (up to [`SYNC_MAX_BYTES`]) with no parse pending try a
//!   synchronous incremental parse within [`SYNC_BUDGET`].
//! - Larger documents, or any edit while a parse is pending, only shift the
//!   existing tree and injection layers by the edit (microseconds, keeping
//!   highlights aligned) and run an incremental reparse on a background thread.
//! - Two [`SyntaxHighlighter`] instances alternate between foreground and
//!   background so the background parser reuses compiled queries, syntax trees,
//!   and unchanged injection layers instead of parsing from scratch.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    InputHighlighterFactory, Rope,
};
use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::{AppContext as _, Context, HighlightStyle, SharedString, Task, Window};

/// Zed's synchronous parse budget for small documents.
const SYNC_BUDGET: Duration = Duration::from_millis(1);

/// Documents larger than this always parse off the UI thread so injection
/// reparses across inline markdown and code fences never stall keystrokes.
const SYNC_MAX_BYTES: usize = 8 * 1024;

/// Cap queued background edits when synchronous parses keep succeeding so
/// `bg_edits` cannot grow without bound.
const MAX_BG_EDITS: usize = 1024;

/// A zero-width edit that lets `SyntaxHighlighter::edit_tree` replace its
/// stored text marker without discarding its tree or injection layers.
const NOOP_EDIT: tree_sitter::InputEdit = tree_sitter::InputEdit {
    start_byte: 0,
    old_end_byte: 0,
    new_end_byte: 0,
    start_position: tree_sitter::Point { row: 0, column: 0 },
    old_end_position: tree_sitter::Point { row: 0, column: 0 },
    new_end_position: tree_sitter::Point { row: 0, column: 0 },
};

/// The editor only ever holds Markdown.
const LANGUAGE: &str = "markdown";

/// A highlighter for Markdown; other languages are left plain.
pub(crate) fn factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        (language == LANGUAGE)
            .then(|| Box::new(DeferredHighlighter::new(language)) as Box<dyn InputHighlighter>)
    })
}

struct DeferredHighlighter {
    language: SharedString,
    state: Rc<RefCell<State>>,
}

struct State {
    /// Lazily initialized on the background thread on first non-empty parse so
    /// opening a window does not compile tree-sitter queries on the UI thread.
    highlighter: Option<SyntaxHighlighter>,
    /// Latest rope while `highlighter` has not completed its first build yet.
    pending_text: Rope,
    /// Second highlighter swapped with `highlighter` after each background
    /// parse so queries, trees, and unchanged injection layers are reused.
    bg_highlighter: Option<SyntaxHighlighter>,
    /// Edits not yet applied to `bg_highlighter`'s tree (`None` means a full
    /// replacement happened and `bg_highlighter` must reparse from scratch).
    bg_edits: Option<Vec<tree_sitter::InputEdit>>,
    /// The background parse in flight.
    reparse: Option<Task<()>>,
    /// Ordered edits since the background parse took its text. Tree edits only
    /// need their coordinates; the foreground highlighter owns the latest text.
    edits_since_reparse: Vec<tree_sitter::InputEdit>,
    /// Whether an edit without coordinates arrived during a background parse.
    full_reset_since_reparse: bool,
}

impl State {
    fn record_bg_edit(&mut self, edit: Option<tree_sitter::InputEdit>) {
        if self.bg_highlighter.is_none() {
            return;
        }
        match edit {
            Some(edit) => {
                if let Some(bg_edits) = &mut self.bg_edits {
                    if bg_edits.len() >= MAX_BG_EDITS {
                        self.bg_highlighter = None;
                        self.bg_edits = Some(Vec::new());
                    } else {
                        bg_edits.push(edit);
                    }
                }
            }
            None => self.bg_edits = None,
        }
    }

    fn current_text(&self) -> Rope {
        match &self.highlighter {
            Some(highlighter) => highlighter.text().clone(),
            None => self.pending_text.clone(),
        }
    }
}

impl DeferredHighlighter {
    fn new(language: &str) -> Self {
        Self {
            language: language.to_string().into(),
            state: Rc::new(RefCell::new(State {
                highlighter: None,
                pending_text: Rope::new(),
                bg_highlighter: None,
                bg_edits: Some(Vec::new()),
                reparse: None,
                edits_since_reparse: Vec::new(),
                full_reset_since_reparse: false,
            })),
        }
    }

    fn start_reparse(
        &self,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let language = self.language.clone();
        let text = text.clone();
        let (bg_highlighter, bg_edits) = {
            let mut state_ref = self.state.borrow_mut();
            state_ref.edits_since_reparse.clear();
            state_ref.full_reset_since_reparse = false;
            if state_ref.highlighter.is_none() {
                state_ref.pending_text = text.clone();
            }
            (
                state_ref.bg_highlighter.take(),
                state_ref.bg_edits.replace(Vec::new()),
            )
        };
        let parse = cx.background_spawn(async move {
            let mut highlighter = bg_highlighter.unwrap_or_else(|| {
                markdown_preview::register_languages();
                SyntaxHighlighter::new(&language)
            });
            let incremental = highlighter.tree().is_some() && text.len() > 0;
            match (incremental, bg_edits) {
                (true, Some(edits)) => {
                    for edit in &edits {
                        highlighter.edit_tree(Some(*edit), &text);
                    }
                    // `SyntaxHighlighter::update` skips parsing when its stored
                    // text equals `text`; detach the text pointer via a no-op
                    // edit while preserving the edited tree and injection layers.
                    if highlighter.text().eq(&text) {
                        highlighter.edit_tree(Some(NOOP_EDIT), &Rope::new());
                    }
                    highlighter.update(Some(NOOP_EDIT), &text, None);
                }
                _ => {
                    highlighter.update(None, &text, None);
                }
            }
            let folds = if folding {
                highlighter
                    .tree()
                    .map(|tree| fold_ranges_in(tree, 0..usize::MAX))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            (highlighter, folds)
        });
        // State owns this task, so the completion must not keep State alive.
        // Dropping the highlighter then cancels its task and releases its text.
        let state = Rc::downgrade(&self.state);
        let language = self.language.clone();
        let mut state_ref = self.state.borrow_mut();
        state_ref.reparse = Some(cx.spawn_in(window, async move |editor, cx| {
            let (mut parsed, folds) = parse.await;
            let Some(state) = state.upgrade() else {
                return;
            };
            let caught_up = {
                let mut state = state.borrow_mut();
                let text = state.current_text();
                let edits = std::mem::take(&mut state.edits_since_reparse);
                let reset = std::mem::take(&mut state.full_reset_since_reparse);
                if !reset {
                    // edit_tree shifts tree coordinates without reading the text,
                    // so intermediate Rope snapshots need not be retained.
                    for edit in &edits {
                        parsed.edit_tree(Some(*edit), &text);
                    }
                } else {
                    parsed.edit_tree(None, &text);
                }
                // The old foreground highlighter already received every edit via
                // `edit_tree`, so its tree is aligned with `text` for the next
                // background parse.
                if let Some(previous) = state.highlighter.replace(parsed) {
                    state.bg_highlighter = Some(previous);
                }
                state.pending_text = Rope::new();
                state.bg_edits = if reset { None } else { Some(Vec::new()) };
                state.reparse = None;
                edits.is_empty() && !reset
            };
            let this = Self { language, state };
            editor
                .update_in(cx, |editor, window, cx| {
                    if !caught_up {
                        let text = this.state.borrow().current_text();
                        this.start_reparse(&text, folding, window, cx);
                        cx.notify();
                    } else {
                        // These folds describe the background snapshot, before
                        // replayed edits. Publish them only after catching up.
                        editor.apply_highlighter_fold_candidates(folds, cx);
                    }
                })
                .ok();
        }));
    }
}

impl InputHighlighter for DeferredHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let edit = edit.map(to_tree_sitter_edit);
        let needs_reparse = {
            let mut state = self.state.borrow_mut();
            if state.reparse.is_some() {
                if let Some(highlighter) = &mut state.highlighter {
                    highlighter.edit_tree(edit, text);
                } else {
                    state.pending_text = text.clone();
                }
                match edit {
                    Some(edit) => {
                        state.edits_since_reparse.push(edit);
                        false
                    }
                    // An unknown change can't be replayed: parse it afresh.
                    None => {
                        state.full_reset_since_reparse = true;
                        true
                    }
                }
            } else if state.highlighter.is_none() {
                state.pending_text = text.clone();
                text.len() > 0
            } else if text.len() > SYNC_MAX_BYTES {
                state.highlighter.as_mut().unwrap().edit_tree(edit, text);
                state.record_bg_edit(edit);
                true
            } else {
                state.record_bg_edit(edit);
                !state
                    .highlighter
                    .as_mut()
                    .unwrap()
                    .update(edit, text, Some(SYNC_BUDGET))
            }
        };
        if needs_reparse {
            self.start_reparse(text, folding, window, cx);
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let state = self.state.borrow();
        match &state.highlighter {
            Some(highlighter) => highlighter.styles(range, resolver),
            None => Vec::new(),
        }
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.fold_ranges_for_edit(0..usize::MAX, &Rope::new())
    }

    /// Only the nodes around an edit, so typing does not walk the whole tree.
    fn fold_ranges_for_edit(&self, range: Range<usize>, _: &Rope) -> Vec<FoldRange> {
        self.state
            .borrow()
            .highlighter
            .as_ref()
            .and_then(|highlighter| highlighter.tree())
            .map(|tree| fold_ranges_in(tree, range))
            .unwrap_or_default()
    }
}

fn to_tree_sitter_edit(edit: InputEdit) -> tree_sitter::InputEdit {
    let point =
        |point: gpui_kit::base::input::Point| tree_sitter::Point::new(point.row, point.column);
    tree_sitter::InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: point(edit.start_position),
        old_end_position: point(edit.old_end_position),
        new_end_position: point(edit.new_end_position),
    }
}

/// Nodes overlapping `bytes` that span three or more lines, as gpui-component
/// folds them.
fn fold_ranges_in(tree: &tree_sitter::Tree, bytes: Range<usize>) -> Vec<FoldRange> {
    fn collect(node: tree_sitter::Node, bytes: &Range<usize>, ranges: &mut Vec<FoldRange>) {
        if node.end_byte() <= bytes.start || node.start_byte() >= bytes.end {
            return;
        }
        let start = node.start_position().row;
        let end = node.end_position().row;
        if end.saturating_sub(start) < 2 {
            return;
        }
        ranges.push(FoldRange::new(start, end));
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            collect(child, bytes, ranges);
        }
    }

    let root = tree.root_node();
    let mut ranges = Vec::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        collect(child, &bytes, &mut ranges);
    }
    ranges.sort_by_key(|range| range.start_line);
    ranges.dedup_by_key(|range| range.start_line);
    ranges
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;

    /// Styles every capture, so a styled run means the parse found syntax.
    struct AnyCapture;

    impl HighlightStyleResolver for AnyCapture {
        fn style(&self, _: &str) -> Option<HighlightStyle> {
            Some(HighlightStyle {
                font_weight: Some(gpui_kit::FontWeight::BOLD),
                ..Default::default()
            })
        }
    }

    fn styled(highlighter: &DeferredHighlighter, text: &str, needle: &str) -> bool {
        let start = text.find(needle).unwrap();
        highlighter
            .styles(&(start..start + needle.len()), &AnyCapture)
            .iter()
            .any(|(_, style)| style.font_weight.is_some())
    }

    #[gpui_kit::test]
    async fn highlights_after_the_background_parse_and_keeps_up_with_edits(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(EditorState::new);
        let editor = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(*window, cx);

        // Small enough that the inline Markdown injection parse, which
        // gpui-component abandons after 20 ms, finishes on a slow CI runner.
        let mut text = "## Heading\n\nSome **bold** text and `code`.\n\n".repeat(30);
        let mut highlighter = DeferredHighlighter::new(LANGUAGE);
        let rope = Rope::from(text.as_str());
        editor.update_in(cx, |_, window, cx| {
            highlighter.update(None, &rope, false, window, cx);
        });
        cx.run_until_parked();
        assert!(styled(&highlighter, &text, "## Heading"));
        assert!(styled(&highlighter, &text, "**bold**"));

        // Edit while a background parse is pending: the edits only shift the
        // tree, so highlights stay on the text that moved.
        editor.update_in(cx, |_, window, cx| {
            highlighter.start_reparse(&rope, false, window, cx);
        });
        for insert in ["# Title\n\n", "Intro.\n\n"] {
            text.insert_str(0, insert);
            let zero = gpui_kit::base::input::Point { row: 0, column: 0 };
            let edit = InputEdit {
                start_byte: 0,
                old_end_byte: 0,
                new_end_byte: insert.len(),
                start_position: zero,
                old_end_position: zero,
                new_end_position: gpui_kit::base::input::Point {
                    row: insert.matches('\n').count(),
                    column: 0,
                },
            };
            let after = Rope::from(text.as_str());
            editor.update_in(cx, |_, window, cx| {
                highlighter.update(Some(edit), &after, false, window, cx);
            });
            assert!(highlighter.state.borrow().reparse.is_some());
            assert!(styled(&highlighter, &text, "## Heading"));
        }

        // The parse replays the edits and parses again until it is current.
        cx.run_until_parked();
        let state = highlighter.state.borrow();
        assert!(state.reparse.is_none());
        assert_eq!(state.current_text().to_string(), text);
        drop(state);
        assert!(styled(&highlighter, &text, "# Title"));
        assert!(styled(&highlighter, &text, "**bold**"));
    }

    /// Styles only keywords, which Markdown has none of.
    struct Keywords;

    impl HighlightStyleResolver for Keywords {
        fn style(&self, name: &str) -> Option<HighlightStyle> {
            (name == "keyword").then(|| HighlightStyle {
                font_weight: Some(gpui_kit::FontWeight::BOLD),
                ..Default::default()
            })
        }
    }

    #[gpui_kit::test]
    async fn colors_code_in_fences_with_the_named_grammar(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(EditorState::new);
        let editor = window.root(cx).unwrap();
        let cx = &mut VisualTestContext::from_window(*window, cx);

        let text = "Intro.\n\n```rust\nfn main() {}\n```\n\n```\nfn plain\n```\n";
        let highlighter = DeferredHighlighter::new(LANGUAGE);
        let rope = Rope::from(text);
        editor.update_in(cx, |_, window, cx| {
            highlighter.start_reparse(&rope, false, window, cx);
        });
        cx.run_until_parked();
        let keyword = |at: usize| {
            highlighter
                .styles(&(at..at + 2), &Keywords)
                .iter()
                .any(|(_, style)| style.font_weight.is_some())
        };
        assert!(keyword(text.find("fn main").unwrap()));
        assert!(!keyword(text.find("fn plain").unwrap()));
    }
}
