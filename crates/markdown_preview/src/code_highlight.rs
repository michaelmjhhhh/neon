//! Syntax colors for fenced code blocks.
//!
//! Tokens are found with the same tree-sitter grammars and theme colors as
//! the editor, on the parse's background thread, so rendering a code block
//! only looks its tokens up. A block keeps its tokens across parses while its
//! text and language stay the same; typing elsewhere highlights nothing again.

use std::ops::Range;
use std::sync::{Arc, Mutex, Once};

use foldhash::HashMap;
use gpui_kit::base::input::{Rope, RopeExt as _};
use gpui_kit::component::highlighter::{HighlightTheme, LanguageRegistry, SyntaxHighlighter};
use gpui_kit::{HighlightStyle, SharedString};
use markdown::{Block, BlockKind, CodeBlock, MarkdownDocument};

/// Longer blocks are shown plain: their tokens would cost more to keep and
/// lay out than the colors are worth.
const MAX_HIGHLIGHT_BYTES: usize = 128 * 1024;

/// Names fences use for the grammars Moonlit builds in, beyond those GPUI Kit
/// already knows (`sh`, `js`, `py`, `rs`, `ts`, `yml` and the like). Each
/// maps to the grammar's own name.
const ALIASES: &[(&str, &str)] = &[
    ("shell", "bash"),
    ("shellscript", "bash"),
    ("zsh", "bash"),
    ("patch", "diff"),
    ("golang", "go"),
    ("htm", "html"),
    ("xhtml", "html"),
    ("JavaScript", "javascript"),
    ("jsx", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("TypeScript", "typescript"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("py3", "python"),
    ("python3", "python"),
    ("pyi", "python"),
    ("postgres", "sql"),
    ("postgresql", "sql"),
    ("mysql", "sql"),
    ("sqlite", "sql"),
];

/// The grammars Moonlit builds in. Fences also write these, and the short
/// names in [`SHORT_NAMES`], capitalized or in capitals, such as `Python` or
/// `JSON`; the editor matches fence names as written.
const NAMES: &[&str] = &[
    "bash",
    "diff",
    "go",
    "html",
    "java",
    "javascript",
    "json",
    "python",
    "rust",
    "sql",
    "toml",
    "tsx",
    "typescript",
    "yaml",
];

/// Short names GPUI Kit already resolves, but only in lowercase.
const SHORT_NAMES: &[&str] = &["sh", "js", "ts", "py", "rs", "yml", "jsonc"];

/// Teach the shared language registry the names in [`ALIASES`] and the
/// capitalized forms of every grammar. The editor's Markdown highlighter
/// resolves fences through the same registry, so both panes agree on which
/// fences get colors. Runs once; later calls return at once.
pub fn register_languages() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        let registry = LanguageRegistry::singleton();
        let names = ALIASES
            .iter()
            .copied()
            .chain(NAMES.iter().chain(SHORT_NAMES).map(|name| (*name, *name)));
        for (alias, target) in names {
            let Some(config) = registry.language(target) else {
                continue;
            };
            for form in [alias.to_string(), alias.to_uppercase(), capitalized(alias)] {
                if registry.language(&form).is_none() {
                    registry.register(&form, &config);
                }
            }
        }
    });
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The grammar a fence's language names, such as `rust` for `Rust` or `rs`,
/// or `None` when Moonlit has no grammar for it.
fn grammar_for(language: &str) -> Option<SharedString> {
    let registry = LanguageRegistry::singleton();
    registry
        .language(language)
        .or_else(|| registry.language(&language.to_lowercase()))
        .filter(|config| config.has_grammar())
        .map(|config| config.name)
}

/// The tokens of a code block: byte ranges of its code and their styles.
pub(crate) type CodeTokens = Arc<[(Range<usize>, HighlightStyle)]>;

/// The colored code blocks of one document, in one theme. Blocks without a
/// grammar, or too long to color, are absent and render plain.
#[derive(Default)]
pub(crate) struct CodeHighlights {
    theme: Option<Arc<HighlightTheme>>,
    blocks: HashMap<CodeBlock, CodeTokens>,
}

