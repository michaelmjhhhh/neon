//! Normal mode's commands, after Zed's `vim::normal`: what an operator does
//! to the text a motion picked, pasting, and where the insert commands put
//! the caret. Each returns the change to make; the editor pane makes it.

use std::ops::Range;

use gpui_kit::component::input::{Rope, RopeExt as _};

use super::Operator;
use super::motion::{
    Goal, Target, at_goal, clamp, column, first_non_blank, indent, last_row, next_char, prev_char,
    row,
};
use crate::list_continuation;

/// What a command does: replace `edit.0` with `edit.1`, put the caret at
/// `cursor` in the changed text, put `yank` on the clipboard (whole lines
/// end in a newline), and switch to Insert mode with `insert`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub(crate) edit: Option<(Range<usize>, String)>,
    pub(crate) cursor: usize,
    pub(crate) yank: Option<String>,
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
    match operator {
        Operator::Indent | Operator::Outdent => {
            return shift_lines(text, &target, operator == Operator::Outdent, 1);
        }
        Operator::Lowercase | Operator::Uppercase | Operator::OppositeCase => {
            return convert_case(text, caret, target, operator);
        }
        Operator::Join | Operator::JoinNoSpace => {
            let (first, last) = target.rows(text);
            return join_lines(text, caret, first, last, operator == Operator::Join);
        }
        Operator::Delete | Operator::Change | Operator::Yank => {}
    }
    match target {
        Target::Lines(rows) => {
            let (first, last) = (*rows.start(), *rows.end());
            let yank = Some(lines_text(text, first, last));
            match operator {
                Operator::Yank
                | Operator::Indent
                | Operator::Outdent
                | Operator::Lowercase
                | Operator::Uppercase
                | Operator::OppositeCase
                | Operator::Join
                | Operator::JoinNoSpace => Outcome {
                    // `yk` goes up to the first line, keeping the column;
                    // `yj` stays.
                    cursor: if row(text, caret) == first {
                        caret
                    } else {
                        at_goal(text, first, Goal::Column(column(text, caret)))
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
            let yank = (!range.is_empty()).then(|| text.slice(range.clone()).to_string());
            match operator {
                Operator::Yank
                | Operator::Indent
                | Operator::Outdent
                | Operator::Lowercase
                | Operator::Uppercase
                | Operator::OppositeCase
                | Operator::Join
                | Operator::JoinNoSpace => Outcome {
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

/// The indent `>` adds, as Tab adds on a list item.
const SHIFT: &str = "  ";

/// `>` and `<`: indent the target's lines by `levels`, as `3>` in Visual
/// mode does, or take as many away, leaving blank lines alone, with the
/// caret on the first one's text.
pub(crate) fn shift_lines(text: &Rope, target: &Target, outdent: bool, levels: usize) -> Outcome {
    let (first, last) = target.rows(text);
    let start = text.line_start_offset(first);
    let end = text.line_end_offset(last);
    let lines: Vec<String> = text
        .slice(start..end)
        .to_string()
        .split('\n')
        .map(|line| (0..levels.max(1)).fold(line.to_string(), |line, _| shift_line(&line, outdent)))
        .collect();
    let changed = lines.join("\n");
    let after = apply(text, start..end, &changed);
    Outcome {
        cursor: first_non_blank(&after, first),
        edit: Some((start..end, changed)),
        ..Outcome::default()
    }
}

/// `line` indented one level more, or one less.
fn shift_line(line: &str, outdent: bool) -> String {
    if outdent {
        let strip = if line.starts_with('\t') {
            1
        } else {
            line.len() - line.trim_start_matches(' ').len()
        };
        line[strip.min(SHIFT.len())..].to_string()
    } else if line.trim().is_empty() {
        line.to_string()
    } else {
        format!("{SHIFT}{line}")
    }
}

/// Insert mode's Ctrl-T and Ctrl-D: indent the caret's line one level more
/// or less, the caret staying with the text it was in.
pub(crate) fn shift_line_keeping_caret(text: &Rope, caret: usize, outdent: bool) -> Outcome {
    let row = row(text, caret);
    let start = text.line_start_offset(row);
    let end = text.line_end_offset(row);
    let line = text.slice(start..end).to_string();
    let changed = shift_line(&line, outdent);
    let delta = changed.len() as isize - line.len() as isize;
    let cursor = (caret as isize + delta).max(start as isize) as usize;
    Outcome {
        edit: (changed != line).then_some((start..end, changed)),
        cursor,
        ..Outcome::default()
    }
}

fn opposite_case(ch: char) -> String {
    if ch.is_lowercase() {
        ch.to_uppercase().collect()
    } else if ch.is_uppercase() {
        ch.to_lowercase().collect()
    } else {
        ch.to_string()
    }
}

fn case_converted(text: &str, operator: Operator) -> String {
    match operator {
        Operator::Lowercase => text.to_lowercase(),
        Operator::Uppercase => text.to_uppercase(),
        _ => text.chars().map(opposite_case).collect(),
    }
}

/// `gu`, `gU` and `g~`, with the caret at the start of the text changed,
/// or where it was for whole lines.
fn convert_case(text: &Rope, caret: usize, target: Target, operator: Operator) -> Outcome {
    let (range, cursor) = match target {
        Target::Chars(range) => (range.clone(), range.start),
        Target::Lines(rows) => (
            text.line_start_offset(*rows.start())..text.line_end_offset(*rows.end()),
            clamp(text, caret),
        ),
    };
    let original = text.slice(range.clone()).to_string();
    let changed = case_converted(&original, operator);
    let after = apply(text, range.clone(), &changed);
    Outcome {
        cursor: clamp(&after, cursor.min(after.len())),
        edit: (changed != original).then_some((range, changed)),
        ..Outcome::default()
    }
}

/// `~`: switch the case of `times` characters from the caret and move past
/// them, staying on the line.
pub(crate) fn toggle_case_forward(text: &Rope, caret: usize, times: usize) -> Option<Outcome> {
    let caret = clamp(text, caret);
    let line_end = text.line_end_offset(row(text, caret));
    if caret >= line_end {
        return None;
    }
    let mut end = caret;
    for _ in 0..times {
        if end >= line_end {
            break;
        }
        end = next_char(text, end);
    }
    let changed: String = text.slice(caret..end).chars().map(opposite_case).collect();
    let after = apply(text, caret..end, &changed);
    Some(Outcome {
        cursor: clamp(&after, caret + changed.len()),
        edit: Some((caret..end, changed)),
        ..Outcome::default()
    })
}

/// `r`: put `ch` in place of `times` characters from the caret, with the
/// caret on the last. Nothing when the line has fewer left. As in Vim and
/// Zed, `r` then Enter puts one line break in place of them all.
pub(crate) fn replace_chars(text: &Rope, caret: usize, ch: char, times: usize) -> Option<Outcome> {
    let caret = clamp(text, caret);
    let line_end = text.line_end_offset(row(text, caret));
    let mut end = caret;
    for _ in 0..times {
        if end >= line_end {
            return None;
        }
        end = next_char(text, end);
    }
    if ch == '\n' {
        return Some(Outcome {
            edit: Some((caret..end, "\n".into())),
            cursor: caret + 1,
            ..Outcome::default()
        });
    }
    let changed = ch.to_string().repeat(times);
    let last = caret + changed.len() - ch.len_utf8();
    Some(Outcome {
        edit: Some((caret..end, changed)),
        cursor: last,
        ..Outcome::default()
    })
}

/// `r` in Visual mode: `ch` in place of every character of the selection
/// but its line breaks.
pub(crate) fn replace_selection(text: &Rope, target: Target, ch: char) -> Outcome {
    let range = target.offsets(text);
    let changed: String = text
        .slice(range.clone())
        .chars()
        .map(|c| if c == '\n' { '\n' } else { ch })
        .collect();
    Outcome {
        cursor: range.start,
        edit: Some((range, changed)),
        ..Outcome::default()
    }
}

/// `J` and `gJ`: join lines `first..=last` into one, or with the next line
/// when that is just one. `J` drops the joined lines' indent and puts a
/// space between, and in Markdown, the next list item's marker and a
/// quote's `>`, so `- a` and `- b` join into `- a b`.
fn join_lines(text: &Rope, caret: usize, first: usize, last: usize, spaces: bool) -> Outcome {
    let last = last.max(first + 1);
    if last > last_row(text) {
        return Outcome {
            cursor: clamp(text, caret),
            ..Outcome::default()
        };
    }
    let start = text.line_start_offset(first);
    let end = text.line_end_offset(last);
    let line = |row| {
        text.slice(text.line_start_offset(row)..text.line_end_offset(row))
            .to_string()
    };
    let head = line(first);
    let in_list = list_continuation::prefix_len(&head).is_some();
    let in_quote = head.trim_start().starts_with('>');
    let mut joined = head;
    let mut cursor = 0;
    for row in first + 1..=last {
        let next = line(row);
        if !spaces {
            cursor = joined.len();
            joined.push_str(&next);
            continue;
        }
        let mut next = next.trim_start_matches([' ', '\t']);
        if in_quote && let Some(rest) = next.strip_prefix('>') {
            next = rest.strip_prefix(' ').unwrap_or(rest);
        }
        if in_list && let Some(prefix) = list_continuation::prefix_len(next) {
            next = &next[prefix..];
        }
        cursor = joined.len();
        if !next.is_empty() && !joined.ends_with([' ', '\t']) && !next.starts_with(')') {
            joined.push(' ');
        }
        joined.push_str(next);
    }
    let after = apply(text, start..end, &joined);
    Outcome {
        cursor: clamp(&after, start + cursor),
        edit: Some((start..end, joined)),
        ..Outcome::default()
    }
}

/// `p` and `P` in Visual mode: `content` in place of the selection, which
/// `p` puts on the clipboard. Lines replace lines; lines pasted over
/// characters go on lines of their own.
pub(crate) fn paste_over(text: &Rope, target: Target, content: &str, keep: bool) -> Outcome {
    let content = content.replace("\r\n", "\n");
    let linewise = content.ends_with('\n');
    let lines = content.strip_suffix('\n').unwrap_or(&content);
    let (range, insert, yank) = match &target {
        Target::Lines(rows) => {
            let range = text.line_start_offset(*rows.start())..text.line_end_offset(*rows.end());
            let yank = format!("{}\n", text.slice(range.clone()));
            (range, lines.to_string(), yank)
        }
        Target::Chars(range) => {
            let insert = if linewise {
                format!("\n{lines}\n")
            } else {
                content.clone()
            };
            (range.clone(), insert, text.slice(range.clone()).to_string())
        }
    };
    // On the last character pasted, or the first of pasted lines.
    let cursor = if linewise {
        range.start + usize::from(matches!(target, Target::Chars(_)))
    } else {
        let after = apply(text, range.clone(), &insert);
        prev_char(&after, range.start + insert.len()).max(range.start)
    };
    Outcome {
        edit: Some((range, insert)),
        cursor,
        yank: (!keep).then_some(yank),
        insert: false,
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
    } else if first > 0 {
        // The last lines, with the newline that ended the line above.
        (text.line_end_offset(first - 1)..text.len(), first - 1)
    } else {
        (0..text.len(), 0)
    }
}

/// `p` and `P`: paste `times` copies after or before the caret's
/// character. As in Zed, text that ends in a newline is whole lines, which
/// go below or above the caret's line.
pub(crate) fn paste(
    text: &Rope,
    caret: usize,
    content: &str,
    before: bool,
    times: usize,
) -> Option<Outcome> {
    if content.is_empty() {
        return None;
    }
    let content = content.replace("\r\n", "\n").repeat(times);
    let linewise = content.ends_with('\n');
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
        // On the last character pasted, or the first of several lines.
        let cursor = if content.contains('\n') {
            at
        } else {
            prev_char(&apply(text, at..at, &content), at + content.len())
        };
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
    // Below a list item, the next item starts, as Enter at its end does.
    let line_end = text.line_end_offset(row);
    if !above
        && let Some((range, insert)) = list_continuation::on_enter(text, line_end)
        && range.is_empty()
    {
        return Outcome {
            cursor: range.start + insert.len(),
            edit: Some((range, insert)),
            insert: true,
            ..Outcome::default()
        };
    }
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
    ) -> (String, Option<String>, bool) {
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

    fn yanked(text: &str) -> Option<String> {
        Some(text.to_string())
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
        assert_eq!(capital_x, ("|c".into(), yanked("ab"), false));
    }

    #[test]
    fn dd_deletes_whole_lines() {
        let dd = |marked, times| {
            let (text, yank, _) = op(marked, Operator::Delete, Motion::CurrentLine, times);
            (text, yank.unwrap())
        };
        assert_eq!(dd("a\nb|b\n  c", None), ("a\n  |c".into(), "bb\n".into()));
        assert_eq!(dd("a\nb\nc|c", None), ("a\n|b".into(), "cc\n".into()));
        assert_eq!(dd("a|a\nb\nc", Some(2)), ("|c".into(), "aa\nb\n".into()));
        assert_eq!(dd("a\nb|b", Some(9)), ("|a".into(), "bb\n".into()));
        assert_eq!(dd("o|nly", None), ("|".into(), "only\n".into()));
        // The empty line after a final newline is a line, as in Zed.
        assert_eq!(dd("a\n\nl|ast\n", None), ("a\n\n|".into(), "last\n".into()));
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
        // The last word: to the end of the text, or of its line.
        assert_eq!(d("foo |bar", W), "foo| ");
        assert_eq!(d("foo |bar\nbaz", W), "foo| \nbaz");
        assert_eq!(d("foo |bar\n", W), "foo| \n");
    }

    #[test]
    fn c_changes_and_types() {
        let c = |marked, motion| op(marked, Operator::Change, motion, None);
        assert_eq!(c("|foo bar", W), ("| bar".into(), yanked("foo"), true));
        assert_eq!(
            c("a|bc", Motion::EndOfLine),
            ("a|".into(), yanked("bc"), true)
        );
        // `cc` keeps the indent.
        assert_eq!(
            c("x\n  a|b\ny", Motion::CurrentLine),
            ("x\n  |\ny".into(), yanked("  ab\n"), true)
        );
        // `cl` on an empty line just types.
        assert_eq!(c("x\n|\ny", Motion::Right), ("x\n|\ny".into(), None, true));
    }

    #[test]
    fn y_copies_and_leaves_the_text() {
        let y = |marked, motion| op(marked, Operator::Yank, motion, None);
        assert_eq!(
            y("a\nb|b\nc", Motion::CurrentLine),
            ("a\nb|b\nc".into(), yanked("bb\n"), false)
        );
        assert_eq!(
            y(
                "foo b|ar",
                Motion::PreviousWordStart {
                    ignore_punctuation: false
                }
            ),
            ("foo |bar".into(), yanked("b"), false)
        );
        assert_eq!(
            y("  a\nb|b", Motion::Up),
            (" | a\nbb".into(), yanked("  a\nbb\n"), false)
        );
    }

    #[test]
    fn p_pastes_characters_after_and_capital_p_before() {
        let (text, caret) = at("a|bc");
        let p = |content, before, times| {
            show(&text, &paste(&text, caret, content, before, times).unwrap())
        };
        assert_eq!(p("XY", false, 1), "abX|Yc");
        assert_eq!(p("XY", true, 1), "aX|Ybc");
        assert_eq!(p("-", false, 3), "ab--|-c");
        let (text, caret) = at("x\n|\ny");
        assert_eq!(
            show(&text, &paste(&text, caret, "Z", false, 1).unwrap()),
            "x\n|Z\ny"
        );
        assert!(paste(&text, caret, "", false, 1).is_none());
    }

    #[test]
    fn p_pastes_lines_below_and_capital_p_above() {
        let p = |marked, before| {
            let (text, caret) = at(marked);
            show(&text, &paste(&text, caret, "  new\n", before, 1).unwrap())
        };
        assert_eq!(p("a|a\nb", false), "aa\n  |new\nb");
        assert_eq!(p("a\nb|b", false), "a\nbb\n  |new");
        assert_eq!(p("a\nb|b", true), "a\n  |new\nbb");
        let (text, caret) = at("|a");
        assert_eq!(
            show(&text, &paste(&text, caret, "x\n", false, 2).unwrap()),
            "a\n|x\nx"
        );
    }

    #[test]
    fn paste_follows_zed_for_lines_and_line_endings() {
        let p = |marked, content, before| {
            let (text, caret) = at(marked);
            show(&text, &paste(&text, caret, content, before, 1).unwrap())
        };
        // Several lines of characters: the caret goes to the first one.
        assert_eq!(p("a|bc", "X\nY", false), "ab|X\nYc");
        assert_eq!(p("a|bc", "X\nY", true), "a|X\nYbc");
        // Text from another app that ends in a newline pastes as lines.
        assert_eq!(p("a|a\nb", "new\r\n", false), "aa\n|new\nb");
    }

    #[test]
    fn o_below_a_list_item_starts_the_next_item() {
        let o = |marked, above| {
            let (text, caret) = at(marked);
            show(&text, &insert_line(&text, caret, above))
        };
        assert_eq!(o("- a|b\nc", false), "- ab\n- |\nc");
        assert_eq!(o("1. a|b", false), "1. ab\n2. |");
        assert_eq!(o("- [x] d|one", false), "- [x] done\n- [ ] |");
        // An empty item, or above one, opens a plain line.
        assert_eq!(o("-| ", false), "- \n|");
        assert_eq!(o("- a|b", true), "|\n- ab");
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

    #[test]
    fn indent_and_outdent_whole_lines() {
        let shift = |marked, operator, motion| op(marked, operator, motion, None).0;
        assert_eq!(
            shift("a|b\nc", Operator::Indent, Motion::CurrentLine),
            "  |ab\nc"
        );
        assert_eq!(
            shift("- a|\n\n- b", Operator::Indent, Motion::EndOfDocument),
            "  |- a\n\n  - b"
        );
        assert_eq!(
            shift("    a|b", Operator::Outdent, Motion::CurrentLine),
            "  |ab"
        );
        assert_eq!(shift(" a|b", Operator::Outdent, Motion::CurrentLine), "|ab");
        assert_eq!(
            shift("\ta|b", Operator::Outdent, Motion::CurrentLine),
            "|ab"
        );
        // A motion within a line indents the line.
        assert_eq!(shift("a|b c", Operator::Indent, W), "  |ab c");
        // `2>` in Visual mode: two levels.
        let (text, _) = at("|a\n\nb");
        let twice = shift_lines(&text, &Target::Lines(0..=2), false, 2);
        assert_eq!(show(&text, &twice), "    |a\n\n    b");
        let back = shift_lines(&Rope::from("     a"), &Target::Lines(0..=0), true, 2);
        assert_eq!(show(&Rope::from("     a"), &back), " |a");
    }

    #[test]
    fn insert_mode_shifts_keep_the_caret_in_its_text() {
        let shift = |marked, outdent| {
            let (text, caret) = at(marked);
            show(&text, &shift_line_keeping_caret(&text, caret, outdent))
        };
        assert_eq!(shift("- a|b", false), "  - a|b");
        assert_eq!(shift("  - a|b", true), "- a|b");
        assert_eq!(shift(" |ab", true), "|ab");
        assert_eq!(shift("|ab", true), "|ab");
    }

    #[test]
    fn case_operators() {
        let case = |marked, operator, motion| op(marked, operator, motion, None).0;
        assert_eq!(case("|Foo bar", Operator::Uppercase, W), "|FOO bar");
        assert_eq!(case("|FoO bar", Operator::Lowercase, W), "|foo bar");
        assert_eq!(case("|FoO bar", Operator::OppositeCase, W), "|fOo bar");
        assert_eq!(
            case("ab|c\nd", Operator::Uppercase, Motion::CurrentLine),
            "AB|C\nd"
        );
        assert_eq!(
            case("|straße", Operator::Uppercase, Motion::EndOfLine),
            "|STRASSE"
        );
    }

    #[test]
    fn tilde_switches_case_and_moves_on() {
        let tilde = |marked, times| {
            let (text, caret) = at(marked);
            toggle_case_forward(&text, caret, times).map(|outcome| show(&text, &outcome))
        };
        assert_eq!(tilde("|abc", 1).as_deref(), Some("A|bc"));
        assert_eq!(tilde("|abc", 2).as_deref(), Some("AB|c"));
        assert_eq!(tilde("a|bc", 9).as_deref(), Some("aB|C"));
        assert_eq!(tilde("x\n|\ny", 1), None);
    }

    #[test]
    fn r_replaces_characters_under_the_caret() {
        let r = |marked, ch, times| {
            let (text, caret) = at(marked);
            replace_chars(&text, caret, ch, times).map(|outcome| show(&text, &outcome))
        };
        assert_eq!(r("a|bc", 'x', 1).as_deref(), Some("a|xc"));
        assert_eq!(r("|abc", 'x', 2).as_deref(), Some("x|xc"));
        assert_eq!(r("a|bc", 'x', 3), None);
        assert_eq!(r("|ab", '中', 2).as_deref(), Some("中|中"));
        assert_eq!(r("a|bcd", '\n', 2).as_deref(), Some("a\n|d"));
        let (text, _) = at("|ab\ncd");
        assert_eq!(
            show(&text, &replace_selection(&text, Target::Chars(1..4), '-')),
            "a|-\n-d"
        );
    }

    #[test]
    fn j_joins_lines_with_a_space() {
        let j = |marked, times, spaces| {
            let operator = if spaces {
                Operator::Join
            } else {
                Operator::JoinNoSpace
            };
            op(marked, operator, Motion::CurrentLine, times).0
        };
        assert_eq!(j("a|b\n   cd\ne", None, true), "ab| cd\ne");
        assert_eq!(j("a|b\ncd\ne", Some(3), true), "ab cd| e");
        assert_eq!(j("a|b \ncd", None, true), "ab |cd");
        assert_eq!(j("a|b\n\ncd", None, true), "a|b\ncd");
        assert_eq!(j("f(|a\n)", None, true), "f(a|)");
        assert_eq!(j("a|b\n  cd", None, false), "ab|  cd");
        assert_eq!(j("o|nly", None, true), "o|nly");
        // Markdown: the next item's marker and a quote's `>` go.
        assert_eq!(j("- a|\n- b", None, true), "- a| b");
        assert_eq!(j("- [ ] a|\n- [ ] b", None, true), "- [ ] a| b");
        assert_eq!(j("> a|\n> b", None, true), "> a| b");
        assert_eq!(j("a|\n- b", None, true), "a| - b");
    }

    #[test]
    fn visual_paste_replaces_the_selection() {
        let (text, _) = at("|one two\nthree");
        let pasted = |target, content: &str, keep| {
            let outcome = paste_over(&text, target, content, keep);
            (show(&text, &outcome), outcome.yank)
        };
        assert_eq!(
            pasted(Target::Chars(0..3), "1", false),
            ("|1 two\nthree".into(), yanked("one"))
        );
        assert_eq!(
            pasted(Target::Chars(0..3), "1", true),
            ("|1 two\nthree".into(), None)
        );
        assert_eq!(
            pasted(Target::Lines(1..=1), "x\n", false),
            ("one two\n|x".into(), yanked("three\n"))
        );
        assert_eq!(
            pasted(Target::Chars(4..7), "x\n", false),
            ("one \n|x\n\nthree".into(), yanked("two"))
        );
    }
}
