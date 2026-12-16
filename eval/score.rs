//! Scoring predicted figures and tables against truth.
//!
//! A prediction matches a truth object on the same page when their body boxes overlap
//! enough (intersection over union). Each object and each prediction is matched at
//! most once, best overlaps first. Counts are kept per paper, because a paper's
//! figures stand or fall together: intervals and comparisons resample papers, not
//! figures.

use std::collections::BTreeSet;

use lysilogy::model::{PageNumber, Rect};
use serde::{Deserialize, Serialize};

use crate::geometry::{coverage, iou};
use crate::marks::Kind;

/// A match at this overlap found the figure.
pub const LOOSE: f32 = 0.5;
/// A match at this overlap also drew its box well: the bar `pdffigures2` and
/// `DeepFigures` score at.
pub const TIGHT: f32 = 0.8;
/// A prediction lying this much inside an ignored region is left out of the count.
const IGNORED_SHARE: f32 = 0.5;
const RESAMPLES: u32 = 2000;

/// A figure or table as a model reported it, with its box in page points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prediction {
    pub page: PageNumber,
    pub kind: Kind,
    pub label: String,
    pub body: Rect,
    pub caption: String,
}

/// A truth object as scoring sees it: in the frame of the image the model was sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub page: PageNumber,
    pub kind: Kind,
    pub label: String,
    pub body: Rect,
    pub caption: String,
}

/// One paper's counts.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Counts {
    pub targets: u32,
    pub predictions: u32,
    pub loose: u32,
    pub tight: u32,
    /// Over loose matches: summed overlap, right kinds, right labels, summed caption
    /// similarity.
    pub overlap: f32,
    pub kinds: u32,
    pub labels: u32,
    pub captions: f32,
}

impl Counts {
    fn add(&mut self, other: &Self) {
        self.targets += other.targets;
        self.predictions += other.predictions;
        self.loose += other.loose;
        self.tight += other.tight;
        self.overlap += other.overlap;
        self.kinds += other.kinds;
        self.labels += other.labels;
        self.captions += other.captions;
    }

    #[must_use]
    pub fn total<'a>(papers: impl IntoIterator<Item = &'a Self>) -> Self {
        let mut total = Self::default();
        for paper in papers {
            total.add(paper);
        }
        total
    }

    /// F1 of the matches at one threshold: 1 when there was nothing to find and
    /// nothing was reported.
    #[must_use]
    pub fn f1(&self, matched: u32) -> f32 {
        let all = self.targets + self.predictions;
        if all == 0 { 1.0 } else { 2.0 * matched as f32 / all as f32 }
    }

    #[must_use]
    pub fn precision(&self, matched: u32) -> f32 {
        if self.predictions == 0 { 1.0 } else { matched as f32 / self.predictions as f32 }
    }

    #[must_use]
    pub fn recall(&self, matched: u32) -> f32 {
        if self.targets == 0 { 1.0 } else { matched as f32 / self.targets as f32 }
    }

    /// A sum over loose matches as a mean; `None` when nothing matched.
    #[must_use]
    pub fn mean(&self, sum: f32) -> Option<f32> {
        (self.loose > 0).then(|| sum / self.loose as f32)
    }
}

/// Letters and digits only, lower case: what two transcriptions of one printed text
/// should agree on whatever their spacing, hyphenation and punctuation.
fn bare(text: &str) -> Vec<char> {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// 1 minus the edit distance over the longer length, on letters and digits: 1 for the
/// same text, 0 for nothing in common.
#[must_use]
pub fn similarity(a: &str, b: &str) -> f32 {
    let (a, b) = (bare(a), bare(b));
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 1.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, &left) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &right) in b.iter().enumerate() {
            let substitute = diagonal + usize::from(left != right);
            diagonal = row[j + 1];
            row[j + 1] = substitute.min(row[j] + 1).min(diagonal + 1);
        }
    }
    1.0 - row[b.len()] as f32 / longest as f32
}

/// Whether two labels name the same object: `Fig. 3` and `Figure 3` do, as the kind is
/// scored apart, so only the number after the last space is compared.
fn same_label(a: &str, b: &str) -> bool {
    let number = |label: &str| bare(label.split_whitespace().next_back().unwrap_or_default());
    !number(a).is_empty() && number(a) == number(b)
}

/// One loose match or miss, for reading failures.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Detail {
    Matched { page: PageNumber, label: String, overlap: f32, predicted_label: String, caption: f32 },
    Missed { page: PageNumber, label: String, best_overlap: f32 },
    Spurious { page: PageNumber, label: String },
}

