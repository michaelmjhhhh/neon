use std::ops::Range;
use std::sync::Arc;

/// A set of inline text styles. Styles combine, so a run may be both strong
/// and emphasized.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct InlineStyle(u8);

impl InlineStyle {
    pub const STRONG: Self = Self(1 << 0);
    pub const EMPHASIS: Self = Self(1 << 1);
    pub const STRIKETHROUGH: Self = Self(1 << 2);
    pub const CODE: Self = Self(1 << 3);
    pub const LINK: Self = Self(1 << 4);
    /// `==marked==` text, as in Obsidian and Typora.
    pub const HIGHLIGHT: Self = Self(1 << 5);
    /// A footnote reference, its number in superscript digits.
    pub const FOOTNOTE: Self = Self(1 << 6);

    pub fn is_plain(self) -> bool {
        self.0 == 0
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub(crate) fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub(crate) fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

/// A styled byte range of an [`InlineText`]. Runs are sorted, never overlap,
/// and only cover text that has a style.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlineRun {
    range: Range<usize>,
    style: InlineStyle,
}

impl InlineRun {
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    pub fn style(&self) -> InlineStyle {
        self.style
    }
}

/// A link target over a byte range of an [`InlineText`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlineLink {
    range: Range<usize>,
    url: Arc<str>,
}

impl InlineLink {
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    pub fn url(&self) -> &Arc<str> {
        &self.url
    }
}

/// Inline content flattened to one string with styled runs and links.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct InlineText {
    text: Arc<str>,
    runs: Vec<InlineRun>,
    links: Vec<InlineLink>,
}

impl InlineText {
    pub fn text(&self) -> &Arc<str> {
        &self.text
    }

    pub fn runs(&self) -> &[InlineRun] {
        &self.runs
    }

    pub fn links(&self) -> &[InlineLink] {
        &self.links
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The part of this text in `range`, with the runs and links over it.
    pub(crate) fn slice(&self, range: Range<usize>) -> InlineText {
        let clip = |other: Range<usize>| {
            let start = other.start.max(range.start);
            let end = other.end.min(range.end);
            (start < end).then(|| start - range.start..end - range.start)
        };
        InlineText {
            text: self.text[range.clone()].into(),
            runs: self
                .runs
                .iter()
                .filter_map(|run| {
                    Some(InlineRun {
                        range: clip(run.range())?,
                        style: run.style,
                    })
                })
                .collect(),
            links: self
                .links
                .iter()
                .filter_map(|link| {
                    Some(InlineLink {
                        range: clip(link.range())?,
                        url: link.url.clone(),
                    })
                })
                .collect(),
        }
    }
}

/// Accumulates inline events into an [`InlineText`].
#[derive(Default)]
pub(crate) struct InlineBuilder {
    text: String,
    runs: Vec<InlineRun>,
    links: Vec<InlineLink>,
    style: InlineStyle,
    /// Start offset and target of each link currently open.
    open_links: Vec<(usize, Arc<str>)>,
    /// Images seen, with the byte range their alt text occupies.
    images: Vec<(Range<usize>, Arc<str>)>,
    open_images: Vec<(usize, Arc<str>)>,
    /// Byte ranges written as an escape or entity, such as the `=` of `\=`,
    /// which stay as typed rather than open or close a highlight.
    literal: Vec<Range<usize>>,
}

impl InlineBuilder {
    pub(crate) fn with_capacity(text: usize) -> Self {
        Self {
            text: String::with_capacity(text),
            ..Self::default()
        }
    }

    pub(crate) fn push_text(&mut self, text: &str) {
        self.push_styled(text, self.style);
    }

    /// Text whose first `literal` bytes were escaped in the source.
    pub(crate) fn push_source_text(&mut self, text: &str, literal: usize) {
        let start = self.text.len();
        if literal > 0 {
            self.literal.push(start..start + literal);
        }
        self.push_text(text);
    }

    pub(crate) fn push_code(&mut self, code: &str) {
        let mut style = self.style;
        style.insert(InlineStyle::CODE);
        self.push_styled(code, style);
    }

    pub(crate) fn push_hard_break(&mut self) {
        self.push_text("\n");
    }

    pub(crate) fn push_style(&mut self, style: InlineStyle) {
        self.style.insert(style);
    }

    pub(crate) fn pop_style(&mut self, style: InlineStyle) {
        self.style.remove(style);
    }

    pub(crate) fn start_link(&mut self, url: &str) {
        self.open_links.push((self.text.len(), url.into()));
        self.style.insert(InlineStyle::LINK);
    }

