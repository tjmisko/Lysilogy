//! Which work a copy is: identifiers printed in the paper, title candidates from page 1,
//! and the checks that decide whether an OpenAlex record is this paper.
//!
//! Title keys, trigram similarity and family names are ported and trimmed from
//! lysilogy-legacy `crates/lysilogy-core/src/{title.rs,names.rs,identifier.rs}` and
//! `crates/lysilogy-ingest/src/title_match.rs` (commit 05c0756). The LaTeX decoding of
//! titles is left behind: OpenAlex and Poppler both give plain text.

use std::collections::{HashMap, HashSet};

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::model::{ArxivId, Doi, Rect};
use crate::store::PageText;

/// A title-search candidate must be at least this similar to a title on page 1.
const SEARCH_MIN_TITLE_SCORE: f64 = 0.9;
/// With no authors to check, a title-search candidate must match this closely.
const SEARCH_MIN_TITLE_SCORE_WITHOUT_AUTHORS: f64 = 0.97;
/// A record found by an identifier printed in the paper needs less title agreement:
/// the identifier already points at it, and the check only guards against identifiers
/// of cited works.
const IDENTIFIER_MIN_TITLE_SCORE: f64 = 0.75;
const IDENTIFIER_MIN_TITLE_SCORE_WITH_AUTHOR: f64 = 0.5;
/// How many of a record's authors are looked for in the front matter.
const AUTHORS_CHECKED: usize = 5;
/// The most lines a printed title spans.
const MAX_PRINTED_TITLE_LINES: usize = 6;
/// The most words a title candidate may have.
const MAX_TITLE_WORDS: usize = 40;
/// The most title candidates taken from page 1.
const MAX_TITLE_CANDIDATES: usize = 3;
/// The front matter is the first pages, at most this many characters.
const FRONT_MATTER_PAGES: usize = 2;
const FRONT_MATTER_MAX_CHARS: usize = 20_000;

/// Folds a title into a key: compatibility-decomposed, accents and case dropped, and
/// every run of characters that are not letters or digits turned into one space.
#[must_use]
pub fn title_key(title: &str) -> String {
    let mut key = String::with_capacity(title.len());
    let mut space = false;
    for character in title.nfkd().filter(|character| !is_combining_mark(*character)) {
        for folded in character.to_lowercase() {
            if folded == 'ß' {
                key.push_str(if space && !key.is_empty() { " ss" } else { "ss" });
                space = false;
            } else if folded.is_alphanumeric() {
                if space && !key.is_empty() {
                    key.push(' ');
                }
                key.push(folded);
                space = false;
            } else {
                space = true;
            }
        }
    }
    key
}

/// Sørensen–Dice similarity of two titles' character trigrams (counted with
/// multiplicity, two sentinels at each end), from 0 to 1. Equal keys score 1.
#[must_use]
pub fn title_similarity(left: &str, right: &str) -> f64 {
    let (left, right) = (title_key(left), title_key(right));
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    if left == right {
        return 1.0;
    }
    let (left, right) = (trigrams(&left), trigrams(&right));
    let shared: u32 =
        left.iter().map(|(gram, count)| (*count).min(right.get(gram).copied().unwrap_or(0))).sum();
    let total: u32 = left.values().sum::<u32>() + right.values().sum::<u32>();
    2.0 * f64::from(shared) / f64::from(total)
}

fn trigrams(key: &str) -> HashMap<[char; 3], u32> {
    let padded: Vec<char> = ['\0', '\0'].into_iter().chain(key.chars()).chain(['\0', '\0']).collect();
    let mut grams = HashMap::new();
    for window in padded.windows(3) {
        *grams.entry([window[0], window[1], window[2]]).or_default() += 1;
    }
    grams
}

/// The family name of a person's display name, as a title key: the part before a
/// comma in `Family, Given`, otherwise the last word.
#[must_use]
pub fn family_key(name: &str) -> Option<String> {
    let name = name.trim();
    let family = match name.split_once(',') {
        Some((family, _)) => family,
        None => name.split_whitespace().next_back()?,
    };
    Some(title_key(family)).filter(|key| key.chars().any(char::is_alphabetic))
}

/// DOIs and arXiv IDs found in text, in first-seen order, without repeats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identifiers {
    pub dois: Vec<Doi>,
    pub arxiv: Vec<ArxivId>,
    /// The ID arXiv stamps in the margin of its own copies, `arXiv:2001.08361v1 [cs.LG]`.
    /// It names this paper, not a cited one.
    pub arxiv_stamp: Option<ArxivId>,
}

