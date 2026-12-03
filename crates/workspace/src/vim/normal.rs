//! Normal mode's commands, after Zed's `vim::normal`: what an operator does
//! to the text a motion picked, pasting, and where the insert commands put
//! the caret. Each returns the change to make; the editor pane makes it.

use std::ops::Range;

use gpui_kit::component::input::{Rope, RopeExt as _};

use super::Operator;
use super::motion::{
    Target, clamp, ends_with_newline, first_non_blank, indent, last_row, next_char, prev_char, row,
};

/// What a command does: replace `edit.0` with `edit.1`, put the caret at
/// `cursor` in the changed text, put `yank` on the clipboard (with whether
/// it is whole lines), and switch to Insert mode with `insert`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub(crate) edit: Option<(Range<usize>, String)>,
    pub(crate) cursor: usize,
    pub(crate) yank: Option<(String, bool)>,
    pub(crate) insert: bool,
}

fn apply(text: &Rope, range: Range<usize>, insert: &str) -> Rope {
    let mut text = text.clone();
    text.remove(range.clone());
    text.insert(range.start, insert);
    text
}

/// Whole lines `rows`, each ending in a newline, as `yy` copies them.
fn lines_text(text: &Rope, first: usize, last: usize) -> String {
    let mut lines = text.slice_lines(first..last + 1).to_string();
    lines.push('\n');
    lines
}

/// `operator` applied to `target`, the caret at `caret` before it.
pub(crate) fn operate(text: &Rope, caret: usize, target: Target, operator: Operator) -> Outcome {
    match target {
        Target::Lines(rows) => {
            let (first, last) = (*rows.start(), *rows.end());
            let yank = Some((lines_text(text, first, last), true));
            match operator {
                Operator::Yank => Outcome {
                    // `yk` goes up to the first line; `yj` stays.
                    cursor: if row(text, caret) == first {
                        caret
                    } else {
                        first_non_blank(text, first)
                    },
                    yank,
                    ..Outcome::default()
                },
                Operator::Delete => {
                    let (range, caret_row) = delete_lines_range(text, first, last);
                    let changed = apply(text, range.clone(), "");
                    Outcome {
                        edit: Some((range, String::new())),
                        cursor: first_non_blank(&changed, caret_row),
                        yank,
                        insert: false,
                    }
                }
                Operator::Change => {
                    // The lines' text goes; their indent stays, to type after.
                    let indent = indent(text, first);
                    let start = text.line_start_offset(first);
                    Outcome {
                        edit: Some((start..text.line_end_offset(last), indent.clone())),
                        cursor: start + indent.len(),
                        yank,
                        insert: true,
                    }
                }
            }
        }
        Target::Chars(range) => {
            let yank = (!range.is_empty()).then(|| (text.slice(range.clone()).to_string(), false));
            match operator {
                Operator::Yank => Outcome {
                    cursor: range.start,
                    yank,
                    ..Outcome::default()
                },
                Operator::Delete if range.is_empty() => Outcome {
                    cursor: clamp(text, caret),
                    ..Outcome::default()
                },
                Operator::Delete => {
                    let changed = apply(text, range.clone(), "");
                    Outcome {
                        cursor: clamp(&changed, range.start),
                        edit: Some((range, String::new())),
                        yank,
                        insert: false,
                    }
                }
                Operator::Change => Outcome {
                    cursor: range.start,
                    edit: (!range.is_empty()).then(|| (range, String::new())),
                    yank,
                    insert: true,
                },
            }
        }
    }
}

/// The text deleting lines `first..=last` removes, and the line the caret
/// goes to after.
fn delete_lines_range(text: &Rope, first: usize, last: usize) -> (Range<usize>, usize) {
    if last < last_row(text) {
        (
            text.line_start_offset(first)..text.line_start_offset(last + 1),
            first,
        )
    } else if ends_with_newline(text) {
        // The line above keeps its newline, which now ends the text.
        (
            text.line_start_offset(first)..text.len(),
            first.saturating_sub(1),
        )
    } else if first > 0 {
        // The last lines, with the newline that ended the line above.
        (text.line_end_offset(first - 1)..text.len(), first - 1)
    } else {
        (0..text.len(), 0)
    }
}

/// `p` and `P`: paste `times` copies after or before the caret's
/// character, or below or above its line for whole lines.
pub(crate) fn paste(
    text: &Rope,
    caret: usize,
    content: &str,
    linewise: bool,
    before: bool,
    times: usize,
) -> Option<Outcome> {
    if content.is_empty() {
        return None;
    }
    let content = content.repeat(times);
    let caret_row = row(text, caret);
    let (at, insert, cursor) = if linewise {
        let lines = content.strip_suffix('\n').unwrap_or(&content);
        let (at, insert, row) = if before {
            (
                text.line_start_offset(caret_row),
                format!("{lines}\n"),
                caret_row,
            )
        } else {
            (
                text.line_end_offset(caret_row),
                format!("\n{lines}"),
                caret_row + 1,
            )
        };
        let changed = apply(text, at..at, &insert);
        (at, insert, first_non_blank(&changed, row))
    } else {
        let at = if before {
            clamp(text, caret)
        } else {
            insert_after(text, caret)
        };
        let changed = apply(text, at..at, &content);
        let cursor = prev_char(&changed, at + content.len());
        (at, content, cursor)
    };
    Some(Outcome {
        edit: Some((at..at, insert)),
        cursor,
        ..Outcome::default()
    })
}

