//! The parser's events with the Obsidian syntax the preview reads made
//! explicit, for output written while walking events rather than from
//! [`crate::Block`]s, such as the exports.
//!
//! Callouts, highlights, wikilinks and front matter are read with the same
//! rules as [`crate::MarkdownDocument`], so an export shows what the preview
//! shows.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use pulldown_cmark::{CodeBlockKind, CowStr, Event, LinkType, OffsetIter, Parser, Tag, TagEnd};

use crate::document::{
    PARSER_OPTIONS, Property, RawHeading, callout_header, heading_level, is_inline_tag,
    is_inline_tag_end, parse_properties, quote_kind_name, wiki_target,
};
use crate::inline::{highlight_markers, is_in, literal_prefix};
use crate::outline::{Outline, TocEntry, is_toc_marker};

/// One step through a document.
#[derive(Clone, Debug, PartialEq)]
pub enum MarkdownEvent<'a> {
    /// An event as the parser reports it, except that a wikilink points at
    /// the file it names, `Note.md` for `[[Note]]`, and adjacent text is
    /// joined into one event.
    Event(Event<'a>),
    /// `==Highlighted==` text starts. A highlight holds only text and inline
    /// code: it ends before any tag and starts again after it, so it always
    /// nests inside the tags around it.
    StartHighlight,
    EndHighlight,
    /// A callout of this kind starts, in place of the block quote it was
    /// written as. Its title follows as inline content, up to
    /// [`Self::EndCalloutTitle`]; a callout without one is titled by its
    /// kind. Then its body follows as blocks, up to [`Self::EndCallout`].
    StartCallout(Arc<str>),
    EndCalloutTitle,
    EndCallout,
    /// Front matter, read as properties, in place of its metadata block.
    /// Front matter without keys stays a YAML code block.
    FrontMatter(Vec<Property>),
    /// The document's headings, in place of a top-level paragraph of just
    /// `[TOC]`. Each heading's start tag carries its entry's anchor as its
    /// id, so an entry can link to it.
    TableOfContents(Arc<[TocEntry]>),
}

/// The events of `source`, read as [`crate::MarkdownDocument::parse`] reads
/// it. Each heading's start tag carries the anchor
/// [`crate::Outline`] gives it as its id.
pub fn events(source: &str) -> Vec<MarkdownEvent<'_>> {
    events_with_outline(source).0
}

