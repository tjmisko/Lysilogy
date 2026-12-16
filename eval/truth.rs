//! Ground truth for one compiled paper: each captioned figure and table with its page,
//! the box around its body, the box around its caption, and the caption's words.
//!
//! The compile's position records say which band of the page a float and its caption
//! occupy. A band is as wide as the column, so each box is shrunk to the ink inside
//! it. Whatever the records cannot settle is listed as an issue instead of guessed:
//! a paper is used for scoring only when it has none.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;

use lysilogy::extract::{self, ExtractError};
use lysilogy::model::{PageNumber, Rect};
use lysilogy::store::PageText;
use serde::{Deserialize, Serialize};

use crate::geometry::{rect, scaled, union};
use crate::marks::{Band, FloatMarks, Kind, Marks};
use crate::raster::{self, Gray, RasterError, TRUTH_DPI};

/// A body narrower or shorter than this many points is not a figure.
const MIN_BODY: f32 = 8.0;
/// A caption's first line can rise a little above where its record was taken, so its
/// band is widened by this much before it is shrunk to ink.
const CAPTION_PAD: f32 = 3.0;
/// A body may hang over the edge of its column. Ink within this distance outside the
/// edge is taken as part of the body, step by step; text in the next column is
/// farther away than one step.
const GROW_STEP: f32 = 4.0;
/// A body that hangs over by more than this share of the column's width has run into
/// something else, and its box cannot be trusted.
const MAX_GROWTH: f32 = 0.25;
/// The printed label is looked for in this many leading words of the caption.
const LABEL_WORDS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum TruthError {
    #[error(transparent)]
    Extract(#[from] ExtractError),
    #[error(transparent)]
    Raster(#[from] RasterError),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

/// A captioned figure or table. Rectangles are in PDF points from the page's top left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub kind: Kind,
    /// The number LaTeX gave it, such as `3` or `A.2`.
    pub number: String,
    /// The label as printed at the start of the caption, such as `Figure 3` or `Fig. 3`.
    pub label: String,
    pub page: PageNumber,
    /// The picture or table itself, sub-captions included, the caption left out.
    pub body: Rect,
    pub caption_box: Rect,
    /// The caption's words in reading order, label included.
    pub caption: String,
}

/// A part of a page the truth says nothing about, so a prediction there is neither
/// right nor wrong.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ignored {
    pub page: PageNumber,
    pub bounds: Rect,
}

/// Why a paper's truth is incomplete.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "issue", rename_all = "snake_case")]
pub enum Issue {
    /// A caption set outside any float: the figure it names was not recorded.
    StrayCaption { page: PageNumber },
    /// Position records that do not pair up.
    BrokenRecords { count: u32 },
    /// A figure or table float with no caption or with several.
    Captions { page: PageNumber, count: usize },
    /// A caption on a page the PDF does not have.
    MissingPage { page: PageNumber },
    /// No ink where the caption or the body should be.
    Blank { page: PageNumber, number: String, part: Part },
    /// The body hangs so far over the edge of its column that it meets other content.
    Overflow { page: PageNumber, number: String },
    /// The caption's first words do not hold the float's number.
    Label { page: PageNumber, number: String, starts: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Caption,
    Body,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Truth {
    pub pages: Vec<PageSize>,
    pub objects: Vec<Object>,
    pub ignored: Vec<Ignored>,
    pub issues: Vec<Issue>,
    /// Each page's word boxes from the text layer, to tell when a predicted box cuts
    /// through text. Truth written before this field has none.
    #[serde(default)]
    pub words: Vec<Vec<Rect>>,
}

impl Truth {
    /// Whether every float was settled, so the objects are the paper's complete list.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.issues.is_empty()
    }
}

/// A band as a rectangle from the top left of a page `height` points tall.
fn band_rect(band: Band, height: f32) -> Rect {
    rect(band.left, height - band.top, band.left + band.width, height - band.bottom)
}

/// One page as truth reads it: its words and its pixels.
pub struct Page<'a> {
    pub text: &'a PageText,
    pub gray: &'a Gray,
    /// Pixels per PDF point.
    pub scale: f32,
}

impl Page<'_> {
    /// The ink inside `within`, both in points.
    fn ink(&self, within: Rect) -> Option<Rect> {
        self.gray.ink(scaled(within, self.scale)).map(|found| scaled(found, 1.0 / self.scale))
    }

    /// `around` grown up and down to the nearest blank row of pixels, by at most
    /// `CAPTION_PAD`. The text layer's word boxes can stop short of the tops and tails
    /// of the letters, and a caption line cut in two would leave its top in the body.
    fn whole_lines(&self, around: Rect) -> Rect {
        let row = 1.0 / self.scale;
        let inked = |top: f32| self.ink(rect(around.x_min, top, around.x_max, top + row)).is_some();
        let (mut top, mut bottom) = (around.y_min, around.y_max);
        while around.y_min - top < CAPTION_PAD && inked(top - row) {
            top -= row;
        }
        while bottom - around.y_max < CAPTION_PAD && inked(bottom) {
            bottom += row;
        }
        rect(around.x_min, top, around.x_max, bottom)
    }

    /// How far a body reaches past the left and right edges of `part`, as the new
    /// edges; `None` when it reaches too far to be the body alone.
    fn overhang(&self, part: Rect, body: Rect) -> Option<(f32, f32)> {
        let limit = part.width() * MAX_GROWTH;
        let reach = |edge: f32, step: f32| {
            let mut at = edge;
            while (at - edge).abs() <= limit {
                let strip = rect(at.min(at + step), body.y_min, at.max(at + step), body.y_max);
                match self.ink(strip) {
                    None => return Some(at),
                    Some(_) => at += step,
                }
            }
            None
        };
        Some((reach(part.x_min, -GROW_STEP)?, reach(part.x_max, GROW_STEP)?))
    }

    /// The words whose centres lie inside `within`, as lines from the top down, each
    /// from left to right. Poppler's own reading order is not used: it splits a wide
    /// caption into columns.
    fn lines(&self, within: Rect) -> Vec<Vec<Word<'_>>> {
        let centre = |r: &Rect| (f32::midpoint(r.x_min, r.x_max), f32::midpoint(r.y_min, r.y_max));
        let inside = |bounds: &Rect| {
            let (x, y) = centre(bounds);
            x >= within.x_min && x <= within.x_max && y >= within.y_min && y <= within.y_max
        };
        let mut words: Vec<Word> = self
            .text
            .text
            .split_whitespace()
            .zip(&self.text.boxes)
            .filter(|(_, bounds)| inside(bounds))
            .map(|(text, &bounds)| Word { text, bounds })
            .collect();
        words.sort_by(|a, b| centre(&a.bounds).1.total_cmp(&centre(&b.bounds).1));
        let mut lines: Vec<Vec<Word>> = Vec::new();
        for word in words {
            // A word joins the line whose last word overlaps most of its own height.
            let same = lines.last().and_then(|line| line.last()).is_some_and(|last| {
                let shared =
                    last.bounds.y_max.min(word.bounds.y_max) - last.bounds.y_min.max(word.bounds.y_min);
                shared > 0.5 * last.bounds.height().min(word.bounds.height())
            });
            match lines.last_mut() {
                Some(line) if same => line.push(word),
                _ => lines.push(vec![word]),
            }
        }
        for line in &mut lines {
            line.sort_by(|a, b| a.bounds.x_min.total_cmp(&b.bounds.x_min));
        }
        lines
    }
}