impl CodeHighlights {
    /// Highlight every code block in `document`, reusing the tokens in
    /// `previous` for blocks that did not change when the theme is the
    /// same. `None` when `cancelled` says the result is no longer wanted.
    pub(crate) fn compute(
        document: &MarkdownDocument,
        previous: &CodeHighlights,
        highlighters: &Highlighters,
        theme: Arc<HighlightTheme>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        register_languages();
        let reuse = previous.is_for(&theme);
        let mut blocks = HashMap::default();
        let mut pending = document
            .blocks()
            .iter()
            .map(|block| block.kind())
            .collect::<Vec<_>>();
        while let Some(kind) = pending.pop() {
            let code = match kind {
                BlockKind::Code(code) => code,
                BlockKind::Quote(children) => {
                    pending.extend(children);
                    continue;
                }
                BlockKind::Footnote(note) => {
                    pending.extend(note.children());
                    continue;
                }
                BlockKind::Callout(callout) => {
                    pending.extend(callout.children());
                    continue;
                }
                BlockKind::List(list) => {
                    pending.extend(list.items().iter().flat_map(|item| item.children()));
                    continue;
                }
                _ => continue,
            };
            if blocks.contains_key(code) {
                continue;
            }
            if reuse && let Some(tokens) = previous.blocks.get(code) {
                blocks.insert(code.clone(), tokens.clone());
                continue;
            }
            if code.code().len() > MAX_HIGHLIGHT_BYTES {
                continue;
            }
            let Some(grammar) = code.language().and_then(|language| grammar_for(language)) else {
                continue;
            };
            if cancelled() {
                return None;
            }
            let tokens = {
                let mut highlighters = highlighters.0.lock().unwrap();
                let highlighter = highlighters
                    .entry(grammar.clone())
                    .or_insert_with(|| SyntaxHighlighter::new(&grammar));
                highlight(highlighter, code.code(), &theme)
            };
            if !tokens.is_empty() {
                blocks.insert(code.clone(), tokens.into());
            }
        }
        Some(Self {
            theme: Some(theme),
            blocks,
        })
    }

    /// Incrementally update `previous` when only `old_blocks` were replaced by
    /// `new_blocks`. When no code block changed and the theme matches, reuses
    /// `previous` in O(1) without walking the document.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_incremental(
        old_document: &MarkdownDocument,
        new_document: &MarkdownDocument,
        old_blocks: Range<usize>,
        new_blocks: Range<usize>,
        previous: &Arc<CodeHighlights>,
        highlighters: &Highlighters,
        theme: Arc<HighlightTheme>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Arc<Self>> {
        if !previous.is_for(&theme) {
            return Self::compute(new_document, previous, highlighters, theme, cancelled)
                .map(Arc::new);
        }
        let old_codes = collect_code_blocks(&old_document.blocks()[old_blocks]);
        let new_codes = collect_code_blocks(&new_document.blocks()[new_blocks]);
        if old_codes == new_codes {
            return Some(previous.clone());
        }
        register_languages();
        let mut blocks = previous.blocks.clone();
        for &code in &new_codes {
            if blocks.contains_key(code) || code.code().len() > MAX_HIGHLIGHT_BYTES {
                continue;
            }
            let Some(grammar) = code.language().and_then(|language| grammar_for(language)) else {
                continue;
            };
            if cancelled() {
                return None;
            }
            let tokens = {
                let mut highlighters = highlighters.0.lock().unwrap();
                let highlighter = highlighters
                    .entry(grammar.clone())
                    .or_insert_with(|| SyntaxHighlighter::new(&grammar));
                highlight(highlighter, code.code(), &theme)
            };
            if !tokens.is_empty() {
                blocks.insert(code.clone(), tokens.into());
            }
        }
        for &old_code in &old_codes {
            if !new_codes.contains(&old_code)
                && blocks.contains_key(old_code)
                && !document_contains_code(new_document, old_code)
            {
                blocks.remove(old_code);
            }
        }
        Some(Arc::new(Self {
            theme: Some(theme),
            blocks,
        }))
    }

    /// Whether these tokens were styled with `theme`.
    pub(crate) fn is_for(&self, theme: &Arc<HighlightTheme>) -> bool {
        self.theme
            .as_ref()
            .is_some_and(|own| Arc::ptr_eq(own, theme) || **own == **theme)
    }

    pub(crate) fn get(&self, code: &CodeBlock) -> Option<&CodeTokens> {
        self.blocks.get(code)
    }
}

fn collect_code_blocks<'a>(blocks: &'a [Block]) -> Vec<&'a CodeBlock> {
    let mut codes = Vec::new();
    let mut pending: Vec<&'a BlockKind> = blocks.iter().map(|block| block.kind()).collect();
    while let Some(kind) = pending.pop() {
        match kind {
            BlockKind::Code(code) => codes.push(code),
            BlockKind::Quote(children) => pending.extend(children),
            BlockKind::Footnote(note) => pending.extend(note.children()),
            BlockKind::Callout(callout) => pending.extend(callout.children()),
            BlockKind::List(list) => {
                pending.extend(list.items().iter().flat_map(|item| item.children()))
            }
            _ => {}
        }
    }
    codes
}

