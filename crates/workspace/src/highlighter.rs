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

const SYNC_BUDGET: Duration = Duration::from_millis(1);
const SYNC_MAX_BYTES: usize = 8 * 1024;
const MAX_BG_EDITS: usize = 1024;
const MIN_FOLD_LINE_SPAN: usize = 2;

const NOOP_EDIT: tree_sitter::InputEdit = tree_sitter::InputEdit {
    start_byte: 0,
    old_end_byte: 0,
    new_end_byte: 0,
    start_position: tree_sitter::Point { row: 0, column: 0 },
    old_end_position: tree_sitter::Point { row: 0, column: 0 },
    new_end_position: tree_sitter::Point { row: 0, column: 0 },
};

const LANGUAGE: &str = "markdown";

pub(crate) fn factory() -> InputHighlighterFactory {
    Rc::new(|language| {
        (language == LANGUAGE)
            .then(|| Box::new(DeferredHighlighter::new(language)) as Box<dyn InputHighlighter>)
    })
}

// EXTERNAL(gpui-kit): Default highlighter parses synchronously on every edit and stalls keystrokes on long documents; double-buffer parses off the UI thread.
struct DeferredHighlighter {
    language: SharedString,
    state: Rc<RefCell<State>>,
}

struct State {
    highlighter: Option<SyntaxHighlighter>,
    pending_text: Rope,
    bg_highlighter: Option<SyntaxHighlighter>,
    bg_edits: Option<Vec<tree_sitter::InputEdit>>,
    reparse: Option<Task<()>>,
    edits_since_reparse: Vec<tree_sitter::InputEdit>,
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
                    // EXTERNAL(gpui-kit): SyntaxHighlighter::update skips parsing when its stored text equals `text`; detach it with a zero-width edit to preserve the edited tree and injection layers.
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
                    // EXTERNAL(gpui-kit): SyntaxHighlighter::edit_tree shifts tree coordinates without reading intermediate text, so replaying queued edits against the latest Rope is safe.
                    for edit in &edits {
                        parsed.edit_tree(Some(*edit), &text);
                    }
                } else {
                    parsed.edit_tree(None, &text);
                }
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

fn fold_ranges_in(tree: &tree_sitter::Tree, bytes: Range<usize>) -> Vec<FoldRange> {
    fn collect(node: tree_sitter::Node, bytes: &Range<usize>, ranges: &mut Vec<FoldRange>) {
        if node.end_byte() <= bytes.start || node.start_byte() >= bytes.end {
            return;
        }
        let start = node.start_position().row;
        let end = node.end_position().row;
        if end.saturating_sub(start) < MIN_FOLD_LINE_SPAN {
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

        // EXTERNAL(gpui-kit): Inline Markdown injection parsing aborts after a 20 ms budget, so keep test input small enough to finish on slow CI.
        let mut text = "## Heading\n\nSome **bold** text and `code`.\n\n".repeat(30);
        let mut highlighter = DeferredHighlighter::new(LANGUAGE);
        let rope = Rope::from(text.as_str());
        editor.update_in(cx, |_, window, cx| {
            highlighter.update(None, &rope, false, window, cx);
        });
        cx.run_until_parked();
        assert!(styled(&highlighter, &text, "## Heading"));
        assert!(styled(&highlighter, &text, "**bold**"));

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

        cx.run_until_parked();
        let state = highlighter.state.borrow();
        assert!(state.reparse.is_none());
        assert_eq!(state.current_text().to_string(), text);
        drop(state);
        assert!(styled(&highlighter, &text, "# Title"));
        assert!(styled(&highlighter, &text, "**bold**"));
    }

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