impl Identifiers {
    /// Adds every DOI and arXiv ID printed in `text`.
    pub fn scan(&mut self, text: &str) {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        for (at, &token) in tokens.iter().enumerate() {
            if self.arxiv_stamp.is_none()
                && is_arxiv_stamp(&tokens[at..])
                && let Some(arxiv) = arxiv_in(token).and_then(|arxiv| arxiv.parse::<ArxivId>().ok())
            {
                self.arxiv_stamp = Some(arxiv);
            }
            if let Some(doi) = doi_in(token).and_then(|doi| doi.parse::<Doi>().ok())
                && !self.dois.contains(&doi)
            {
                self.dois.push(doi);
            }
            if let Some(arxiv) = arxiv_in(token).and_then(|arxiv| arxiv.parse::<ArxivId>().ok())
                && !self.arxiv.contains(&arxiv)
            {
                self.arxiv.push(arxiv);
            }
        }
    }
}

/// Whether `tokens` start with arXiv's margin stamp: a versioned ID, a category in
/// brackets and a date, as in `arXiv:2001.08361v1 [cs.LG] 23 Jan 2020`. A citation such
/// as `arXiv:1706.03762 [cs.CL]` lacks the version or the date.
fn is_arxiv_stamp(tokens: &[&str]) -> bool {
    let [id, category, day, month, year, ..] = tokens else { return false };
    let versioned = id
        .rsplit_once('v')
        .is_some_and(|(_, version)| !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()));
    let numeric = |text: &str, digits: std::ops::RangeInclusive<usize>| {
        digits.contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    versioned
        && category.starts_with('[')
        && category.ends_with(']')
        && numeric(day, 1..=2)
        && month.len() == 3
        && month.chars().all(char::is_alphabetic)
        && numeric(year, 4..=4)
}

/// The `10.NNNN/suffix` part of a token, if it has one.
fn doi_in(token: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(found) = token[from..].find("10.") {
        let start = from + found;
        let after_boundary =
            token[..start].chars().next_back().is_none_or(|before| !before.is_ascii_alphanumeric());
        let rest = &token[start + 3..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if after_boundary && (4..=9).contains(&digits) && rest.as_bytes().get(digits) == Some(&b'/') {
            return Some(trim_trailing_punctuation(&token[start..])).filter(|doi| !doi.ends_with('/'));
        }
        from = start + 3;
    }
    None
}

/// The ID after an `arXiv:` marker or an `arxiv.org/abs/` URL.
fn arxiv_in(token: &str) -> Option<&str> {
    let lower = token.to_ascii_lowercase();
    let start = ["arxiv:", "arxiv.org/abs/", "arxiv.org/pdf/"]
        .iter()
        .find_map(|marker| lower.find(marker).map(|at| at + marker.len()))?;
    let id = trim_trailing_punctuation(&token[start..]);
    Some(id.strip_suffix(".pdf").unwrap_or(id))
}

/// Trims prose punctuation, and closing brackets that do not close anything, from the
/// end of a token.
fn trim_trailing_punctuation(token: &str) -> &str {
    let mut end = token.len();
    while let Some(last) = token[..end].chars().next_back() {
        let head = &token[..end];
        let unbalanced = |open: char, close: char| {
            last == close && head.matches(close).count() > head.matches(open).count()
        };
        let trim = matches!(last, '.' | ',' | ';' | ':' | '"' | '\'' | '>' | '<' | '’' | '”')
            || unbalanced('(', ')')
            || unbalanced('[', ']')
            || unbalanced('{', '}');
        if !trim {
            break;
        }
        end -= last.len_utf8();
    }
    &token[..end]
}

/// The first pages' text, cut at a references heading, since identifiers in a
/// bibliography belong to the works cited.
#[must_use]
pub fn front_matter(pages: &[PageText]) -> String {
    let mut kept = String::new();
    'pages: for page in pages.iter().take(FRONT_MATTER_PAGES) {
        for line in page.text.lines() {
            if is_references_heading(line) {
                break 'pages;
            }
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if let Some((end, _)) = kept.char_indices().nth(FRONT_MATTER_MAX_CHARS) {
        kept.truncate(end);
    }
    kept
}

fn is_references_heading(line: &str) -> bool {
    let lower = line.trim().to_lowercase();
    let heading = lower.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c.is_whitespace());
    matches!(
        heading.strip_suffix(':').unwrap_or(heading),
        "references" | "bibliography" | "works cited" | "literature cited"
    )
}

/// What a copy's first pages say about it, for judging OpenAlex records.
#[derive(Debug, Clone, Default)]
pub struct Evidence {
    /// The front matter's title key with a space at each end, for whole-word search.
    front_key: String,
    /// Title keys of every run of up to `MAX_PRINTED_TITLE_LINES` whole lines in the
    /// front matter. A title printed on its own lines is one of these; a title that is
    /// only the start of a longer printed title is not.
    printed_lines: HashSet<String>,
    /// Titles that page 1 or the PDF's metadata suggest, most likely first.
    pub titles: Vec<String>,
}

/// Why an OpenAlex record was not taken to be the paper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mismatch {
    /// Its title is not close to any title on the first pages.
    Title,
    /// None of its first authors' family names appear on the first pages.
    Authors,
}

