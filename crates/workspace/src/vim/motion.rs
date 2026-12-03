//! Motions, after Zed's `vim::motion`: where a key moves the caret, and the
//! text an operator such as `d` acts on when the key follows it.

use std::ops::{Range, RangeInclusive};

use gpui_kit::component::input::{Rope, RopeExt as _};

use super::Operator;
use super::markdown::Outline;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Motion {
    Left,
    Right,
    WrappingLeft,
    WrappingRight,
    /// Through the text's lines; `gj` and `gk`, through the screen's, are
    /// the editor's own moves.
    Down,
    Up,
    NextWordStart {
        ignore_punctuation: bool,
    },
    NextWordEnd {
        ignore_punctuation: bool,
    },
    PreviousWordStart {
        ignore_punctuation: bool,
    },
    StartOfLine,
    FirstNonWhitespace,
    EndOfLine,
    StartOfDocument,
    EndOfDocument,
    NextLineStart,
    PreviousLineStart,
    /// The second key of `dd`, `cc` and `yy`.
    CurrentLine,
    /// `f` and `t`: to the next `char` on the line, or with `before`, just
    /// before it. `repeat` is for `;`: `t` then passes over a match right
    /// after the caret, where the last `t` left it.
    FindForward {
        before: bool,
        char: char,
        repeat: bool,
    },
    /// `F` and `T`: to the previous `char` on the line, or with `after`,
    /// just after it.
    FindBackward {
        after: bool,
        char: char,
        repeat: bool,
    },
    /// `%`: the bracket matching the one at or after the caret on its line.
    Matching,
    /// `{count}%`: the line that many percent through the text.
    Percentage,
    /// `{` and `}`: the blank line before or after the paragraph.
    StartOfParagraph,
    EndOfParagraph,
    /// `(` and `)`: the start of the sentence, or of the next one.
    SentenceBackward,
    SentenceForward,
    /// `[[` and `]]`: the previous or next Markdown heading.
    PreviousHeading,
    NextHeading,
    /// `H`, `M` and `L`, once the pane has found the line on screen.
    Row(usize),
    /// `n`, `N`, `*` and `#`, once the pane has found the match.
    Offset(usize),
}

/// Where moving up and down aims, kept across moves: a column, or the ends
/// of lines after `$`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Goal {
    Column(usize),
    EndOfLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MotionKind {
    /// Up to the caret's new place, not including it, as `w`.
    Exclusive,
    /// Including the character the caret lands on, as `e`.
    Inclusive,
    /// Whole lines, as `j`.
    Linewise,
}

/// The text an operator acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Chars(Range<usize>),
    Lines(RangeInclusive<usize>),
}

impl Target {
    /// The first and last line the target touches.
    pub(crate) fn rows(&self, text: &Rope) -> (usize, usize) {
        match self {
            Target::Lines(rows) => (*rows.start(), *rows.end()),
            Target::Chars(range) if range.end > range.start => (
                row(text, range.start),
                row(text, prev_char(text, range.end)),
            ),
            Target::Chars(range) => (row(text, range.start), row(text, range.start)),
        }
    }

    /// The text the target covers, whole lines without their last line
    /// break.
    pub(crate) fn offsets(&self, text: &Rope) -> Range<usize> {
        match self {
            Target::Lines(rows) => {
                text.line_start_offset(*rows.start())..text.line_end_offset(*rows.end())
            }
            Target::Chars(range) => range.clone(),
        }
    }
}

impl Motion {
    fn default_kind(self) -> MotionKind {
        match self {
            Motion::Down
            | Motion::Up
            | Motion::StartOfDocument
            | Motion::EndOfDocument
            | Motion::NextLineStart
            | Motion::PreviousLineStart
            | Motion::CurrentLine
            | Motion::Percentage
            | Motion::Row(_) => MotionKind::Linewise,
            Motion::EndOfLine
            | Motion::NextWordEnd { .. }
            | Motion::FindForward { .. }
            | Motion::Matching => MotionKind::Inclusive,
            Motion::Left
            | Motion::Right
            | Motion::WrappingLeft
            | Motion::WrappingRight
            | Motion::NextWordStart { .. }
            | Motion::PreviousWordStart { .. }
            | Motion::StartOfLine
            | Motion::FirstNonWhitespace
            | Motion::FindBackward { .. }
            | Motion::StartOfParagraph
            | Motion::EndOfParagraph
            | Motion::SentenceBackward
            | Motion::SentenceForward
            | Motion::PreviousHeading
            | Motion::NextHeading
            | Motion::Offset(_) => MotionKind::Exclusive,
        }
    }