/// Scores one paper. Pages in `skip` (where truth is incomplete) are left out on both
/// sides, as are predictions that mostly lie inside an `ignored` region.
#[must_use]
pub fn score(
    targets: &[Target],
    predictions: &[Prediction],
    ignored: &[(PageNumber, Rect)],
    skip: &BTreeSet<PageNumber>,
) -> (Counts, Vec<Detail>) {
    let targets: Vec<&Target> = targets.iter().filter(|target| !skip.contains(&target.page)).collect();
    let predictions: Vec<&Prediction> = predictions
        .iter()
        .filter(|prediction| !skip.contains(&prediction.page))
        .filter(|prediction| {
            !ignored.iter().any(|&(page, region)| {
                page == prediction.page && coverage(prediction.body, region) > IGNORED_SHARE
            })
        })
        .collect();
    let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
    for (t, target) in targets.iter().enumerate() {
        for (p, prediction) in predictions.iter().enumerate() {
            if target.page == prediction.page {
                pairs.push((iou(target.body, prediction.body), t, p));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut counts =
        Counts { targets: targets.len() as u32, predictions: predictions.len() as u32, ..Counts::default() };
    let (mut matched_targets, mut matched_predictions) =
        (vec![false; targets.len()], vec![false; predictions.len()]);
    let mut best = vec![0.0_f32; targets.len()];
    let mut details = Vec::new();
    for (overlap, t, p) in pairs {
        best[t] = best[t].max(overlap);
        if overlap < LOOSE || matched_targets[t] || matched_predictions[p] {
            continue;
        }
        (matched_targets[t], matched_predictions[p]) = (true, true);
        let (target, prediction) = (targets[t], predictions[p]);
        let caption = similarity(&target.caption, &prediction.caption);
        counts.loose += 1;
        counts.tight += u32::from(overlap >= TIGHT);
        counts.overlap += overlap;
        counts.kinds += u32::from(target.kind == prediction.kind);
        counts.labels += u32::from(same_label(&target.label, &prediction.label));
        counts.captions += caption;
        details.push(Detail::Matched {
            page: target.page,
            label: target.label.clone(),
            overlap,
            predicted_label: prediction.label.clone(),
            caption,
        });
    }
    for (t, target) in targets.iter().enumerate().filter(|&(t, _)| !matched_targets[t]) {
        details.push(Detail::Missed {
            page: target.page,
            label: target.label.clone(),
            best_overlap: best[t],
        });
    }
    for (_, prediction) in predictions.iter().enumerate().filter(|&(p, _)| !matched_predictions[p]) {
        details.push(Detail::Spurious { page: prediction.page, label: prediction.label.clone() });
    }
    (counts, details)
}

/// A small fixed-seed generator, so an interval is the same on every run.
struct Shuffle(u64);

impl Shuffle {
    fn below(&mut self, limit: usize) -> usize {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % limit
    }
}

/// The 2.5th and 97.5th percentiles of `statistic` over resamples of the papers drawn
/// with replacement; `None` with fewer than two papers.
#[must_use]
pub fn interval<T>(papers: &[T], statistic: impl Fn(&[&T]) -> f32) -> Option<(f32, f32)> {
    if papers.len() < 2 {
        return None;
    }
    let mut shuffle = Shuffle(0x9E37_79B9_7F4A_7C15);
    let mut values: Vec<f32> = (0..RESAMPLES)
        .map(|_| {
            let sample: Vec<&T> = (0..papers.len()).map(|_| &papers[shuffle.below(papers.len())]).collect();
            statistic(&sample)
        })
        .collect();
    values.sort_by(f32::total_cmp);
    let at = |share: f32| values[((values.len() - 1) as f32 * share).round() as usize];
    Some((at(0.025), at(0.975)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::rect;

    fn page(number: u32) -> PageNumber {
        PageNumber::new(number).unwrap()
    }

    fn target(number: u32, label: &str, body: Rect) -> Target {
        Target {
            page: page(number),
            kind: Kind::Figure,
            label: label.to_owned(),
            body,
            caption: format!("{label}: a caption."),
        }
    }

    fn prediction(number: u32, label: &str, body: Rect) -> Prediction {
        Prediction {
            page: page(number),
            kind: Kind::Figure,
            label: label.to_owned(),
            body,
            caption: format!("{label}: a caption."),
        }
    }

    const BOX: Rect = Rect { x_min: 100.0, y_min: 100.0, x_max: 300.0, y_max: 200.0 };

    #[test]
    fn should_count_a_tight_match_when_the_boxes_agree() {
        let (counts, details) =
            score(&[target(1, "Figure 1", BOX)], &[prediction(1, "Fig. 1", BOX)], &[], &BTreeSet::new());
        assert_eq!((counts.targets, counts.predictions, counts.loose, counts.tight), (1, 1, 1, 1));
        assert_eq!((counts.kinds, counts.labels), (1, 1));
        assert!((counts.f1(counts.tight) - 1.0).abs() < 1e-6);
        assert!(matches!(details[0], Detail::Matched { .. }));
    }

    #[test]
    fn should_count_a_loose_match_only_when_the_box_is_rough() {
        let rough = rect(100.0, 100.0, 300.0, 260.0);
        let (counts, _) =
            score(&[target(1, "Figure 1", BOX)], &[prediction(1, "Figure 1", rough)], &[], &BTreeSet::new());
        assert_eq!((counts.loose, counts.tight), (1, 0));
        assert!((counts.overlap - 0.625).abs() < 1e-4, "{}", counts.overlap);
    }

    #[test]
    fn should_miss_when_the_box_is_on_another_page_or_far_off() {
        let targets = [target(1, "Figure 1", BOX)];
        let elsewhere = prediction(2, "Figure 1", BOX);
        let (counts, details) = score(&targets, &[elsewhere], &[], &BTreeSet::new());
        assert_eq!((counts.loose, counts.targets, counts.predictions), (0, 1, 1));
        assert!((counts.f1(counts.loose)).abs() < 1e-6);
        assert!(
            details
                .iter()
                .any(|detail| matches!(detail, Detail::Missed { best_overlap, .. } if *best_overlap == 0.0))
        );
        assert!(details.iter().any(|detail| matches!(detail, Detail::Spurious { .. })));
        let far = prediction(1, "Figure 1", rect(280.0, 180.0, 500.0, 400.0));
        assert_eq!(score(&targets, &[far], &[], &BTreeSet::new()).0.loose, 0);
    }

    #[test]
    fn should_match_each_object_once_when_two_predictions_cover_it() {
        let near = prediction(1, "Figure 1", rect(100.0, 100.0, 300.0, 210.0));
        let (counts, _) = score(
            &[target(1, "Figure 1", BOX)],
            &[prediction(1, "Figure 1", BOX), near],
            &[],
            &BTreeSet::new(),
        );
        assert_eq!((counts.loose, counts.predictions), (1, 2));
        assert!((counts.precision(counts.loose) - 0.5).abs() < 1e-6);
        assert!((counts.recall(counts.loose) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn should_leave_out_skipped_pages_and_predictions_inside_ignored_regions() {
        let targets = [target(1, "Figure 1", BOX), target(2, "Figure 2", BOX)];
        let predictions = [
            prediction(1, "Figure 1", BOX),
            prediction(2, "Figure 9", BOX),
            prediction(3, "Algorithm 1", BOX),
        ];
        let skip = BTreeSet::from([page(2)]);
        let ignored = [(page(3), rect(90.0, 90.0, 310.0, 210.0))];
        let (counts, _) = score(&targets, &predictions, &ignored, &skip);
        assert_eq!((counts.targets, counts.predictions, counts.loose), (1, 1, 1));
    }

    #[test]
    fn should_score_kind_label_and_caption_apart_from_the_box() {
        let mut wrong = prediction(1, "Table 2", BOX);
        wrong.kind = Kind::Table;
        wrong.caption = "Something else entirely".to_owned();
        let (counts, _) = score(&[target(1, "Figure 1", BOX)], &[wrong], &[], &BTreeSet::new());
        assert_eq!((counts.loose, counts.kinds, counts.labels), (1, 0, 0));
        assert!(counts.captions < 0.5);
    }

    #[test]
    fn should_call_an_empty_paper_perfect_only_when_nothing_is_reported() {
        let (none, _) = score(&[], &[], &[], &BTreeSet::new());
        assert!((none.f1(none.loose) - 1.0).abs() < 1e-6);
        let (noise, _) = score(&[], &[prediction(1, "Figure 1", BOX)], &[], &BTreeSet::new());
        assert!(noise.f1(noise.loose).abs() < 1e-6);
    }

    #[test]
    fn should_ignore_spacing_case_hyphens_and_punctuation_when_comparing_text() {
        assert!(
            (similarity("Figure 3: Loss falls as mod- els grow.", "figure 3 loss falls as models grow")
                - 1.0)
                .abs()
                < 1e-6
        );
        assert!((similarity("", "") - 1.0).abs() < 1e-6);
        assert!(similarity("abc", "").abs() < 1e-6);
        assert!((similarity("abcd", "abxd") - 0.75).abs() < 1e-6);
        assert!((similarity("kitten", "sitting") - (1.0 - 3.0 / 7.0)).abs() < 1e-6);
    }

    #[test]
    fn should_compare_labels_by_their_number() {
        assert!(same_label("Figure 3", "Fig. 3"));
        assert!(same_label("TABLE II", "Table II:"));
        assert!(!same_label("Figure 3", "Figure 13"));
        assert!(!same_label("Figure 3", ""));
        assert!(!same_label("", ""));
    }

    #[test]
    fn should_bracket_the_mean_and_repeat_exactly_when_resampling() {
        let papers: Vec<f32> = (0..40).map(|n| if n % 4 == 0 { 0.0 } else { 1.0 }).collect();
        let mean = |sample: &[&f32]| sample.iter().copied().sum::<f32>() / sample.len() as f32;
        let (low, high) = interval(&papers, mean).unwrap();
        assert!(low < 0.75 && 0.75 < high && low > 0.5 && high < 0.95, "{low} {high}");
        assert_eq!(interval(&papers, mean), Some((low, high)));
        assert_eq!(interval(&papers[..1], mean), None);
    }
}