fn document_contains_code(document: &MarkdownDocument, target: &CodeBlock) -> bool {
    let mut pending: Vec<&BlockKind> = document.blocks().iter().map(|block| block.kind()).collect();
    while let Some(kind) = pending.pop() {
        match kind {
            BlockKind::Code(code) if code == target => return true,
            BlockKind::Quote(children) => pending.extend(children),
            BlockKind::Footnote(note) => pending.extend(note.children()),
            BlockKind::Callout(callout) => pending.extend(callout.children()),
            BlockKind::List(list) => {
                pending.extend(list.items().iter().flat_map(|item| item.children()))
            }
            _ => {}
        }
    }
    false
}

/// One highlighter per grammar, kept across parses so each grammar's
/// queries are compiled once rather than on every parse that changes one of
/// its blocks.
#[derive(Default)]
pub(crate) struct Highlighters(Mutex<HashMap<SharedString, SyntaxHighlighter>>);

/// The tokens of `code`, parsed by a highlighter that holds no text.
fn highlight(
    highlighter: &mut SyntaxHighlighter,
    code: &str,
    theme: &HighlightTheme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    // Every highlighter is left empty below, so this inserts into empty text.
    highlighter.update(None, &Rope::from(code), None);
    let tokens = highlighter
        .styles(&(0..code.len()), theme)
        .into_iter()
        .filter(|(_, style)| *style != HighlightStyle::default())
        .collect();
    // Only the compiled queries are worth keeping between blocks. The text
    // and its tree would stay until the next block of this language, several
    // megabytes for a long one.
    empty(highlighter);
    tokens
}