    /// Where the caret goes from `offset`, and the goal for the next move up
    /// or down. `times` is `None` without a count, which `gg` and `G` tell
    /// apart from 1. `None` when the motion cannot move, as `j` on the last
    /// line.
    pub(crate) fn move_point(
        self,
        text: &Rope,
        offset: usize,
        goal: Option<Goal>,
        times: Option<usize>,
    ) -> Option<(usize, Option<Goal>)> {
        let n = times.unwrap_or(1);
        let offset = clamp(text, offset);
        let row = row(text, offset);
        let last = last_row(text);
        let moved = match self {
            Motion::Left => left(text, offset, n),
            Motion::Right => right(text, offset, n),
            Motion::WrappingLeft => wrapping_left(text, offset, n),
            Motion::WrappingRight => wrapping_right(text, offset, n),
            Motion::Down | Motion::Up => {
                let to = if self == Motion::Down {
                    (row + n).min(last)
                } else {
                    row.saturating_sub(n)
                };
                if to == row {
                    return None;
                }
                let goal = goal.unwrap_or_else(|| Goal::Column(column(text, offset)));
                return Some((at_goal(text, to, goal), Some(goal)));
            }
            Motion::NextWordStart { ignore_punctuation } => {
                next_word_start(text, offset, n, ignore_punctuation)
            }
            Motion::NextWordEnd { ignore_punctuation } => {
                next_word_end(text, offset, n, ignore_punctuation, true)
            }
            Motion::PreviousWordStart { ignore_punctuation } => {
                previous_word_start(text, offset, n, ignore_punctuation)
            }
            Motion::StartOfLine => text.line_start_offset(row),
            Motion::FirstNonWhitespace => first_non_blank(text, row),
            Motion::EndOfLine => {
                let to = (row + n - 1).min(last);
                return Some((at_goal(text, to, Goal::EndOfLine), Some(Goal::EndOfLine)));
            }
            // As in Zed, the caret keeps its column.
            Motion::StartOfDocument | Motion::EndOfDocument => {
                let to = match times {
                    Some(line) => line.saturating_sub(1).min(last),
                    None if self == Motion::EndOfDocument => last,
                    None => 0,
                };
                at_goal(text, to, Goal::Column(column(text, offset)))
            }
            Motion::NextLineStart | Motion::PreviousLineStart => {
                let to = if self == Motion::NextLineStart {
                    (row + n).min(last)
                } else {
                    row.saturating_sub(n)
                };
                if to == row {
                    return None;
                }
                first_non_blank(text, to)
            }
            Motion::CurrentLine => first_non_blank(text, (row + n - 1).min(last)),
            Motion::FindForward {
                before,
                char,
                repeat,
            } => find_forward(text, offset, n, char, before, repeat)?,
            Motion::FindBackward {
                after,
                char,
                repeat,
            } => find_backward(text, offset, n, char, after, repeat)?,
            Motion::Matching => matching(text, offset)?,
            Motion::Percentage => {
                let percent = times?.min(100);
                let lines = last + 1;
                first_non_blank(text, ((percent * lines).div_ceil(100)).saturating_sub(1))
            }
            Motion::StartOfParagraph => start_of_paragraph(text, offset, n),
            Motion::EndOfParagraph => clamp(text, end_of_paragraph(text, offset, n)),
            Motion::SentenceBackward => sentence_backward(text, offset, n),
            Motion::SentenceForward => clamp(text, sentence_forward(text, offset, n)),
            Motion::PreviousHeading => previous_heading(text, offset, n)?,
            Motion::NextHeading => next_heading(text, offset, n)?,
            Motion::Row(to) => first_non_blank(text, to.min(last)),
            Motion::Offset(to) => clamp(text, to),
        };
        Some((moved, None))
    }

    /// The text `operator` acts on when this motion follows it from
    /// `caret`, with Vim's special cases as Zed applies them. `None` when
    /// the motion cannot move.
    pub(crate) fn range(
        self,
        text: &Rope,
        caret: usize,
        goal: Option<Goal>,
        times: Option<usize>,
        operator: Operator,
    ) -> Option<Target> {
        let n = times.unwrap_or(1);
        let caret = clamp(text, caret);
        let caret_row = row(text, caret);
        if self == Motion::CurrentLine {
            return Some(Target::Lines(
                caret_row..=(caret_row + n - 1).min(last_row(text)),
            ));
        }
        // "cw" on a word changes to its end, as "ce" does, keeping the
        // blanks after it.
        if let (Operator::Change, Motion::NextWordStart { ignore_punctuation }) = (operator, self)
            && !at_blank(text, caret)
        {
            let end = next_word_end(text, caret, n, ignore_punctuation, false);
            return Some(Target::Chars(caret..inclusive_end(text, end)));
        }
        let target = match self {
            // An operator reaches past the line's last character, so `x`
            // deletes it.
            Motion::Right | Motion::WrappingRight => right_to_line_end(text, caret, n),
            // Past the last word, `dw` takes the rest of the text.
            Motion::NextWordStart { ignore_punctuation } => {
                next_word_start_or_end(text, caret, n, ignore_punctuation)
            }
            // Past the last paragraph or sentence, to the end of the text.
            Motion::EndOfParagraph => end_of_paragraph(text, caret, n),
            Motion::SentenceForward => sentence_forward(text, caret, n),
            Motion::Offset(to) => to.min(text.len()),
            _ => self.move_point(text, caret, goal, times)?.0,
        };
        let (start, mut end) = (caret.min(target), caret.max(target));
        let (start_row, end_row) = (row(text, start), row(text, end));
        match self.default_kind() {
            MotionKind::Linewise => return Some(Target::Lines(start_row..=end_row)),
            MotionKind::Inclusive => end = inclusive_end(text, end),
            MotionKind::Exclusive => {
                if let Motion::NextWordStart { .. } = self {
                    // When the last word moved over ends a line, the
                    // operator stops at the line's end, not the next word.
                    if end_row > start_row {
                        end = text.line_end_offset(start_row);
                        if start == end {
                            return Some(Target::Lines(start_row..=start_row));
                        }
                    }
                } else if end_row > start_row && end == text.line_start_offset(end_row) {
                    // Ending at the start of a later line, the motion ends at
                    // the end of the line before it instead; from the start
                    // of the first line's text, it takes whole lines.
                    let start_column = start - text.line_start_offset(start_row);
                    if start_column <= indent(text, start_row).len() {
                        return Some(Target::Lines(start_row..=end_row - 1));
                    }
                    end = text.line_end_offset(end_row - 1);
                }
            }
        }
        Some(Target::Chars(start..end))
    }
}

pub(crate) fn row(text: &Rope, offset: usize) -> usize {
    text.offset_to_point(offset).row
}

/// The last line. As in Zed, the empty line after a final newline is one.
pub(crate) fn last_row(text: &Rope) -> usize {
    text.lines_len().saturating_sub(1)
}

/// The offset of the character after the one at `offset`.
pub(crate) fn next_char(text: &Rope, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    offset + text.char(offset).len_utf8()
}

/// The offset of the character before `offset`, or 0.
pub(crate) fn prev_char(text: &Rope, offset: usize) -> usize {
    text.char_indices_at(offset).prev().map_or(0, |(ix, _)| ix)
}

/// `offset` in the text and on a character boundary. Offsets Vim keeps,
/// such as a Visual selection's ends, can go stale when the text changes
/// under them, and the rope panics on one inside a character.
pub(crate) fn snap(text: &Rope, offset: usize) -> usize {
    text.floor_char_boundary(offset.min(text.len()))
}

/// The character Normal mode's caret is on: `offset`, or a line's last
/// character for an offset at the end of a line that has one. Zed keeps its
/// editor's caret there; GPUI Kit's editor can place it past the last
/// character, as after a click, so commands start from here.
pub(crate) fn clamp(text: &Rope, offset: usize) -> usize {
    let offset = snap(text, offset);
    let row = row(text, offset);
    let (start, end) = (text.line_start_offset(row), text.line_end_offset(row));
    if offset >= end && end > start {
        prev_char(text, end)
    } else {
        offset
    }
}

