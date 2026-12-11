use std::collections::HashMap;
use std::hash::{BuildHasher as _, Hash, Hasher};
use std::iter::Peekable;
use std::ops::Range;
use std::sync::Arc;

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, LinkType, OffsetIter, Options,
    Parser, Tag, TagEnd,
};

use crate::footnotes::FootnoteNumbers;
use crate::inline::{InlineBuilder, InlineStyle, InlineText, literal_prefix};
use crate::outline::{Outline, TocEntry, is_toc_marker};

/// The dialect Neon reads: CommonMark with the extensions people expect from
/// a Markdown editor: tables, task lists, strikethrough, footnotes, YAML
/// front matter, and Obsidian's wikilinks. Callouts and highlights are read
/// on top of what the parser reports.
pub const PARSER_OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS)
    .union(Options::ENABLE_GFM)
    .union(Options::ENABLE_WIKILINKS);

/// A parsed Markdown document.
#[derive(Clone, Debug, Default)]
pub struct MarkdownDocument {
    blocks: Vec<Block>,
    outline: Outline,
    stats: DocumentStats,
}

impl MarkdownDocument {
    /// Parse `source` as CommonMark with the extensions people expect from a
    /// Markdown editor: tables, task lists, strikethrough, footnotes, YAML
    /// front matter, and Obsidian's wikilinks, callouts and highlights.
    pub fn parse(source: &str) -> Self {
        Self::parse_with_cancellation(source, || false)
            .expect("an uncancelled Markdown parse always returns a document")
    }

    /// Parse while periodically checking whether the caller still needs the
    /// result. Cancellation is checked between top-level blocks.
    pub fn parse_with_cancellation(source: &str, cancelled: impl Fn() -> bool) -> Option<Self> {
        if cancelled() {
            return None;
        }
        let mut parser = BlockParser::new(source);

        let mut kinds = Vec::new();
        let mut tocs = Vec::new();
        while let Some((event, range)) = parser.events.next() {
            if cancelled() {
                return None;
            }
            // A paragraph that only asks for a table of contents becomes
            // one, filled once every heading is known.
            if matches!(event, Event::Start(Tag::Paragraph))
                && is_toc_marker(&source[range.clone()])
            {
                parser.skip_until(TagEnd::Paragraph);
                tocs.push(kinds.len());
                kinds.push((BlockKind::TableOfContents(Arc::default()), range));
                continue;
            }
            if let Some(mut kind) = parser.block_from_event(event, range.clone()) {
                // Notes that follow one another read as one group.
                if let (BlockKind::Footnote(note), Some((BlockKind::Footnote(_), _))) =
                    (&mut kind, kinds.last())
                {
                    note.starts_notes = false;
                }
                kinds.push((kind, range));
            }
        }

        if cancelled() {
            return None;
        }
        let outline = Outline::from_headings(parser.headings);
        if !tocs.is_empty() {
            let entries = TocEntry::all(&outline);
            for ix in tocs {
                kinds[ix].0 = BlockKind::TableOfContents(entries.clone());
            }
        }
        let mut occurrences = HashMap::<u64, u64>::new();
        let blocks = kinds
            .into_iter()
            .map(|(kind, source_range)| {
                let fingerprint = fingerprint(&kind);
                let occurrence = occurrences.entry(fingerprint).or_default();
                let id = BlockId(fingerprint_of(&(fingerprint, *occurrence)));
                *occurrence += 1;
                Block {
                    id,
                    fingerprint,
                    source_range,
                    kind,
                }
            })
            .collect();
        Some(Self {
            blocks,
            outline,
            stats: DocumentStats::measure(source),
        })
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn stats(&self) -> DocumentStats {
        self.stats
    }

    /// Every heading, at any depth, with its anchor.
    pub fn outline(&self) -> &Outline {
        &self.outline
    }

    /// The index of the block containing, or else preceding, a byte offset
    /// in the source.
    pub fn block_ix_for_offset(&self, offset: usize) -> Option<usize> {
        if self.blocks.is_empty() {
            return None;
        }
        let following = self
            .blocks
            .partition_point(|block| block.source_range.start <= offset);
        Some(following.saturating_sub(1))
    }
}

/// Counts over the source text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocumentStats {
    words: usize,
    lines: usize,
}

impl DocumentStats {
    fn measure(source: &str) -> Self {
        Self {
            words: crate::count_words(source),
            lines: source.lines().count().max(1),
        }
    }

    pub fn words(&self) -> usize {
        self.words
    }

    pub fn lines(&self) -> usize {
        self.lines
    }
}

/// Stable identity for a top-level block: its content plus how many earlier
/// blocks had the same content. Edits elsewhere in the document keep it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(u64);

impl BlockId {
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

/// One top-level block of a document.
#[derive(Clone, Debug)]
pub struct Block {
    id: BlockId,
    fingerprint: u64,
    source_range: Range<usize>,
    kind: BlockKind,
}

impl Block {
    pub fn id(&self) -> BlockId {
        self.id
    }

    /// A hash of the rendered content; equal fingerprints render identically.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    /// The byte range of the source this block was parsed from.
    pub fn source_range(&self) -> Range<usize> {
        self.source_range.clone()
    }