/// A word of the page's text layer with its rectangle.
#[derive(Debug, Clone, Copy)]
struct Word<'a> {
    text: &'a str,
    bounds: Rect,
}

/// The leading words of a caption line up to the float's number, without closing
/// punctuation: `Figure 3`, `Fig. 3`, `TABLE II`. The words before the number must
/// start with a letter, so a row of axis ticks is not read as a label.
fn printed_label(words: &[&str], number: &str) -> Option<String> {
    let bare = |word: &str| word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
    let at =
        words.iter().take(LABEL_WORDS).position(|word| !number.is_empty() && bare(word) == bare(number))?;
    if at == 0 || !words[..at].iter().all(|word| word.starts_with(char::is_alphabetic)) {
        return None;
    }
    let label = words[..=at].join(" ");
    Some(label.trim_end_matches(|c: char| !c.is_alphanumeric()).to_owned())
}

fn texts<'a>(words: &[Word<'a>]) -> Vec<&'a str> {
    words.iter().map(|word| word.text).collect()
}

/// Settles one figure or table float with exactly one caption.
///
/// The caption is the text from the line that starts with the printed label to the end
/// of the caption's band. Anything above that line belongs to the body even when the
/// paper pulled the caption up over it with negative space.
pub fn object(float: &FloatMarks, page: &Page) -> Result<Object, Issue> {
    let caption = &float.captions[0];
    let number = caption.number.clone();
    let blank = |part| Issue::Blank { page: float.page, number: number.clone(), part };
    let column = band_rect(float.band, page.text.height);
    let band = band_rect(caption.band, page.text.height);
    let padded = rect(band.x_min, band.y_min - CAPTION_PAD, band.x_max, band.y_max + CAPTION_PAD);
    let lines = page.lines(padded);
    let labelled =
        lines.iter().enumerate().find_map(|(at, line)| Some((at, printed_label(&texts(line), &number)?)));
    let Some((first, label)) = labelled else {
        if lines.is_empty() {
            return Err(blank(Part::Caption));
        }
        let starts =
            lines.iter().flatten().take(LABEL_WORDS).map(|word| word.text).collect::<Vec<_>>().join(" ");
        return Err(Issue::Label { page: float.page, number, starts });
    };
    let words: Vec<Word> = lines[first..].iter().flatten().copied().collect();
    let around = words.iter().map(|word| word.bounds).reduce(union).ok_or_else(|| blank(Part::Caption))?;
    let caption_box = page.ink(page.whole_lines(around)).unwrap_or(around);
    // The body is the larger of the two parts the caption leaves of the float.
    let (above, below) = (caption_box.y_min - column.y_min, column.y_max - caption_box.y_max);
    let part = if above >= below {
        rect(column.x_min, column.y_min, column.x_max, caption_box.y_min)
    } else {
        rect(column.x_min, caption_box.y_max, column.x_max, column.y_max)
    };
    let sized = |body: &Rect| body.width() >= MIN_BODY && body.height() >= MIN_BODY;
    let inside = page.ink(part).filter(sized).ok_or_else(|| blank(Part::Body))?;
    let Some((left, right)) = page.overhang(part, inside) else {
        return Err(Issue::Overflow { page: float.page, number });
    };
    let body = page.ink(rect(left, part.y_min, right, part.y_max)).unwrap_or(inside);
    let caption = texts(&words).join(" ");
    Ok(Object { kind: float.kind, number, label, page: float.page, body, caption_box, caption })
}

