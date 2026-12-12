//! Footnote numbers, shared by the preview and the exports so every format
//! numbers a note the same way.

use std::sync::Arc;

use foldhash::HashMap;
use unicase::UniCase;

/// Numbers footnotes in the order their labels first appear, by reference
/// or definition, as pulldown-cmark's HTML writer does.
///
/// Labels match without regard to case, as the parser matches a reference
/// to its definition: `[^Note]` refers to `[^note]:` and gets its number.
/// pulldown-cmark reports each label as written, so numbering by the raw
/// label would give the two different numbers.
#[derive(Debug, Default)]
pub struct FootnoteNumbers {
    notes: HashMap<UniCase<Arc<str>>, (usize, Arc<str>)>,
}

impl FootnoteNumbers {
    /// The number of the note `label`, the next one if the label is new.
    pub fn number(&mut self, label: &str) -> usize {
        self.note(label).0
    }

    /// The label as first written, so every spelling of a label can be
    /// written as one: the HTML export links a reference to its note by it.
    pub fn first_spelling(&mut self, label: &str) -> Arc<str> {
        self.note(label).1.clone()
    }

    fn note(&mut self, label: &str) -> &(usize, Arc<str>) {
        let next = self.notes.len() + 1;
        let shared: Arc<str> = Arc::from(label);
        self.notes
            .entry(UniCase::new(shared.clone()))
            .or_insert_with(|| (next, shared))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_label_share_a_number() {
        let mut numbers = FootnoteNumbers::default();
        assert_eq!(numbers.number("Note"), 1);
        assert_eq!(numbers.number("b"), 2);
        assert_eq!(numbers.number("note"), 1);
        assert_eq!(numbers.number("NOTE"), 1);
        assert_eq!(numbers.number("ü"), 3);
        assert_eq!(numbers.number("Ü"), 3);
        assert_eq!(&*numbers.first_spelling("NoTe"), "Note");
        assert_eq!(&*numbers.first_spelling("Ü"), "ü");
    }
}
