//! The Markdown structure Vim keys move and select by: headings, code
//! blocks and list items, read from the text line by line.

use std::ops::RangeInclusive;

use gpui_kit::component::input::Rope;

use crate::slash_commands::step_fence;

/// The level of an ATX heading line such as `## Notes`: 2.
pub(crate) fn heading_level(line: &str) -> Option<usize> {
    let line = line.trim_end_matches(['\n', '\r']);
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let level = rest.len() - rest.trim_start_matches('#').len();
    let after = &rest[level..];
    ((1..=6).contains(&level) && (after.is_empty() || after.starts_with([' ', '\t'])))
        .then_some(level)
}

/// A code block, from its opening fence to its closing one, or to the end
/// of the text when it is never closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeBlock {
    pub(crate) rows: RangeInclusive<usize>,
    pub(crate) closed: bool,
}

/// The headings outside code blocks, as rows and levels, and the code
/// blocks.
#[derive(Debug, Default)]
pub(crate) struct Outline {
    pub(crate) headings: Vec<(usize, usize)>,
    pub(crate) code_blocks: Vec<CodeBlock>,
}

impl Outline {
    pub(crate) fn of(text: &Rope) -> Self {
        let mut outline = Self::default();
        let mut fence = None;
        let mut open = 0;
        let mut rows = 0;
        for_each_line(text, |row, line| {
            let was_open = fence.is_some();
            step_fence(&mut fence, line.chars());
            match (was_open, fence.is_some()) {
                (false, true) => open = row,
                (true, false) => outline.code_blocks.push(CodeBlock {
                    rows: open..=row,
                    closed: true,
                }),
                (false, false) => {
                    if let Some(level) = heading_level(line) {
                        outline.headings.push((row, level));
                    }
                }
                (true, true) => {}
            }
            rows = row + 1;
        });
        if fence.is_some() {
            outline.code_blocks.push(CodeBlock {
                rows: open..=rows.saturating_sub(1),
                closed: false,
            });
        }
        outline
    }

    /// The code block `row` is in, its fences included. The blocks come
    /// in order, so this is a binary search: `il` asks for each line above.
    pub(crate) fn code_block_at(&self, row: usize) -> Option<&CodeBlock> {
        let after = self
            .code_blocks
            .partition_point(|block| *block.rows.start() <= row);
        self.code_blocks[..after]
            .last()
            .filter(|block| block.rows.contains(&row))
    }

    pub(crate) fn in_code_block(&self, row: usize) -> bool {
        self.code_block_at(row).is_some()
    }
}

/// Call `f` with the index and text of each line, its line break included.
fn for_each_line(text: &Rope, mut f: impl FnMut(usize, &str)) {
    let mut line = String::new();
    let mut row = 0;
    for chunk in text.chunks() {
        for piece in chunk.split_inclusive('\n') {
            line.push_str(piece);
            if piece.ends_with('\n') {
                f(row, &line);
                line.clear();
                row += 1;
            }
        }
    }
    f(row, &line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_are_hashes_then_a_space() {
        assert_eq!(heading_level("# Title"), Some(1));
        assert_eq!(heading_level("### Three\n"), Some(3));
        assert_eq!(heading_level("   ## Indented"), Some(2));
        assert_eq!(heading_level("##"), Some(2));
        assert_eq!(heading_level("#hashtag"), None);
        assert_eq!(heading_level("####### seven"), None);
        assert_eq!(heading_level("    # code"), None);
        assert_eq!(heading_level("text # not"), None);
    }

    #[test]
    fn the_outline_skips_code_blocks() {
        let text = Rope::from("# A\ntext\n```\n# not\n```\n## B\n~~~\n# open");
        let outline = Outline::of(&text);
        assert_eq!(outline.headings, vec![(0, 1), (5, 2)]);
        assert_eq!(
            outline.code_blocks,
            vec![
                CodeBlock {
                    rows: 2..=4,
                    closed: true
                },
                CodeBlock {
                    rows: 6..=7,
                    closed: false
                },
            ]
        );
        assert!(outline.in_code_block(3));
        assert!(!outline.in_code_block(5));
    }
}