/// How much agreement a record needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// By the arXiv ID stamped in the margin.
    ByArxivStamp,
    /// By a DOI or arXiv ID printed in the paper.
    ByIdentifier,
    /// By searching OpenAlex for a title.
    ByTitle,
}

impl Evidence {
    #[must_use]
    pub fn new(pages: &[PageText], pdf_title: Option<&str>) -> Self {
        let front = front_matter(pages);
        let front_key = format!(" {} ", title_key(&front));
        let line_keys: Vec<String> = front.lines().map(title_key).filter(|key| !key.is_empty()).collect();
        let mut printed_lines = HashSet::new();
        for start in 0..line_keys.len() {
            for end in start + 1..=(start + MAX_PRINTED_TITLE_LINES).min(line_keys.len()) {
                printed_lines.insert(line_keys[start..end].join(" "));
            }
        }
        let mut titles: Vec<String> = pages.first().map(page_titles).unwrap_or_default();
        if let Some(title) = pdf_title.and_then(clean_metadata_title) {
            // A metadata title printed on the page is the best candidate; otherwise it
            // is often a file name or a template's placeholder, so it comes last.
            let printed = printed_lines.contains(&title_key(&title));
            titles.retain(|candidate| title_key(candidate) != title_key(&title));
            if printed {
                titles.insert(0, title);
            } else {
                titles.push(title);
            }
        }
        titles.truncate(MAX_TITLE_CANDIDATES + 1);
        Self { front_key, printed_lines, titles }
    }

    /// How well `title` matches this paper, from 0 to 1: its best similarity to a
    /// candidate title, or 0.95 when the title fills whole lines of the front matter.
    #[must_use]
    pub fn title_score(&self, title: &str) -> f64 {
        let similarity =
            self.titles.iter().map(|candidate| title_similarity(title, candidate)).fold(0.0, f64::max);
        let key = title_key(title);
        let printed = key.split(' ').count() >= 2 && self.printed_lines.contains(&key);
        if printed { similarity.max(0.95) } else { similarity }
    }

    /// Whether any of the first authors' family names appears in the front matter.
    /// `None` when no author has a usable family name.
    #[must_use]
    pub fn names_an_author<S: AsRef<str>>(&self, authors: &[S]) -> Option<bool> {
        let families: Vec<String> =
            authors.iter().take(AUTHORS_CHECKED).filter_map(|name| family_key(name.as_ref())).collect();
        if families.is_empty() {
            return None;
        }
        Some(families.iter().any(|family| self.front_key.contains(&format!(" {family} "))))
    }

    /// Whether a record with this title and these authors is the paper.
    pub fn judge<S: AsRef<str>>(&self, found: Found, title: &str, authors: &[S]) -> Result<f64, Mismatch> {
        let score = self.title_score(title);
        let author = self.names_an_author(authors);
        let accepted = match found {
            // Titles change between arXiv versions; the stamp and an author suffice.
            Found::ByArxivStamp => score >= IDENTIFIER_MIN_TITLE_SCORE_WITH_AUTHOR || author == Some(true),
            Found::ByIdentifier => {
                score >= IDENTIFIER_MIN_TITLE_SCORE
                    || author == Some(true) && score >= IDENTIFIER_MIN_TITLE_SCORE_WITH_AUTHOR
            }
            Found::ByTitle => match author {
                Some(true) => score >= SEARCH_MIN_TITLE_SCORE,
                Some(false) => return Err(Mismatch::Authors),
                None => score >= SEARCH_MIN_TITLE_SCORE_WITHOUT_AUTHORS,
            },
        };
        if accepted { Ok(score) } else { Err(Mismatch::Title) }
    }
}