    pub(crate) fn end_link(&mut self) {
        if let Some((start, url)) = self.open_links.pop() {
            let range = start..self.text.len();
            if !range.is_empty() {
                self.links.push(InlineLink { range, url });
            }
        }
        if self.open_links.is_empty() {
            self.style.remove(InlineStyle::LINK);
        }
    }

    pub(crate) fn start_image(&mut self, url: &str) {
        self.open_images.push((self.text.len(), url.into()));
        self.style.insert(InlineStyle::EMPHASIS);
    }

    pub(crate) fn end_image(&mut self) {
        if let Some((start, url)) = self.open_images.pop() {
            self.images.push((start..self.text.len(), url));
        }
        if self.open_images.is_empty() {
            self.style.remove(InlineStyle::EMPHASIS);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty() && self.images.is_empty()
    }

    /// The single image this content consists of, apart from whitespace.
    pub(crate) fn sole_image(&self) -> Option<(Arc<str>, Arc<str>)> {
        let [(range, url)] = self.images.as_slice() else {
            return None;
        };
        let outside = self.text[..range.start]
            .chars()
            .chain(self.text[range.end..].chars());
        if outside.clone().any(|c| !c.is_whitespace()) {
            return None;
        }
        Some((url.clone(), self.text[range.clone()].into()))
    }

    pub(crate) fn finish(self) -> InlineText {
        if memchr::memchr(b'=', self.text.as_bytes()).is_none() {
            return InlineText {
                text: self.text.into(),
                runs: self.runs,
                links: self.links,
            };
        }
        let markers = highlight_markers(&self.text, |ix| {
            // Runs are sorted and disjoint: the one at `ix`, if any, is the
            // first that ends after it.
            let run = self.runs.partition_point(|run| run.range.end <= ix);
            is_in(&self.literal, ix)
                || self.runs.get(run).is_some_and(|run| {
                    run.range.start <= ix && run.style.contains(InlineStyle::CODE)
                })
        });
        if markers.is_empty() {
            return InlineText {
                text: self.text.into(),
                runs: self.runs,
                links: self.links,
            };
        }
        apply_highlights(&self.text, &self.runs, &self.links, &markers)
    }

    fn push_styled(&mut self, text: &str, style: InlineStyle) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        if style.is_plain() {
            return;
        }
        match self.runs.last_mut() {
            Some(last) if last.style == style && last.range.end == start => {
                last.range.end = self.text.len();
            }
            _ => self.runs.push(InlineRun {
                range: start..self.text.len(),
                style,
            }),
        }
    }
}

/// How many leading bytes of a text event's `text` stand for something else
/// in the source: an escaped character, as the `=` of `\=`, or an entity,
/// as `&#61;`. Such text is literal and is never markup.
///
/// The parser drops an escape's backslash, so the text starts just after
/// it; an odd run of backslashes before the text ends in an escape.
pub(crate) fn literal_prefix(source: &str, range: Range<usize>, text: &str) -> usize {
    let bytes = source.as_bytes();
    // The parser gives an entity an event of its own; only a range that is
    // exactly one entity, `&` through `;`, counts as one.
    if !range.is_empty()
        && bytes.get(range.start) == Some(&b'&')
        && let Some(written) = source.get(range.clone())
        && written.find(';') == Some(written.len() - 1)
        && written != text
    {
        return text.len();
    }
    let start = range.start.min(bytes.len());
    if start == 0 || bytes[start - 1] != b'\\' {
        return 0;
    }
    let backslashes = bytes[..start]
        .iter()
        .rev()
        .take_while(|&&byte| byte == b'\\')
        .count();
    if backslashes % 2 == 1 {
        text.chars().next().map_or(0, char::len_utf8)
    } else {
        0
    }
}

/// Whether `ix` falls in one of the sorted, disjoint `ranges`.
pub(crate) fn is_in(ranges: &[Range<usize>], ix: usize) -> bool {
    let after = ranges.partition_point(|range| range.end <= ix);
    ranges.get(after).is_some_and(|range| range.start <= ix)
}

/// Where `==` opens and closes a highlight, as pairs of marker offsets.
///
/// Like strikethrough, an opening marker is followed by text and a closing
/// one follows text, so `a == b` stays as written. A highlight ends with its
/// line. Bytes for which `is_literal` holds, inside code or escaped, are
/// text: they neither form a marker nor join one into a longer run.
pub(crate) fn highlight_markers(
    text: &str,
    is_literal: impl Fn(usize) -> bool,
) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let Some(mut ix) = memchr::memchr(b'=', bytes) else {
        return Vec::new();
    };
    let is_equals = |ix: usize| bytes.get(ix) == Some(&b'=') && !is_literal(ix);
    let mut pairs = Vec::new();
    let mut open = None;
    while ix < bytes.len() {
        let Some(rel) = memchr::memchr2(b'=', b'\n', &bytes[ix..]) else {
            break;
        };
        ix += rel;
        if bytes[ix] == b'\n' {
            open = None;
            ix += 1;
            continue;
        }
        let is_marker = is_equals(ix)
            && is_equals(ix + 1)
            && !is_equals(ix + 2)
            && (ix == 0 || !is_equals(ix - 1));
        if !is_marker {
            ix += 1;
            continue;
        }
        let before = text[..ix].chars().next_back();
        let after = text[ix + 2..].chars().next();
        match open {
            Some(start) if ix > start + 2 && before.is_some_and(|c| !c.is_whitespace()) => {
                pairs.push((start, ix));
                open = None;
            }
            _ if after.is_some_and(|c| !c.is_whitespace()) => open = Some(ix),
            _ => {}
        }
        ix += 2;
    }
    pairs
}

