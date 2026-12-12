//! Markdown parsing for the preview, independent of any UI framework.
//!
//! A document is a flat list of top-level [`Block`]s. Each block carries a
//! content fingerprint, so the renderer can compare two parses of an edited
//! document and lay out again only the blocks that changed, and a
//! [`BlockId`] that stays the same when blocks before it move. Text is
//! stored as `Arc<str>` so the renderer can share it without copying.

mod document;
mod events;
mod footnotes;
mod inline;
mod outline;
mod word_count;

pub use document::{
    Block, BlockId, BlockKind, Callout, CalloutTone, CodeBlock, ColumnAlignment, Footnote, Heading,
    Image, IncrementalUpdate, ListItem, MarkdownDocument, MarkdownList, PARSER_OPTIONS, Property,
    Table, callout_header, diff_ranges,
};
pub use events::{MarkdownEvent, events, events_with_outline};
pub use footnotes::FootnoteNumbers;
pub use inline::{InlineLink, InlineRun, InlineStyle, InlineText};
pub use outline::{
    Outline, OutlineHeading, TocEntry, indent_levels, is_toc_marker, percent_decoded, slugify,
};
pub use word_count::{WordCounter, count_words};