/// A metadata title worth searching for, or `None` for file names and placeholders.
fn clean_metadata_title(title: &str) -> Option<String> {
    let title = title.trim();
    let title = title.strip_prefix("Microsoft Word - ").unwrap_or(title);
    let lower = title.to_ascii_lowercase();
    let file_like =
        [".pdf", ".doc", ".docx", ".tex", ".dvi", ".indd", ".qxd"].iter().any(|ext| lower.ends_with(ext));
    let placeholder =
        lower.contains("untitled") || lower.starts_with("title") || lower.contains("manuscript");
    let words = title_key(title).split(' ').filter(|word| word.chars().any(char::is_alphabetic)).count();
    (!file_like && !placeholder && words >= 2).then(|| title.to_owned())
}

/// A run of lines on page 1 set in one font size.
struct Run {
    height: f32,
    top: f32,
    text: String,
}

/// Title candidates from page 1: runs of consecutive lines in the upper part of the
/// page that share a font size, largest size first.
fn page_titles(page: &PageText) -> Vec<String> {
    let mut runs = font_runs(page);
    runs.retain(|run| !boilerplate(&title_key(&run.text)));
    // A title can be broken up by lines in other sizes, such as authors set between its
    // lines; joining every line in the largest size mends it.
    let tallest = runs.iter().map(|run| run.height).fold(0.0, f32::max);
    let mut tallest_runs: Vec<&Run> = runs.iter().filter(|run| run.height >= tallest * 0.97).collect();
    tallest_runs.sort_by(|left, right| left.top.total_cmp(&right.top));
    let joined = (tallest_runs.len() > 1)
        .then(|| tallest_runs.iter().map(|run| run.text.as_str()).collect::<Vec<_>>().join(" "))
        .filter(|joined| joined.split_whitespace().count() <= MAX_TITLE_WORDS);
    runs.retain(|run| {
        let words =
            title_key(&run.text).split(' ').filter(|word| word.chars().any(char::is_alphabetic)).count();
        (2..=MAX_TITLE_WORDS).contains(&words)
    });
    runs.sort_by(|left, right| right.height.total_cmp(&left.height).then(left.top.total_cmp(&right.top)));
    let mut titles: Vec<String> = Vec::new();
    let mut candidates: Vec<String> = runs.into_iter().map(|run| run.text).collect();
    if let Some(joined) = joined {
        candidates.insert(candidates.len().min(1), joined);
    }
    for candidate in candidates {
        if titles.len() == MAX_TITLE_CANDIDATES {
            break;
        }
        if !titles.iter().any(|title| title_key(title) == title_key(&candidate)) {
            titles.push(candidate);
        }
    }
    titles
}

/// Whether a line is a publisher's or series' banner rather than a title.
fn boilerplate(key: &str) -> bool {
    ["working paper", "discussion paper", "conference paper", "technical report", "under review", "preprint"]
        .iter()
        .any(|banner| key.contains(banner))
}

/// Runs of consecutive lines in the upper part of page 1 that share a font size.
fn font_runs(page: &PageText) -> Vec<Run> {
    let mut boxes = page.boxes.iter().copied();
    let mut runs: Vec<Run> = Vec::new();
    let mut previous: Option<(f32, f32)> = None;
    for line in page.text.split('\n') {
        let words: Vec<&str> = line.split_whitespace().collect();
        let rects: Vec<Rect> = boxes.by_ref().take(words.len()).collect();
        // A blank line between blocks does not end a run: title lines are often blocks.
        let Some(bounds) = rects.iter().copied().reduce(union) else { continue };
        let height = median_height(&rects);
        let vertical = bounds.height() > bounds.width();
        let usable = !vertical && height < page.height * 0.08 && bounds.y_min < page.height * 0.7;
        if !usable {
            previous = None;
            continue;
        }
        let continues = previous.is_some_and(|(previous_height, previous_bottom)| {
            let gap = bounds.y_min - previous_bottom;
            (height - previous_height).abs() <= previous_height * 0.1
                && gap >= -0.5 * height
                && gap <= 1.2 * height
        });
        match runs.last_mut() {
            Some(run) if continues => {
                run.text.push(' ');
                run.text.push_str(&words.join(" "));
            }
            _ => runs.push(Run { height, top: bounds.y_min, text: words.join(" ") }),
        }
        previous = Some((height, bounds.y_max));
    }
    runs
}

