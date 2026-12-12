//! `.`, after Zed's `vim::normal::repeat`: the last change and what Insert
//! mode typed after it, to make again at the caret.
//!
//! Zed records the actions and typed text and replays them. Here each
//! command is recorded by what it was, and the typing as the difference it
//! made to the text, so whatever made it, keys, an input method, Enter
//! continuing a list or a paste, it comes back the same.

use std::ops::Range;

use gpui_kit::component::input::{Rope, RopeExt as _};

use super::Operator;
use super::motion::{Motion, Target, last_row, next_char, prev_char, row};
use super::object::Object;

/// What an operator acted on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetKind {
    Motion(Motion),
    Object {
        object: Object,
        around: bool,
    },
    /// A Visual selection, repeated as one of the same size at the caret.
    Visual(VisualExtent),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InsertKind {
    Before,
    After,
    FirstNonWhitespace,
    EndOfLine,
    LineBelow,
    LineAbove,
}

/// A change `.` can make again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// An operator and what it acted on: `dw`, `ci(`, `>>`, `J`.
    Operate {
        operator: Operator,
        target: TargetKind,
    },
    Paste {
        before: bool,
    },
    /// `r` and its character.
    Replace(char),
    /// `~`.
    ToggleCase,
    /// `i`, `a`, `o` and the rest, then the typing.
    Insert(InsertKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) command: Command,
    pub(crate) count: Option<usize>,
    /// What Insert mode typed after the command, if it switched to it.
    pub(crate) inserted: Option<Inserted>,
}

/// The size of a Visual selection: whole lines, or characters, as many as
/// it had on one line, or across lines, to the same column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VisualExtent {
    Lines { rows: usize },
    Chars { rows: usize, chars: usize },
}

impl VisualExtent {
    pub(crate) fn of(text: &Rope, target: &Target) -> Self {
        match target {
            Target::Lines(rows) => VisualExtent::Lines {
                rows: rows.end() - rows.start(),
            },
            Target::Chars(range) => {
                let (first, last) = (row(text, range.start), row(text, range.end));
                let from = if first == last {
                    range.start
                } else {
                    text.line_start_offset(last)
                };
                VisualExtent::Chars {
                    rows: last - first,
                    chars: text.slice(from..range.end).chars().count(),
                }
            }
        }
    }

    /// A selection of this size from `caret`.
    pub(crate) fn target(self, text: &Rope, caret: usize) -> Target {
        let caret_row = row(text, caret);
        match self {
            VisualExtent::Lines { rows } => {
                Target::Lines(caret_row..=(caret_row + rows).min(last_row(text)))
            }
            VisualExtent::Chars { rows, chars } => {
                let last = (caret_row + rows).min(last_row(text));
                let from = if rows == 0 {
                    caret
                } else {
                    text.line_start_offset(last)
                };
                let line_end = text.line_end_offset(last);
                let mut end = from;
                for _ in 0..chars {
                    // One line's selection may take its line break.
                    if end >= line_end && (rows > 0 || end >= text.len()) {
                        break;
                    }
                    end = next_char(text, end);
                }
                Target::Chars(caret..end.max(caret))
            }
        }
    }
}

/// What Insert mode did to the text around where it started: characters
/// deleted before and after that place, and the text now between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Inserted {
    deleted_before: usize,
    deleted_after: usize,
    text: String,
}

impl Inserted {
    /// The change from `before`, where Insert mode started at `caret`, to
    /// `after`. Compares the ropes' chunks in place: copying a long note
    /// out twice on each Esc would cost more than the comparison.
    pub(crate) fn between(before: &Rope, after: &Rope, caret: usize) -> Self {
        let caret = before.floor_char_boundary(caret.min(before.len()));
        // Not past the caret: typing `a` after `a|` typed the second one.
        let prefix = common_prefix(before, after).min(caret);
        let prefix = before.floor_char_boundary(prefix);
        let room = before.len().min(after.len()) - prefix;
        let mut suffix = common_suffix(before, after).min(room);
        while !before.is_char_boundary(before.len() - suffix) {
            suffix -= 1;
        }
        let start = prefix;
        let old_end = caret.max(before.len() - suffix);
        let new_end = after.len() + old_end - before.len();
        Self {
            deleted_before: before.slice(start..caret).chars().count(),
            deleted_after: before.slice(caret..old_end).chars().count(),
            text: after.slice(start..new_end).to_string(),
        }
    }