    pub fn kind(&self) -> &BlockKind {
        &self.kind
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BlockKind {
    Heading(Heading),
    Paragraph(InlineText),
    /// A paragraph that consists of a single image.
    Image(Image),
    Code(CodeBlock),
    Quote(Vec<BlockKind>),
    /// A block quote that opens with `[!kind]`, as in Obsidian and GitHub.
    Callout(Callout),
    List(MarkdownList),
    Table(Table),
    Footnote(Footnote),
    Html(Arc<str>),
    Rule,
    /// YAML front matter, read as the document's properties.
    FrontMatter(Vec<Property>),
    /// A paragraph of just `[TOC]`, shown as the document's headings.
    TableOfContents(Arc<[TocEntry]>),
}

/// A footnote's text, from a `[^label]: text` definition.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Footnote {
    label: Arc<str>,
    number: usize,
    starts_notes: bool,
    children: Vec<BlockKind>,
}

impl Footnote {
    /// The label as written, `craft` in `[^craft]`.
    pub fn label(&self) -> &Arc<str> {
        &self.label
    }

    /// The note's number, counted in the order notes first appear, by
    /// reference or definition, as in the HTML export. Its references show
    /// the same number.
    pub fn number(&self) -> usize {
        self.number
    }

    /// Whether this note is the first of a run of notes, so a renderer can
    /// set the run off from the text above it.
    pub fn starts_notes(&self) -> bool {
        self.starts_notes
    }

    pub fn children(&self) -> &[BlockKind] {
        &self.children
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Callout {
    kind: Arc<str>,
    title: Option<InlineText>,
    children: Vec<BlockKind>,
}

impl Callout {
    /// The kind in lowercase, such as `note`, `tip` or `warning`. Any word is
    /// allowed; renderers pick a look for the ones they know.
    pub fn kind(&self) -> &Arc<str> {
        &self.kind
    }

    /// The text after `[!kind]` on its first line, if any.
    pub fn title(&self) -> Option<&InlineText> {
        self.title.as_ref()
    }

    pub fn children(&self) -> &[BlockKind] {
        &self.children
    }

    pub fn tone(&self) -> CalloutTone {
        CalloutTone::of(&self.kind)
    }
}

/// The look a callout kind shares with the kinds that mean the same, after
/// Obsidian's groups: `hint` looks like `tip`, `error` like `danger`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalloutTone {
    /// Notes, and any kind not listed under another tone.
    Note,
    Tip,
    Success,
    Question,
    Warning,
    Danger,
    Quote,
}

impl CalloutTone {
    pub fn of(kind: &str) -> Self {
        match kind {
            "tip" | "hint" | "important" => Self::Tip,
            "success" | "check" | "done" => Self::Success,
            "question" | "help" | "faq" => Self::Question,
            "warning" | "caution" | "attention" => Self::Warning,
            "failure" | "fail" | "missing" | "danger" | "error" | "bug" => Self::Danger,
            "quote" | "cite" => Self::Quote,
            _ => Self::Note,
        }
    }

    /// A lowercase name, such as `tip`, for use as a class name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Tip => "tip",
            Self::Success => "success",
            Self::Question => "question",
            Self::Warning => "warning",
            Self::Danger => "danger",
            Self::Quote => "quote",
        }
    }
}

/// One `key: value` entry of the front matter. A list value is joined with
/// commas; a nested map keeps its lines.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Property {
    key: Arc<str>,
    value: Arc<str>,
}

impl Property {
    pub fn key(&self) -> &Arc<str> {
        &self.key
    }

