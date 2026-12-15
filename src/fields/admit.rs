//! Admission: a quote or heading from a model is kept only when it is verbatim on the
//! page it names or a neighbouring page.
//!
//! Ported and trimmed from the legacy `src/paper_artifacts/admission.rs` and the
//! `canonical_chars` of `src/layout.rs` (lysilogy-legacy 05c0756). Both texts are
//! reduced to lowercase letters and digits after NFKC, which expands ligatures; spaces,
//! punctuation, smart quotes and line-break hyphens drop out, so `opti-\nmization`
//! matches `optimization` and `V ISION` matches `Vision`. The match must start at the
//! start of a page word and end at the end of one, so `ion of` does not match inside
//! `optimization of`. Nothing is repaired: a quote that is not on the page is dropped.

use unicode_normalization::UnicodeNormalization;

use crate::model::PageNumber;

/// Where a verbatim match lies: page-local word indices, both included, counted as
/// whitespace-separated tokens of the page text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub page: PageNumber,
    pub first_word: u32,
    pub last_word: u32,
}

/// One page reduced for matching: each canonical character with the word it came from.
struct Page {
    number: PageNumber,
    chars: Vec<char>,
    word_of: Vec<u32>,
    /// Whether each word starts a line.
    line_start: Vec<bool>,
}

/// A copy's pages, prepared for matching.
pub struct PageIndex {
    pages: Vec<Page>,
}

/// Lowercase letters and digits of `text` after NFKC.
fn canonical(text: &str) -> impl Iterator<Item = char> + '_ {
    text.nfkc().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase)
}

impl PageIndex {
    /// Prepares each `(number, text)` page.
    pub fn new<'a>(pages: impl IntoIterator<Item = (PageNumber, &'a str)>) -> Self {
        let pages = pages
            .into_iter()
            .map(|(number, text)| {
                let mut page =
                    Page { number, chars: Vec::new(), word_of: Vec::new(), line_start: Vec::new() };
                let mut previous_end = 0;
                for (word, (start, token)) in tokens(text).enumerate() {
                    page.line_start.push(word == 0 || text[previous_end..start].contains('\n'));
                    previous_end = start + token.len();
                    for c in canonical(token) {
                        page.chars.push(c);
                        page.word_of.push(word as u32);
                    }
                }
                page
            })
            .collect();
        Self { pages }
    }

    /// The first verbatim occurrence of `needle` on `page`, then on the page before and
    /// the page after. A match that starts a line wins over one that does not on the
    /// same page. A needle with fewer than `min_chars` letters and digits is refused.
    #[must_use]
    pub fn find(&self, needle: &str, page: PageNumber, min_chars: usize) -> Option<Found> {
        let needle: Vec<char> = canonical(needle).collect();
        if needle.len() < min_chars.max(1) {
            return None;
        }
        let order = [
            Some(page),
            page.get().checked_sub(1).and_then(PageNumber::new),
            PageNumber::new(page.get() + 1),
        ];
        order.into_iter().flatten().find_map(|number| {
            let candidate = self.pages.iter().find(|candidate| candidate.number == number)?;
            candidate.find(&needle)
        })
    }
}

impl Page {
    fn find(&self, needle: &[char]) -> Option<Found> {
        let at_word_start = |at: usize| at == 0 || self.word_of[at - 1] != self.word_of[at];
        let at_word_end = |at: usize| at + 1 == self.chars.len() || self.word_of[at + 1] != self.word_of[at];
        let mut first: Option<Found> = None;
        for (start, window) in self.chars.windows(needle.len()).enumerate() {
            let end = start + needle.len() - 1;
            if window != needle || !at_word_start(start) || !at_word_end(end) {
                continue;
            }
            let found =
                Found { page: self.number, first_word: self.word_of[start], last_word: self.word_of[end] };
            if self.line_start[found.first_word as usize] {
                return Some(found);
            }
            first.get_or_insert(found);
        }
        first
    }
}

