//! A run's score: each paper's counts, their totals with intervals, and a paired
//! comparison of two runs on the papers both scored.

use std::collections::BTreeMap;
use std::fmt::Write;

use serde::Serialize;

use lysilogy::model::Rect;

use crate::build;
use crate::corpus::{Corpus, PaperId};
use crate::geometry;
use crate::pages::Rendered;
use crate::raster;
use crate::run::{self, Call, RunDir, RunError, Settings};
use crate::score::{self, Counts, Detail, Fit, Fits, Prediction};
use crate::truth::Truth;

#[derive(Debug, Clone, Serialize)]
pub struct PaperResult {
    pub paper: PaperId,
    pub counts: Counts,
    /// Figures the model placed on a page it was not sent, or gave an empty box.
    pub unusable: u32,
    pub skipped_pages: usize,
    pub details: Vec<Detail>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub run: String,
    pub version: String,
    pub adjust: Adjust,
    pub settings: Settings,
    pub papers: Vec<PaperResult>,
    /// Papers left out because a call failed or was never sent.
    pub incomplete: Vec<PaperId>,
    /// Papers left out because their position records were broken.
    pub untrusted: Vec<PaperId>,
    pub calls: usize,
    pub failed_calls: usize,
    pub cost_usd: f64,
    pub seconds: f64,
}

/// A step applied to predicted boxes after the model, before scoring.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
pub struct Adjust {
    /// Points added to each side.
    pub pad: f32,
    /// Grow each edge to the white past the ink it nicks, by at most this many points,
    /// on the image the model was sent.
    pub snap: Option<f32>,
}

impl std::fmt::Display for Adjust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.snap {
            Some(reach) => write!(f, "snapped out up to {reach} pt, padded {} pt", self.pad),
            None => write!(f, "padded {} pt", self.pad),
        }
    }
}

impl Adjust {
    fn apply(
        self,
        predictions: &mut [Prediction],
        images: &[&Rendered],
        truth: &Truth,
    ) -> Result<(), RunError> {
        for prediction in predictions.iter_mut() {
            if let Some(reach) = self.snap {
                let image = images.iter().find(|image| image.page == prediction.page);
                let size = truth.pages.get(prediction.page.index() as usize);
                if let (Some(image), Some(size)) = (image, size) {
                    let gray =
                        raster::read(&image.path).map_err(|error| RunError::Snap(error.to_string()))?;
                    let scale = image.width as f32 / size.width;
                    let snap = |bounds: Rect| {
                        let pixels = gray.snap_out(geometry::scaled(bounds, scale), reach * scale);
                        geometry::scaled(pixels, 1.0 / scale)
                    };
                    prediction.caption_box = prediction.caption_box.map(snap);
                    prediction.body = snap(prediction.body);
                }
            }
            prediction.body = geometry::grown(prediction.body, self.pad);
            prediction.caption_box = prediction.caption_box.map(|bounds| geometry::grown(bounds, self.pad));
        }
        Ok(())
    }
}