/// Replace all of the highlighter's text with nothing.
fn empty(highlighter: &mut SyntaxHighlighter) {
    let old = highlighter.text();
    let end = old.offset_to_point(old.len());
    let edit = tree_sitter::InputEdit {
        start_byte: 0,
        old_end_byte: old.len(),
        new_end_byte: 0,
        start_position: tree_sitter::Point::new(0, 0),
        old_end_position: tree_sitter::Point::new(end.row, end.column),
        new_end_position: tree_sitter::Point::new(0, 0),
    };
    highlighter.update(Some(edit), &Rope::new(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn highlights(source: &str) -> CodeHighlights {
        CodeHighlights::compute(
            &MarkdownDocument::parse(source),
            &CodeHighlights::default(),
            &Highlighters::default(),
            HighlightTheme::default_dark(),
            || false,
        )
        .unwrap()
    }

    fn code_blocks(document: &MarkdownDocument) -> Vec<CodeBlock> {
        document
            .blocks()
            .iter()
            .filter_map(|block| match block.kind() {
                BlockKind::Code(code) => Some(code.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn resolves_fence_names_in_any_case_and_by_alias() {
        register_languages();
        for name in [
            "rust",
            "rs",
            "Rust",
            "RUST",
            "py",
            "Python",
            "shell",
            "JSON",
            "TypeScript",
        ] {
            assert!(grammar_for(name).is_some(), "{name} has no grammar");
        }
        assert_eq!(grammar_for("zsh").as_deref(), Some("bash"));
        assert_eq!(grammar_for("text"), None);
        assert_eq!(grammar_for("no-such-language"), None);
    }

    /// These grammars are left out to keep the binary small (C++ alone is
    /// 3.4 MB); this fails if one comes back, such as through a feature
    /// another crate turns on. Update the list when adding one on purpose.
    #[test]
    fn left_out_grammars_are_not_built_in() {
        register_languages();
        for name in [
            "c", "h", "cpp", "c++", "cc", "cxx", "hpp", "hh", "css", "scss", "lua", "make",
            "makefile", "mk",
        ] {
            assert_eq!(grammar_for(name), None, "{name} is built in");
        }
    }

    #[test]
    fn colors_known_languages_and_leaves_others_plain() {
        let source = "```rust\nfn main() {}\n```\n\n```\nplain\n```\n\n```klingon\nqapla'\n```\n";
        let document = MarkdownDocument::parse(source);
        let highlights = highlights(source);
        let blocks = code_blocks(&document);
        let tokens = highlights.get(&blocks[0]).expect("rust is colored");
        let code = blocks[0].code();
        assert!(tokens.iter().any(|(range, _)| &code[range.clone()] == "fn"));
        assert!(highlights.get(&blocks[1]).is_none());
        assert!(highlights.get(&blocks[2]).is_none());
    }

    #[test]
    fn colors_code_inside_lists_and_quotes() {
        let source = "- item\n\n  ```python\n  x = 1\n  ```\n\n> ```go\n> package main\n> ```\n";
        assert_eq!(highlights(source).blocks.len(), 2);
    }

    #[test]
    fn a_reused_highlighter_does_not_carry_tokens_between_blocks() {
        let source =
            "```rust\nfn first() { let a = \"long string here\"; }\n```\n\n```rust\nx\n```\n";
        let document = MarkdownDocument::parse(source);
        let highlights = highlights(source);
        let blocks = code_blocks(&document);
        // The second block is shorter than the first; tokens from the first
        // parse must not reach past its end.
        if let Some(tokens) = highlights.get(&blocks[1]) {
            assert!(
                tokens
                    .iter()
                    .all(|(range, _)| range.end <= blocks[1].code().len())
            );
        }
        let first = highlights.get(&blocks[0]).unwrap();
        assert!(
            first
                .iter()
                .any(|(range, _)| &blocks[0].code()[range.clone()] == "fn")
        );
    }

    #[test]
    fn keeps_tokens_of_unchanged_blocks_in_the_same_theme() {
        let highlighters = Highlighters::default();
        let source = "```rust\nfn main() {}\n```\n";
        let theme = HighlightTheme::default_dark();
        let document = MarkdownDocument::parse(source);
        let first = CodeHighlights::compute(
            &document,
            &CodeHighlights::default(),
            &highlighters,
            theme.clone(),
            || false,
        )
        .unwrap();
        let block = &code_blocks(&document)[0];
        let second =
            CodeHighlights::compute(&document, &first, &highlighters, theme, || false).unwrap();
        assert!(Arc::ptr_eq(
            first.get(block).unwrap(),
            second.get(block).unwrap()
        ));

        let light = HighlightTheme::default_light();
        let third =
            CodeHighlights::compute(&document, &second, &highlighters, light.clone(), || false)
                .unwrap();
        assert!(third.is_for(&light));
        assert!(!Arc::ptr_eq(
            second.get(block).unwrap(),
            third.get(block).unwrap()
        ));
    }

    #[test]
    fn skips_blocks_past_the_size_limit() {
        let long = "let x = 1;\n".repeat(MAX_HIGHLIGHT_BYTES / 10);
        let source = format!("```rust\n{long}```\n");
        assert!(highlights(&source).blocks.is_empty());
    }

    #[test]
    fn stops_when_cancelled() {
        let document = MarkdownDocument::parse("```rust\nfn main() {}\n```\n");
        let result = CodeHighlights::compute(
            &document,
            &CodeHighlights::default(),
            &Highlighters::default(),
            HighlightTheme::default_dark(),
            || true,
        );
        assert!(result.is_none());
    }

    #[test]
    fn every_listed_name_has_a_grammar_in_every_case() {
        register_languages();
        let registry = LanguageRegistry::singleton();
        let names = NAMES
            .iter()
            .chain(SHORT_NAMES)
            .chain(ALIASES.iter().map(|(alias, _)| alias));
        for name in names {
            // Exactly as written, as the editor looks fences up.
            for form in [name.to_string(), name.to_uppercase(), capitalized(name)] {
                let config = registry.language(&form);
                assert!(
                    config.is_some_and(|config| config.has_grammar()),
                    "{form} has no grammar; is its feature enabled?"
                );
            }
        }
    }

    #[test]
    fn a_kept_highlighter_lets_go_of_the_last_block() {
        let highlighters = Highlighters::default();
        let long = "let value = 1;\n".repeat(500);
        let source = format!("```rust\n{long}```\n\n```python\nx = 1\n```\n");
        let highlights = CodeHighlights::compute(
            &MarkdownDocument::parse(&source),
            &CodeHighlights::default(),
            &highlighters,
            HighlightTheme::default_dark(),
            || false,
        )
        .unwrap();
        assert_eq!(highlights.blocks.len(), 2);
        let highlighters = highlighters.0.lock().unwrap();
        assert_eq!(highlighters.len(), 2);
        for highlighter in highlighters.values() {
            assert!(highlighter.is_empty());
            let root = highlighter.tree().map(|tree| tree.root_node());
            assert!(root.is_none_or(|root| root.descendant_count() <= 2));
        }
    }

    #[test]
    fn a_kept_highlighter_parses_later_documents_afresh() {
        let highlighters = Highlighters::default();
        let theme = HighlightTheme::default_dark();
        for source in [
            "```rust\nfn long_first_block() { let s = \"text\"; }\n```\n",
            "```rust\nstruct S;\n```\n",
        ] {
            let document = MarkdownDocument::parse(source);
            let highlights = CodeHighlights::compute(
                &document,
                &CodeHighlights::default(),
                &highlighters,
                theme.clone(),
                || false,
            )
            .unwrap();
            let block = &code_blocks(&document)[0];
            let keyword = &block.code()[..block.code().find(' ').unwrap()];
            let tokens = highlights.get(block).unwrap();
            assert!(
                tokens
                    .iter()
                    .all(|(range, _)| range.end <= block.code().len())
            );
            assert!(
                tokens
                    .iter()
                    .any(|(range, _)| &block.code()[range.clone()] == keyword)
            );
        }
    }
}
