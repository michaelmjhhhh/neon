use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Task, Window, div,
};
use markdown::WordCounter;

/// Source statistics do not need the preview's parsed document. This view
/// counts shared rope chunks in the background without flattening the file,
/// and updates incrementally across line boundaries after edits.
#[derive(Default)]
pub(crate) struct WordCount {
    words: usize,
    /// The last source counted and its word count, for O(changed lines) updates.
    counted: Option<(Rope, usize)>,
    pending: Option<Rope>,
    task: Option<Task<()>>,
    /// Words in the editor's selection, shown as `selected/total`; `None`
    /// when nothing is selected.
    selected: Option<usize>,
    /// The range `selected` was counted for. `None` after the source
    /// changes, so the same range is counted again in the new text.
    selection: Option<Range<usize>>,
    /// The latest large selection waiting for a background count.
    pending_selection: Option<(Rope, Range<usize>)>,
    selection_task: Option<Task<()>>,
}

impl WordCount {
    pub(crate) fn set_source(&mut self, source: Rope, cx: &mut Context<Self>) {
        self.selection = None;
        if source.len() == 0 {
            self.pending = None;
            self.task = None;
            self.counted = Some((source, 0));
            if self.words != 0 {
                self.words = 0;
                cx.notify();
            }
            return;
        }
        self.pending = Some(source);
        if self.task.is_none() {
            self.start(cx);
        }
    }

    /// Count the words in `range` of `source`. Unlike the total, this is not
    /// debounced: a selection changes on its own, not on every keystroke, and
    /// the count should follow a drag as it goes.
    pub(crate) fn set_selection(
        &mut self,
        source: Rope,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let range = char_range(&source, range);
        if self.selection.as_ref() == Some(&range) {
            return;
        }
        self.selection = Some(range.clone());
        if range.len() > INLINE_SELECTION_BYTES {
            self.pending_selection = Some((source, range));
            if self.selection_task.is_none() {
                self.start_selection(cx);
            }
            return;
        }
        // Dropping the task discards a count for an earlier, larger range.
        self.pending_selection = None;
        self.selection_task = None;
        let selected = (!range.is_empty()).then(|| count_chunks(source.slice(range).chunks()));
        self.show_selected(selected, cx);
    }

    /// Count the pending selection in the background, one count at a time:
    /// a running count cannot be stopped, so a drag across a long file would
    /// otherwise stack up a full count per mouse move.
    fn start_selection(&mut self, cx: &mut Context<Self>) {
        let Some((source, range)) = self.pending_selection.take() else {
            return;
        };
        self.selection_task = Some(cx.spawn(async move |this, cx| {
            let words = cx
                .background_spawn(async move { count_chunks(source.slice(range).chunks()) })
                .await;
            this.update(cx, |this, cx| {
                this.selection_task = None;
                this.show_selected(Some(words), cx);
                this.start_selection(cx);
            })
            .ok();
        }));
    }