fn union(left: Rect, right: Rect) -> Rect {
    Rect {
        x_min: left.x_min.min(right.x_min),
        y_min: left.y_min.min(right.y_min),
        x_max: left.x_max.max(right.x_max),
        y_max: left.y_max.max(right.y_max),
    }
}

fn median_height(rects: &[Rect]) -> f32 {
    let mut heights: Vec<f32> = rects.iter().map(|rect| rect.height()).collect();
    heights.sort_by(f32::total_cmp);
    heights.get(heights.len() / 2).copied().unwrap_or(0.0)
}

#[cfg(test)]
#[allow(clippy::float_cmp, clippy::cast_precision_loss)]
mod tests {
    use super::*;
    use crate::model::PageNumber;

    /// A page from lines of `(font size, text)`, each line below the last.
    fn page(lines: &[(f32, &str)]) -> PageText {
        let mut text = String::new();
        let mut boxes = Vec::new();
        let mut top = 80.0;
        for (size, line) in lines {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(line);
            let mut left = 72.0;
            for word in line.split_whitespace() {
                let width = *size * 0.5 * word.chars().count() as f32;
                boxes.push(Rect { x_min: left, y_min: top, x_max: left + width, y_max: top + size });
                left += width + size * 0.3;
            }
            top += size * 1.2;
        }
        PageText { number: PageNumber::FIRST, width: 612.0, height: 792.0, text, boxes }
    }

    #[test]
    fn should_fold_case_accents_ligatures_and_punctuation_when_keying_a_title() {
        assert_eq!(title_key("  Böhm & Jacopini:  Flow—Diagrams! "), "bohm jacopini flow diagrams");
        assert_eq!(title_key("Eﬃcient Straße"), "efficient strasse");
        assert_eq!(title_key("The Meaning of ‘Meaning’"), "the meaning of meaning");
        assert_eq!(title_key("∗†"), "");
        assert_eq!(title_key("GR00T N1"), "gr00t n1");
    }

    #[test]
    fn should_score_titles_by_trigrams_when_they_differ() {
        assert_eq!(
            title_similarity("Concrete Problems in AI Safety", "Concrete problems in AI safety."),
            1.0
        );
        assert!(title_similarity("Concrete Problems in AI Safety", "Concrete Problem in AI Safety") > 0.9);
        assert!(
            title_similarity("Concrete Problems in AI Safety", "Agnostic Learning with Unknown Utilities")
                < 0.3
        );
        assert_eq!(title_similarity("", "anything"), 0.0);
        assert_eq!(title_similarity("!!!", "???"), 0.0);
    }

    #[test]
    fn should_take_the_family_name_when_a_display_name_is_given_first_or_family_first() {
        assert_eq!(family_key("Paul F. Christiano").as_deref(), Some("christiano"));
        assert_eq!(family_key("Autor, David H.").as_deref(), Some("autor"));
        assert_eq!(family_key("Ran El-Yaniv").as_deref(), Some("el yaniv"));
        assert_eq!(family_key("Corrado Böhm").as_deref(), Some("bohm"));
        assert_eq!(family_key("  "), None);
        assert_eq!(family_key("1234"), None);
    }

    #[test]
    fn should_find_dois_and_arxiv_ids_when_printed_with_prefixes_and_punctuation() {
        let mut found = Identifiers::default();
        found.scan(
            "arXiv:2001.08361v1 [cs.LG] See (doi:10.1145/3292500.3330701). https://doi.org/10.1038/S41586-020-2649-2, \
             arxiv.org/abs/1706.03762 and again arXiv:2001.08361v2 math 10.5/x 210.1234/x",
        );
        let dois: Vec<String> = found.dois.iter().map(ToString::to_string).collect();
        assert_eq!(dois, ["10.1145/3292500.3330701", "10.1038/s41586-020-2649-2"]);
        let arxiv: Vec<String> = found.arxiv.iter().map(ToString::to_string).collect();
        assert_eq!(arxiv, ["2001.08361", "1706.03762"]);
    }