/// Scores every paper of `papers` that the run finished.
///
/// `adjust` changes every predicted box before scoring, to measure what a step after the
/// model would do.
pub fn assemble(
    corpus: &Corpus,
    run: &RunDir,
    papers: &[PaperId],
    adjust: Adjust,
) -> Result<Report, RunError> {
    let settings = run.settings()?.ok_or_else(|| RunError::SettingsChanged { name: run.name.clone() })?;
    let calls = run.calls()?;
    let mut by_paper: BTreeMap<&PaperId, Vec<&Call>> = BTreeMap::new();
    for call in &calls {
        by_paper.entry(&call.paper).or_default().push(call);
    }
    let mut report = Report {
        run: run.name.clone(),
        version: settings.version(),
        adjust,
        papers: Vec::new(),
        incomplete: Vec::new(),
        untrusted: Vec::new(),
        calls: calls.len(),
        failed_calls: calls.iter().filter(|call| call.output.is_err()).count(),
        cost_usd: calls.iter().map(|call| call.cost_usd).sum(),
        seconds: calls.iter().map(|call| call.seconds).sum(),
        settings,
    };
    // A refine run's pages and first boxes are its base run's.
    let base_calls = match &report.settings.refine_from {
        Some(name) => Some(RunDir::of(corpus, name).calls()?),
        None => None,
    };
    let mut base_by_paper: BTreeMap<&PaperId, Vec<&Call>> = BTreeMap::new();
    for call in base_calls.iter().flatten() {
        base_by_paper.entry(&call.paper).or_default().push(call);
    }
    for id in papers {
        let Some(truth): Option<Truth> = build::read_json(&corpus.paper(id).truth())? else { continue };
        let own = by_paper.get(id).map_or(&[][..], Vec::as_slice);
        let (calls, mut refines_missing) = match &base_calls {
            None => (own, false),
            Some(_) => (base_by_paper.get(id).map_or(&[][..], Vec::as_slice), false),
        };
        let images: Vec<&Rendered> = calls.iter().flat_map(|call| &call.pages).collect();
        let mut predicted = run::predictions(calls, &truth);
        if base_calls.is_some() {
            let figures: std::collections::BTreeSet<_> =
                predicted.predictions.iter().map(|prediction| (prediction.page, &prediction.label)).collect();
            refines_missing = own.iter().filter(|call| call.output.is_ok()).count() < figures.len();
            predicted = run::refined(predicted, own);
        }
        adjust.apply(&mut predicted.predictions, &images, &truth)?;
        if images.len() < truth.pages.len() || predicted.failed_calls > 0 || refines_missing {
            report.incomplete.push(id.clone());
            continue;
        }
        let Some(placed) = run::placed(&truth, &images) else {
            report.untrusted.push(id.clone());
            continue;
        };
        let (counts, details) = score::score(
            &placed.targets,
            &predicted.predictions,
            &placed.ignored,
            &placed.skip,
            &placed.words,
        );
        report.papers.push(PaperResult {
            paper: id.clone(),
            counts,
            unusable: predicted.unusable,
            skipped_pages: placed.skip.len(),
            details,
        });
    }
    Ok(report)
}

/// Picks one kind of match out of a paper's counts.
type Matched = fn(&Counts) -> u32;

/// The match counts a report gives precision, recall and F1 for.
const MEASURES: [(&str, Matched); 4] = [
    ("found (IoU >= 0.5)", |counts| counts.loose),
    ("box right (IoU >= 0.8)", |counts| counts.tight),
    ("usable crop", |counts| counts.body_fit.usable),
    ("usable, any blank margin", |counts| counts.body_fit.usable + counts.body_fit.loose),
];

/// One line on how a set of boxes fared as crops.
fn fits_line(name: &str, fits: &Fits) -> String {
    if fits.judged == 0 {
        return format!("{name}: none judged\n");
    }
    let share = |count: u32| percent(count as f32 / fits.judged as f32);
    format!(
        "{name} ({}): usable {}, cut {}, clips text {}, takes in other text {}, blank margin over {} pt {}\n",
        fits.judged,
        share(fits.usable),
        share(fits.cut),
        share(fits.clips),
        share(fits.takes),
        score::FIT_MARGIN,
        share(fits.loose),
    )
}

fn percent(value: f32) -> String {
    format!("{:5.1}%", value * 100.0)
}

/// F1 at one threshold over a sample of papers.
fn f1_of(sample: &[&PaperResult], matched: fn(&Counts) -> u32) -> f32 {
    let total = Counts::total(sample.iter().map(|paper| &paper.counts));
    total.f1(matched(&total))
}

fn bracket(interval: Option<(f32, f32)>) -> String {
    interval.map_or_else(String::new, |(low, high)| format!("  [{:.1}, {:.1}]", low * 100.0, high * 100.0))
}

