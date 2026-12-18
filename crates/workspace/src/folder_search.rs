use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::ops::{Range, RangeInclusive};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use gpui_kit::SharedString;
use memchr::memmem::Finder;
use rayon::prelude::*;
use regex::{Regex, RegexBuilder};

pub(crate) const MAX_MATCHES: usize = 10_000;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 8 * 1024;
const PREVIEW_LEAD_COLUMNS: usize = 16;
const PREVIEW_MAX_BYTES: usize = 240;

const IDEOGRAPHIC_NUMBER_ZERO: char = '\u{3007}';
const CJK_EXTENSION_A: RangeInclusive<char> = '\u{3400}'..='\u{4DBF}';
const CJK_UNIFIED_IDEOGRAPHS: RangeInclusive<char> = '\u{4E00}'..='\u{9FFF}';
const CJK_COMPATIBILITY_IDEOGRAPHS: RangeInclusive<char> = '\u{F900}'..='\u{FAFF}';
const CJK_EXTENSIONS_B_TO_H: RangeInclusive<char> = '\u{20000}'..='\u{323AF}';
const CJK_PUNCTUATION: RangeInclusive<char> = '\u{3000}'..='\u{303F}';
const FULLWIDTH_FORMS: RangeInclusive<char> = '\u{FF00}'..='\u{FF60}';
const FULLWIDTH_SYMBOLS: RangeInclusive<char> = '\u{FFE0}'..='\u{FFE6}';

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SearchOptions {
    pub(crate) match_case: bool,
    pub(crate) whole_word: bool,
    pub(crate) regex: bool,
}

#[derive(Clone, Debug)]
enum Matcher {
    Literal(Finder<'static>),
    Regex(Regex),
}

#[derive(Clone, Debug)]
pub(crate) struct Query {
    matcher: Matcher,
    whole_word: bool,
}

impl Query {
    pub(crate) fn new(text: &str, options: SearchOptions) -> Result<Option<Self>, String> {
        if text.is_empty() {
            return Ok(None);
        }
        if !options.regex && options.match_case {
            return Ok(Some(Self {
                matcher: Matcher::Literal(Finder::new(text.as_bytes()).into_owned()),
                whole_word: options.whole_word,
            }));
        }
        let pattern = if options.regex {
            text.to_string()
        } else {
            regex::escape(text)
        };
        RegexBuilder::new(&pattern)
            .case_insensitive(!options.match_case)
            .multi_line(true)
            .crlf(true)
            .build()
            .map(|regex| {
                Some(Self {
                    matcher: Matcher::Regex(regex),
                    whole_word: options.whole_word,
                })
            })
            .map_err(|error| regex_problem(&error))
    }

    fn find_at(&self, text: &str, at: usize) -> Option<Range<usize>> {
        match &self.matcher {
            Matcher::Literal(finder) => {
                let offset = finder.find(&text.as_bytes()[at..])?;
                let start = at + offset;
                Some(start..start + finder.needle().len())
            }
            Matcher::Regex(regex) => regex.find_at(text, at).map(|found| found.range()),
        }
    }

    fn matches<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        let mut at = 0;
        std::iter::from_fn(move || {
            while at <= text.len() {
                let range = self.find_at(text, at)?;
                if range.is_empty() {
                    at = next_char(text, range.end);
                } else if self.whole_word && !is_whole_word(text, &range) {
                    at = next_char(text, range.start);
                } else {
                    at = range.end;
                    return Some(range);
                }
            }
            None
        })
    }
}

fn next_char(text: &str, ix: usize) -> usize {
    text[ix..]
        .chars()
        .next()
        .map_or(text.len() + 1, |c| ix + c.len_utf8())
}

fn regex_problem(error: &regex::Error) -> String {
    match error {
        regex::Error::Syntax(message) => {
            let reason = message
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or(message)
                .trim()
                .trim_start_matches("error: ");
            crate::workspace::sentence(reason)
        }
        regex::Error::CompiledTooBig(_) => "The pattern is too large.".to_string(),
        _ => crate::workspace::sentence(&error.to_string()),
    }
}

fn is_whole_word(text: &str, range: &Range<usize>) -> bool {
    fn joins(a: Option<char>, b: Option<char>) -> bool {
        a.is_some_and(is_latin_word) && b.is_some_and(is_latin_word)
    }
    let found = &text[range.clone()];
    !joins(
        text[..range.start].chars().next_back(),
        found.chars().next(),
    ) && !joins(found.chars().next_back(), text[range.end..].chars().next())
}