/// The text's last character, where moves that run off its end stop.
fn end_of_text(text: &Rope) -> usize {
    clamp(text, text.len())
}

/// One past the character at `offset`, for an inclusive motion, without
/// taking in the newline that ends an empty line.
fn inclusive_end(text: &Rope, offset: usize) -> usize {
    if offset < text.line_end_offset(row(text, offset)) {
        next_char(text, offset)
    } else {
        offset
    }
}

fn at_blank(text: &Rope, offset: usize) -> bool {
    offset >= text.len() || text.char(offset).is_whitespace()
}

/// The spaces and tabs that start `row`.
pub(crate) fn indent(text: &Rope, row: usize) -> String {
    text.slice_line(row)
        .chars()
        .take_while(|ch| matches!(ch, ' ' | '\t'))
        .collect()
}

/// The first character of `row` that is not a space or tab; its last
/// character when it has nothing else.
pub(crate) fn first_non_blank(text: &Rope, row: usize) -> usize {
    clamp(text, text.line_start_offset(row) + indent(text, row).len())
}

/// The caret's column in characters.
pub(crate) fn column(text: &Rope, offset: usize) -> usize {
    let start = text.line_start_offset(row(text, offset));
    text.slice(start..offset).chars().count()
}

/// The character on `row` that `goal` aims at, or the line's last one.
pub(crate) fn at_goal(text: &Rope, row: usize, goal: Goal) -> usize {
    let start = text.line_start_offset(row);
    match goal {
        Goal::EndOfLine => clamp(text, text.line_end_offset(row)),
        Goal::Column(column) => {
            let width: usize = text
                .slice_line(row)
                .chars()
                .take(column)
                .map(char::len_utf8)
                .sum();
            clamp(text, start + width)
        }
    }
}

fn left(text: &Rope, offset: usize, times: usize) -> usize {
    let start = text.line_start_offset(row(text, offset));
    let mut offset = offset;
    for _ in 0..times {
        if offset <= start {
            break;
        }
        offset = prev_char(text, offset);
    }
    offset
}

fn right(text: &Rope, offset: usize, times: usize) -> usize {
    let last = clamp(text, text.line_end_offset(row(text, offset)));
    let mut offset = offset;
    for _ in 0..times {
        if offset >= last {
            break;
        }
        offset = next_char(text, offset);
    }
    offset
}

fn right_to_line_end(text: &Rope, offset: usize, times: usize) -> usize {
    let end = text.line_end_offset(row(text, offset));
    let mut offset = offset;
    for _ in 0..times {
        if offset >= end {
            break;
        }
        offset = next_char(text, offset);
    }
    offset
}

/// Backspace: left, on to the end of the line above at a line's start.
fn wrapping_left(text: &Rope, offset: usize, times: usize) -> usize {
    let mut offset = offset;
    for _ in 0..times {
        if offset == 0 {
            break;
        }
        offset = clamp(text, prev_char(text, offset));
    }
    offset
}

/// Space: right, on to the start of the line below at a line's end.
fn wrapping_right(text: &Rope, offset: usize, times: usize) -> usize {
    let mut offset = offset;
    for _ in 0..times {
        let row = row(text, offset);
        let next = if offset >= clamp(text, text.line_end_offset(row)) {
            if row >= last_row(text) {
                break;
            }
            text.line_start_offset(row + 1)
        } else {
            next_char(text, offset)
        };
        offset = next;
    }
    offset
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Blank,
    Word,
    Punctuation,
}

/// With `ignore_punctuation`, as `W`, any run of non-blank characters is
/// one word; otherwise a word is a run of letters, digits and underscores,
/// or of other non-blank characters.
fn char_class(ch: char, ignore_punctuation: bool) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Blank
    } else if ignore_punctuation || ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punctuation
    }
}

/// Whether the line starting at `offset` is empty, which word moves stop
/// at.
fn is_empty_line_at(text: &Rope, offset: usize) -> bool {
    offset < text.len()
        && text.char(offset) == '\n'
        && (offset == 0 || text.char(prev_char(text, offset)) == '\n')
}

pub(crate) fn next_word_start(
    text: &Rope,
    offset: usize,
    times: usize,
    ignore_punctuation: bool,
) -> usize {
    let start = next_word_start_or_end(text, offset, times, ignore_punctuation);
    if start == text.len() {
        end_of_text(text)
    } else {
        start
    }
}

/// The start of the `times`th next word, or the end of the text when the
/// words run out first, which an operator takes in whole.
fn next_word_start_or_end(
    text: &Rope,
    offset: usize,
    times: usize,
    ignore_punctuation: bool,
) -> usize {
    let mut offset = offset;
    for _ in 0..times {
        offset = next_word_start_once(text, offset, ignore_punctuation);
        if offset == text.len() {
            break;
        }
    }
    offset
}

fn next_word_start_once(text: &Rope, offset: usize, ignore_punctuation: bool) -> usize {
    let mut chars = text.char_indices_at(offset);
    let Some((_, first)) = chars.next() else {
        return text.len();
    };
    let first_class = char_class(first, ignore_punctuation);
    let mut in_word = first_class != CharClass::Blank;
    let mut after_newline = first == '\n';
    for (ix, ch) in chars {
        let class = char_class(ch, ignore_punctuation);
        if in_word {
            if class == first_class {
                continue;
            }
            in_word = false;
        }
        if ch == '\n' {
            if after_newline {
                return ix;
            }
            after_newline = true;
        } else if class == CharClass::Blank {
            after_newline = false;
        } else {
            return ix;
        }
    }
    text.len()
}

/// `e`: the end of the next word. Without `always_advance`, as for `cw`,
/// the first step stays on the end of the word the caret is on.
pub(crate) fn next_word_end(
    text: &Rope,
    offset: usize,
    times: usize,
    ignore_punctuation: bool,
    always_advance: bool,
) -> usize {
    let mut offset = offset;
    for step in 0..times {
        if step == 0 && !always_advance && is_word_end(text, offset, ignore_punctuation) {
            continue;
        }
        offset = next_word_end_once(text, offset, ignore_punctuation);
    }
    offset
}