    fn show_selected(&mut self, selected: Option<usize>, cx: &mut Context<Self>) {
        if self.selected != selected {
            self.selected = selected;
            cx.notify();
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.task = Some(cx.spawn(async move |this, cx| {
            // Coalesce typing, keeping just the latest shared source snapshot.
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let Ok(Some((source, previous))) =
                this.update(cx, |this, _| Some((this.pending.take()?, this.counted.clone())))
            else {
                return;
            };
            let words = cx
                .background_spawn({
                    let source = source.clone();
                    async move {
                        match previous {
                            Some((old, old_words)) => {
                                count_incremental(&old, old_words, &source)
                            }
                            None => count_chunks(source.chunks()),
                        }
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.task = None;
                this.counted = Some((source, words));
                if this.pending.is_some() {
                    this.start(cx);
                } else if this.words != words {
                    this.words = words;
                    cx.notify();
                }
            })
            .ok();
        }));
    }
}

/// Selections up to this size are counted on the UI thread, so the count
/// changes in the same frame as the selection. Counting 16 KiB takes well
/// under a millisecond.
const INLINE_SELECTION_BYTES: usize = 16 * 1024;

/// Clamp `range` into `source` and widen it to character boundaries, since
/// slicing a rope panics on anything else.
fn char_range(source: &Rope, range: Range<usize>) -> Range<usize> {
    let len = source.len();
    let start = range.start.min(range.end).min(len);
    let end = range.end.max(range.start).min(len);
    source.floor_char_boundary(start)..source.ceil_char_boundary(end)
}

fn count_chunks<'a>(chunks: impl Iterator<Item = &'a str>) -> usize {
    let mut counter = WordCounter::default();
    for chunk in chunks {
        counter.push(chunk);
    }
    counter.words()
}

/// Update `old_words` from `old` to `new` by recounting only the changed lines.
///
/// `\n` always resets [`WordCounter`]'s run state, so word counts are strictly
/// additive across line boundaries. Skipping pointer-equal rope leaf chunks
/// makes single edits in large files O(changed lines).
pub(crate) fn count_incremental(old: &Rope, old_words: usize, new: &Rope) -> usize {
    let Some((edit_old, edit_new)) = rope_diff_ranges(old, new) else {
        return old_words;
    };
    let old_len = old.len();
    let new_len = new.len();
    if old_len == 0 || new_len == 0 {
        return count_chunks(new.chunks());
    }
    // Expand both changed ranges to line boundaries (`\n` or document edge).
    let old_start = old.line_start_offset(old.offset_to_point(edit_old.start.min(old_len)).row);
    let old_end = old.line_end_offset(old.offset_to_point(edit_old.end.min(old_len)).row);
    let new_start = new.line_start_offset(new.offset_to_point(edit_new.start.min(new_len)).row);
    let new_end = new.line_end_offset(new.offset_to_point(edit_new.end.min(new_len)).row);
    let aligned = old_start == new_start
        && old_len.saturating_sub(old_end) == new_len.saturating_sub(new_end)
        && (old_start == 0 || old.get_byte(old_start - 1) == Some(b'\n'))
        && (old_end == old_len || old.get_byte(old_end) == Some(b'\n'));
    if !aligned || (old_end - old_start) + (new_end - new_start) > new_len {
        return count_chunks(new.chunks());
    }
    let removed = count_chunks(old.slice(old_start..old_end).chunks());
    let added = count_chunks(new.slice(new_start..new_end).chunks());
    old_words.saturating_sub(removed) + added
}

fn rope_diff_ranges(old: &Rope, new: &Rope) -> Option<(Range<usize>, Range<usize>)> {
    let min_len = old.len().min(new.len());
    let prefix = rope_common_run(
        old.chunks().map(str::as_bytes),
        new.chunks().map(str::as_bytes),
        false,
    );
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let max_suffix = min_len - prefix;
    let suffix = rope_common_run(rope_backward_chunks(old), rope_backward_chunks(new), true)
        .min(max_suffix);
    Some((prefix..old.len() - suffix, prefix..new.len() - suffix))
}

fn rope_backward_chunks(rope: &Rope) -> impl Iterator<Item = &[u8]> {
    let mut chunks = rope.chunks_at(rope.len()).0;
    std::iter::from_fn(move || chunks.prev()).map(str::as_bytes)
}

fn rope_common_run<'a>(
    mut a: impl Iterator<Item = &'a [u8]>,
    mut b: impl Iterator<Item = &'a [u8]>,
    reversed: bool,
) -> usize {
    let (mut left, mut right): (&[u8], &[u8]) = (&[], &[]);
    let mut equal = 0;
    loop {
        if left.is_empty() {
            match a.next() {
                Some(chunk) => left = chunk,
                None => return equal,
            }
            continue;
        }
        if right.is_empty() {
            match b.next() {
                Some(chunk) => right = chunk,
                None => return equal,
            }
            continue;
        }
        let len = left.len().min(right.len());
        let (l, r) = if reversed {
            (&left[left.len() - len..], &right[right.len() - len..])
        } else {
            (&left[..len], &right[..len])
        };
        let same = if std::ptr::eq(l.as_ptr(), r.as_ptr()) {
            len
        } else if reversed {
            let mut s = 0;
            while s + 8 <= len && l[len - s - 8..len - s] == r[len - s - 8..len - s] {
                s += 8;
            }
            while s < len && l[len - s - 1] == r[len - s - 1] {
                s += 1;
            }
            s
        } else {
            let mut s = 0;
            while s + 8 <= len && l[s..s + 8] == r[s..s + 8] {
                s += 8;
            }
            while s < len && l[s] == r[s] {
                s += 1;
            }
            s
        };
        equal += same;
        if same < len {
            return equal;
        }
        if reversed {
            left = &left[..left.len() - len];
            right = &right[..right.len() - len];
        } else {
            left = &left[len..];
            right = &right[len..];
        }
    }
}

impl Render for WordCount {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // A selection never holds more words than the whole text, but the
        // total is debounced: selecting all right after a paste would read
        // "300/0 words" until it catches up.
        let total = self.words.max(self.selected.unwrap_or(0));
        let unit = if total == 1 { "word" } else { "words" };
        let total = super::workspace::format_count(total);
        div().child(match self.selected {
            Some(selected) => format!(
                "{}/{total} {unit}",
                super::workspace::format_count(selected)
            ),
            None => format!("{total} {unit}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_range_clamps_and_widens_to_characters() {
        // "中" spans bytes 1..4.
        let source = Rope::from_str("a中b");
        assert_eq!(char_range(&source, 2..3), 1..4);
        // A reversed range is read as the same span.
        #[allow(clippy::reversed_empty_ranges)]
        let reversed = 3..1;
        assert_eq!(char_range(&source, reversed), 1..4);
        assert_eq!(char_range(&source, 4..99), 4..5);
        assert_eq!(char_range(&source, 99..99), 5..5);
    }

    #[test]
    fn selection_never_counts_more_than_the_whole() {
        let text = "it's 权力 e-mail, ＡＢＣ　x";
        let source = Rope::from_str(text);
        let total = count_chunks(source.chunks());
        for start in 0..=text.len() {
            for end in start..=text.len() {
                let range = char_range(&source, start..end);
                assert!(count_chunks(source.slice(range).chunks()) <= total);
            }
        }
    }

    #[test]
    fn incremental_count_matches_full_count_across_edits() {
        let base = "First line here\nSecond line 中文测试\nThird line.\r\nFourth line\n";
        let old = Rope::from_str(base);
        let old_words = count_chunks(old.chunks());
        let cases = [
            base.to_string(),
            base.replace("Second", "Second edited"),
            base.replace("中文测试", "中文 编辑 测试"),
            base.replace("\nSecond", "Second"),
            base.replace("Second line", "Second\nnew\nline"),
            format!("Lead word\n{base}"),
            format!("{base}Tail word"),
            base.replace("\r\n", "\n"),
            String::new(),
        ];
        for next in cases {
            let new = Rope::from_str(&next);
            let expected = count_chunks(new.chunks());
            assert_eq!(count_incremental(&old, old_words, &new), expected, "{next:?}");
            assert_eq!(count_incremental(&new, expected, &old), old_words, "revert {next:?}");
        }
    }
}
