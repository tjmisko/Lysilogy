//! A run's score: each paper's counts, their totals with intervals, and a paired
//! comparison of two runs on the papers both scored.

use std::collections::BTreeMap;
use std::fmt::Write;

use serde::Serialize;

use crate::build;
use crate::corpus::{Corpus, PaperId};
use crate::pages::Rendered;
use crate::run::{self, Call, RunDir, RunError, Settings};
use crate::score::{self, Counts, Detail};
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

/// Scores every paper of `papers` that the run finished.
pub fn assemble(corpus: &Corpus, run: &RunDir, papers: &[PaperId]) -> Result<Report, RunError> {
    let settings = run.settings()?.ok_or_else(|| RunError::SettingsChanged { name: run.name.clone() })?;
    let calls = run.calls()?;
    let mut by_paper: BTreeMap<&PaperId, Vec<&Call>> = BTreeMap::new();
    for call in &calls {
        by_paper.entry(&call.paper).or_default().push(call);
    }
    let mut report = Report {
        run: run.name.clone(),
        version: settings.version(),
        papers: Vec::new(),
        incomplete: Vec::new(),
        untrusted: Vec::new(),
        calls: calls.len(),
        failed_calls: calls.iter().filter(|call| call.output.is_err()).count(),
        cost_usd: calls.iter().map(|call| call.cost_usd).sum(),
        seconds: calls.iter().map(|call| call.seconds).sum(),
        settings,
    };
    for id in papers {
        let Some(truth): Option<Truth> = build::read_json(&corpus.paper(id).truth())? else { continue };
        let calls = by_paper.get(id).map_or(&[][..], Vec::as_slice);
        let images: Vec<&Rendered> = calls.iter().flat_map(|call| &call.pages).collect();
        let predicted = run::predictions(calls, &truth);
        if images.len() < truth.pages.len() || predicted.failed_calls > 0 {
            report.incomplete.push(id.clone());
            continue;
        }
        let Some(placed) = run::placed(&truth, &images) else {
            report.untrusted.push(id.clone());
            continue;
        };
        let (counts, details) =
            score::score(&placed.targets, &predicted.predictions, &placed.ignored, &placed.skip);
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
            "run {} ({}): {}, effort {}, {} pages, {} tokens a page, {} pages a call",
            self.run,
            self.version,
            s.model,
            s.effort.as_str(),
            s.variant.as_str(),
            s.page_tokens,
            if s.pages_per_call == 0 { "all".to_owned() } else { s.pages_per_call.to_string() },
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
        let _ = writeln!(out, "{:22} precision  recall      F1  95% interval over papers", "");
        for (name, matched) in [
            ("found (IoU >= 0.5)", (|counts: &Counts| counts.loose) as fn(&Counts) -> u32),
            ("box right (IoU >= 0.8)", |counts: &Counts| counts.tight),
        ] {
            let hits = matched(&total);
            let interval = score::interval(&self.papers, |sample| f1_of(sample, matched));
            let _ = writeln!(
                out,
                "{name:22} {}    {}  {}{}",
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
        papers.sort_by(|a, b| a.counts.f1(a.counts.tight).total_cmp(&b.counts.f1(b.counts.tight)));
        if worst > 0 {
            let _ = writeln!(out, "\nlowest papers by box-right F1:");
        }
        for paper in papers.into_iter().take(worst) {
            let c = &paper.counts;
            let _ = writeln!(
                out,
                "  {} F1 {} ({} objects, {} predictions, {} found, {} box right)",
                paper.paper,
                percent(c.f1(c.tight)),
                c.targets,
                c.predictions,
                c.loose,
                c.tight
            );
            for detail in &paper.details {
                let line = match detail {
                    Detail::Matched { page, label, overlap, .. } if *overlap < score::TIGHT => {
                        format!("p{page} {label}: rough box, IoU {overlap:.2}")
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
        for (name, matched) in [
            ("found (IoU >= 0.5)", (|counts: &Counts| counts.loose) as fn(&Counts) -> u32),
            ("box right (IoU >= 0.8)", |counts: &Counts| counts.tight),
        ] {
            let difference = |sample: &[&(&PaperResult, &PaperResult)]| {
                let (ours, theirs): (Vec<&PaperResult>, Vec<&PaperResult>) =
                    sample.iter().map(|pair| **pair).unzip();
                f1_of(&ours, matched) - f1_of(&theirs, matched)
            };
            let all: Vec<&(&PaperResult, &PaperResult)> = pairs.iter().collect();
            let _ = writeln!(
                out,
                "{name:22} F1 difference {:+.1} points{}",
                difference(&all) * 100.0,
                bracket(score::interval(&pairs, difference)),
            );
        }
        out
    }
}