fn is_word_end(text: &Rope, offset: usize, ignore_punctuation: bool) -> bool {
    if at_blank(text, offset) {
        return false;
    }
    let class = char_class(text.char(offset), ignore_punctuation);
    let next = next_char(text, offset);
    next >= text.len() || char_class(text.char(next), ignore_punctuation) != class
}

fn next_word_end_once(text: &Rope, offset: usize, ignore_punctuation: bool) -> usize {
    let mut chars = text.char_indices_at(offset);
    chars.next();
    let mut word = None;
    for (ix, ch) in chars.by_ref() {
        let class = char_class(ch, ignore_punctuation);
        if class != CharClass::Blank {
            word = Some((ix, class));
            break;
        }
    }
    let Some((mut end, word_class)) = word else {
        return end_of_text(text);
    };
    for (ix, ch) in chars {
        if char_class(ch, ignore_punctuation) != word_class {
            break;
        }
        end = ix;
    }
    end
}

pub(crate) fn previous_word_start(
    text: &Rope,
    offset: usize,
    times: usize,
    ignore_punctuation: bool,
) -> usize {
    let mut offset = offset;
    for _ in 0..times {
        offset = previous_word_start_once(text, offset, ignore_punctuation);
    }
    offset
}

fn previous_word_start_once(text: &Rope, offset: usize, ignore_punctuation: bool) -> usize {
    let mut chars = text.char_indices_at(offset);
    let mut word = None;
    while let Some((ix, ch)) = chars.prev() {
        let class = char_class(ch, ignore_punctuation);
        if class != CharClass::Blank {
            word = Some((ix, class));
            break;
        }
        if is_empty_line_at(text, ix) {
            return ix;
        }
    }
    let Some((mut start, word_class)) = word else {
        return 0;
    };
    while let Some((ix, ch)) = chars.prev() {
        if char_class(ch, ignore_punctuation) != word_class {
            break;
        }
        start = ix;
    }
    start
}

/// `f` and `t`: the `times`th `ch` after `offset` on its line, or the
/// character before it with `before`. `None` when the line has too few.
fn find_forward(
    text: &Rope,
    offset: usize,
    times: usize,
    ch: char,
    before: bool,
    repeat: bool,
) -> Option<usize> {
    let line_end = text.line_end_offset(row(text, offset));
    let mut from = next_char(text, offset);
    // `;` after `t` would find the match the caret stands before.
    if before && repeat && from < line_end && text.char(from) == ch {
        from = next_char(text, from);
    }
    let mut left = times;
    for (ix, found) in text.char_indices_at(from) {
        if ix >= line_end {
            break;
        }
        if found == ch {
            left -= 1;
            if left == 0 {
                return Some(if before { prev_char(text, ix) } else { ix });
            }
        }
    }
    None
}

/// `F` and `T`: the `times`th `ch` before `offset` on its line, or the
/// character after it with `after`.
fn find_backward(
    text: &Rope,
    offset: usize,
    times: usize,
    ch: char,
    after: bool,
    repeat: bool,
) -> Option<usize> {
    let line_start = text.line_start_offset(row(text, offset));
    let mut from = offset;
    if after && repeat && from > line_start && text.char(prev_char(text, from)) == ch {
        from = prev_char(text, from);
    }
    let mut chars = text.char_indices_at(from);
    let mut left = times;
    while let Some((ix, found)) = chars.prev() {
        if ix < line_start {
            break;
        }
        if found == ch {
            left -= 1;
            if left == 0 {
                return Some(if after { next_char(text, ix) } else { ix });
            }
        }
    }
    None
}

const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// `%`: the bracket matching the first one at or after `offset` on its
/// line, counting nested pairs of the same kind.
fn matching(text: &Rope, offset: usize) -> Option<usize> {
    let line_end = text.line_end_offset(row(text, offset));
    let (ix, ch) = text
        .char_indices_at(offset)
        .take_while(|(ix, _)| *ix < line_end)
        .find(|(_, ch)| {
            BRACKETS
                .iter()
                .any(|(open, close)| ch == open || ch == close)
        })?;
    let &(open, close) = BRACKETS
        .iter()
        .find(|(open, close)| ch == *open || ch == *close)?;
    let mut depth = 0usize;
    if ch == open {
        for (jx, ch) in text.char_indices_at(ix) {
            if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return Some(jx);
                }
            }
        }
    } else {
        let mut chars = text.char_indices_at(next_char(text, ix));
        while let Some((jx, ch)) = chars.prev() {
            if ch == close {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    return Some(jx);
                }
            }
        }
    }
    None
}

/// Whether `row` has nothing but spaces, which ends a paragraph.
pub(crate) fn is_blank_row(text: &Rope, row: usize) -> bool {
    text.slice_line(row).chars().all(char::is_whitespace)
}

/// `{`: the start of the `times`th blank line above the paragraph, as Zed
/// finds it, or the start of the text.
fn start_of_paragraph(text: &Rope, offset: usize, times: usize) -> usize {
    let mut row = row(text, offset);
    for _ in 0..times {
        let mut found_text = false;
        let mut to = 0;
        for r in (0..=row).rev() {
            let blank = is_blank_row(text, r);
            if found_text && blank {
                to = r;
                break;
            }
            found_text |= !blank;
        }
        row = to;
        if row == 0 {
            break;
        }
    }
    text.line_start_offset(row)
}

/// `}`: the start of the `times`th blank line below the paragraph, or the
/// end of the text, past its last character.
fn end_of_paragraph(text: &Rope, offset: usize, times: usize) -> usize {
    let last = last_row(text);
    let mut row = row(text, offset);
    for _ in 0..times {
        let mut found_text = false;
        let mut to = None;
        for r in row..=last {
            let blank = is_blank_row(text, r);
            if found_text && blank {
                to = Some(r);
                break;
            }
            found_text |= !blank;
        }
        match to {
            Some(to) => row = to,
            None => return text.len(),
        }
    }
    text.line_start_offset(row)
}

const SENTENCE_ENDS: [char; 3] = ['.', '!', '?'];
/// Chinese and Japanese full stops end a sentence without a space after.
const WIDE_SENTENCE_ENDS: [char; 3] = ['。', '！', '？'];
/// What may close a sentence after its full stop, as the `)` of `(Yes.)`.
const SENTENCE_CLOSERS: [char; 9] = [')', ']', '"', '\'', '”', '’', '）', '」', '』'];