fn is_latin_word(c: char) -> bool {
    (c.is_alphanumeric() || c == '_') && !is_han(c)
}

fn is_han(c: char) -> bool {
    c == IDEOGRAPHIC_NUMBER_ZERO
        || CJK_EXTENSION_A.contains(&c)
        || CJK_UNIFIED_IDEOGRAPHS.contains(&c)
        || CJK_COMPATIBILITY_IDEOGRAPHS.contains(&c)
        || CJK_EXTENSIONS_B_TO_H.contains(&c)
}

fn display_columns(c: char) -> usize {
    let wide = is_han(c)
        || CJK_PUNCTUATION.contains(&c)
        || FULLWIDTH_FORMS.contains(&c)
        || FULLWIDTH_SYMBOLS.contains(&c);
    if wide { 2 } else { 1 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LineMatch {
    pub(crate) line: usize,
    pub(crate) columns: Range<usize>,
    pub(crate) preview: SharedString,
    pub(crate) highlight: Range<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct FileMatches {
    pub(crate) path: PathBuf,
    pub(crate) matches: Vec<LineMatch>,
}

struct LinePreview {
    text: String,
    highlight: Range<usize>,
}

pub(crate) fn search_text(query: &Query, text: &str, limit: usize) -> Vec<LineMatch> {
    let mut found = Vec::new();
    let mut scanned = 0;
    let mut line = 0;
    let mut line_start = 0;
    let mut line_end: Option<usize> = None;
    for range in query.matches(text) {
        if found.len() == limit {
            break;
        }
        let skipped = &text.as_bytes()[scanned..range.start];
        let newlines = memchr::memchr_iter(b'\n', skipped).count();
        if newlines > 0 {
            line += newlines;
            line_start = scanned + memchr::memrchr(b'\n', skipped).map_or(0, |ix| ix + 1);
            line_end = None;
        }
        scanned = range.start;
        let end = *line_end.get_or_insert_with(|| {
            memchr::memchr(b'\n', &text.as_bytes()[range.start..])
                .map_or(text.len(), |ix| range.start + ix)
        });
        let line_text = text[line_start..end]
            .strip_suffix('\r')
            .unwrap_or(&text[line_start..end]);
        let columns = range.start - line_start..range.end.min(end) - line_start;
        let columns = columns.start.min(line_text.len())..columns.end.min(line_text.len());
        let line_preview = preview(line_text, columns.clone());
        found.push(LineMatch {
            line,
            columns,
            preview: line_preview.text.into(),
            highlight: line_preview.highlight,
        });
    }
    found
}

fn preview(line: &str, columns: Range<usize>) -> LinePreview {
    let indent = line.len() - line.trim_start().len();
    let mut lead = columns.start;
    let mut width = 0;
    for (ix, c) in line[..columns.start].char_indices().rev() {
        width += display_columns(c);
        if width > PREVIEW_LEAD_COLUMNS {
            break;
        }
        lead = ix;
    }
    let mut start = lead.max(indent.min(columns.start));
    let mid_word = line[..start].chars().next_back().is_some_and(is_latin_word)
        && line[start..].chars().next().is_some_and(is_latin_word);
    if start > indent
        && mid_word
        && let Some((ix, space)) = line[start..columns.start]
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
    {
        start += ix + space.len_utf8();
    }
    if start > indent {
        start += line[start..columns.start].len() - line[start..columns.start].trim_start().len();
    }
    let mut end = line.len().min(start + PREVIEW_MAX_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let mut text = String::with_capacity(end - start + '…'.len_utf8());
    if start > indent {
        text.push('…');
    }
    let shift = text.len();
    text.push_str(&line[start..end]);
    let highlight = columns.start - start + shift..columns.end.min(end) - start + shift;
    LinePreview { text, highlight }
}

pub(crate) fn locate(query: &Query, line: &str, column: usize) -> Option<Range<usize>> {
    query
        .matches(line)
        .min_by_key(|range| range.start.abs_diff(column))
}

pub(crate) fn search_files(
    query: &Query,
    files: &[PathBuf],
    unsaved: &HashMap<PathBuf, String>,
    limit: usize,
    cancelled: &AtomicBool,
) -> Vec<FileMatches> {
    let found = FoundSoFar::new(limit);
    files
        .par_iter()
        .enumerate()
        .filter_map(|(ix, path)| {
            if cancelled.load(Ordering::Relaxed) || found.is_past_limit() {
                return None;
            }
            let per_file = found.room().saturating_add(1);
            let matches = match unsaved.get(path) {
                Some(text) => search_text(query, text, per_file),
                None => read_text(path)
                    .map_or_else(Vec::new, |text| search_text(query, &text, per_file)),
            };
            found.record(ix, matches.len());
            (!matches.is_empty()).then(|| FileMatches {
                path: path.clone(),
                matches,
            })
        })
        .collect()
}

struct FoundSoFar {
    limit: usize,
    past_limit: AtomicBool,
    total: AtomicUsize,
    counted: Mutex<Counted>,
}

#[derive(Default)]
struct Counted {
    next: usize,
    total: usize,
    waiting: HashMap<usize, usize>,
}

impl FoundSoFar {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            past_limit: AtomicBool::new(false),
            total: AtomicUsize::new(0),
            counted: Mutex::default(),
        }
    }

    fn is_past_limit(&self) -> bool {
        self.past_limit.load(Ordering::Relaxed)
    }

    fn room(&self) -> usize {
        self.limit
            .saturating_sub(self.total.load(Ordering::Relaxed))
    }

    fn record(&self, ix: usize, count: usize) {
        let mut counted = self
            .counted
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        counted.waiting.insert(ix, count);
        loop {
            let next = counted.next;
            let Some(count) = counted.waiting.remove(&next) else {
                break;
            };
            counted.total += count;
            counted.next += 1;
        }
        self.total.store(counted.total, Ordering::Relaxed);
        if counted.total > self.limit {
            self.past_limit.store(true, Ordering::Relaxed);
        }
    }
}

fn read_text(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > MAX_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.read_to_end(&mut bytes).ok()?;
    if memchr::memchr(0, &bytes[..bytes.len().min(BINARY_PROBE_BYTES)]).is_some() {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn query(text: &str, options: SearchOptions) -> Query {
        Query::new(text, options).unwrap().unwrap()
    }

    fn plain(text: &str) -> Query {
        query(text, SearchOptions::default())
    }

    fn found(query: &Query, text: &str) -> Vec<(usize, Range<usize>)> {
        search_text(query, text, usize::MAX)
            .into_iter()
            .map(|found| (found.line, found.columns))
            .collect()
    }

    #[test]
    fn ignores_case_unless_asked_to_match_it() {
        let text = "Plan\nplan\nPLAN";
        assert_eq!(found(&plain("plan"), text).len(), 3);
        let exact = query(
            "plan",
            SearchOptions {
                match_case: true,
                ..Default::default()
            },
        );
        assert_eq!(found(&exact, text), [(1, 0..4)]);
        assert_eq!(found(&plain("straße"), "STRASSE Straße").len(), 1);
        assert_eq!(found(&plain("été"), "ÉTÉ").len(), 1);
    }

    #[test]
    fn treats_text_literally_unless_it_is_a_regex() {
        assert_eq!(found(&plain("a.c"), "abc a.c"), [(0, 4..7)]);
        assert_eq!(found(&plain("[x]"), "- [x] done"), [(0, 2..5)]);
        let regex = query(
            r"^- \[ \]",
            SearchOptions {
                regex: true,
                ..Default::default()
            },
        );
        assert_eq!(
            found(&regex, "- [ ] one\n- [x] two\n- [ ] three"),
            [(0, 0..5), (2, 0..5)]
        );
    }

    #[test]
    fn says_what_is_wrong_with_a_regex() {
        let options = SearchOptions {
            regex: true,
            ..Default::default()
        };
        let problem = Query::new("(open", options).unwrap_err();
        assert_eq!(problem, "Unclosed group.");
        assert!(Query::new("", options).unwrap().is_none());
    }

    #[test]
    fn matches_whole_words_at_letters_but_not_punctuation() {
        let whole = |text: &str| {
            query(
                text,
                SearchOptions {
                    whole_word: true,
                    ..Default::default()
                },
            )
        };
        assert_eq!(
            found(&whole("plan"), "plan planning plan_b replan (plan)"),
            [(0, 0..4), (0, 29..33)]
        );
        assert_eq!(found(&whole("c++"), "c++x and xc++"), [(0, 0..3)]);
        assert_eq!(found(&whole("ab"), "abab ab"), [(0, 5..7)]);
        assert_eq!(found(&whole("a a"), "ba a a"), [(0, 3..6)]);
    }

    #[test]
    fn finds_lines_and_columns_in_bytes() {
        let text = "# Notes\r\n\r\n中文 plan\nlast plan";
        assert_eq!(found(&plain("plan"), text), [(2, 7..11), (3, 5..9)]);
        let matches = search_text(&plain("notes"), text, usize::MAX);
        assert_eq!(matches[0].preview.as_ref(), "# Notes");
    }

    #[test]
    fn matches_line_ends_in_crlf_files() {
        let regex = query(
            "todo$",
            SearchOptions {
                regex: true,
                ..Default::default()
            },
        );
        assert_eq!(
            found(&regex, "a todo\r\nb todo\r\n"),
            [(0, 2..6), (1, 2..6)]
        );
    }

    #[test]
    fn ends_a_match_across_lines_at_the_first_line() {
        let regex = query(
            r"one\ntwo",
            SearchOptions {
                regex: true,
                ..Default::default()
            },
        );
        let matches = search_text(&regex, "one\ntwo", usize::MAX);
        assert_eq!(matches[0].columns, 0..3);
        assert_eq!(&matches[0].preview[matches[0].highlight.clone()], "one");
    }

    #[test]
    fn leaves_out_empty_matches() {
        let regex = query(
            "x*",
            SearchOptions {
                regex: true,
                ..Default::default()
            },
        );
        assert_eq!(found(&regex, "ab xx c"), [(0, 3..5)]);
    }

    #[test]
    fn stops_at_the_limit() {
        assert_eq!(search_text(&plain("a"), "aaaaa", 2).len(), 2);
    }

    #[test]
    fn previews_the_text_just_before_a_match_in_a_long_line() {
        let line = format!("    {}needle and more", "word ".repeat(40));
        let matches = search_text(&plain("needle"), &line, usize::MAX);
        let found = &matches[0];
        assert_eq!(found.preview.as_ref(), "…word word word needle and more");
        assert_eq!(&found.preview[found.highlight.clone()], "needle");

        let matches = search_text(&plain("plan"), "    - the plan", usize::MAX);
        assert_eq!(matches[0].preview.as_ref(), "- the plan");
        assert_eq!(matches[0].highlight, 6..10);
    }

    #[test]
    fn previews_start_at_a_whole_english_word() {
        let line = "No match here except Plan in a heading.";
        let matches = search_text(&plain("plan"), line, usize::MAX);
        assert_eq!(
            matches[0].preview.as_ref(),
            "…here except Plan in a heading."
        );
        let line = format!("{}plan", "x".repeat(40));
        let matches = search_text(&plain("plan"), &line, usize::MAX);
        assert_eq!(
            matches[0].preview.chars().count(),
            1 + PREVIEW_LEAD_COLUMNS + 4
        );
    }

    #[test]
    fn previews_as_wide_a_lead_in_chinese_as_in_english() {
        let line = format!("{}需要的计划", "这是一段很长的中文笔记".repeat(4));
        let matches = search_text(&plain("计划"), &line, usize::MAX);
        let found = &matches[0];
        assert_eq!(found.preview.as_ref(), "…的中文笔记需要的计划");
        assert_eq!(&found.preview[found.highlight.clone()], "计划");
        assert_eq!(
            found.preview.chars().count(),
            1 + PREVIEW_LEAD_COLUMNS / 2 + 2
        );
    }

    #[test]
    fn finds_chinese_text() {
        let text = "# 周计划\n\n本周的计划\n本周完成 Note 的搜索。";
        assert_eq!(found(&plain("计划"), text), [(0, 5..11), (2, 9..15)]);
        assert_eq!(found(&plain("note 的"), text), [(3, 13..21)]);
        assert_eq!(found(&plain("ｎｅｏｎ"), "ＮＥＯＮ").len(), 1);
        let matches = search_text(&plain("搜索"), text, usize::MAX);
        assert_eq!(matches[0].preview.as_ref(), "本周完成 Note 的搜索。");
        assert_eq!(&matches[0].preview[matches[0].highlight.clone()], "搜索");
    }

    #[test]
    fn matches_whole_words_in_chinese() {
        let whole = |text: &str| {
            query(
                text,
                SearchOptions {
                    whole_word: true,
                    ..Default::default()
                },
            )
        };
        assert_eq!(found(&whole("计划"), "这个计划很好"), [(0, 6..12)]);
        assert_eq!(found(&whole("Rust"), "使用Rust编写"), [(0, 6..10)]);
        assert!(found(&whole("Rust"), "使用Rusty编写").is_empty());
    }

    #[test]
    fn previews_cut_only_between_characters() {
        let line = format!("{}needle{}", "中".repeat(40), "文".repeat(200));
        let matches = search_text(&plain("needle"), &line, usize::MAX);
        let found = &matches[0];
        assert_eq!(&found.preview[found.highlight.clone()], "needle");
        assert!(found.preview.len() <= PREVIEW_MAX_BYTES + '…'.len_utf8());
    }

    #[test]
    fn locates_a_match_that_moved_on_its_line() {
        let query = plain("plan");
        assert_eq!(locate(&query, "a plan, then a plan", 15), Some(15..19));
        assert_eq!(locate(&query, "new text: plan", 0), Some(10..14));
        assert_eq!(locate(&query, "nothing here", 0), None);
    }

    #[test]
    fn searches_files_in_order_and_unsaved_text_in_place_of_the_file() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::create_dir(root.join("notes")).unwrap();
        fs::write(root.join("notes/a.md"), "plan on disk").unwrap();
        fs::write(root.join("b.md"), "no match").unwrap();
        fs::write(root.join("c.md"), "first plan\nsecond plan").unwrap();
        fs::write(root.join("binary.md"), b"plan\0").unwrap();
        fs::write(root.join("latin1.md"), b"plan \xe9t\xe9").unwrap();
        fs::write(root.join("d.md"), "").unwrap();
        fs::create_dir(root.join("笔记")).unwrap();
        fs::write(root.join("笔记/周计划.md"), "下周的 plan").unwrap();
        let files = crate::folder::markdown_files(root).unwrap();
        let unsaved = HashMap::from([(root.join("d.md"), "an unsaved plan".to_string())]);

        let results = search_files(
            &plain("plan"),
            &files,
            &unsaved,
            usize::MAX,
            &AtomicBool::new(false),
        );

        let summary: Vec<_> = results
            .iter()
            .map(|file| {
                let name = file.path.strip_prefix(root).unwrap();
                (name.to_string_lossy().into_owned(), file.matches.len())
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("notes/a.md".to_string(), 1),
                ("笔记/周计划.md".to_string(), 1),
                ("c.md".to_string(), 2),
                ("d.md".to_string(), 1),
            ]
        );
    }

    #[test]
    fn stops_once_the_first_files_hold_more_than_the_limit() {
        let root = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
            fs::write(root.path().join(format!("{name}.md")), "x ".repeat(5)).unwrap();
        }
        let files = crate::folder::markdown_files(root.path()).unwrap();

        let results = search_files(
            &plain("x"),
            &files,
            &HashMap::new(),
            7,
            &AtomicBool::new(false),
        );

        let counts: Vec<_> = results.iter().map(|file| file.matches.len()).collect();
        assert_eq!(counts[0], 5);
        assert!(counts[1] >= 3);
        assert_eq!(results[0].path, files[0]);
        assert_eq!(results[1].path, files[1]);
        assert!(counts.iter().sum::<usize>() > 7);
    }

    #[test]
    fn a_file_gives_one_match_past_the_limit_to_show_it_was_cut() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("a.md"), "x".repeat(12)).unwrap();
        let files = crate::folder::markdown_files(root.path()).unwrap();
        let results = search_files(
            &plain("x"),
            &files,
            &HashMap::new(),
            10,
            &AtomicBool::new(false),
        );
        assert_eq!(results[0].matches.len(), 11);
    }

    #[test]
    fn a_cancelled_search_reads_nothing_more() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("a.md"), "plan").unwrap();
        let files = crate::folder::markdown_files(root.path()).unwrap();
        let results = search_files(
            &plain("plan"),
            &files,
            &HashMap::new(),
            usize::MAX,
            &AtomicBool::new(true),
        );
        assert!(results.is_empty());
    }
}
