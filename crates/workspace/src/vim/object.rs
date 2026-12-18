use std::ops::{Range, RangeInclusive};

use gpui_kit::component::input::{Rope, RopeExt as _};

use super::Operator;
use super::markdown::Outline;
use super::motion::{
    Target, clamp, is_blank_row, last_row, next_char, prev_char, row, sentence_around,
};
use crate::list_continuation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Object {
    Word {
        ignore_punctuation: bool,
    },
    Sentence,
    Paragraph,
    Quotes(char),
    Brackets(char, char),
    EntireFile,
    Section,
    ListItem,
    CodeBlock,
}

impl Object {
    pub(crate) fn range(
        self,
        text: &Rope,
        caret: usize,
        around: bool,
        times: usize,
        operator: Option<Operator>,
    ) -> Option<Target> {
        let caret = clamp(text, caret);
        let times = times.max(1);
        match self {
            Object::Word { ignore_punctuation } => {
                word(text, caret, around, times, ignore_punctuation).map(Target::Chars)
            }
            Object::Sentence => sentence(text, caret, around).map(Target::Chars),
            Object::Paragraph => paragraph(text, caret, around, times),
            Object::Quotes(quote) => quotes(text, caret, quote, around).map(Target::Chars),
            Object::Brackets(open, close) => {
                brackets(text, caret, open, close, around, times, operator).map(Target::Chars)
            }
            Object::EntireFile => Some(Target::Lines(0..=last_row(text))),
            Object::Section => section(text, caret, around, times),
            Object::ListItem => list_item(text, caret, around, times),
            Object::CodeBlock => code_block(text, caret, around),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Punctuation,
    LineBreak,
}

fn class(ch: char, ignore_punctuation: bool) -> Class {
    if ch == '\n' {
        Class::LineBreak
    } else if ch.is_whitespace() {
        Class::Blank
    } else if ignore_punctuation || ch.is_alphanumeric() || ch == '_' {
        Class::Word
    } else {
        Class::Punctuation
    }
}

fn run_end(text: &Rope, start: usize, ignore_punctuation: bool) -> usize {
    let mut chars = text.char_indices_at(start);
    let Some((_, first)) = chars.next() else {
        return start;
    };
    let first = class(first, ignore_punctuation);
    if first == Class::LineBreak {
        return start;
    }
    for (ix, ch) in chars {
        if class(ch, ignore_punctuation) != first {
            return ix;
        }
    }
    text.len()
}

fn run_start(text: &Rope, offset: usize, ignore_punctuation: bool) -> usize {
    let at = class(text.char(offset), ignore_punctuation);
    let mut chars = text.char_indices_at(offset);
    let mut start = offset;
    while let Some((ix, ch)) = chars.prev() {
        if class(ch, ignore_punctuation) != at {
            break;
        }
        start = ix;
    }
    start
}

fn is_blank_at(text: &Rope, offset: usize) -> bool {
    offset < text.len() && class(text.char(offset), false) == Class::Blank
}

fn word(
    text: &Rope,
    caret: usize,
    around: bool,
    times: usize,
    ignore_punctuation: bool,
) -> Option<Range<usize>> {
    if caret >= text.len() || text.char(caret) == '\n' {
        return None;
    }
    let start = run_start(text, caret, ignore_punctuation);
    let mut end = start;
    if !around {
        for _ in 0..times {
            let next = run_end(text, end, ignore_punctuation);
            if next == end {
                break;
            }
            end = next;
        }
        return Some(start..end);
    }
    let on_blank = is_blank_at(text, start);
    for _ in 0..times {
        if on_blank {
            end = run_end(text, end, ignore_punctuation);
        }
        let word_end = run_end(text, end, ignore_punctuation);
        if word_end == end {
            break;
        }
        end = word_end;
        if !on_blank && is_blank_at(text, end) {
            end = run_end(text, end, ignore_punctuation);
        }
    }
    let mut start = start;
    let took_blanks_after = is_blank_at(text, prev_char(text, end));
    if !on_blank && !took_blanks_after && start > 0 && is_blank_at(text, prev_char(text, start)) {
        start = run_start(text, prev_char(text, start), ignore_punctuation);
    }
    Some(start..end)
}

fn sentence(text: &Rope, caret: usize, around: bool) -> Option<Range<usize>> {
    let (start, next) = sentence_around(text, caret);
    let trimmed = trim_end(text, start, next);
    if trimmed <= start {
        return None;
    }
    if !around {
        return Some(start..trimmed);
    }
    let mut end = trimmed;
    while end < next && is_blank_at(text, end) {
        end = next_char(text, end);
    }
    if end > trimmed {
        return Some(start..end);
    }
    let mut start = start;
    while start > 0 && is_blank_at(text, prev_char(text, start)) {
        start = prev_char(text, start);
    }
    Some(start..trimmed)
}

fn trim_end(text: &Rope, start: usize, end: usize) -> usize {
    let mut end = end;
    while end > start && text.char(prev_char(text, end)).is_whitespace() {
        end = prev_char(text, end);
    }
    end
}

fn row_run(text: &Rope, row: usize) -> RangeInclusive<usize> {
    let blank = is_blank_row(text, row);
    let last = last_row(text);
    let mut first = row;
    while first > 0 && is_blank_row(text, first - 1) == blank {
        first -= 1;
    }
    let mut end = row;
    while end < last && is_blank_row(text, end + 1) == blank {
        end += 1;
    }
    first..=end
}

fn paragraph(text: &Rope, caret: usize, around: bool, times: usize) -> Option<Target> {
    let caret_row = row(text, caret);
    let last = last_row(text);
    let initial = row_run(text, caret_row);
    let mut first = *initial.start();
    let mut end = *initial.end();
    let runs = if around { times * 2 } else { times };
    for _ in 1..runs {
        if end >= last {
            break;
        }
        end = *row_run(text, end + 1).end();
    }
    if around && !is_blank_row(text, caret_row) && !is_blank_row(text, end) && first > 0 {
        first = *row_run(text, first - 1).start();
    }
    Some(Target::Lines(first..=end))
}

fn quote_offsets(text: &Rope, row: usize, quote: char) -> Vec<usize> {
    let start = text.line_start_offset(row);
    let end = text.line_end_offset(row);
    let mut offsets = Vec::new();
    let mut escaped = false;
    for (ix, ch) in text.char_indices_at(start) {
        if ix >= end {
            break;
        }
        if ch == quote && !escaped {
            offsets.push(ix);
        }
        escaped = ch == '\\' && !escaped;
    }
    offsets
}

fn quotes(text: &Rope, caret: usize, quote: char, around: bool) -> Option<Range<usize>> {
    let quotes = quote_offsets(text, row(text, caret), quote);
    let before = quotes.iter().filter(|&&q| q < caret).count();
    let pair = if quotes.get(before) == Some(&caret) {
        if before % 2 == 0 { before } else { before - 1 }
    } else if before % 2 == 1 {
        before - 1
    } else {
        before
    };
    let (&open, &close) = (quotes.get(pair)?, quotes.get(pair + 1)?);
    if !around {
        return Some(next_char(text, open)..close);
    }
    let mut end = next_char(text, close);
    let line_end = text.line_end_offset(row(text, caret));
    while end < line_end && is_blank_at(text, end) {
        end = next_char(text, end);
    }
    let mut start = open;
    if end == next_char(text, close) {
        let line_start = text.line_start_offset(row(text, caret));
        while start > line_start && is_blank_at(text, prev_char(text, start)) {
            start = prev_char(text, start);
        }
    }
    Some(start..end)
}

fn escaped(text: &Rope, offset: usize) -> bool {
    offset > 0 && text.char(prev_char(text, offset)) == '\\'
}

fn enclosing_open(text: &Rope, offset: usize, open: char, close: char) -> Option<usize> {
    if offset < text.len() && text.char(offset) == open && !escaped(text, offset) {
        return Some(offset);
    }
    let mut depth = 0usize;
    let mut chars = text.char_indices_at(offset);
    while let Some((ix, ch)) = chars.prev() {
        if (ch != open && ch != close) || escaped(text, ix) {
            continue;
        }
        if ch == close {
            depth += 1;
        } else if depth == 0 {
            return Some(ix);
        } else {
            depth -= 1;
        }
    }
    None
}

fn next_open_on_line(text: &Rope, offset: usize, open: char, close: char) -> Option<usize> {
    let line_end = text.line_end_offset(row(text, offset));
    for (ix, ch) in text.char_indices_at(offset) {
        if ix >= line_end || (ch == close && !escaped(text, ix)) {
            return None;
        }
        if ch == open && !escaped(text, ix) {
            return Some(ix);
        }
    }
    None
}

fn matching_close(text: &Rope, open_at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (ix, ch) in text.char_indices_at(open_at) {
        if (ch != open && ch != close) || escaped(text, ix) {
            continue;
        }
        if ch == open {
            depth += 1;
        } else {
            depth -= 1;
            if depth == 0 {
                return Some(ix);
            }
        }
    }
    None
}

fn brackets(
    text: &Rope,
    caret: usize,
    open: char,
    close: char,
    around: bool,
    times: usize,
    operator: Option<Operator>,
) -> Option<Range<usize>> {
    let mut open_at = enclosing_open(text, caret, open, close)
        .filter(|&open_at| matching_close(text, open_at, open, close).is_some())
        .or_else(|| next_open_on_line(text, caret, open, close))?;
    let mut close_at = matching_close(text, open_at, open, close)?;
    for _ in 1..times {
        if open_at == 0 {
            break;
        }
        let Some(outer) = enclosing_open(text, prev_char(text, open_at), open, close) else {
            break;
        };
        let Some(outer_close) = matching_close(text, outer, open, close) else {
            break;
        };
        (open_at, close_at) = (outer, outer_close);
    }
    if around {
        return Some(open_at..next_char(text, close_at));
    }
    let mut start = next_char(text, open_at);
    let mut end = close_at;
    let (open_row, close_row) = (row(text, open_at), row(text, close_at));
    if close_row > open_row {
        let ends_line = text
            .slice(start..text.line_end_offset(open_row))
            .chars()
            .all(char::is_whitespace);
        let starts_line = text
            .slice(text.line_start_offset(close_row)..close_at)
            .chars()
            .all(char::is_whitespace);
        if ends_line && starts_line {
            if close_row == open_row + 1 {
                return Some(start..start);
            }
            start = text.line_start_offset(open_row + 1);
            end = if matches!(operator, Some(Operator::Change) | None) {
                text.line_end_offset(close_row - 1)
            } else {
                text.line_start_offset(close_row)
            };
        }
    }
    Some(start..end)
}

fn section(text: &Rope, caret: usize, around: bool, times: usize) -> Option<Target> {
    let outline = Outline::of(text);
    let caret_row = row(text, caret);
    let index = outline
        .headings
        .iter()
        .rposition(|(heading, _)| *heading <= caret_row)?;
    let (mut first, mut level) = outline.headings[index];
    for _ in 1..times {
        let Some(&(parent, parent_level)) = outline.headings[..index]
            .iter()
            .rev()
            .find(|(heading, parent_level)| *parent_level < level && *heading < first)
        else {
            break;
        };
        (first, level) = (parent, parent_level);
    }
    let end = outline
        .headings
        .iter()
        .find(|(heading, next_level)| *heading > first && *next_level <= level)
        .map_or(last_row(text), |(heading, _)| heading - 1);
    if around {
        return Some(Target::Lines(first..=end));
    }
    let mut body_first = first + 1;
    let mut body_end = end;
    while body_first <= body_end && is_blank_row(text, body_first) {
        body_first += 1;
    }
    while body_end >= body_first && is_blank_row(text, body_end) {
        body_end -= 1;
    }
    (body_first <= body_end).then_some(Target::Lines(body_first..=body_end))
}

fn indent_width(text: &Rope, row: usize) -> usize {
    text.slice_line(row)
        .chars()
        .take_while(|ch| matches!(ch, ' ' | '\t'))
        .count()
}

fn line_text(text: &Rope, row: usize) -> String {
    text.slice(text.line_start_offset(row)..text.line_end_offset(row))
        .to_string()
}

fn item_row(text: &Rope, outline: &Outline, row: usize) -> Option<usize> {
    let indent = indent_width(text, row);
    for r in (0..=row).rev() {
        if outline.in_code_block(r) {
            return None;
        }
        if is_blank_row(text, r) {
            continue;
        }
        let item_indent = indent_width(text, r);
        if list_continuation::marker(&line_text(text, r)).is_some()
            && (r == row || item_indent < indent)
        {
            return Some(r);
        }
        if item_indent == 0 {
            return None;
        }
    }
    None
}

fn item_end(text: &Rope, item: usize) -> usize {
    let indent = indent_width(text, item);
    let last = last_row(text);
    let mut end = item;
    for r in item + 1..=last {
        if is_blank_row(text, r) {
            continue;
        }
        if indent_width(text, r) <= indent {
            break;
        }
        end = r;
    }
    end
}

fn list_item(text: &Rope, caret: usize, around: bool, times: usize) -> Option<Target> {
    let outline = Outline::of(text);
    let mut item = item_row(text, &outline, row(text, caret))?;
    for _ in 1..times {
        let Some(parent) = item
            .checked_sub(1)
            .and_then(|above| item_row(text, &outline, above))
            .filter(|parent| indent_width(text, *parent) < indent_width(text, item))
        else {
            break;
        };
        item = parent;
    }
    if around {
        return Some(Target::Lines(item..=item_end(text, item)));
    }
    let line = line_text(text, item);
    let prefix = list_continuation::prefix_len(&line)?;
    let start = text.line_start_offset(item);
    Some(Target::Chars(start + prefix..start + line.len()))
}

fn code_block(text: &Rope, caret: usize, around: bool) -> Option<Target> {
    let outline = Outline::of(text);
    let block = outline.code_block_at(row(text, caret))?;
    let (open, close) = (*block.rows.start(), *block.rows.end());
    if around {
        return Some(Target::Lines(open..=close));
    }
    let end = if block.closed { close - 1 } else { close };
    (open < end).then(|| Target::Lines(open + 1..=end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vim::test::at;

    fn picked(marked: &str, object: Object, around: bool, times: usize) -> String {
        picked_for(marked, object, around, times, None)
    }

    fn picked_for(
        marked: &str,
        object: Object,
        around: bool,
        times: usize,
        operator: Option<Operator>,
    ) -> String {
        let (text, caret) = at(marked);
        let Some(target) = object.range(&text, caret, around, times, operator) else {
            return "none".into();
        };
        let (range, open, close) = match target {
            Target::Chars(range) => (range, '[', ']'),
            Target::Lines(rows) => {
                let start = text.line_start_offset(*rows.start());
                let end = text.line_end_offset(*rows.end());
                (start..end, '{', '}')
            }
        };
        let mut shown = text.to_string();
        shown.insert(range.end, close);
        shown.insert(range.start, open);
        shown
    }

    const W: Object = Object::Word {
        ignore_punctuation: false,
    };

    #[test]
    fn iw_takes_a_word_or_the_blanks() {
        assert_eq!(picked("foo b|ar baz", W, false, 1), "foo [bar] baz");
        assert_eq!(picked("foo|  bar", W, false, 1), "foo[  ]bar");
        assert_eq!(picked("foo.b|ar", W, false, 1), "foo.[bar]");
        assert_eq!(picked("|foo bar baz", W, false, 3), "[foo bar] baz");
        assert_eq!(picked("中|文 abc", W, false, 1), "[中文] abc");
        let big_w = Object::Word {
            ignore_punctuation: true,
        };
        assert_eq!(picked("a foo.b|ar b", big_w, false, 1), "a [foo.bar] b");
        assert_eq!(picked("x\n|\ny", W, false, 1), "none");
    }

    #[test]
    fn aw_takes_the_blanks_after_or_before() {
        assert_eq!(picked("foo b|ar baz", W, true, 1), "foo [bar ]baz");
        assert_eq!(picked("foo b|ar", W, true, 1), "foo[ bar]");
        assert_eq!(picked("|foo bar baz", W, true, 2), "[foo bar ]baz");
        assert_eq!(picked("foo| bar", W, true, 1), "foo[ bar]");
        assert_eq!(picked("b|ar\nnext", W, true, 1), "[bar]\nnext");
    }

    #[test]
    fn is_and_as_take_sentences() {
        let s = Object::Sentence;
        assert_eq!(
            picked("One. Tw|o here. Three.", s, false, 1),
            "One. [Two here.] Three."
        );
        assert_eq!(
            picked("One. Tw|o here. Three.", s, true, 1),
            "One. [Two here. ]Three."
        );
        assert_eq!(picked("One. Tw|o.", s, true, 1), "One.[ Two.]");
        assert_eq!(picked("一句。二|句。", s, false, 1), "一句。[二句。]");
        assert_eq!(
            picked("Line one\ncontin|ues. Next.", s, false, 1),
            "[Line one\ncontinues.] Next."
        );
    }

    #[test]
    fn ip_and_ap_take_paragraphs_by_line() {
        let p = Object::Paragraph;
        assert_eq!(picked("a\nb|b\n\nc", p, false, 1), "{a\nbb}\n\nc");
        assert_eq!(picked("a\nb|b\n\nc", p, true, 1), "{a\nbb\n}\nc");
        assert_eq!(picked("a\n\nc|c", p, true, 1), "a\n{\ncc}");
        assert_eq!(picked("a\n|\n\nc", p, false, 1), "a\n{\n}\nc");
        assert_eq!(picked("|a\n\nb\n\nc", p, false, 3), "{a\n\nb}\n\nc");
    }

    #[test]
    fn quotes_on_the_line() {
        let q = Object::Quotes('"');
        assert_eq!(
            picked(r#"say "hi| there" ok"#, q, false, 1),
            r#"say "[hi there]" ok"#
        );
        assert_eq!(
            picked(r#"say "hi| there" ok"#, q, true, 1),
            r#"say ["hi there" ]ok"#
        );
        assert_eq!(picked(r#"|say "hi" ok"#, q, false, 1), r#"say "[hi]" ok"#);
        assert_eq!(picked(r#"say |"hi""#, q, true, 1), r#"say[ "hi"]"#);
        assert_eq!(picked(r#"a "b\"|c" d"#, q, false, 1), r#"a "[b\"c]" d"#);
        assert_eq!(picked("no |quotes", q, false, 1), "none");
    }

    #[test]
    fn brackets_nest_and_span_lines() {
        let b = Object::Brackets('(', ')');
        assert_eq!(picked("f(a, (b|), c)", b, false, 1), "f(a, ([b]), c)");
        assert_eq!(picked("f(a, (b|), c)", b, false, 2), "f([a, (b), c])");
        assert_eq!(picked("f(a, (b|), c)", b, true, 1), "f(a, [(b)], c)");
        assert_eq!(picked("f|(x)", b, false, 1), "f([x])");
        assert_eq!(picked("f(x|)", b, false, 1), "f([x])");
        assert_eq!(picked("no |parens", b, false, 1), "none");
        assert_eq!(picked("|call(x) y", b, false, 1), "call([x]) y");
        assert_eq!(picked("|a) (b)", b, false, 1), "none");
        assert_eq!(picked(r"(a \( b| c)", b, false, 1), r"([a \( b c])");
        assert_eq!(picked(r"\(a|)", b, false, 1), "none");
        let curly = Object::Brackets('{', '}');
        assert_eq!(
            picked("x {\n  a|\n  b\n}", curly, false, 1),
            "x {\n[  a\n  b]\n}"
        );
        assert_eq!(
            picked_for("x {\n  a|\n}", curly, false, 1, Some(Operator::Change)),
            "x {\n[  a]\n}"
        );
        assert_eq!(
            picked_for("x {\n  a|\n}", curly, false, 1, Some(Operator::Delete)),
            "x {\n[  a\n]}"
        );
    }

    #[test]
    fn sections_run_to_the_next_heading_at_their_level() {
        let doc = "# A\nintro\n## B\nb te|xt\n\n### C\nc\n## D\nd";
        assert_eq!(
            picked(doc, Object::Section, true, 1),
            "# A\nintro\n{## B\nb text\n\n### C\nc}\n## D\nd"
        );
        assert_eq!(
            picked(doc, Object::Section, false, 1),
            "# A\nintro\n## B\n{b text\n\n### C\nc}\n## D\nd"
        );
        assert_eq!(
            picked(doc, Object::Section, true, 2),
            "{# A\nintro\n## B\nb text\n\n### C\nc\n## D\nd}"
        );
        assert_eq!(picked("no |heading", Object::Section, true, 1), "none");
        assert_eq!(
            picked("```\n# not\n```\n# Re|al", Object::Section, true, 1),
            "```\n# not\n```\n{# Real}"
        );
    }

    #[test]
    fn list_items_take_their_nested_items() {
        let doc = "- a\n- b|b\n  - child\n\n  more\n- c";
        assert_eq!(
            picked(doc, Object::ListItem, true, 1),
            "- a\n{- bb\n  - child\n\n  more}\n- c"
        );
        assert_eq!(
            picked(doc, Object::ListItem, false, 1),
            "- a\n- [bb]\n  - child\n\n  more\n- c"
        );
        assert_eq!(
            picked("- [ ] t|ask", Object::ListItem, false, 1),
            "- [ ] [task]"
        );
        assert_eq!(
            picked("- top\n  - ch|ild\n- next", Object::ListItem, true, 2),
            "{- top\n  - child}\n- next"
        );
        assert_eq!(
            picked("- top\n  under| it", Object::ListItem, true, 1),
            "{- top\n  under it}"
        );
        assert_eq!(picked("plain |text", Object::ListItem, true, 1), "none");
    }

    #[test]
    fn code_blocks_with_or_without_fences() {
        let doc = "a\n```rust\nlet x|;\n```\nb";
        assert_eq!(
            picked(doc, Object::CodeBlock, true, 1),
            "a\n{```rust\nlet x;\n```}\nb"
        );
        assert_eq!(
            picked(doc, Object::CodeBlock, false, 1),
            "a\n```rust\n{let x;}\n```\nb"
        );
        assert_eq!(picked("```\n|```", Object::CodeBlock, false, 1), "none");
        assert_eq!(picked("te|xt", Object::CodeBlock, true, 1), "none");
    }

    #[test]
    fn ie_takes_the_whole_text() {
        assert_eq!(
            picked("a\nb|\nc", Object::EntireFile, false, 1),
            "{a\nb\nc}"
        );
    }
}