#[derive(Clone, Copy, PartialEq, Eq)]
enum SentenceState {
    /// The next non-blank character starts a sentence.
    Seek,
    Within,
    /// After `.`, `!` or `?`: a blank next ends the sentence.
    End,
    /// After `。`: anything but a closer starts the next sentence.
    WideEnd,
}

fn sentence_state_after(ch: char) -> SentenceState {
    if SENTENCE_ENDS.contains(&ch) {
        SentenceState::End
    } else if WIDE_SENTENCE_ENDS.contains(&ch) {
        SentenceState::WideEnd
    } else {
        SentenceState::Within
    }
}

/// Call `f` with each sentence start from `from`, which must start a
/// paragraph, in order, until it returns false. As in Vim, a sentence ends
/// at `.`, `!` or `?` followed by a blank or the end of the line, and a
/// blank line both ends one and counts as one.
fn sentence_starts(text: &Rope, from: usize, mut f: impl FnMut(usize) -> bool) {
    use SentenceState::*;
    let mut state = Seek;
    let mut line_start = from;
    let mut line_blank = true;
    let mut previous_blank = false;
    for (ix, ch) in text.char_indices_at(from) {
        if ch == '\n' {
            if line_blank {
                if !previous_blank && !f(line_start) {
                    return;
                }
                state = Seek;
            } else if state != Within {
                state = Seek;
            }
            previous_blank = line_blank;
            line_start = ix + 1;
            line_blank = true;
            continue;
        }
        let blank = ch.is_whitespace();
        line_blank &= blank;
        state = match state {
            Seek | WideEnd if blank => Seek,
            End if blank => Seek,
            Seek => {
                if !f(ix) {
                    return;
                }
                sentence_state_after(ch)
            }
            End if SENTENCE_CLOSERS.contains(&ch) || SENTENCE_ENDS.contains(&ch) => End,
            WideEnd if SENTENCE_CLOSERS.contains(&ch) || WIDE_SENTENCE_ENDS.contains(&ch) => {
                WideEnd
            }
            WideEnd => {
                if !f(ix) {
                    return;
                }
                sentence_state_after(ch)
            }
            Within | End => sentence_state_after(ch),
        };
    }
}

/// The start of the paragraph `row` is in, or with `paragraphs` above 0,
/// of a paragraph that many above it: a place to read sentences from.
fn sentence_origin(text: &Rope, row: usize, paragraphs: usize) -> usize {
    let mut found = 0;
    let mut r = row;
    while r > 0 {
        if !is_blank_row(text, r) && is_blank_row(text, r - 1) {
            if found == paragraphs {
                return text.line_start_offset(r);
            }
            found += 1;
        }
        r -= 1;
    }
    0
}

/// The sentence starts around `offset`: the last at or before it, and the
/// first after it, or the end of the text.
pub(crate) fn sentence_around(text: &Rope, offset: usize) -> (usize, usize) {
    let mut paragraphs = 0;
    loop {
        let origin = sentence_origin(text, row(text, offset), paragraphs);
        let mut start = None;
        let mut end = text.len();
        sentence_starts(text, origin, |s| {
            if s <= offset {
                start = Some(s);
                true
            } else {
                end = s;
                false
            }
        });
        if let Some(start) = start {
            return (start, end);
        }
        if origin == 0 {
            return (0, end);
        }
        paragraphs += 1;
    }
}

/// `)`: the start of the `times`th sentence after `offset`, or the end of
/// the text.
fn sentence_forward(text: &Rope, offset: usize, times: usize) -> usize {
    let origin = sentence_origin(text, row(text, offset), 0);
    let mut left = times;
    let mut to = text.len();
    sentence_starts(text, origin, |start| {
        if start > offset {
            left -= 1;
            if left == 0 {
                to = start;
                return false;
            }
        }
        true
    });
    to
}

/// `(`: the start of the `times`th sentence before `offset`, the current
/// one first when the caret is inside it.
fn sentence_backward(text: &Rope, offset: usize, times: usize) -> usize {
    let mut paragraphs = times;
    loop {
        let origin = sentence_origin(text, row(text, offset), paragraphs);
        let mut starts = Vec::new();
        sentence_starts(text, origin, |start| {
            if start < offset {
                starts.push(start);
                true
            } else {
                false
            }
        });
        if starts.len() >= times {
            return starts[starts.len() - times];
        }
        if origin == 0 {
            return starts.first().copied().unwrap_or(0).min(offset);
        }
        paragraphs *= 2;
    }
}

/// `]]`: the start of the `times`th heading below the caret's line, or the
/// last one there is.
fn next_heading(text: &Rope, offset: usize, times: usize) -> Option<usize> {
    let row = row(text, offset);
    let outline = Outline::of(text);
    let below = outline.headings.iter().filter(|(r, _)| *r > row);
    let (to, _) = below.take(times).last()?;
    Some(text.line_start_offset(*to))
}