/// A word box to a tenth of a point, which keeps `truth.json` small.
fn rounded(r: Rect) -> Rect {
    let tenth = |value: f32| (value * 10.0).round() / 10.0;
    rect(tenth(r.x_min), tenth(r.y_min), tenth(r.x_max), tenth(r.y_max))
}

/// Builds a paper's truth from its compiled PDF and the compile's position records.
pub async fn build(pdf: &Path, marks: &Marks) -> Result<Truth, TruthError> {
    let (_, texts) = extract::extract(pdf).await?;
    let mut truth = Truth {
        pages: texts.iter().map(|page| PageSize { width: page.width, height: page.height }).collect(),
        words: texts.iter().map(|page| page.boxes.iter().copied().map(rounded).collect()).collect(),
        ..Truth::default()
    };
    truth.issues.extend(marks.stray_captions.iter().map(|&page| Issue::StrayCaption { page }));
    if marks.broken > 0 {
        truth.issues.push(Issue::BrokenRecords { count: marks.broken });
    }
    let mut grays: BTreeMap<PageNumber, Gray> = BTreeMap::new();
    let scale = TRUTH_DPI as f32 / 72.0;
    for float in &marks.floats {
        let Some(text) = texts.get(float.page.index() as usize) else {
            truth.issues.push(Issue::MissingPage { page: float.page });
            continue;
        };
        let gray = match grays.entry(float.page) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(empty) => empty.insert(raster::render(pdf, float.page, TRUTH_DPI).await?),
        };
        let page = Page { text, gray, scale };
        let settled = match (float.kind, float.captions.len()) {
            (Kind::Other, _) => None,
            (_, 1) => Some(object(float, &page)),
            (_, count) => Some(Err(Issue::Captions { page: float.page, count })),
        };
        match settled {
            Some(Ok(object)) => truth.objects.push(object),
            other => {
                truth.issues.extend(other.and_then(Result::err));
                let bounds = page.ink(band_rect(float.band, text.height));
                truth.ignored.extend(bounds.map(|bounds| Ignored { page: float.page, bounds }));
            }
        }
    }
    Ok(truth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marks::CaptionMarks;

    /// A 200 by 300 point page at one pixel per point, with a figure float in the band
    /// from 50 to 150 points down and its caption in the last 20 points of the band.
    fn fixture() -> (FloatMarks, PageText, Gray) {
        let float = FloatMarks {
            kind: Kind::Figure,
            page: PageNumber::FIRST,
            band: Band { left: 20.0, width: 160.0, top: 250.0, bottom: 150.0 },
            captions: vec![CaptionMarks {
                kind: Kind::Figure,
                number: "3".to_owned(),
                band: Band { left: 20.0, width: 160.0, top: 170.0, bottom: 150.0 },
            }],
        };
        let words = [("Figure", 30.0), ("3:", 60.0), ("Loss", 75.0), ("falls.", 100.0), ("Body", 30.0)];
        let boxes = words
            .iter()
            .enumerate()
            .map(
                |(at, &(_, x))| {
                    if at < 4 { rect(x, 135.0, x + 12.0, 145.0) } else { rect(x, 200.0, x + 12.0, 210.0) }
                },
            )
            .collect();
        let text = PageText {
            number: PageNumber::FIRST,
            width: 200.0,
            height: 300.0,
            text: words.map(|(word, _)| word).join(" "),
            boxes,
        };
        let mut gray = Gray::blank(200, 300);
        gray.fill(rect(60.0, 60.0, 140.0, 120.0), 0);
        gray.fill(rect(30.0, 135.0, 112.0, 145.0), 0);
        gray.fill(rect(20.0, 200.0, 180.0, 210.0), 0);
        (float, text, gray)
    }

    fn settle(float: &FloatMarks, text: &PageText, gray: &Gray) -> Result<Object, Issue> {
        object(float, &Page { text, gray, scale: 1.0 })
    }

    #[test]
    fn should_shrink_body_and_caption_to_their_ink_when_the_float_is_wider() {
        let (float, text, gray) = fixture();
        let object = settle(&float, &text, &gray).unwrap();
        assert_eq!(object.body, rect(60.0, 60.0, 140.0, 120.0));
        assert_eq!(object.caption_box, rect(30.0, 135.0, 112.0, 145.0));
        assert_eq!((object.label.as_str(), object.caption.as_str()), ("Figure 3", "Figure 3: Loss falls."));
        assert_eq!((object.kind, object.number.as_str()), (Kind::Figure, "3"));
    }

    #[test]
    fn should_take_the_part_below_when_the_caption_is_on_top() {
        let (mut float, mut text, _) = fixture();
        float.captions[0].band = Band { left: 20.0, width: 160.0, top: 250.0, bottom: 230.0 };
        for bounds in text.boxes.iter_mut().take(4) {
            (bounds.y_min, bounds.y_max) = (55.0, 65.0);
        }
        let mut gray = Gray::blank(200, 300);
        gray.fill(rect(30.0, 55.0, 112.0, 65.0), 0);
        gray.fill(rect(40.0, 80.0, 160.0, 140.0), 0);
        let object = settle(&float, &text, &gray).unwrap();
        assert_eq!(object.body, rect(40.0, 80.0, 160.0, 140.0));
    }

    #[test]
    fn should_report_blank_parts_when_the_caption_or_body_has_no_ink() {
        let (float, text, _) = fixture();
        let mut only_caption = Gray::blank(200, 300);
        only_caption.fill(rect(30.0, 135.0, 112.0, 145.0), 0);
        let blank = |part| Issue::Blank { page: PageNumber::FIRST, number: "3".to_owned(), part };
        assert_eq!(settle(&float, &text, &only_caption), Err(blank(Part::Body)));
        let wordless = PageText { text: String::new(), boxes: Vec::new(), ..text.clone() };
        assert_eq!(settle(&float, &wordless, &only_caption), Err(blank(Part::Caption)));
        let mut speck = only_caption.clone();
        speck.fill(rect(60.0, 60.0, 63.0, 63.0), 0);
        assert_eq!(settle(&float, &text, &speck), Err(blank(Part::Body)), "a speck is not a body");
    }

    #[test]
    fn should_widen_the_body_when_it_hangs_a_little_over_the_column() {
        let (float, text, mut gray) = fixture();
        gray.fill(rect(140.0, 80.0, 186.0, 90.0), 0);
        gray.fill(rect(14.0, 100.0, 60.0, 110.0), 0);
        assert_eq!(settle(&float, &text, &gray).unwrap().body, rect(14.0, 60.0, 186.0, 120.0));
    }

    #[test]
    fn should_leave_the_next_column_out_when_a_gap_separates_it_from_the_body() {
        let (float, text, mut gray) = fixture();
        gray.fill(rect(190.0, 0.0, 200.0, 300.0), 0);
        gray.fill(rect(140.0, 80.0, 180.0, 90.0), 0);
        assert_eq!(settle(&float, &text, &gray).unwrap().body, rect(60.0, 60.0, 180.0, 120.0));
    }

    #[test]
    fn should_report_overflow_when_the_body_runs_on_into_other_content() {
        let (mut float, text, mut gray) = fixture();
        float.band = Band { left: 60.0, width: 80.0, ..float.band };
        gray.fill(rect(0.0, 80.0, 200.0, 90.0), 0);
        assert_eq!(
            settle(&float, &text, &gray),
            Err(Issue::Overflow { page: PageNumber::FIRST, number: "3".to_owned() })
        );
    }

    #[test]
    fn should_keep_the_top_of_a_caption_that_rises_above_its_record() {
        let (float, mut text, mut gray) = fixture();
        gray.fill(rect(30.0, 128.0, 112.0, 135.0), 0);
        for bounds in text.boxes.iter_mut().take(4) {
            bounds.y_min = 128.0;
        }
        let object = settle(&float, &text, &gray).unwrap();
        assert_eq!(object.caption_box, rect(30.0, 128.0, 112.0, 145.0));
        assert_eq!(object.body, rect(60.0, 60.0, 140.0, 120.0));
    }

    #[test]
    fn should_give_body_text_to_the_body_when_the_caption_was_pulled_up_over_it() {
        // An axis label sits inside the caption's band, on a line above the label line.
        let (mut float, mut text, mut gray) = fixture();
        float.captions[0].band.top = 185.0;
        text.text.push_str(" Time (days)");
        text.boxes.extend([rect(80.0, 118.0, 100.0, 126.0), rect(102.0, 118.0, 125.0, 126.0)]);
        gray.fill(rect(80.0, 118.0, 125.0, 126.0), 0);
        let object = settle(&float, &text, &gray).unwrap();
        assert_eq!(object.caption, "Figure 3: Loss falls.");
        assert_eq!(object.caption_box, rect(30.0, 135.0, 112.0, 145.0));
        assert_eq!(object.body, rect(60.0, 60.0, 140.0, 126.0));
    }

    #[test]
    fn should_take_the_whole_caption_line_when_word_boxes_stop_short_of_the_letters() {
        let (float, mut text, gray) = fixture();
        // The text layer puts the caption's words two points lower than their ink.
        for bounds in text.boxes.iter_mut().take(4) {
            bounds.y_min = 137.0;
        }
        let object = settle(&float, &text, &gray).unwrap();
        assert_eq!(object.caption_box, rect(30.0, 135.0, 112.0, 145.0));
        assert_eq!(object.body, rect(60.0, 60.0, 140.0, 120.0), "the caption's top is not part of the body");
    }

    #[test]
    fn should_order_caption_words_by_line_then_position_whatever_order_the_layer_gives() {
        let (float, mut text, mut gray) = fixture();
        // A second caption line, listed first in the text layer.
        text.text = format!("again. Once {}", text.text);
        text.boxes.splice(0..0, [rect(50.0, 147.0, 70.0, 149.5), rect(30.0, 147.0, 48.0, 149.5)]);
        gray.fill(rect(30.0, 147.0, 70.0, 149.5), 0);
        let object = settle(&float, &text, &gray).unwrap();
        assert_eq!(object.caption, "Figure 3: Loss falls. Once again.");
    }

    #[test]
    fn should_report_the_label_when_the_caption_does_not_start_with_the_number() {
        let (mut float, text, gray) = fixture();
        float.captions[0].number = "4".to_owned();
        let starts = "Figure 3: Loss falls.".to_owned();
        assert_eq!(
            settle(&float, &text, &gray),
            Err(Issue::Label { page: PageNumber::FIRST, number: "4".to_owned(), starts })
        );
    }

    #[test]
    fn should_read_the_label_through_punctuation_and_roman_numbers() {
        assert_eq!(printed_label(&["Fig.", "3.", "Loss"], "3").as_deref(), Some("Fig. 3"));
        assert_eq!(printed_label(&["TABLE", "II", "RESULTS"], "II").as_deref(), Some("TABLE II"));
        assert_eq!(printed_label(&["Figure", "A.2:", "x"], "A.2").as_deref(), Some("Figure A.2"));
        assert_eq!(printed_label(&["Figure", "13:"], "3"), None);
        assert_eq!(printed_label(&["Figure", ":"], ""), None);
        assert_eq!(printed_label(&["a", "b", "c", "d", "3"], "3"), None, "the label must be near the start");
        assert_eq!(printed_label(&["0", "1", "2", "3"], "1"), None, "axis ticks are not a label");
        assert_eq!(printed_label(&["3", "items"], "3"), None, "a number alone is not a label");
    }
}
