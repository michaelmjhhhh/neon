use std::ops::Range;

use gpui_kit::component::input::{Rope, RopeExt as _};

use super::Operator;
use super::motion::{Motion, Target, last_row, next_char, prev_char, row};
use super::object::Object;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TargetKind {
    Motion(Motion),
    Object {
        object: Object,
        around: bool,
    },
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Operate {
        operator: Operator,
        target: TargetKind,
    },
    Paste {
        before: bool,
    },
    Replace(char),
    ToggleCase,
    Insert(InsertKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) command: Command,
    pub(crate) count: Option<usize>,
    pub(crate) inserted: Option<Inserted>,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Inserted {
    deleted_before: usize,
    deleted_after: usize,
    text: String,
}

impl Inserted {
    pub(crate) fn between(before: &Rope, after: &Rope, caret: usize) -> Self {
        let caret = before.floor_char_boundary(caret.min(before.len()));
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

fn common_prefix(a: &Rope, b: &Rope) -> usize {
    common_run(
        a.chunks().map(str::as_bytes),
        b.chunks().map(str::as_bytes),
        false,
    )
}

fn common_suffix(a: &Rope, b: &Rope) -> usize {
    common_run(backward_chunks(a), backward_chunks(b), true)
}

fn backward_chunks(rope: &Rope) -> impl Iterator<Item = &[u8]> {
    let mut chunks = rope.chunks_at(rope.len()).0;
    std::iter::from_fn(move || chunks.prev()).map(str::as_bytes)
}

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
        assert_eq!(replayed("abc|d", "aZd", "wxy|z"), "wZ|z");
        assert_eq!(replayed("a|bcd", "a!d", "|wxyz"), "!|yz");
        assert_eq!(replayed("aa|", "aaa", "|"), "a|");
        assert_eq!(replayed("中|文", "中ab文", "x|y"), "xab|y");
        assert_eq!(replayed("a|b", "ab", "x|y"), "x|y");
        assert_eq!(replayed("- a|", "- a\n- b", "- c|"), "- c\n- b|");
    }

    #[test]
    fn chunks_compare_across_their_boundaries() {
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