impl Report {
    /// The report as text.
    #[must_use]
    pub fn text(&self, worst: usize) -> String {
        let mut out = String::new();
        let s = &self.settings;
        let total = Counts::total(self.papers.iter().map(|paper| &paper.counts));
        let _ = writeln!(
            out,
            "run {} ({}): {}, effort {}, {} pages, {} tokens a page, {} pages a call, boxes {}",
            self.run,
            self.version,
            s.model,
            s.effort.as_str(),
            s.variant.as_str(),
            s.page_tokens,
            if s.pages_per_call == 0 { "all".to_owned() } else { s.pages_per_call.to_string() },
            self.adjust,
        );
        let _ = writeln!(
            out,
            "papers scored {} ({} objects, {} predictions); left out: {} with failed or missing calls, {} with broken truth; {} pages skipped for incomplete truth",
            self.papers.len(),
            total.targets,
            total.predictions,
            self.incomplete.len(),
            self.untrusted.len(),
            self.papers.iter().map(|paper| paper.skipped_pages).sum::<usize>(),
        );
        let _ = writeln!(out, "{:26} precision  recall      F1  95% interval over papers", "");
        for (name, matched) in MEASURES {
            let hits = matched(&total);
            let interval = score::interval(&self.papers, |sample| f1_of(sample, matched));
            let _ = writeln!(
                out,
                "{name:26} {}    {}  {}{}",
                percent(total.precision(hits)),
                percent(total.recall(hits)),
                percent(total.f1(hits)),
                bracket(interval),
            );
        }
        let share = |count: u32| total.mean(count as f32).map_or_else(|| "-".to_owned(), percent);
        let _ = writeln!(
            out,
            "of those found: mean IoU {}, kind right {}, label right {}, caption similarity {}",
            total.mean(total.overlap).map_or_else(|| "-".to_owned(), |mean| format!("{mean:.3}")),
            share(total.kinds),
            share(total.labels),
            total.mean(total.captions).map_or_else(|| "-".to_owned(), |mean| format!("{mean:.3}")),
        );
        out.push_str(&fits_line("found bodies as crops", &total.body_fit));
        out.push_str(&fits_line("found captions as crops", &total.caption_fit));
        let unusable: u32 = self.papers.iter().map(|paper| paper.unusable).sum();
        let _ = writeln!(
            out,
            "calls {} ({} failed), {unusable} unusable figures, ${:.3} in all, ${:.4} a scored paper, {:.0} s a call",
            self.calls,
            self.failed_calls,
            self.cost_usd,
            self.cost_usd / self.papers.len().max(1) as f64,
            self.seconds / self.calls.max(1) as f64,
        );
        let mut papers: Vec<&PaperResult> = self.papers.iter().collect();
        let usable = |c: &Counts| c.f1(c.body_fit.usable);
        papers.sort_by(|a, b| usable(&a.counts).total_cmp(&usable(&b.counts)));
        if worst > 0 {
            let _ = writeln!(out, "\nlowest papers by usable-crop F1:");
        }
        for paper in papers.into_iter().take(worst) {
            let c = &paper.counts;
            let _ = writeln!(
                out,
                "  {} F1 {} ({} objects, {} predictions, {} found, {} box right, {} usable)",
                paper.paper,
                percent(usable(c)),
                c.targets,
                c.predictions,
                c.loose,
                c.tight,
                c.body_fit.usable,
            );
            for detail in &paper.details {
                let line = match detail {
                    Detail::Matched { page, label, overlap, body_fit, .. }
                        if *overlap < score::TIGHT || *body_fit != Fit::Usable =>
                    {
                        format!("p{page} {label}: rough box, IoU {overlap:.2}, crop {body_fit:?}")
                    }
                    Detail::Matched { .. } => continue,
                    Detail::Missed { page, label, best_overlap } => {
                        format!("p{page} {label}: missed (best IoU {best_overlap:.2})")
                    }
                    Detail::Spurious { page, label } => format!("p{page} {label:?}: reported, not in truth"),
                };
                let _ = writeln!(out, "      {line}");
            }
        }
        out
    }

    /// This run against `other` on the papers both scored: the difference in F1 with an
    /// interval from resampling those papers, each paper keeping its pair of results.
    #[must_use]
    pub fn against(&self, other: &Self) -> String {
        let theirs: BTreeMap<&PaperId, &PaperResult> =
            other.papers.iter().map(|paper| (&paper.paper, paper)).collect();
        let pairs: Vec<(&PaperResult, &PaperResult)> =
            self.papers.iter().filter_map(|paper| Some((paper, *theirs.get(&paper.paper)?))).collect();
        let mut out = format!("{} against {} on {} papers both scored:\n", self.run, other.run, pairs.len());
        for (name, matched) in MEASURES {
            let difference = |sample: &[&(&PaperResult, &PaperResult)]| {
                let (ours, theirs): (Vec<&PaperResult>, Vec<&PaperResult>) =
                    sample.iter().map(|pair| **pair).unzip();
                f1_of(&ours, matched) - f1_of(&theirs, matched)
            };
            let all: Vec<&(&PaperResult, &PaperResult)> = pairs.iter().collect();
            let _ = writeln!(
                out,
                "{name:26} F1 difference {:+.1} points{}",
                difference(&all) * 100.0,
                bracket(score::interval(&pairs, difference)),
            );
        }
        out
    }
}