    #[test]
    fn should_take_the_arxiv_stamp_when_a_category_in_brackets_follows_the_id() {
        let mut found = Identifiers::default();
        found.scan("see arXiv:1706.03762 for details\narXiv:1912.01121v4 [hep-th] 13 Jan 2021");
        assert_eq!(found.arxiv_stamp.map(|id| id.to_string()).as_deref(), Some("1912.01121"));
        assert_eq!(found.arxiv.len(), 2);
        let mut unstamped = Identifiers::default();
        unstamped.scan("arXiv:1706.03762");
        assert_eq!(unstamped.arxiv_stamp, None);
    }

    #[test]
    fn should_not_take_a_cited_id_as_the_stamp_when_it_lacks_a_version_or_a_date() {
        let mut found = Identifiers::default();
        found.scan(
            "Vaswani et al. arXiv:1706.03762 [cs.CL] 12 Jun 2017. Brown et al. arXiv:2005.14165v4 [cs.CL], 2020. \
             arXiv:2001.08361v1 [cs.LG] 23 January 2020 arXiv:2001.08361v [cs.LG] 23 Jan 2020",
        );
        assert_eq!(found.arxiv_stamp, None);
        assert_eq!(found.arxiv.len(), 3);
        found.scan("arXiv:2001.08361v1 [cs.LG] 23 Jan 2020");
        assert_eq!(found.arxiv_stamp.map(|id| id.to_string()).as_deref(), Some("2001.08361"));
    }

    #[test]
    fn should_accept_a_stamped_record_when_its_author_is_on_the_page_though_the_title_changed() {
        let pages =
            [page(&[(17.0, "SEIBERG-WITTEN THEORY AND MODULAR LAMBDA FUNCTION"), (11.0, "WENZHE YANG")])];
        let evidence = Evidence::new(&pages, None);
        let renamed =
            "Mirror Symmetry, the Schwarzian Derivative, and the Modularity of Seiberg-Witten Theory";
        assert!(evidence.judge(Found::ByArxivStamp, renamed, &["Wenzhe Yang"]).is_ok());
        assert_eq!(evidence.judge(Found::ByIdentifier, renamed, &["Wenzhe Yang"]), Err(Mismatch::Title));
        assert_eq!(evidence.judge(Found::ByArxivStamp, renamed, &["Someone Else"]), Err(Mismatch::Title));
    }

    #[test]
    fn should_skip_identifiers_when_they_are_cut_short_or_malformed() {
        let mut found = Identifiers::default();
        found.scan("doi:10.1016/ arXiv: arXiv:9999.99999 arXiv:abc 10.12/x");
        assert_eq!(found, Identifiers::default());
    }

    #[test]
    fn should_keep_balanced_brackets_when_trimming_a_doi() {
        let mut found = Identifiers::default();
        found.scan("(10.1002/(sici)1097-4571(199806)49:8<693::aid-asi4>3.0.co;2-o).");
        assert_eq!(found.dois[0].as_str(), "10.1002/(sici)1097-4571(199806)49:8<693::aid-asi4>3.0.co;2-o");
    }

    #[test]
    fn should_stop_the_front_matter_when_a_references_heading_starts_a_line() {
        let pages = [
            page(&[(10.0, "Title here"), (10.0, "doi:10.1/x")]),
            page(&[(10.0, "7. References:"), (10.0, "10.5555/cited")]),
        ];
        let front = front_matter(&pages);
        assert!(front.contains("Title here"));
        assert!(!front.contains("cited"));
    }

    #[test]
    fn should_take_the_largest_font_run_as_the_first_title_when_reading_page_one() {
        let page = page(&[
            (8.0, "Journal of Things 12 (2020) 1-20"),
            (17.0, "Deep Reinforcement Learning"),
            (17.0, "from Human Preferences"),
            (11.0, "Paul F. Christiano Jan Leike"),
            (10.0, "Abstract We study things at length here."),
        ]);
        let titles = page_titles(&page);
        assert_eq!(titles[0], "Deep Reinforcement Learning from Human Preferences");
        assert_eq!(titles.len(), MAX_TITLE_CANDIDATES);
    }