/// `i`: before the caret's character.
pub(crate) fn insert_before(text: &Rope, caret: usize) -> usize {
    clamp(text, caret)
}

/// `a`: after the caret's character.
pub(crate) fn insert_after(text: &Rope, caret: usize) -> usize {
    let caret = clamp(text, caret);
    if caret >= text.line_end_offset(row(text, caret)) {
        caret
    } else {
        next_char(text, caret)
    }
}

/// `I`: before the line's first non-blank character.
pub(crate) fn insert_first_non_whitespace(text: &Rope, caret: usize) -> usize {
    let row = row(text, caret);
    text.line_start_offset(row) + indent(text, row).len()
}

/// `A`: at the end of the line.
pub(crate) fn insert_end_of_line(text: &Rope, caret: usize) -> usize {
    text.line_end_offset(row(text, caret))
}

/// `o` and `O`: a new line below or above the caret's, indented as it is,
/// with the caret on it.
pub(crate) fn insert_line(text: &Rope, caret: usize, above: bool) -> Outcome {
    let row = row(text, caret);
    let indent = indent(text, row);
    let (at, insert, cursor) = if above {
        let at = text.line_start_offset(row);
        (at, format!("{indent}\n"), at + indent.len())
    } else {
        let at = text.line_end_offset(row);
        (at, format!("\n{indent}"), at + 1 + indent.len())
    };
    Outcome {
        edit: Some((at..at, insert)),
        cursor,
        insert: true,
        ..Outcome::default()
    }
}

