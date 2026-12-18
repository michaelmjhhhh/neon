mod config;
mod context;
mod fix;
mod glob;
mod rules;
mod suppress;

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

pub use config::{CONFIG_FILE_NAME, Config, Level, Resolver};
pub use fix::{FixMode, FixOutcome, fix, minimal_edit};
pub use rules::rules;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleName {
    Builtin(&'static str),
    Custom(Arc<str>),
}

impl RuleName {
    pub fn as_str(&self) -> &str {
        match self {
            RuleName::Builtin(name) => name,
            RuleName::Custom(name) => name,
        }
    }
}

impl fmt::Display for RuleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: RuleName,
    pub range: Range<usize>,
    pub message: Cow<'static, str>,
    pub level: Level,
    pub fix: Vec<Edit>,
    pub fix_on_save: bool,
    pub transient: bool,
}

pub fn lint(source: &str, config: &Config) -> Vec<Finding> {
    if config.is_ignored() {
        return Vec::new();
    }
    let context = context::Context::parse(source);
    rules::run(&context, config)
}

#[derive(Clone, Copy)]
struct CachedPosition {
    offset: usize,
    column: u32,
}

pub struct Positions<'a> {
    source: &'a str,
    lines: context::Lines,
    last: std::cell::Cell<CachedPosition>,
}

impl<'a> Positions<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            lines: context::Lines::new(source),
            last: std::cell::Cell::new(CachedPosition {
                offset: 0,
                column: 0,
            }),
        }
    }

    pub fn at(&self, offset: usize) -> (u32, u32) {
        let offset = floor_char_boundary(self.source, offset.min(self.source.len()));
        let line = self.lines.of(offset);
        let line_start = self.lines.start(line);
        let last = self.last.get();
        let (from, column) = if last.offset >= line_start && last.offset <= offset {
            (last.offset, last.column)
        } else {
            (line_start, 0)
        };
        let slice = &self.source[from..offset];
        let delta = if slice.is_ascii() {
            slice.len()
        } else {
            slice.chars().count()
        };
        let column = column + delta as u32;
        self.last.set(CachedPosition { offset, column });
        (line as u32, column)
    }
}

pub(crate) fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}