    /// The edit that makes this change again at `caret`, its text typed
    /// `times` over: the range to replace and its text.
    pub(crate) fn at(&self, text: &Rope, caret: usize, times: usize) -> (Range<usize>, String) {
        let mut start = caret.min(text.len());
        for _ in 0..self.deleted_before {
            start = prev_char(text, start);
        }
        let mut end = caret.min(text.len());
        for _ in 0..self.deleted_after {
            end = next_char(text, end);
        }
        (start..end, self.text.repeat(times.max(1)))
    }
}

/// How many bytes `a` and `b` share from the start.
fn common_prefix(a: &Rope, b: &Rope) -> usize {
    common_run(
        a.chunks().map(str::as_bytes),
        b.chunks().map(str::as_bytes),
        false,
    )
}

/// How many bytes `a` and `b` share at the end.
fn common_suffix(a: &Rope, b: &Rope) -> usize {
    common_run(backward_chunks(a), backward_chunks(b), true)
}

/// The rope's chunks, last first.
fn backward_chunks(rope: &Rope) -> impl Iterator<Item = &[u8]> {
    let mut chunks = rope.chunks_at(rope.len()).0;
    std::iter::from_fn(move || chunks.prev()).map(str::as_bytes)
}

/// The length of the run of equal bytes two chunk sequences start with, or
/// with `reversed`, end with, the chunks then coming last first.
fn common_run<'a>(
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
            l.iter()
                .rev()
                .zip(r.iter().rev())
                .take_while(|(x, y)| x == y)
                .count()
        } else {
            l.iter().zip(r).take_while(|(x, y)| x == y).count()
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
    use super::*;
    use crate::vim::test::{at, mark};

    /// Insert mode started at the `|` of `before` and left `after`; the
    /// same change made at the `|` of `again`.
    fn replayed(before: &str, after: &str, again: &str) -> String {
        let (before, caret) = at(before);
        let inserted = Inserted::between(&before, &Rope::from(after), caret);
        let (text, caret) = at(again);
        let (range, insert) = inserted.at(&text, caret, 1);
        let mut result = text.to_string();
        result.replace_range(range.clone(), &insert);
        mark(&Rope::from(result.as_str()), range.start + insert.len())
    }

    #[test]
    fn typing_comes_back_where_the_caret_is() {
        assert_eq!(replayed("a|b", "aXYb", "|cd"), "XY|cd");
        // Backspace past where typing started deletes as much again.
        assert_eq!(replayed("abc|d", "aZd", "wxy|z"), "wZ|z");
        // Delete forward.
        assert_eq!(replayed("a|bcd", "a!d", "|wxyz"), "!|yz");
        // Repeated letters next to the caret are still typed ones.
        assert_eq!(replayed("aa|", "aaa", "|"), "a|");
        assert_eq!(replayed("中|文", "中ab文", "x|y"), "xab|y");
        // Nothing typed.
        assert_eq!(replayed("a|b", "ab", "x|y"), "x|y");
        // Enter continuing a list item.
        assert_eq!(replayed("- a|", "- a\n- b", "- c|"), "- c\n- b|");
    }

    #[test]
    fn chunks_compare_across_their_boundaries() {
        // Long enough for the rope to split into several chunks.
        let long = "word ".repeat(4000);
        let before = Rope::from(format!("{long}|{long}").replacen('|', "", 1).as_str());
        let after = Rope::from(format!("{long}typed{long}").as_str());
        assert!(before.chunks().count() > 1);
        assert_eq!(common_prefix(&before, &after), long.len());
        assert_eq!(common_suffix(&before, &after), long.len());
        let inserted = Inserted::between(&before, &after, long.len());
        assert_eq!(inserted.text, "typed");
        assert_eq!((inserted.deleted_before, inserted.deleted_after), (0, 0));
        assert_eq!(common_prefix(&before, &before), before.len());
    }

    #[test]
    fn visual_extents_repeat_at_the_caret() {
        let size = |marked: &str, target: Target, again: &str| {
            let (text, _) = at(marked);
            let extent = VisualExtent::of(&text, &target);
            let (text, caret) = at(again);
            let target = extent.target(&text, caret);
            let range = target.offsets(&text);
            let mut shown = text.to_string();
            shown.insert(range.end, ']');
            shown.insert(range.start, '[');
            shown
        };
        assert_eq!(size("|abcdef", Target::Chars(1..4), "|xyzw"), "[xyz]w");
        assert_eq!(
            size("|ab\ncdef", Target::Chars(1..6), "x|y\nzwvu"),
            "x[y\nzwv]u"
        );
        assert_eq!(
            size("|a\nb\nc", Target::Lines(0..=1), "x\n|y\nz"),
            "x\n[y\nz]"
        );
        assert_eq!(size("|abcdef", Target::Chars(0..6), "|ab"), "[ab]");
    }
}