    #[test]
    fn should_join_the_largest_lines_when_authors_are_set_between_title_lines() {
        let page = page(&[
            (8.0, "Journal of Econometrics 2 (1974) 111-120"),
            (16.0, "SPURIOUS"),
            (16.0, "REGRESSIONS"),
            (10.0, "C.W.J. GRANGER"),
            (16.0, "IN ECONOMETRICS"),
            (10.0, "and P. NEWBOLD"),
        ]);
        let titles = page_titles(&page);
        assert_eq!(titles[1], "SPURIOUS REGRESSIONS IN ECONOMETRICS");
    }

    #[test]
    fn should_skip_series_banners_when_reading_page_one() {
        let page =
            page(&[(18.0, "NBER WORKING PAPER SERIES"), (16.0, "RECENT FINDINGS ON TRADE AND INEQUALITY")]);
        assert_eq!(page_titles(&page)[0], "RECENT FINDINGS ON TRADE AND INEQUALITY");
    }

    #[test]
    fn should_skip_vertical_and_huge_lines_when_reading_page_one() {
        let mut page = page(&[(12.0, "A Real Title Here")]);
        page.text = format!("arXiv:2001.08361v1 [cs.LG]\n{}", page.text);
        page.boxes.insert(0, Rect { x_min: 18.0, y_min: 300.0, x_max: 36.0, y_max: 560.0 });
        page.boxes.insert(1, Rect { x_min: 18.0, y_min: 200.0, x_max: 36.0, y_max: 290.0 });
        assert_eq!(page_titles(&page), ["A Real Title Here"]);
        assert!(page_titles(&PageText { text: String::new(), boxes: Vec::new(), ..page }).is_empty());
    }

    #[test]
    fn should_put_a_printed_metadata_title_first_and_drop_file_names_when_gathering_titles() {
        let pages =
            [page(&[(17.0, "Big Banner Text"), (12.0, "The Real Title of It"), (9.0, "Body text here.")])];
        let evidence = Evidence::new(&pages, Some("The Real Title of It"));
        assert_eq!(evidence.titles[0], "The Real Title of It");
        assert_eq!(evidence.titles.iter().filter(|t| t.as_str() == "The Real Title of It").count(), 1);
        let evidence = Evidence::new(&pages, Some("Microsoft Word - draft7.docx"));
        assert!(!evidence.titles.iter().any(|title| title.contains("draft")));
        let evidence = Evidence::new(&pages, Some("Unprinted Metadata Title"));
        assert_eq!(evidence.titles.last().map(String::as_str), Some("Unprinted Metadata Title"));
    }

    #[test]
    fn should_accept_a_title_match_only_when_an_author_is_on_the_page() {
        let pages = [page(&[
            (17.0, "Deep Reinforcement Learning from Human Preferences"),
            (11.0, "Paul F. Christiano Jan Leike Tom B. Brown"),
        ])];
        let evidence = Evidence::new(&pages, None);
        let title = "Deep reinforcement learning from human preferences";
        assert!(evidence.judge(Found::ByTitle, title, &["Paul Christiano", "Jan Leike"]).is_ok());
        assert_eq!(evidence.judge(Found::ByTitle, title, &["Jane Smith"]), Err(Mismatch::Authors));
        assert!(evidence.judge(Found::ByTitle, title, &[] as &[&str]).is_ok());
        assert_eq!(
            evidence.judge(Found::ByTitle, "Deep Reinforcement Learning", &["Paul Christiano"]),
            Err(Mismatch::Title)
        );
    }

    #[test]
    fn should_refuse_an_identifier_record_when_its_title_belongs_to_a_cited_work() {
        let pages = [page(&[(17.0, "Scaling Laws for Neural Language Models"), (11.0, "Jared Kaplan")])];
        let evidence = Evidence::new(&pages, None);
        assert!(
            evidence
                .judge(Found::ByIdentifier, "Scaling laws for neural language models", &["J. Kaplan"])
                .is_ok()
        );
        assert_eq!(
            evidence.judge(Found::ByIdentifier, "Attention Is All You Need", &["Ashish Vaswani"]),
            Err(Mismatch::Title)
        );
    }

    #[test]
    fn should_not_match_an_author_when_the_family_name_is_only_part_of_a_word() {
        let pages = [page(&[(17.0, "Some Title Words"), (11.0, "Lilian Weng")])];
        let evidence = Evidence::new(&pages, None);
        assert_eq!(evidence.names_an_author(&["Wei Li"]), Some(false));
        assert_eq!(evidence.names_an_author(&["Lilian Weng"]), Some(true));
        assert_eq!(evidence.names_an_author(&["", "  "]), None);
    }
}