/// Each whitespace-separated token with its byte offset.
fn tokens(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_whitespace().map(move |token| (token.as_ptr() as usize - text.as_ptr() as usize, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(number: u32) -> PageNumber {
        PageNumber::new(number).unwrap()
    }

    fn index() -> PageIndex {
        PageIndex::new([
            (
                page(1),
                "We study the opti-\nmization of sparse\nmodels under noise.\nThe ﬁrst result is a bound.",
            ),
            (
                page(2),
                "Figure 2: Accuracy versus model size.\n3.1 E XPERIMENTAL S ETUP\nWe train on setup data.",
            ),
            (page(5), "An isolated page about “sparse models”."),
        ])
    }

    #[allow(clippy::unnecessary_wraps)] // Compared with `find`'s result.
    fn found(page_number: u32, first_word: u32, last_word: u32) -> Option<Found> {
        Some(Found { page: page(page_number), first_word, last_word })
    }

    #[test]
    fn should_admit_a_quote_when_it_crosses_a_line_break_hyphen_and_a_ligature() {
        let index = index();
        assert_eq!(index.find("the optimization of sparse models", page(1), 10), found(1, 2, 7));
        assert_eq!(index.find("The first result is a bound.", page(1), 10), found(1, 10, 15));
    }

    #[test]
    fn should_admit_a_quote_when_case_punctuation_and_smart_quotes_differ() {
        assert_eq!(index().find("“we STUDY the optimization”", page(1), 5), found(1, 0, 4));
    }

    #[test]
    fn should_admit_a_heading_when_its_letters_are_split_into_small_capital_pieces() {
        assert_eq!(index().find("3.1 Experimental Setup", page(2), 3), found(2, 6, 10));
    }

    #[test]
    fn should_prefer_a_match_that_starts_a_line_when_the_words_appear_twice() {
        let index = PageIndex::new([(page(1), "we cover the setup here\nSetup\nThe rest.")]);
        assert_eq!(index.find("Setup", page(1), 3), found(1, 5, 5));
    }

    #[test]
    fn should_look_one_page_either_side_when_the_stated_page_is_off_by_one() {
        let index = index();
        assert_eq!(index.find("Accuracy versus model size", page(1), 5), found(2, 2, 5));
        assert_eq!(index.find("Accuracy versus model size", page(3), 5), found(2, 2, 5));
        assert_eq!(index.find("Accuracy versus model size", page(4), 5), None, "two pages away");
        assert_eq!(index.find("an isolated page", page(5), 5), found(5, 0, 2));
    }

    #[test]
    fn should_refuse_a_quote_when_it_is_paraphrased_or_fabricated() {
        let index = index();
        assert_eq!(index.find("Accuracy versus the model size", page(2), 5), None);
        assert_eq!(index.find("Transformers outperform recurrent networks", page(1), 5), None);
    }

    #[test]
    fn should_refuse_a_match_when_it_starts_or_ends_inside_a_word() {
        let index = index();
        assert_eq!(index.find("ptimization of sparse", page(1), 5), None);
        assert_eq!(index.find("the optimiz", page(1), 5), None);
    }

    #[test]
    fn should_refuse_a_needle_when_it_is_empty_punctuation_or_too_short() {
        let index = index();
        assert_eq!(index.find("", page(1), 1), None);
        assert_eq!(index.find("— … —", page(1), 1), None);
        assert_eq!(index.find("We", page(1), 3), None);
        assert_eq!(index.find("We study", page(1), 3), found(1, 0, 1));
    }

    #[test]
    fn should_find_nothing_when_the_copy_has_no_pages_or_the_page_is_blank() {
        assert_eq!(PageIndex::new([]).find("anything at all", page(1), 1), None);
        assert_eq!(PageIndex::new([(page(1), "  \n ")]).find("anything", page(1), 1), None);
    }
}