/// Like [`events`], and also returns the document's [`Outline`] built in the
/// same single parse pass.
pub fn events_with_outline(source: &str) -> (Vec<MarkdownEvent<'_>>, Outline) {
    // Block quotes, lists and footnotes open around the current event: a
    // `[TOC]` paragraph inside one stays text, as in the preview.
    let mut containers = 0usize;
    let mut raw = Lookahead::new(Parser::new_ext(source, PARSER_OPTIONS).into_offset_iter());
    let mut writer = Writer {
        out: Vec::with_capacity(source.len() / 16 + 16),
        text: PendingText::None,
        inline: Vec::new(),
        quotes: Vec::new(),
        verbatim: false,
    };
    let mut headings: Vec<RawHeading> = Vec::new();
    // `(out_index, range.start)` for headings whose `id` is filled once all
    // headings are known.
    let mut heading_slots: Vec<(usize, usize)> = Vec::new();
    let mut toc_slots: Vec<usize> = Vec::new();
    // Active heading: `(content_start_in_out, level, range)`.
    let mut open_heading: Option<(usize, u8, Range<usize>)> = None;

    while let Some((event, range)) = raw.next() {
        if writer.verbatim {
            if matches!(event, Event::End(TagEnd::CodeBlock | TagEnd::HtmlBlock)) {
                writer.verbatim = false;
            }
            writer.push(event);
            continue;
        }
        if is_inline(&event) {
            let piece = Piece::new(source, event, range);
            writer.inline.push(piece);
            continue;
        }
        writer.flush_inline();
        match &event {
            Event::Start(
                Tag::BlockQuote(_) | Tag::List(_) | Tag::Item | Tag::FootnoteDefinition(_),
            ) => containers += 1,
            Event::End(
                TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item | TagEnd::FootnoteDefinition,
            ) => containers = containers.saturating_sub(1),
            _ => {}
        }
        match event {
            Event::Start(Tag::Paragraph)
                if containers == 0 && is_toc_marker(&source[range.clone()]) =>
            {
                skip_paragraph(&mut raw);
                writer.flush_text();
                toc_slots.push(writer.out.len());
                writer.emit(MarkdownEvent::TableOfContents(Arc::default()));
            }
            Event::Start(Tag::Heading {
                level,
                id,
                classes,
                attrs,
            }) => {
                writer.flush_text();
                let out_ix = writer.out.len();
                if id.is_none() {
                    heading_slots.push((out_ix, range.start));
                }
                writer.push(Event::Start(Tag::Heading {
                    level,
                    id,
                    classes,
                    attrs,
                }));
                open_heading = Some((out_ix + 1, heading_level(level), range));
            }
            Event::End(TagEnd::Heading(level)) => {
                writer.flush_text();
                if let Some((content_start, lvl, heading_range)) = open_heading.take() {
                    let text = heading_outline_text(&writer.out[content_start..]);
                    headings.push((lvl, text, heading_range));
                }
                writer.push(Event::End(TagEnd::Heading(level)));
            }
            Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock) => {
                writer.verbatim = true;
                writer.push(event);
            }
            Event::Start(Tag::MetadataBlock(_)) => {
                let mut yaml = String::new();
                while let Some((event, _)) = raw.next() {
                    match event {
                        Event::Text(text) => yaml.push_str(&text),
                        Event::End(TagEnd::MetadataBlock(_)) => break,
                        _ => {}
                    }
                }
                let properties = parse_properties(&yaml);
                if properties.is_empty() {
                    writer.push(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(
                        "yaml".into(),
                    ))));
                    writer.push(Event::Text(yaml.into()));
                    writer.push(Event::End(TagEnd::CodeBlock));
                } else {
                    writer.emit(MarkdownEvent::FrontMatter(properties));
                }
            }
            Event::Start(Tag::BlockQuote(kind)) => {
                let callout = match kind {
                    Some(kind) => Some((quote_kind_name(kind).into(), Vec::new())),
                    None => take_callout_header(source, &mut raw),
                };
                writer.quotes.push(callout.is_some());
                let Some((kind, mut title)) = callout else {
                    writer.push(Event::Start(Tag::BlockQuote(kind)));
                    continue;
                };
                if title.is_empty() {
                    title.push(Piece {
                        event: Event::Text(capitalized(&kind).into()),
                        literal: 0,
                    });
                }
                writer.emit(MarkdownEvent::StartCallout(kind));
                writer.inline = title;
                writer.flush_inline();
                writer.emit(MarkdownEvent::EndCalloutTitle);
            }
            Event::End(TagEnd::BlockQuote(kind)) => {
                if writer.quotes.pop() == Some(true) {
                    writer.emit(MarkdownEvent::EndCallout);
                } else {
                    writer.push(Event::End(TagEnd::BlockQuote(kind)));
                }
            }
            event => writer.push(event),
        }
    }
    writer.flush_inline();
    writer.flush_text();

    let outline = Outline::from_headings(headings);
    let outline_headings = outline.headings();
    let mut h_ix = 0;
    for (out_ix, start) in heading_slots {
        while h_ix < outline_headings.len() && outline_headings[h_ix].source_range().start < start {
            h_ix += 1;
        }
        if let Some(heading) = outline_headings
            .get(h_ix)
            .filter(|h| h.source_range().start == start)
            && let MarkdownEvent::Event(Event::Start(Tag::Heading { id, .. })) =
                &mut writer.out[out_ix]
        {
            *id = Some(CowStr::from(heading.anchor().to_string()));
        }
    }
    if !toc_slots.is_empty() {
        let entries = TocEntry::all(&outline);
        for out_ix in toc_slots {
            writer.out[out_ix] = MarkdownEvent::TableOfContents(entries.clone());
        }
    }
    (writer.out, outline)
}