/// Esc in Insert mode: back onto the character before the caret, as Vim
/// does, unless the caret starts the line.
pub(crate) fn normal_before(text: &Rope, caret: usize) -> usize {
    if caret > text.line_start_offset(row(text, caret)) {
        prev_char(text, caret)
    } else {
        caret
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vim::motion::Motion;
    use crate::vim::test::{at, mark};

    /// The text and caret after `operator` then `motion`, and what it put
    /// on the clipboard.
    fn op(
        marked: &str,
        operator: Operator,
        motion: Motion,
        times: Option<usize>,
    ) -> (String, Option<(String, bool)>, bool) {
        let (text, caret) = at(marked);
        let Some(target) = motion.range(&text, caret, None, times, operator) else {
            return (marked.to_string(), None, false);
        };
        let outcome = operate(&text, caret, target, operator);
        (show(&text, &outcome), outcome.yank, outcome.insert)
    }

    fn show(text: &Rope, outcome: &Outcome) -> String {
        let changed = match &outcome.edit {
            Some((range, insert)) => apply(text, range.clone(), insert),
            None => text.clone(),
        };
        mark(&changed, outcome.cursor)
    }

    fn yanked(text: &str, linewise: bool) -> Option<(String, bool)> {
        Some((text.to_string(), linewise))
    }

    const W: Motion = Motion::NextWordStart {
        ignore_punctuation: false,
    };

    #[test]
    fn x_and_capital_x_delete_characters_on_the_line() {
        let x = |marked, times| op(marked, Operator::Delete, Motion::Right, times).0;
        assert_eq!(x("a|bc", None), "a|c");
        assert_eq!(x("ab|c\nd", None), "a|b\nd");
        assert_eq!(x("a|bcd\ne", Some(9)), "|a\ne");
        assert_eq!(x("x\n|\ny", None), "x\n|\ny");
        assert_eq!(x("|中文", None), "|文");
        let capital_x = op("ab|c", Operator::Delete, Motion::Left, Some(5));
        assert_eq!(capital_x, ("|c".into(), yanked("ab", false), false));
    }

    #[test]
    fn dd_deletes_whole_lines() {
        let dd = |marked, times| {
            let (text, yank, _) = op(marked, Operator::Delete, Motion::CurrentLine, times);
            (text, yank.unwrap().0)
        };
        assert_eq!(dd("a\nb|b\n  c", None), ("a\n  |c".into(), "bb\n".into()));
        assert_eq!(dd("a\nb\nc|c", None), ("a\n|b".into(), "cc\n".into()));
        assert_eq!(dd("a|a\nb\nc", Some(2)), ("|c".into(), "aa\nb\n".into()));
        assert_eq!(dd("a\nb|b", Some(9)), ("|a".into(), "bb\n".into()));
        assert_eq!(dd("o|nly", None), ("|".into(), "only\n".into()));
        // A final newline stays, as the line above now ends the text.
        assert_eq!(dd("a\n\nl|ast\n", None), ("a\n|\n".into(), "last\n".into()));
        assert_eq!(dd("o|nly\n", None), ("|".into(), "only\n".into()));
    }

    #[test]
    fn d_with_motions() {
        let d = |marked, motion| op(marked, Operator::Delete, motion, None).0;
        assert_eq!(d("|foo bar", W), "|bar");
        assert_eq!(d("foo |bar\nbaz", W), "foo| \nbaz");
        assert_eq!(d("a|bc\nd", Motion::EndOfLine), "|a\nd");
        assert_eq!(d("ab|c", Motion::StartOfLine), "|c");
        assert_eq!(d("a\nb|b\nc\nd", Motion::Down), "a\n|d");
        assert_eq!(d("a\nb|b\nc", Motion::EndOfDocument), "|a");
    }

    #[test]
    fn c_changes_and_types() {
        let c = |marked, motion| op(marked, Operator::Change, motion, None);
        assert_eq!(
            c("|foo bar", W),
            ("| bar".into(), yanked("foo", false), true)
        );
        assert_eq!(
            c("a|bc", Motion::EndOfLine),
            ("a|".into(), yanked("bc", false), true)
        );
        // `cc` keeps the indent.
        assert_eq!(
            c("x\n  a|b\ny", Motion::CurrentLine),
            ("x\n  |\ny".into(), yanked("  ab\n", true), true)
        );
        // `cl` on an empty line just types.
        assert_eq!(c("x\n|\ny", Motion::Right), ("x\n|\ny".into(), None, true));
    }

    #[test]
    fn y_copies_and_leaves_the_text() {
        let y = |marked, motion| op(marked, Operator::Yank, motion, None);
        assert_eq!(
            y("a\nb|b\nc", Motion::CurrentLine),
            ("a\nb|b\nc".into(), yanked("bb\n", true), false)
        );
        assert_eq!(
            y(
                "foo b|ar",
                Motion::PreviousWordStart {
                    ignore_punctuation: false
                }
            ),
            ("foo |bar".into(), yanked("b", false), false)
        );
        assert_eq!(
            y("  a\nb|b", Motion::Up),
            ("  |a\nbb".into(), yanked("  a\nbb\n", true), false)
        );
    }

    #[test]
    fn p_pastes_characters_after_and_capital_p_before() {
        let (text, caret) = at("a|bc");
        let p = |content, linewise, before, times| {
            show(
                &text,
                &paste(&text, caret, content, linewise, before, times).unwrap(),
            )
        };
        assert_eq!(p("XY", false, false, 1), "abX|Yc");
        assert_eq!(p("XY", false, true, 1), "aX|Ybc");
        assert_eq!(p("-", false, false, 3), "ab--|-c");
        let (text, caret) = at("x\n|\ny");
        assert_eq!(
            show(&text, &paste(&text, caret, "Z", false, false, 1).unwrap()),
            "x\n|Z\ny"
        );
        assert!(paste(&text, caret, "", false, false, 1).is_none());
    }

    #[test]
    fn p_pastes_lines_below_and_capital_p_above() {
        let p = |marked, before| {
            let (text, caret) = at(marked);
            show(
                &text,
                &paste(&text, caret, "  new\n", true, before, 1).unwrap(),
            )
        };
        assert_eq!(p("a|a\nb", false), "aa\n  |new\nb");
        assert_eq!(p("a\nb|b", false), "a\nbb\n  |new");
        assert_eq!(p("a\nb|b", true), "a\n  |new\nbb");
        let (text, caret) = at("|a");
        assert_eq!(
            show(&text, &paste(&text, caret, "x\n", true, false, 2).unwrap()),
            "a\n|x\nx"
        );
    }

    #[test]
    fn insert_positions() {
        let place = |marked, f: fn(&Rope, usize) -> usize| {
            let (text, caret) = at(marked);
            mark(&text, f(&text, caret))
        };
        assert_eq!(place("abc|", insert_before), "ab|c");
        assert_eq!(place("a|bc", insert_after), "ab|c");
        assert_eq!(place("abc|\nd", insert_after), "abc|\nd");
        assert_eq!(place("x\n|\ny", insert_after), "x\n|\ny");
        assert_eq!(place("  ab|c", insert_first_non_whitespace), "  |abc");
        assert_eq!(place("a|bc\nd", insert_end_of_line), "abc|\nd");
        assert_eq!(place("ab|c", normal_before), "a|bc");
        assert_eq!(place("ab\n|c", normal_before), "ab\n|c");
    }

    #[test]
    fn o_opens_indented_lines() {
        let o = |marked, above| {
            let (text, caret) = at(marked);
            show(&text, &insert_line(&text, caret, above))
        };
        assert_eq!(o("  a|b\nc", false), "  ab\n  |\nc");
        assert_eq!(o("x\n  a|b", true), "x\n  |\n  ab");
        assert_eq!(o("a|b", false), "ab\n|");
    }
}