    pub fn value(&self) -> &Arc<str> {
        &self.value
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Heading {
    level: u8,
    text: InlineText,
}

impl Heading {
    /// 1 through 6.
    pub fn level(&self) -> u8 {
        self.level
    }

    pub fn text(&self) -> &InlineText {
        &self.text
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Image {
    url: Arc<str>,
    alt: Arc<str>,
}

impl Image {
    pub fn url(&self) -> &Arc<str> {
        &self.url
    }

    pub fn alt(&self) -> &Arc<str> {
        &self.alt
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CodeBlock {
    language: Option<Arc<str>>,
    code: Arc<str>,
}

impl CodeBlock {
    pub fn language(&self) -> Option<&Arc<str>> {
        self.language.as_ref()
    }

    pub fn code(&self) -> &Arc<str> {
        &self.code
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MarkdownList {
    start: Option<u64>,
    items: Vec<ListItem>,
}

impl MarkdownList {
    /// The first number of an ordered list; `None` for a bulleted list.
    pub fn start(&self) -> Option<u64> {
        self.start
    }

    pub fn items(&self) -> &[ListItem] {
        &self.items
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    task: Option<bool>,
    children: Vec<BlockKind>,
    source_range: Range<usize>,
}

impl Hash for ListItem {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Moving a list in the source does not change its rendered identity.
        self.task.hash(state);
        self.children.hash(state);
    }
}

impl ListItem {
    /// `Some(checked)` for a task list item.
    pub fn task(&self) -> Option<bool> {
        self.task
    }

    pub fn children(&self) -> &[BlockKind] {
        &self.children
    }

    /// Source bytes occupied by this item, including its marker and children.
    pub fn source_range(&self) -> Range<usize> {
        self.source_range.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnAlignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Table {
    alignments: Vec<ColumnAlignment>,
    header: Vec<InlineText>,
    rows: Vec<Vec<InlineText>>,
}

impl Table {
    pub fn alignments(&self) -> &[ColumnAlignment] {
        &self.alignments
    }

    pub fn header(&self) -> &[InlineText] {
        &self.header
    }

    pub fn rows(&self) -> &[Vec<InlineText>] {
        &self.rows
    }

    pub fn column_count(&self) -> usize {
        self.alignments.len()
    }
}

fn fingerprint(kind: &BlockKind) -> u64 {
    fingerprint_of(kind)
}

/// A fixed seed, so a block hashes the same in every parse.
fn fingerprint_of(value: &impl Hash) -> u64 {
    foldhash::quality::FixedState::default().hash_one(value)
}

/// The most room reserved for a paragraph's, heading's or cell's text before
/// reading it. Longer text grows its buffer as it goes.
const MAX_INLINE_RESERVE: usize = 4096;

/// A heading's level, text and source range, as the parser found it.
pub(crate) type RawHeading = (u8, Arc<str>, Range<usize>);

/// Every heading of `source`, at any depth, built as [`BlockParser`] builds
/// a heading block. Cancellation is checked between headings.
pub(crate) fn scan_headings(source: &str, cancelled: impl Fn() -> bool) -> Option<Vec<RawHeading>> {
    let mut parser = BlockParser::new(source);
    while let Some((event, range)) = parser.events.next() {
        if let Event::Start(Tag::Heading { level, .. }) = event {
            if cancelled() {
                return None;
            }
            let text = parser
                .collect_inline_until(TagEnd::Heading(level), range.len())
                .finish();
            parser
                .headings
                .push((heading_level(level), outline_text(&text), range));
        }
    }
    (!cancelled()).then_some(parser.headings)
}

/// Recursive descent over pulldown-cmark's event stream.
struct BlockParser<'a> {
    source: &'a str,
    events: Peekable<OffsetIter<'a>>,
    /// A task marker seen inside the list item being parsed.
    pending_task: Option<bool>,
    /// Each heading built so far, at any depth, for the outline.
    headings: Vec<RawHeading>,
    footnote_numbers: FootnoteNumbers,
}

impl<'a> BlockParser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            events: Parser::new_ext(source, PARSER_OPTIONS)
                .into_offset_iter()
                .peekable(),
            pending_task: None,
            headings: Vec::new(),
            footnote_numbers: FootnoteNumbers::default(),
        }
    }

    fn footnote_number(&mut self, label: &str) -> usize {
        self.footnote_numbers.number(label)
    }

    /// Build the block that `event`, at `range` of the source, opens,
    /// consuming events through its end.
    fn block_from_event(&mut self, event: Event<'a>, range: Range<usize>) -> Option<BlockKind> {
        match event {
            Event::Start(tag) => self.block_from_tag(tag, range),
            Event::Rule => Some(BlockKind::Rule),
            Event::Html(html) => Some(BlockKind::Html(html.trim_end().into())),
            Event::TaskListMarker(checked) => {
                self.pending_task = Some(checked);
                None
            }
            _ => None,
        }
    }

    fn block_from_tag(&mut self, tag: Tag<'a>, range: Range<usize>) -> Option<BlockKind> {
        match tag {
            Tag::Paragraph => {
                let inline = self.collect_inline_until(TagEnd::Paragraph, range.len());
                Some(paragraph_or_image(inline))
            }
            Tag::Heading { level, .. } => {
                let heading = Heading {
                    level: heading_level(level),
                    text: self
                        .collect_inline_until(TagEnd::Heading(level), range.len())
                        .finish(),
                };
                self.headings
                    .push((heading.level, outline_text(&heading.text), range));
                Some(BlockKind::Heading(heading))
            }
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
                        .next()
                        .filter(|lang| !lang.is_empty())
                        .map(Arc::from),
                    CodeBlockKind::Indented => None,
                };
                Some(BlockKind::Code(CodeBlock {
                    language,
                    code: self.collect_text_until(TagEnd::CodeBlock),
                }))
            }
            Tag::MetadataBlock(kind) => {
                let yaml = self.collect_text_until(TagEnd::MetadataBlock(kind));
                let properties = parse_properties(&yaml);
                Some(if properties.is_empty() {
                    BlockKind::Code(CodeBlock {
                        language: Some("yaml".into()),
                        code: yaml,
                    })
                } else {
                    BlockKind::FrontMatter(properties)
                })
            }
            Tag::HtmlBlock => Some(BlockKind::Html(self.collect_text_until(TagEnd::HtmlBlock))),
            Tag::BlockQuote(kind) => {
                let children = self.collect_blocks_until(TagEnd::BlockQuote(kind));
                Some(match kind {
                    Some(kind) => BlockKind::Callout(Callout {
                        kind: quote_kind_name(kind).into(),
                        title: None,
                        children,
                    }),
                    None => callout_or_quote(children),
                })
            }
            Tag::List(start) => Some(BlockKind::List(MarkdownList {
                start,
                items: self.collect_list_items(TagEnd::List(start.is_some())),
            })),
            Tag::Table(alignments) => Some(BlockKind::Table(self.collect_table(alignments))),
            Tag::FootnoteDefinition(label) => {
                let number = self.footnote_number(&label);
                Some(BlockKind::Footnote(Footnote {
                    label: label.as_ref().into(),
                    number,
                    starts_notes: true,
                    children: self.collect_blocks_until(TagEnd::FootnoteDefinition),
                }))
            }
            other => {
                // A tag this renderer has no block for: skip its contents.
                self.skip_until(other.to_end());
                None
            }
        }
    }

    /// Child blocks of a container. Loose inline content directly inside the
    /// container, as in a tight list item, becomes an implicit paragraph.
    fn collect_blocks_until(&mut self, end: TagEnd) -> Vec<BlockKind> {
        let mut children = Vec::new();
        loop {
            if self.next_is_inline() {
                let inline = self.collect_loose_inline();
                if !inline.is_empty() {
                    children.push(paragraph_or_image(inline));
                }
                continue;
            }
            let Some((event, range)) = self.events.next() else {
                break;
            };
            if matches!(&event, Event::End(tag_end) if *tag_end == end) {
                break;
            }
            if let Some(block) = self.block_from_event(event, range) {
                children.push(block);
            }
        }
        children
    }

    fn collect_list_items(&mut self, end: TagEnd) -> Vec<ListItem> {
        let mut items = Vec::new();
        while let Some((event, source_range)) = self.events.next() {
            match event {
                Event::Start(Tag::Item) => {
                    // A marker already seen belongs to the enclosing item.
                    let enclosing_task = self.pending_task.take();
                    let children = self.collect_blocks_until(TagEnd::Item);
                    let task = self.pending_task.take();
                    self.pending_task = enclosing_task;
                    items.push(ListItem {
                        task,
                        children,
                        source_range,
                    });
                }
                Event::End(tag_end) if tag_end == end => break,
                _ => {}
            }
        }
        items
    }

    fn collect_table(&mut self, alignments: Vec<Alignment>) -> Table {
        let mut table = Table {
            alignments: alignments
                .into_iter()
                .map(|alignment| match alignment {
                    Alignment::None => ColumnAlignment::None,
                    Alignment::Left => ColumnAlignment::Left,
                    Alignment::Center => ColumnAlignment::Center,
                    Alignment::Right => ColumnAlignment::Right,
                })
                .collect(),
            header: Vec::new(),
            rows: Vec::new(),
        };
        let mut in_head = false;
        while let Some((event, range)) = self.events.next() {
            match event {
                Event::Start(Tag::TableHead) => in_head = true,
                Event::End(TagEnd::TableHead) => in_head = false,
                Event::Start(Tag::TableRow) => table.rows.push(Vec::new()),
                Event::Start(Tag::TableCell) => {
                    let cell = self
                        .collect_inline_until(TagEnd::TableCell, range.len())
                        .finish();
                    if in_head {
                        table.header.push(cell);
                    } else if let Some(row) = table.rows.last_mut() {
                        row.push(cell);
                    }
                }
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        table
    }

    /// Inline events through `end`, from `source_len` bytes of source.
    ///
    /// Their text, stripped of markup, is nearly always shorter than its
    /// source, so room for that much is reserved up front rather than the
    /// text being copied again each time it outgrows its buffer. Up to
    /// [`MAX_INLINE_RESERVE`]: a paragraph that is mostly markup, as an image
    /// with a pasted `data:` URL, would otherwise reserve megabytes it never
    /// uses.
    fn collect_inline_until(&mut self, end: TagEnd, source_len: usize) -> InlineBuilder {
        let mut inline = InlineBuilder::with_capacity(source_len.min(MAX_INLINE_RESERVE));
        while let Some((event, range)) = self.events.next() {
            if matches!(&event, Event::End(tag_end) if *tag_end == end) {
                break;
            }
            self.push_inline(&mut inline, event, range);
        }
        inline
    }

    /// Inline events up to, but not including, the next block-level event.
    fn collect_loose_inline(&mut self) -> InlineBuilder {
        let mut inline = InlineBuilder::default();
        while self.next_is_inline() {
            let Some((event, range)) = self.events.next() else {
                break;
            };
            self.push_inline(&mut inline, event, range);
        }
        inline
    }

    fn next_is_inline(&mut self) -> bool {
        let Some((event, _)) = self.events.peek() else {
            return false;
        };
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

    fn push_inline(&mut self, inline: &mut InlineBuilder, event: Event<'a>, range: Range<usize>) {
        match event {
            Event::Text(text) => {
                inline.push_source_text(&text, literal_prefix(self.source, range, &text));
            }
            Event::Code(code) | Event::InlineMath(code) => inline.push_code(&code),
            Event::InlineHtml(html) => inline.push_code(&html),
            Event::FootnoteReference(label) => {
                let number = self.footnote_number(&label);
                inline.push_style(InlineStyle::FOOTNOTE);
                inline.push_text(&superscript(number));
                inline.pop_style(InlineStyle::FOOTNOTE);
            }
            // A single newline breaks the line, as in Obsidian and Typora,
            // rather than joining the lines as CommonMark does.
            Event::SoftBreak | Event::HardBreak => inline.push_hard_break(),
            Event::TaskListMarker(checked) => self.pending_task = Some(checked),
            Event::Start(Tag::Emphasis) => inline.push_style(InlineStyle::EMPHASIS),
            Event::End(TagEnd::Emphasis) => inline.pop_style(InlineStyle::EMPHASIS),
            Event::Start(Tag::Strong) => inline.push_style(InlineStyle::STRONG),
            Event::End(TagEnd::Strong) => inline.pop_style(InlineStyle::STRONG),
            Event::Start(Tag::Strikethrough) => inline.push_style(InlineStyle::STRIKETHROUGH),
            Event::End(TagEnd::Strikethrough) => inline.pop_style(InlineStyle::STRIKETHROUGH),
            Event::Start(Tag::Link {
                link_type: LinkType::WikiLink { .. },
                dest_url,
                ..
            }) => inline.start_link(&wiki_target(&dest_url)),
            Event::Start(Tag::Link { dest_url, .. }) => inline.start_link(&dest_url),
            Event::End(TagEnd::Link) => inline.end_link(),
            Event::Start(Tag::Image { dest_url, .. }) => inline.start_image(&dest_url),
            Event::End(TagEnd::Image) => inline.end_image(),
            _ => {}
        }
    }

    fn collect_text_until(&mut self, end: TagEnd) -> Arc<str> {
        let mut text = String::new();
        for (event, _) in self.events.by_ref() {
            match event {
                Event::Text(chunk) | Event::Html(chunk) => text.push_str(&chunk),
                Event::End(tag_end) if tag_end == end => break,
                _ => {}
            }
        }
        if text.ends_with('\n') {
            text.pop();
        }
        text.into()
    }

    fn skip_until(&mut self, end: TagEnd) {
        let mut depth = 0usize;
        for (event, _) in self.events.by_ref() {
            match event {
                Event::Start(tag) if tag.to_end() == end => depth += 1,
                Event::End(tag_end) if tag_end == end => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
    }
}

fn paragraph_or_image(inline: InlineBuilder) -> BlockKind {
    match inline.sole_image() {
        Some((url, alt)) => BlockKind::Image(Image { url, alt }),
        None => BlockKind::Paragraph(inline.finish()),
    }
}

/// A quote whose first line is `[!kind]`, with an optional `+` or `-` and
/// title after it, as a callout; any other quote as it is.
fn callout_or_quote(mut children: Vec<BlockKind>) -> BlockKind {
    let Some(BlockKind::Paragraph(first)) = children.first() else {
        return BlockKind::Quote(children);
    };
    let text = first.text();
    let line_end = text.find('\n').unwrap_or(text.len());
    let Some((kind, title_start)) = callout_header(&text[..line_end]) else {
        return BlockKind::Quote(children);
    };
    let title_range = trim_range(text, title_start..line_end);
    let title = (!title_range.is_empty()).then(|| first.slice(title_range));
    let body = (line_end < text.len()).then(|| first.slice(line_end + 1..text.len()));
    match body {
        Some(body) => children[0] = BlockKind::Paragraph(body),
        None => {
            children.remove(0);
        }
    }
    BlockKind::Callout(Callout {
        kind,
        title,
        children,
    })
}

/// The kind of a callout whose first line is `line`, lowercased, and where
/// its title starts: `[!Tip]- Title` is a `tip` titled from offset 8.
pub fn callout_header(line: &str) -> Option<(Arc<str>, usize)> {
    let kind_end = line.strip_prefix("[!")?.find(']')? + 2;
    let kind = &line[2..kind_end];
    if kind.is_empty()
        || !kind
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    // `+` and `-` fold the callout in Obsidian; the preview shows it open.
    let mut title_start = kind_end + 1;
    if line[title_start..].starts_with(['+', '-']) {
        title_start += 1;
    }
    Some((kind.to_lowercase().into(), title_start))
}

/// `range` of `text` without whitespace at either end.
fn trim_range(text: &str, range: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let slice = &text[range.clone()];
    let start = range.start + (slice.len() - slice.trim_start().len());
    let end = range.end - (slice.len() - slice.trim_end().len());
    start..end.max(start)
}

pub(crate) fn quote_kind_name(kind: BlockQuoteKind) -> &'static str {
    match kind {
        BlockQuoteKind::Note => "note",
        BlockQuoteKind::Tip => "tip",
        BlockQuoteKind::Important => "important",
        BlockQuoteKind::Warning => "warning",
        BlockQuoteKind::Caution => "caution",
    }
}

/// The file a `[[wikilink]]` names: `Note` or `Note#Heading` is a Markdown
/// file beside the document unless it has an extension of its own.
pub(crate) fn wiki_target(target: &str) -> String {
    let (page, anchor) = match target.split_once('#') {
        Some((page, anchor)) => (page, Some(anchor)),
        None => (target, None),
    };
    let mut url = page.trim().to_string();
    if !url.is_empty() && std::path::Path::new(&url).extension().is_none() {
        url.push_str(".md");
    }
    if let Some(anchor) = anchor {
        url.push('#');
        url.push_str(anchor);
    }
    url
}

/// The top-level `key: value` entries of YAML front matter. This reads the
/// flat shape notes use, not all of YAML: an indented `- item` list joins
/// into one value, a `|` or `>` block keeps or folds its lines, and other
/// indented lines are kept as written.
pub(crate) fn parse_properties(yaml: &str) -> Vec<Property> {
    struct Entry {
        key: String,
        value: String,
        /// What joins the value's indented lines: a newline, or for a `>`
        /// block, a space.
        joiner: &'static str,
    }
    let mut entries: Vec<Entry> = Vec::new();
    for line in yaml.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if !indented && let Some((key, value)) = line.split_once(':') {
            let value = value.trim();
            let (value, joiner) = match value {
                "|" | "|-" | "|+" => ("", "\n"),
                ">" | ">-" | ">+" => ("", " "),
                value => (unquote(value), "\n"),
            };
            entries.push(Entry {
                key: key.trim().to_string(),
                value: value.to_string(),
                joiner,
            });
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            return Vec::new();
        };
        let item = line.trim();
        let list_item = item.strip_prefix("- ").map(unquote);
        if !entry.value.is_empty() {
            entry.value.push_str(if list_item.is_some() {
                ", "
            } else {
                entry.joiner
            });
        }
        entry.value.push_str(list_item.unwrap_or(item));
    }
    entries
        .into_iter()
        .filter(|entry| !entry.key.is_empty())
        .map(|Entry { key, value, .. }| {
            let value = match value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
                Some(list) => list
                    .split(',')
                    .map(|item| unquote(item.trim()))
                    .collect::<Vec<_>>()
                    .join(", "),
                None => value,
            };
            Property {
                key: key.into(),
                value: value.into(),
            }
        })
        .collect()
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|value| value.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

pub(crate) fn is_inline_tag(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Superscript
            | Tag::Subscript
            | Tag::Link { .. }
            | Tag::Image { .. }
    )
}

pub(crate) fn is_inline_tag_end(tag_end: &TagEnd) -> bool {
    matches!(
        tag_end,
        TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::Link
            | TagEnd::Image
    )
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// A heading's text as the outline names it and its anchor is made from:
/// without note references. A note's number depends on the notes above the
/// heading, and the outline is read from the headings alone, so it would
/// count differently; a link to the heading must not break when a note is
/// added above it either.
fn outline_text(text: &InlineText) -> Arc<str> {
    let mut notes = text
        .runs()
        .iter()
        .filter(|run| run.style().contains(InlineStyle::FOOTNOTE))
        .map(|run| run.range())
        .peekable();
    if notes.peek().is_none() {
        return text.text().clone();
    }
    let source = text.text();
    let mut outline = String::with_capacity(source.len());
    let mut at = 0;
    for note in notes {
        outline.push_str(&source[at..note.start]);
        at = note.end;
    }
    outline.push_str(&source[at..]);
    outline.into()
}

/// `number` in superscript digits, as a note reference reads in print.
fn superscript(number: usize) -> String {
    const DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    number
        .to_string()
        .chars()
        .map(|digit| DIGITS[digit.to_digit(10).unwrap_or(0) as usize])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(source: &str) -> Vec<BlockKind> {
        MarkdownDocument::parse(source)
            .blocks()
            .iter()
            .map(|block| block.kind().clone())
            .collect()
    }

    fn paragraph(kind: &BlockKind) -> &InlineText {
        match kind {
            BlockKind::Paragraph(text) => text,
            other => panic!("expected a paragraph, got {other:?}"),
        }
    }

    #[test]
    fn numbers_footnotes_in_the_order_they_first_appear() {
        // `early` is defined before any reference, so it is note 1; `b` is
        // referenced twice and keeps one number.
        let mut source = String::from("[^early]: First.\n\nText[^b] and[^a] and[^b] and[^early].");
        for ix in 0..9 {
            source.push_str(&format!(" n[^n{ix}]"));
        }
        // References to notes with no definition stay text, so define all.
        source.push_str("\n\n[^a]: A.\n[^b]: B.\n\nBetween.\n\n");
        for ix in 0..9 {
            source.push_str(&format!("[^n{ix}]: N{ix}.\n"));
        }
        let kinds = kinds(&source);

        let text = paragraph(&kinds[1]);
        assert!(text.text().starts_with("Text² and³ and² and¹."));
        assert!(text.text().ends_with(" n¹²"));
        let note_runs = text
            .runs()
            .iter()
            .filter(|run| run.style().contains(InlineStyle::FOOTNOTE))
            .count();
        assert_eq!(note_runs, 13);

        let notes: Vec<_> = kinds
            .iter()
            .filter_map(|kind| match kind {
                BlockKind::Footnote(note) => Some(note),
                _ => None,
            })
            .collect();
        let numbers: Vec<_> = notes
            .iter()
            .map(|note| (note.label().as_ref(), note.number(), note.starts_notes()))
            .take(5)
            .collect();
        // Each run of notes starts after other text: `early`, then `a` and
        // `b` together, then `n0` to `n8` after "Between."
        assert_eq!(
            numbers,
            [
                ("early", 1, true),
                ("a", 3, true),
                ("b", 2, false),
                ("n0", 4, true),
                ("n1", 5, false),
            ]
        );
        assert_eq!(notes.last().map(|note| note.number()), Some(12));
    }

    #[test]
    fn a_reference_shares_its_number_with_a_note_spelled_in_another_case() {
        let kinds = kinds("A[^Note] b[^ü].\n\n[^note]: Lower.\n[^Ü]: Upper.\n");
        assert_eq!(paragraph(&kinds[0]).text().as_ref(), "A¹ b².");
        let numbers: Vec<_> = kinds[1..]
            .iter()
            .map(|kind| match kind {
                BlockKind::Footnote(note) => note.number(),
                other => panic!("expected a note, got {other:?}"),
            })
            .collect();
        assert_eq!(numbers, [1, 2]);
    }

    #[test]
    fn note_references_stay_out_of_heading_anchors() {
        // The heading's note is number 2 in the document but would be 1 to
        // an outline read from the headings alone.
        let source = "Text[^a].\n\n## Intro[^b] and ==more==[^a]\n\n[^a]: A.\n[^b]: B.\n";
        let document = MarkdownDocument::parse(source);
        let BlockKind::Heading(heading) = document.blocks()[1].kind() else {
            panic!("expected a heading");
        };
        assert_eq!(heading.text().text().as_ref(), "Intro² and more¹");
        for outline in [document.outline(), &Outline::parse(source)] {
            let heading = &outline.headings()[0];
            assert_eq!(heading.text().as_ref(), "Intro and more");
            assert_eq!(heading.anchor().as_ref(), "intro-and-more");
        }
    }

    #[test]
    fn splits_top_level_blocks_with_source_ranges() {
        let source = "# Title\n\nSome *text*.\n\n---\n";
        let document = MarkdownDocument::parse(source);
        let blocks = document.blocks();
        assert_eq!(blocks.len(), 3);
        assert_eq!(&source[blocks[0].source_range()], "# Title\n");
        assert!(matches!(blocks[2].kind(), BlockKind::Rule));
    }

    #[test]
    fn a_single_newline_breaks_the_line() {
        let kinds = kinds("first line\nsecond line  \nthird line");
        assert_eq!(
            &**paragraph(&kinds[0]).text(),
            "first line\nsecond line\nthird line"
        );
    }

    #[test]
    fn inline_styles_are_flattened_into_runs() {
        let kinds = kinds("plain **bold *both*** `code` [link](https://x.dev)");
        let text = paragraph(&kinds[0]);
        assert_eq!(&**text.text(), "plain bold both code link");
        let styles: Vec<_> = text
            .runs()
            .iter()
            .map(|run| (&text.text()[run.range()], run.style()))
            .collect();
        assert_eq!(styles[0], ("bold ", InlineStyle::STRONG));
        assert!(styles[1].1.contains(InlineStyle::STRONG));
        assert!(styles[1].1.contains(InlineStyle::EMPHASIS));
        assert_eq!(styles[2], ("code", InlineStyle::CODE));
        assert_eq!(styles[3], ("link", InlineStyle::LINK));
        assert_eq!(&**text.links()[0].url(), "https://x.dev");
    }

    #[test]
    fn tight_and_task_lists_keep_their_content() {
        let kinds = kinds("- [x] done\n- [ ] todo\n  - nested\n");
        let BlockKind::List(list) = &kinds[0] else {
            panic!("expected a list");
        };
        assert_eq!(list.start(), None);
        assert_eq!(list.items().len(), 2);
        assert_eq!(list.items()[0].task(), Some(true));
        assert_eq!(list.items()[1].task(), Some(false));
        assert_eq!(&**paragraph(&list.items()[0].children()[0]).text(), "done");
        assert!(matches!(list.items()[1].children()[1], BlockKind::List(_)));
    }

    #[test]
    fn ordered_lists_keep_their_start() {
        let kinds = kinds("3. three\n4. four\n");
        let BlockKind::List(list) = &kinds[0] else {
            panic!("expected a list");
        };
        assert_eq!(list.start(), Some(3));
    }

    #[test]
    fn fenced_code_keeps_language_and_drops_trailing_newline() {
        let kinds = kinds("```rust title=x\nfn main() {}\n```\n");
        let BlockKind::Code(code) = &kinds[0] else {
            panic!("expected code");
        };
        assert_eq!(code.language().map(|l| &**l), Some("rust"));
        assert_eq!(&**code.code(), "fn main() {}");
    }

    #[test]
    fn tables_split_header_and_rows() {
        let kinds = kinds("| a | b |\n|:--|--:|\n| 1 | 2 |\n| 3 | 4 |\n");
        let BlockKind::Table(table) = &kinds[0] else {
            panic!("expected a table");
        };
        assert_eq!(table.column_count(), 2);
        assert_eq!(table.alignments()[1], ColumnAlignment::Right);
        assert_eq!(&**table.header()[0].text(), "a");
        assert_eq!(table.rows().len(), 2);
        assert_eq!(&**table.rows()[1][1].text(), "4");
    }

    #[test]
    fn a_lone_image_becomes_an_image_block() {
        let kinds = kinds("![A cat](cat.png)\n\nText ![inline](x.png)\n");
        assert!(
            matches!(&kinds[0], BlockKind::Image(image) if &**image.url() == "cat.png" && &**image.alt() == "A cat")
        );
        assert!(matches!(&kinds[1], BlockKind::Paragraph(_)));
    }

    #[test]
    fn front_matter_becomes_properties() {
        let kinds =
            kinds("---\ntitle: \"Notes\"\ntags:\n  - a\n  - b\naliases: [x, 'y']\n---\n\nBody\n");
        let BlockKind::FrontMatter(properties) = &kinds[0] else {
            panic!("expected front matter, got {:?}", kinds[0]);
        };
        let pairs: Vec<_> = properties
            .iter()
            .map(|p| (&**p.key(), &**p.value()))
            .collect();
        assert_eq!(
            pairs,
            [("title", "Notes"), ("tags", "a, b"), ("aliases", "x, y")]
        );
    }

    #[test]
    fn front_matter_blocks_keep_or_fold_their_lines() {
        let kinds = kinds(
            "---\nsummary: >\n  One line\n  continued.\npoem: |\n  First\n  Second\nurl: https://x.dev/a\n---\n",
        );
        let BlockKind::FrontMatter(properties) = &kinds[0] else {
            panic!("expected front matter, got {:?}", kinds[0]);
        };
        let values: Vec<_> = properties.iter().map(|p| &**p.value()).collect();
        assert_eq!(
            values,
            ["One line continued.", "First\nSecond", "https://x.dev/a"]
        );
    }

    #[test]
    fn front_matter_without_keys_stays_yaml() {
        let kinds = kinds("---\n- just\n- a list\n---\n");
        assert!(
            matches!(&kinds[0], BlockKind::Code(code) if code.language().map(|l| &**l) == Some("yaml"))
        );
    }

    #[test]
    fn obsidian_callouts_keep_kind_title_and_body() {
        let kinds = kinds("> [!Tip]- Read **this**\n> Body text.\n");
        let BlockKind::Callout(callout) = &kinds[0] else {
            panic!("expected a callout, got {:?}", kinds[0]);
        };
        assert_eq!(&**callout.kind(), "tip");
        let title = callout.title().unwrap();
        assert_eq!(&**title.text(), "Read this");
        assert_eq!(title.runs()[0].style(), InlineStyle::STRONG);
        assert_eq!(&**paragraph(&callout.children()[0]).text(), "Body text.");
    }

    #[test]
    fn github_alerts_are_callouts() {
        let kinds = kinds("> [!WARNING]\n> Careful.\n");
        let BlockKind::Callout(callout) = &kinds[0] else {
            panic!("expected a callout, got {:?}", kinds[0]);
        };
        assert_eq!(&**callout.kind(), "warning");
        assert!(callout.title().is_none());
    }

    #[test]
    fn plain_quotes_stay_quotes() {
        assert!(matches!(kinds("> [link] text\n")[0], BlockKind::Quote(_)));
        assert!(matches!(kinds("> just a quote\n")[0], BlockKind::Quote(_)));
    }

    #[test]
    fn wikilinks_point_at_markdown_files() {
        let kinds = kinds("See [[Weekly Review]], [[plan#Goals|the goals]] and [[pic.png]].");
        let text = paragraph(&kinds[0]);
        assert_eq!(&**text.text(), "See Weekly Review, the goals and pic.png.");
        let urls: Vec<_> = text.links().iter().map(|link| &**link.url()).collect();
        assert_eq!(urls, ["Weekly Review.md", "plan.md#Goals", "pic.png"]);
    }

    #[test]
    fn highlights_strip_their_markers() {
        let kinds = kinds("a ==marked **bold**== b, x == y, `==code==`");
        let text = paragraph(&kinds[0]);
        assert_eq!(&**text.text(), "a marked bold b, x == y, ==code==");
        let styled: Vec<_> = text
            .runs()
            .iter()
            .map(|run| (&text.text()[run.range()], run.style()))
            .collect();
        assert_eq!(styled[0], ("marked ", InlineStyle::HIGHLIGHT));
        assert!(styled[1].1.contains(InlineStyle::HIGHLIGHT));
        assert!(styled[1].1.contains(InlineStyle::STRONG));
        assert_eq!(styled[2], ("==code==", InlineStyle::CODE));
    }

    #[test]
    fn escaped_highlight_markers_stay_as_typed() {
        let kinds = kinds(r"\==text== and ==a\==b== and \\==c==");
        let text = paragraph(&kinds[0]);
        assert_eq!(&**text.text(), r"==text== and a==b and \c");
        let highlighted: Vec<_> = text
            .runs()
            .iter()
            .filter(|run| run.style() == InlineStyle::HIGHLIGHT)
            .map(|run| &text.text()[run.range()])
            .collect();
        // An escaped `=` neither opens, closes, nor joins a marker; an
        // escaped backslash leaves the marker after it alone.
        assert_eq!(highlighted, ["a==b", "c"]);
    }

    #[test]
    fn entity_markers_stay_as_typed() {
        let kinds = kinds("&#61;&#61;text&#61;&#61; ==x&#61;==");
        let text = paragraph(&kinds[0]);
        assert_eq!(&**text.text(), "==text== x=");
        assert_eq!(&text.text()[text.runs()[0].range()], "x=");
    }

    #[test]
    fn only_a_whole_entity_is_literal() {
        let source = "&#61;&#61;a&#61;&#61; and &amp;==b==";
        let kinds = kinds(source);
        let text = paragraph(&kinds[0]);
        assert_eq!(&**text.text(), "==a== and &b");
        assert_eq!(&text.text()[text.runs()[0].range()], "b");
        // Text that merely follows an ampersand is not an entity.
        assert_eq!(literal_prefix("&x==", 0..4, "&x=="), 0);
        assert_eq!(literal_prefix("&#61;==", 0..7, "==="), 0);
        assert_eq!(literal_prefix("&#61;", 0..5, "="), 1);
    }

    #[test]
    fn escaped_markers_in_callout_titles_stay_as_typed() {
        let kinds = kinds("> [!note] \\==Title==\n> Body\n");
        let BlockKind::Callout(callout) = &kinds[0] else {
            panic!("expected a callout, got {:?}", kinds[0]);
        };
        let title = callout.title().unwrap();
        assert_eq!(&**title.text(), "==Title==");
        assert!(title.runs().is_empty());
    }

    #[test]
    fn highlights_keep_links_in_place() {
        let kinds = kinds("==hi== [link](https://x.dev)");
        let text = paragraph(&kinds[0]);
        assert_eq!(&text.text()[text.links()[0].range()], "link");
    }

    #[test]
    fn identical_blocks_get_distinct_ids() {
        let document = MarkdownDocument::parse("same\n\nsame\n");
        let [first, second] = document.blocks() else {
            panic!("expected two blocks");
        };
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert_ne!(first.id(), second.id());
    }

    #[test]
    fn maps_source_offsets_to_blocks() {
        let source = "# A\n\npara\n\n- item\n";
        let document = MarkdownDocument::parse(source);
        assert_eq!(document.block_ix_for_offset(0), Some(0));
        assert_eq!(
            document.block_ix_for_offset(source.find("para").unwrap() + 2),
            Some(1)
        );
        assert_eq!(document.block_ix_for_offset(source.len()), Some(2));
        assert_eq!(MarkdownDocument::parse("").block_ix_for_offset(0), None);
    }

    #[test]
    fn counts_words_and_lines() {
        let stats = MarkdownDocument::parse("one two\nthree\n").stats();
        assert_eq!((stats.words(), stats.lines()), (3, 2));
    }
}
