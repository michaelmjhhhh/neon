use std::sync::Arc;

use foldhash::HashMap;
use unicase::UniCase;

#[derive(Debug)]
struct FootnoteEntry {
    number: usize,
    first_spelling: Arc<str>,
}

// EXTERNAL(pulldown-cmark): Matches footnote labels case-insensitively but emits raw spellings.
#[derive(Debug, Default)]
pub struct FootnoteNumbers {
    notes: HashMap<UniCase<Arc<str>>, FootnoteEntry>,
}

impl FootnoteNumbers {
    pub fn number(&mut self, label: &str) -> usize {
        self.note(label).number
    }

    pub fn first_spelling(&mut self, label: &str) -> Arc<str> {
        self.note(label).first_spelling.clone()
    }

    fn note(&mut self, label: &str) -> &FootnoteEntry {
        let next = self.notes.len() + 1;
        let shared: Arc<str> = Arc::from(label);
        self.notes
            .entry(UniCase::new(shared.clone()))
            .or_insert_with(|| FootnoteEntry {
                number: next,
                first_spelling: shared,
            })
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