/// `[[`: the start of the `times`th heading above the caret, or the first.
fn previous_heading(text: &Rope, offset: usize, times: usize) -> Option<usize> {
    let outline = Outline::of(text);
    let above = outline
        .headings
        .iter()
        .rev()
        .filter(|(r, _)| text.line_start_offset(*r) < offset);
    let (to, _) = above.take(times).last()?;
    Some(text.line_start_offset(*to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vim::test::{at, mark};

    fn moved(marked: &str, motion: Motion, times: Option<usize>) -> String {
        let (text, offset) = at(marked);
        match motion.move_point(&text, offset, None, times) {
            Some((offset, _)) => mark(&text, offset),
            None => marked.to_string(),
        }
    }

    fn word(ignore_punctuation: bool) -> [Motion; 3] {
        [
            Motion::NextWordStart { ignore_punctuation },
            Motion::NextWordEnd { ignore_punctuation },
            Motion::PreviousWordStart { ignore_punctuation },
        ]
    }

    #[test]
    fn the_caret_rests_on_a_character() {
        let clamped = |marked| {
            let (text, offset) = at(marked);
            mark(&text, clamp(&text, offset))
        };
        assert_eq!(clamped("abc|\ndef"), "ab|c\ndef");
        assert_eq!(clamped("abc\n|\ndef"), "abc\n|\ndef");
        assert_eq!(clamped("abc|"), "ab|c");
        assert_eq!(clamped("|"), "|");
        assert_eq!(clamped("中文|"), "中|文");
    }

    #[test]
    fn h_and_l_stay_on_the_line() {
        assert_eq!(moved("ab\nc|d", Motion::Left, Some(5)), "ab\n|cd");
        assert_eq!(moved("a|b\ncd", Motion::Right, Some(5)), "a|b\ncd");
        assert_eq!(moved("|中文字", Motion::Right, Some(2)), "中文|字");
        assert_eq!(moved("abc|", Motion::Left, None), "a|bc");
    }

    #[test]
    fn backspace_and_space_wrap_across_lines() {
        assert_eq!(moved("ab\n|cd", Motion::WrappingLeft, None), "a|b\ncd");
        assert_eq!(moved("a|b\ncd", Motion::WrappingRight, None), "ab\n|cd");
        assert_eq!(
            moved("ab\n\n|cd", Motion::WrappingLeft, Some(2)),
            "a|b\n\ncd"
        );
        assert_eq!(moved("a|b", Motion::WrappingRight, Some(3)), "a|b");
    }

    #[test]
    fn j_and_k_move_through_lines_keeping_the_column() {
        assert_eq!(
            moved("ab|cd\nxy\nlmnop", Motion::Down, None),
            "abcd\nx|y\nlmnop"
        );
        assert_eq!(
            moved("abcd\nxy\nlm|nop", Motion::Up, Some(2)),
            "ab|cd\nxy\nlmnop"
        );
        assert_eq!(moved("a|b\n\ncd", Motion::Down, None), "ab\n|\ncd");
        assert_eq!(moved("a|b\ncd", Motion::Down, Some(9)), "ab\nc|d");
        assert_eq!(moved("文|字\nabc", Motion::Down, None), "文字\na|bc");
        // Nowhere to go.
        assert_eq!(moved("ab\nc|d", Motion::Down, None), "ab\nc|d");
        assert_eq!(moved("ab\nc|d\n", Motion::Down, None), "ab\ncd\n|");
    }

    #[test]
    fn the_goal_column_survives_short_lines() {
        let (text, offset) = at("abc|d\nx\nabcdef");
        let (offset, goal) = Motion::Down.move_point(&text, offset, None, None).unwrap();
        assert_eq!(mark(&text, offset), "abcd\n|x\nabcdef");
        let (offset, _) = Motion::Down.move_point(&text, offset, goal, None).unwrap();
        assert_eq!(mark(&text, offset), "abcd\nx\nabc|def");
        // After `$`, moves keep to line ends.
        let (text, offset) = at("a|b\nx\nabcdef");
        let (offset, goal) = Motion::EndOfLine
            .move_point(&text, offset, None, None)
            .unwrap();
        assert_eq!(mark(&text, offset), "a|b\nx\nabcdef");
        let (offset, goal) = Motion::Down
            .move_point(&text, offset, goal, Some(2))
            .unwrap();
        assert_eq!(mark(&text, offset), "ab\nx\nabcde|f");
        assert_eq!(goal, Some(Goal::EndOfLine));
    }

    #[test]
    fn line_starts_and_ends() {
        assert_eq!(
            moved("  a|bc\nd", Motion::FirstNonWhitespace, None),
            "  |abc\nd"
        );
        assert_eq!(moved("  a|bc\nd", Motion::StartOfLine, None), "|  abc\nd");
        assert_eq!(
            moved("x\n|   ", Motion::FirstNonWhitespace, None),
            "x\n  | "
        );
        assert_eq!(moved("a|bc\nd", Motion::EndOfLine, None), "ab|c\nd");
        assert_eq!(moved("a|bc\nde", Motion::EndOfLine, Some(2)), "abc\nd|e");
        assert_eq!(
            moved("a|b\n  cd\ne", Motion::NextLineStart, None),
            "ab\n  |cd\ne"
        );
        assert_eq!(
            moved("  ab\nc|d", Motion::PreviousLineStart, None),
            "  |ab\ncd"
        );
        assert_eq!(moved("a|b", Motion::NextLineStart, None), "a|b");
    }

    #[test]
    fn gg_and_g_go_to_lines_keeping_the_column() {
        assert_eq!(
            moved("|a\n  b\nc", Motion::EndOfDocument, None),
            "a\n  b\n|c"
        );
        assert_eq!(
            moved("a\n  b\n|c", Motion::StartOfDocument, None),
            "|a\n  b\nc"
        );
        assert_eq!(
            moved("|a\n  b\nc", Motion::StartOfDocument, Some(2)),
            "a\n|  b\nc"
        );
        assert_eq!(
            moved("ab|c\nd\nxyz", Motion::EndOfDocument, None),
            "abc\nd\nxy|z"
        );
        assert_eq!(
            moved("ab|c\nd\nxyz", Motion::StartOfDocument, Some(2)),
            "abc\n|d\nxyz"
        );
        assert_eq!(
            moved("|a\n  b\nc", Motion::EndOfDocument, Some(99)),
            "a\n  b\n|c"
        );
        // The empty line after a final newline is the last line, as in Zed.
        assert_eq!(moved("|a\nb\n", Motion::EndOfDocument, None), "a\nb\n|");
    }

    #[test]
    fn w_moves_to_word_starts() {
        let [w, _, _] = word(false);
        assert_eq!(moved("|foo bar", w, None), "foo |bar");
        assert_eq!(moved("|foo.bar", w, None), "foo|.bar");
        assert_eq!(moved("foo|.bar", w, None), "foo.|bar");
        assert_eq!(moved("f|oo\n  bar", w, None), "foo\n  |bar");
        assert_eq!(moved("|foo\n\nbar", w, None), "foo\n|\nbar");
        assert_eq!(moved("foo\n|\nbar", w, None), "foo\n\n|bar");
        assert_eq!(moved("foo |bar", w, None), "foo ba|r");
        assert_eq!(moved("foo |bar\n", w, None), "foo bar\n|");
        assert_eq!(moved("|中文 abc", w, None), "中文 |abc");
        assert_eq!(moved("|a b c d", w, Some(3)), "a b c |d");
        assert_eq!(moved("|foo.bar baz", word(true)[0], None), "foo.bar |baz");
    }

    #[test]
    fn e_moves_to_word_ends() {
        let [_, e, _] = word(false);
        assert_eq!(moved("|foo bar", e, None), "fo|o bar");
        assert_eq!(moved("fo|o bar", e, None), "foo ba|r");
        assert_eq!(moved("|foo.bar", e, None), "fo|o.bar");
        assert_eq!(moved("fo|o\n\n  bar", e, None), "foo\n\n  ba|r");
        assert_eq!(moved("foo ba|r", e, None), "foo ba|r");
        assert_eq!(moved("|foo.bar baz", word(true)[1], None), "foo.ba|r baz");
    }

    #[test]
    fn b_moves_to_word_starts_behind() {
        let [_, _, b] = word(false);
        assert_eq!(moved("foo ba|r", b, None), "foo |bar");
        assert_eq!(moved("foo |bar", b, None), "|foo bar");
        assert_eq!(moved("foo.|bar", b, None), "foo|.bar");
        assert_eq!(moved("foo\n\n|bar", b, None), "foo\n|\nbar");
        assert_eq!(moved("foo\n|\nbar", b, None), "|foo\n\nbar");
        assert_eq!(moved("  |foo", b, None), "|  foo");
        assert_eq!(moved("foo.bar |baz", word(true)[2], None), "|foo.bar baz");
    }

    fn range(marked: &str, motion: Motion, times: Option<usize>, op: Operator) -> Option<Target> {
        let (text, offset) = at(marked);
        motion.range(&text, offset, None, times, op)
    }

    #[test]
    fn operators_take_characters_or_lines() {
        let d = Operator::Delete;
        let [w, e, b] = word(false);
        assert_eq!(range("|foo bar", w, None, d), Some(Target::Chars(0..4)));
        assert_eq!(range("|foo bar", e, None, d), Some(Target::Chars(0..3)));
        assert_eq!(range("foo b|ar", b, None, d), Some(Target::Chars(4..5)));
        assert_eq!(
            range("a|bc\nd", Motion::EndOfLine, None, d),
            Some(Target::Chars(1..3))
        );
        assert_eq!(
            range("ab|c", Motion::Right, None, d),
            Some(Target::Chars(2..3))
        );
        assert_eq!(
            range("ab|c", Motion::Left, Some(9), d),
            Some(Target::Chars(0..2))
        );
        assert_eq!(
            range("a\nb|b\nc", Motion::Down, None, d),
            Some(Target::Lines(1..=2))
        );
        assert_eq!(
            range("a\nb|b\nc", Motion::Up, None, d),
            Some(Target::Lines(0..=1))
        );
        assert_eq!(
            range("a\nb|b\nc", Motion::CurrentLine, Some(5), d),
            Some(Target::Lines(1..=2))
        );
        assert_eq!(range("a\nb|b", Motion::Down, None, d), None);
        assert_eq!(
            range("a\nb|b\nc", Motion::EndOfDocument, None, d),
            Some(Target::Lines(1..=2))
        );
    }

    #[test]
    fn dw_stops_at_the_end_of_the_line() {
        let [w, _, _] = word(false);
        let d = Operator::Delete;
        assert_eq!(
            range("foo |bar\nbaz", w, None, d),
            Some(Target::Chars(4..7))
        );
        // On an empty line it takes the line.
        assert_eq!(range("a\n|\nb", w, None, d), Some(Target::Lines(1..=1)));
    }

    #[test]
    fn cw_changes_to_the_end_of_the_word() {
        let [w, _, _] = word(false);
        let c = Operator::Change;
        assert_eq!(range("|foo bar", w, None, c), Some(Target::Chars(0..3)));
        assert_eq!(range("fo|o bar", w, None, c), Some(Target::Chars(2..3)));
        assert_eq!(
            range("|foo bar baz", w, Some(2), c),
            Some(Target::Chars(0..7))
        );
        // On blanks it changes them, as "dw" deletes them.
        assert_eq!(range("foo|  bar", w, None, c), Some(Target::Chars(3..5)));
    }

    #[test]
    fn db_from_a_line_start_keeps_the_newline() {
        let [_, _, b] = word(false);
        let d = Operator::Delete;
        assert_eq!(
            range("foo bar\n|baz", b, None, d),
            Some(Target::Chars(4..7))
        );
        assert_eq!(range("foo\n|baz", b, None, d), Some(Target::Lines(0..=0)));
    }

    fn find(forward: bool, till: bool, ch: char, repeat: bool) -> Motion {
        if forward {
            Motion::FindForward {
                before: till,
                char: ch,
                repeat,
            }
        } else {
            Motion::FindBackward {
                after: till,
                char: ch,
                repeat,
            }
        }
    }

    #[test]
    fn f_and_t_find_on_the_line() {
        assert_eq!(
            moved("|a,b,c", find(true, false, ',', false), None),
            "a|,b,c"
        );
        assert_eq!(
            moved("|a,b,c", find(true, false, ',', false), Some(2)),
            "a,b|,c"
        );
        assert_eq!(
            moved("|a,b,c", find(true, true, ',', false), None),
            "|a,b,c"
        );
        assert_eq!(moved("|ab,c", find(true, true, ',', false), None), "a|b,c");
        // `;` after `t` goes on to the next match.
        assert_eq!(
            moved("a|b,c,d", find(true, true, ',', true), None),
            "ab,|c,d"
        );
        assert_eq!(
            moved("a,b,|c", find(false, false, ',', false), None),
            "a,b|,c"
        );
        assert_eq!(
            moved("a,b,|c", find(false, true, ',', false), None),
            "a,b,|c"
        );
        assert_eq!(
            moved("a,b,c|d", find(false, true, ',', false), None),
            "a,b,|cd"
        );
        assert_eq!(
            moved("a,b,|c", find(false, true, ',', true), None),
            "a,|b,c"
        );
        // Not past the line.
        assert_eq!(
            moved("|ab\n,c", find(true, false, ',', false), None),
            "|ab\n,c"
        );
        assert_eq!(
            moved("|中文，好", find(true, false, '，', false), None),
            "中文|，好"
        );
    }

    #[test]
    fn df_takes_the_character_found_and_dt_stops_before() {
        let d = Operator::Delete;
        assert_eq!(
            range("|ab,cd", find(true, false, ',', false), None, d),
            Some(Target::Chars(0..3))
        );
        assert_eq!(
            range("|ab,cd", find(true, true, ',', false), None, d),
            Some(Target::Chars(0..2))
        );
        assert_eq!(
            range("ab,c|d", find(false, false, ',', false), None, d),
            Some(Target::Chars(2..4))
        );
        assert_eq!(range("|abcd", find(true, false, ',', false), None, d), None);
    }

    #[test]
    fn percent_jumps_between_brackets() {
        assert_eq!(moved("|f(a(b)c)", Motion::Matching, None), "f(a(b)c|)");
        assert_eq!(moved("f(a(b)c|)", Motion::Matching, None), "f|(a(b)c)");
        assert_eq!(moved("f(a|(b)c)", Motion::Matching, None), "f(a(b|)c)");
        assert_eq!(
            moved("x |{\n  [y]\n}", Motion::Matching, None),
            "x {\n  [y]\n|}"
        );
        assert_eq!(
            moved("|no brackets", Motion::Matching, None),
            "|no brackets"
        );
        assert_eq!(
            range("|(ab) c", Motion::Matching, None, Operator::Delete),
            Some(Target::Chars(0..4))
        );
        assert_eq!(
            moved("|a\nb\nc\nd", Motion::Percentage, Some(50)),
            "a\n|b\nc\nd"
        );
        assert_eq!(
            moved("|a\nb\nc\nd", Motion::Percentage, Some(100)),
            "a\nb\nc\n|d"
        );
    }

    #[test]
    fn braces_move_between_paragraphs() {
        let doc = "a\nb|b\n\nc\nd\n\n\ne";
        assert_eq!(
            moved(doc, Motion::EndOfParagraph, None),
            "a\nbb\n|\nc\nd\n\n\ne"
        );
        assert_eq!(
            moved(doc, Motion::EndOfParagraph, Some(2)),
            "a\nbb\n\nc\nd\n|\n\ne"
        );
        assert_eq!(
            moved(doc, Motion::StartOfParagraph, None),
            "|a\nbb\n\nc\nd\n\n\ne"
        );
        assert_eq!(
            moved("a\n\nb\nc|c", Motion::StartOfParagraph, None),
            "a\n|\nb\ncc"
        );
        assert_eq!(moved("a\n\nb|b", Motion::EndOfParagraph, None), "a\n\nb|b");
        // `d}` takes the paragraph's lines, or to the end of the text.
        assert_eq!(
            range("|a\nb\n\nc", Motion::EndOfParagraph, None, Operator::Delete),
            Some(Target::Lines(0..=1))
        );
        assert_eq!(
            range("a|b", Motion::EndOfParagraph, None, Operator::Delete),
            Some(Target::Chars(1..2))
        );
    }

    #[test]
    fn parens_move_between_sentences() {
        let doc = "|One. Two here! Three?\n\nNew para. End";
        assert_eq!(
            moved("|One. Two here! Three?", Motion::SentenceForward, None),
            "One. |Two here! Three?"
        );
        assert_eq!(
            moved(doc, Motion::SentenceForward, Some(3)),
            "One. Two here! Three?\n|\nNew para. End"
        );
        assert_eq!(
            moved(
                "One. Two here! Three?\n\nNew p|ara. End",
                Motion::SentenceBackward,
                None
            ),
            "One. Two here! Three?\n\n|New para. End"
        );
        assert_eq!(
            moved(
                "One. Two here! Three?\n\n|New para. End",
                Motion::SentenceBackward,
                None
            ),
            "One. Two here! Three?\n|\nNew para. End"
        );
        assert_eq!(
            moved("One. Two here! Th|ree?", Motion::SentenceBackward, Some(2)),
            "One. |Two here! Three?"
        );
        // Not after an abbreviation's dot inside a word, nor a decimal.
        assert_eq!(
            moved("|Pi is 3.14 ok. Next", Motion::SentenceForward, None),
            "Pi is 3.14 ok. |Next"
        );
        assert_eq!(
            moved("|(Yes.) Then", Motion::SentenceForward, None),
            "(Yes.) |Then"
        );
        assert_eq!(
            moved("|第一句。第二句", Motion::SentenceForward, None),
            "第一句。|第二句"
        );
    }

    #[test]
    fn brackets_move_between_headings() {
        let doc = "# A\ntext|\n```\n# code\n```\n## B\nmore\n### C";
        assert_eq!(
            moved(doc, Motion::NextHeading, None),
            "# A\ntext\n```\n# code\n```\n|## B\nmore\n### C"
        );
        assert_eq!(
            moved(doc, Motion::NextHeading, Some(5)),
            "# A\ntext\n```\n# code\n```\n## B\nmore\n|### C"
        );
        assert_eq!(
            moved(doc, Motion::PreviousHeading, None),
            "|# A\ntext\n```\n# code\n```\n## B\nmore\n### C"
        );
        assert_eq!(moved("# A\n|text", Motion::NextHeading, None), "# A\n|text");
        // `d]]` takes the lines up to the next heading.
        assert_eq!(
            range(
                "|# A\ntext\n# B",
                Motion::NextHeading,
                None,
                Operator::Delete
            ),
            Some(Target::Lines(0..=1))
        );
    }

    #[test]
    fn rows_and_offsets_from_the_pane() {
        assert_eq!(moved("|a\n  b\nc", Motion::Row(1), None), "a\n  |b\nc");
        assert_eq!(moved("|a\nb", Motion::Row(9), None), "a\n|b");
        assert_eq!(
            range("a\nb|b\nc", Motion::Row(0), None, Operator::Delete),
            Some(Target::Lines(0..=1))
        );
        assert_eq!(moved("|foo bar", Motion::Offset(4), None), "foo |bar");
        assert_eq!(
            range("foo |bar", Motion::Offset(0), None, Operator::Delete),
            Some(Target::Chars(0..4))
        );
    }

    #[test]
    fn targets_know_their_rows() {
        let (text, _) = at("|ab\ncd\nef");
        assert_eq!(Target::Chars(1..4).rows(&text), (0, 1));
        assert_eq!(Target::Chars(1..3).rows(&text), (0, 0));
        assert_eq!(Target::Lines(1..=2).offsets(&text), 3..8);
    }
}