/// `text` without the highlight markers, its runs and links moved to match,
/// and the text between each pair of markers highlighted.
fn apply_highlights(
    text: &str,
    runs: &[InlineRun],
    links: &[InlineLink],
    pairs: &[(usize, usize)],
) -> InlineText {
    let markers: Vec<usize> = pairs
        .iter()
        .flat_map(|&(open, close)| [open, close])
        .collect();
    // Each marker before an offset moves it back by the marker's length.
    let map = |offset: usize| offset - 2 * markers.partition_point(|&marker| marker < offset);

    let mut stripped = String::with_capacity(text.len().saturating_sub(4 * pairs.len()));
    let mut copied = 0;
    for &marker in &markers {
        stripped.push_str(&text[copied..marker]);
        copied = marker + 2;
    }
    stripped.push_str(&text[copied..]);

    // Merge the sorted, disjoint style runs and highlight spans directly on
    // their endpoints instead of expanding to one byte per style.
    let mapped_runs: Vec<InlineRun> = runs
        .iter()
        .filter_map(|run| {
            let start = map(run.range.start);
            let end = map(run.range.end);
            (start < end).then_some(InlineRun {
                range: start..end,
                style: run.style,
            })
        })
        .collect();
    let highlights: Vec<Range<usize>> = pairs
        .iter()
        .filter_map(|&(open, close)| {
            let start = map(open + 2);
            let end = map(close);
            (start < end).then_some(start..end)
        })
        .collect();

    let mut merged: Vec<InlineRun> = Vec::with_capacity(mapped_runs.len() + highlights.len() * 2);
    let (mut r, mut h) = (0usize, 0usize);
    let mut pos = 0usize;
    loop {
        while r < mapped_runs.len() && mapped_runs[r].range.end <= pos {
            r += 1;
        }
        while h < highlights.len() && highlights[h].end <= pos {
            h += 1;
        }
        let next_start = match (mapped_runs.get(r), highlights.get(h)) {
            (Some(run), Some(hl)) => run.range.start.min(hl.start).max(pos),
            (Some(run), None) => run.range.start.max(pos),
            (None, Some(hl)) => hl.start.max(pos),
            (None, None) => break,
        };
        let mut style = InlineStyle::default();
        let mut next_end = usize::MAX;
        if let Some(run) = mapped_runs.get(r) {
            if run.range.start <= next_start {
                style.insert(run.style);
                next_end = next_end.min(run.range.end);
            } else {
                next_end = next_end.min(run.range.start);
            }
        }
        if let Some(hl) = highlights.get(h) {
            if hl.start <= next_start {
                style.insert(InlineStyle::HIGHLIGHT);
                next_end = next_end.min(hl.end);
            } else {
                next_end = next_end.min(hl.start);
            }
        }
        if !style.is_plain() && next_start < next_end {
            match merged.last_mut() {
                Some(last) if last.style == style && last.range.end == next_start => {
                    last.range.end = next_end;
                }
                _ => merged.push(InlineRun {
                    range: next_start..next_end,
                    style,
                }),
            }
        }
        pos = next_end;
    }

    let links = links
        .iter()
        .map(|link| InlineLink {
            range: map(link.range.start)..map(link.range.end),
            url: link.url.clone(),
        })
        .filter(|link| !link.range.is_empty())
        .collect();
    InlineText {
        text: stripped.into(),
        runs: merged,
        links,
    }
}