/// The plain text of a heading's emitted events, matching `outline_text` in
/// `document.rs` (excluding footnote references, with highlight markers already
/// stripped).
fn heading_outline_text(events: &[MarkdownEvent<'_>]) -> Arc<str> {
    let mut text = String::new();
    for event in events {
        let MarkdownEvent::Event(event) = event else {
            continue;
        };
        match event {
            Event::Text(chunk)
            | Event::Code(chunk)
            | Event::InlineMath(chunk)
            | Event::InlineHtml(chunk) => text.push_str(chunk),
            Event::SoftBreak | Event::HardBreak => text.push('\n'),
            _ => {}
        }
    }
    text.into()
}

/// Streaming iterator over pulldown-cmark events with bounded lookahead for
/// callout headers, avoiding buffering the entire document in memory.
struct Lookahead<'a> {
    iter: OffsetIter<'a>,
    buf: VecDeque<(Event<'a>, Range<usize>)>,
}

impl<'a> Lookahead<'a> {
    fn new(iter: OffsetIter<'a>) -> Self {
        Self {
            iter,
            buf: VecDeque::new(),
        }
    }

    fn next(&mut self) -> Option<(Event<'a>, Range<usize>)> {
        self.buf.pop_front().or_else(|| self.iter.next())
    }

    fn front(&mut self) -> Option<&(Event<'a>, Range<usize>)> {
        if self.buf.is_empty() {
            let item = self.iter.next()?;
            self.buf.push_back(item);
        }
        self.buf.front()
    }

    fn get(&mut self, index: usize) -> Option<&(Event<'a>, Range<usize>)> {
        while self.buf.len() <= index {
            let item = self.iter.next()?;
            self.buf.push_back(item);
        }
        self.buf.get(index)
    }

    fn push_front(&mut self, item: (Event<'a>, Range<usize>)) {
        self.buf.push_front(item);
    }
}

/// Drop the events of a paragraph whose start was just taken from `raw`,
/// through its end.
fn skip_paragraph(raw: &mut Lookahead<'_>) {
    let mut depth = 0usize;
    while let Some((event, _)) = raw.next() {
        match event {
            Event::Start(_) => depth += 1,
            Event::End(TagEnd::Paragraph) if depth == 0 => break,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
}

/// An inline event, and how many of its first bytes are literal.
struct Piece<'a> {
    event: Event<'a>,
    literal: usize,
}

impl<'a> Piece<'a> {
    fn new(source: &str, event: Event<'a>, range: Range<usize>) -> Self {
        let literal = match &event {
            Event::Text(text) => literal_prefix(source, range, text),
            _ => 0,
        };
        let event = match event {
            Event::Start(Tag::Link {
                link_type: link_type @ LinkType::WikiLink { .. },
                dest_url,
                title,
                id,
            }) => Event::Start(Tag::Link {
                link_type,
                dest_url: wiki_target(&dest_url).into(),
                title,
                id,
            }),
            event => event,
        };
        Self { event, literal }
    }
}

/// Text waiting to be written as one event: kept as the parser gave it
/// until a second piece arrives, so a lone piece is not copied.
enum PendingText<'a> {
    None,
    One(CowStr<'a>),
    Joined(String),
}

struct Writer<'a> {
    out: Vec<MarkdownEvent<'a>>,
    /// Text not yet written, so adjacent text becomes one event.
    text: PendingText<'a>,
    /// The inline content since the last block event.
    inline: Vec<Piece<'a>>,
    /// Whether each block quote open is a callout.
    quotes: Vec<bool>,
    /// Inside a code or HTML block, whose text is as written.
    verbatim: bool,
}

impl<'a> Writer<'a> {
    /// Add an event, joining text to the text before it.
    fn push(&mut self, event: Event<'a>) {
        let Event::Text(text) = event else {
            self.emit(MarkdownEvent::Event(event));
            return;
        };
        self.text = match std::mem::replace(&mut self.text, PendingText::None) {
            PendingText::None => PendingText::One(text),
            PendingText::One(first) => {
                let mut joined = String::with_capacity(first.len() + text.len());
                joined.push_str(&first);
                joined.push_str(&text);
                PendingText::Joined(joined)
            }
            PendingText::Joined(mut joined) => {
                joined.push_str(&text);
                PendingText::Joined(joined)
            }
        };
    }

    /// Add an event after any text waiting before it.
    fn emit(&mut self, event: MarkdownEvent<'a>) {
        self.flush_text();
        self.out.push(event);
    }

    fn flush_text(&mut self) {
        let text = match std::mem::replace(&mut self.text, PendingText::None) {
            PendingText::None => return,
            PendingText::One(text) => text,
            PendingText::Joined(text) => text.into(),
        };
        self.out.push(MarkdownEvent::Event(Event::Text(text)));
    }

    /// Write the inline content gathered so far, with its highlight markers
    /// read as the preview reads them: on the content's text as one string.
    fn flush_inline(&mut self) {
        if self.inline.is_empty() {
            return;
        }
        // Fast path: without any `=` in a text event, no highlight marker can
        // exist, so skip building the flattened text and span tables.
        let has_equals = self.inline.iter().any(|piece| {
            matches!(&piece.event, Event::Text(chunk) if memchr::memchr(b'=', chunk.as_bytes()).is_some())
        });
        if !has_equals {
            let mut pieces = std::mem::take(&mut self.inline);
            for piece in pieces.drain(..) {
                self.push(piece.event);
            }
            self.inline = pieces;
            return;
        }
        let mut pieces = std::mem::take(&mut self.inline);
        let mut text = String::new();
        let mut literal: Vec<Range<usize>> = Vec::new();
        let mut spans = Vec::with_capacity(pieces.len());
        for piece in &pieces {
            let start = text.len();
            match &piece.event {
                Event::Text(chunk) => {
                    text.push_str(chunk);
                    if piece.literal > 0 {
                        literal.push(start..start + piece.literal);
                    }
                }
                Event::Code(code) | Event::InlineMath(code) | Event::InlineHtml(code) => {
                    text.push_str(code);
                    literal.push(start..text.len());
                }
                Event::FootnoteReference(label) => {
                    text.push('[');
                    text.push_str(label);
                    text.push(']');
                }
                Event::SoftBreak | Event::HardBreak => text.push('\n'),
                _ => {}
            }
            spans.push(start..text.len());
        }
        let pairs = highlight_markers(&text, |ix| is_in(&literal, ix));
        if pairs.is_empty() {
            for piece in pieces.drain(..) {
                self.push(piece.event);
            }
            self.inline = pieces;
            return;
        }
        let markers: Vec<Range<usize>> = pairs
            .iter()
            .flat_map(|&(open, close)| [open..open + 2, close..close + 2])
            .collect();
        let highlighted = |ix: usize| {
            let opened = pairs.partition_point(|&(open, _)| open + 2 <= ix);
            opened > 0 && ix < pairs[opened - 1].1
        };

        let mut lit = false;
        let mut image_depth = 0usize;
        for (piece, span) in pieces.drain(..).zip(spans) {
            match piece.event {
                Event::Text(_) if image_depth == 0 => {
                    let mut at = span.start;
                    while at < span.end {
                        let next = markers.partition_point(|marker| marker.end <= at);
                        match markers.get(next) {
                            Some(marker) if marker.start <= at => at = marker.end.min(span.end),
                            marker => {
                                let end = marker.map_or(span.end, |m| m.start.min(span.end));
                                self.set_highlight(&mut lit, highlighted(at));
                                self.push(Event::Text(text[at..end].to_string().into()));
                                at = end;
                            }
                        }
                    }
                }
                event @ (Event::Code(_)
                | Event::InlineMath(_)
                | Event::InlineHtml(_)
                | Event::FootnoteReference(_))
                    if image_depth == 0 =>
                {
                    self.set_highlight(&mut lit, highlighted(span.start));
                    self.push(event);
                }
                event => {
                    match &event {
                        Event::Start(Tag::Image { .. }) => image_depth += 1,
                        Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
                        _ => {}
                    }
                    self.set_highlight(&mut lit, false);
                    self.push(event);
                }
            }
        }
        self.set_highlight(&mut lit, false);
        self.inline = pieces;
    }

    fn set_highlight(&mut self, lit: &mut bool, on: bool) {
        if *lit != on {
            self.emit(if on {
                MarkdownEvent::StartHighlight
            } else {
                MarkdownEvent::EndHighlight
            });
            *lit = on;
        }
    }
}

/// If the block quote whose events follow in `raw` opens with `[!kind]`,
/// its kind and the title on that first line, taking both from `raw`. The
/// rest of the quote's first paragraph stays in `raw` as a paragraph.
fn take_callout_header<'a>(
    source: &str,
    raw: &mut Lookahead<'a>,
) -> Option<(Arc<str>, Vec<Piece<'a>>)> {
    if !matches!(raw.front(), Some((Event::Start(Tag::Paragraph), _))) {
        return None;
    }
    // The parser splits `[!tip]` at its brackets; the kind is in the text
    // that opens the paragraph.
    let mut lead = String::new();
    let mut lead_events = 0;
    while let Some((Event::Text(text), _)) = raw.get(1 + lead_events) {
        lead.push_str(text);
        lead_events += 1;
    }
    let (kind, title_start) = callout_header(&lead)?;

    raw.next();
    let mut title = Vec::new();
    let mut skip = title_start;
    for _ in 0..lead_events {
        let Some((event, range)) = raw.next() else {
            break;
        };
        let Event::Text(text) = &event else {
            continue;
        };
        let literal = literal_prefix(source, range, text);
        if skip >= text.len() {
            skip -= text.len();
            continue;
        }
        title.push(Piece {
            event: Event::Text(text[skip..].to_string().into()),
            literal: literal.saturating_sub(skip),
        });
        skip = 0;
    }
    // The rest of the first line belongs to the title too. Styles still
    // open at the line's end close with the title and open again in the
    // body, so each part nests on its own: `**a\nb**` is bold in both.
    let mut open: Vec<Tag<'a>> = Vec::new();
    loop {
        match raw.front() {
            Some((Event::SoftBreak | Event::HardBreak, _)) => {
                raw.next();
                for tag in open.iter().rev() {
                    title.push(Piece {
                        event: Event::End(tag.to_end()),
                        literal: 0,
                    });
                }
                for tag in open.into_iter().rev() {
                    raw.push_front((Event::Start(tag), 0..0));
                }
                raw.push_front((Event::Start(Tag::Paragraph), 0..0));
                break;
            }
            Some((Event::End(TagEnd::Paragraph), _)) => {
                raw.next();
                break;
            }
            Some(_) => {
                let (event, range) = raw.next()?;
                let piece = Piece::new(source, event, range);
                match &piece.event {
                    Event::Start(tag) => open.push(tag.clone()),
                    Event::End(_) => {
                        open.pop();
                    }
                    _ => {}
                }
                title.push(piece);
            }
            None => break,
        }
    }
    trim_title(&mut title);
    Some((kind, title))
}

/// Drop the whitespace around a title, and the title if nothing is left.
fn trim_title(title: &mut Vec<Piece>) {
    if let Some(Piece {
        event: Event::Text(text),
        literal,
    }) = title.first_mut()
    {
        let trimmed = text.trim_start();
        *literal = literal.saturating_sub(text.len() - trimmed.len());
        *text = CowStr::from(trimmed.to_string());
    }
    if let Some(Piece {
        event: Event::Text(text),
        ..
    }) = title.last_mut()
    {
        *text = CowStr::from(text.trim_end().to_string());
    }
    title.retain(|piece| !matches!(&piece.event, Event::Text(text) if text.is_empty()));
}

fn is_inline(event: &Event) -> bool {
    match event {
        Event::Text(_)
        | Event::Code(_)
        | Event::InlineMath(_)
        | Event::InlineHtml(_)
        | Event::FootnoteReference(_)
        | Event::SoftBreak
        | Event::HardBreak
        | Event::TaskListMarker(_) => true,
        Event::Start(tag) => is_inline_tag(tag),
        Event::End(tag_end) => is_inline_tag_end(tag_end),
        _ => false,
    }
}

/// `tip` as `Tip`: the title of a callout written without one.
pub(crate) fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The events as a compact string: text as written, other events by
    /// name.
    fn trace(source: &str) -> String {
        let mut out = String::new();
        for event in events(source) {
            match event {
                MarkdownEvent::Event(Event::Text(text)) => out.push_str(&text),
                MarkdownEvent::Event(Event::Code(code)) => {
                    out.push('`');
                    out.push_str(&code);
                    out.push('`');
                }
                MarkdownEvent::Event(Event::SoftBreak) => out.push('/'),
                MarkdownEvent::Event(Event::Start(Tag::Paragraph)) => out.push_str("<p>"),
                MarkdownEvent::Event(Event::End(TagEnd::Paragraph)) => out.push_str("</p>"),
                MarkdownEvent::Event(Event::Start(Tag::Strong)) => out.push_str("<b>"),
                MarkdownEvent::Event(Event::End(TagEnd::Strong)) => out.push_str("</b>"),
                MarkdownEvent::Event(Event::Start(Tag::Link { dest_url, .. })) => {
                    out.push_str(&format!("<a {dest_url}>"));
                }
                MarkdownEvent::Event(Event::End(TagEnd::Link)) => out.push_str("</a>"),
                MarkdownEvent::Event(Event::Start(Tag::CodeBlock(_))) => out.push_str("<pre>"),
                MarkdownEvent::Event(Event::End(TagEnd::CodeBlock)) => out.push_str("</pre>"),
                MarkdownEvent::Event(other) => out.push_str(&format!("{other:?}")),
                MarkdownEvent::StartHighlight => out.push_str("<mark>"),
                MarkdownEvent::EndHighlight => out.push_str("</mark>"),
                MarkdownEvent::StartCallout(kind) => out.push_str(&format!("<callout {kind}>")),
                MarkdownEvent::EndCalloutTitle => out.push('|'),
                MarkdownEvent::EndCallout => out.push_str("</callout>"),
                MarkdownEvent::FrontMatter(properties) => {
                    for property in properties {
                        out.push_str(&format!("[{}={}]", property.key(), property.value()));
                    }
                }
                MarkdownEvent::TableOfContents(entries) => {
                    out.push_str("<toc");
                    for entry in entries.iter() {
                        out.push_str(&format!(" {}#{}", entry.level(), entry.anchor()));
                    }
                    out.push('>');
                }
            }
        }
        out
    }

    #[test]
    fn headings_carry_their_anchor_as_their_id() {
        let ids: Vec<_> = events("# Notes\n\n#\n\n> ## Notes\n")
            .into_iter()
            .filter_map(|event| match event {
                MarkdownEvent::Event(Event::Start(Tag::Heading { id, .. })) => {
                    Some(id.map(|id| id.to_string()))
                }
                _ => None,
            })
            .collect();
        // An empty heading has no anchor.
        assert_eq!(ids, [Some("notes".into()), None, Some("notes-1".into())]);
    }

    #[test]
    fn a_top_level_toc_paragraph_lists_the_headings() {
        assert!(trace("[toc]\n\n# A **b**\n\n### C\n").starts_with("<toc 1#a-b 3#c>"));
        // Inside a list it stays text; GitLab's marker works too.
        assert_eq!(
            trace("- [TOC]\n\n[[_TOC_]]\n"),
            "Start(List(None))Start(Item)[TOC]End(Item)End(List(false))<toc>"
        );
    }

    #[test]
    fn highlights_nest_inside_other_tags() {
        assert_eq!(
            trace("a ==marked **bold**== b, x == y, `==code==`"),
            "<p>a <mark>marked </mark><b><mark>bold</mark></b> b, x == y, `==code==`</p>"
        );
    }

    #[test]
    fn highlights_hold_inline_code_and_end_with_the_line() {
        assert_eq!(
            trace("==a `b` c==\n==open\nshut=="),
            "<p><mark>a `b` c</mark>/==open/shut==</p>"
        );
    }

    #[test]
    fn escaped_markers_stay_as_typed() {
        assert_eq!(
            trace(r"\==text== and ==x\==="),
            "<p>==text== and <mark>x=</mark></p>"
        );
    }

    #[test]
    fn code_blocks_keep_their_markers() {
        assert_eq!(trace("```\n==x==\n```"), "<pre>==x==\n</pre>");
    }

    #[test]
    fn obsidian_callouts_take_their_title_from_the_first_line() {
        assert_eq!(
            trace("> [!Tip]- Read **this** ==now==\n> Body text.\n"),
            "<callout tip>Read <b>this</b> <mark>now</mark>|<p>Body text.</p></callout>"
        );
    }

    #[test]
    fn styles_open_across_a_title_close_with_it() {
        assert_eq!(
            trace("> [!note] **Read\n> this** now\n"),
            "<callout note><b>Read</b>|<p><b>this</b> now</p></callout>"
        );
    }

    #[test]
    fn adjacent_text_becomes_one_event() {
        let code = "x\n".repeat(1000);
        let source = format!("```\n{code}```\n");
        let events = events(&source);
        assert_eq!(
            events[1],
            MarkdownEvent::Event(Event::Text(CowStr::from(code)))
        );
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn untitled_callouts_are_titled_by_their_kind() {
        assert_eq!(
            trace("> [!WARNING]\n> Careful.\n"),
            "<callout warning>Warning|<p>Careful.</p></callout>"
        );
        assert_eq!(
            trace("> [!faq]\n\n> quote"),
            "<callout faq>Faq|</callout>Start(BlockQuote(None))<p>quote</p>End(BlockQuote(None))"
        );
    }

    #[test]
    fn wikilinks_point_at_markdown_files() {
        assert_eq!(
            trace("[[Weekly Review]] and [[plan#Goals|the goals]]"),
            "<p><a Weekly Review.md>Weekly Review</a> and <a plan.md#Goals>the goals</a></p>"
        );
    }

    #[test]
    fn front_matter_becomes_properties() {
        assert_eq!(
            trace("---\ntitle: Notes\ntags: [a, b]\n---\n\nBody"),
            "[title=Notes][tags=a, b]<p>Body</p>"
        );
        assert_eq!(
            trace("---\n- just a list\n---\n"),
            "<pre>- just a list\n</pre>"
        );
    }
}
