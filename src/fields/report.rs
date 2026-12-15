//! The model comparison as Markdown: measurements per model and task, then each
//! paper's fields side by side for grading.

use std::fmt::Write;

use super::{ModelAlias, prompt_version};
use crate::model::{CopyId, ModelRunStatus, RunFailure, SectionKind, Task, Term, Usd};
use crate::store::{self, ModelField, RunField, RunRecord, Store};

/// Runs of `task` with the current prompt, for each model and copy.
fn current_runs(
    store: &Store,
    copies: &[CopyId],
    task: Task,
    model: ModelAlias,
) -> store::Result<Vec<RunRecord>> {
    let version = prompt_version(task);
    let mut runs = Vec::new();
    for &copy in copies {
        runs.extend(
            store
                .runs(Some(copy), Some(task))?
                .into_iter()
                .filter(|run| run.model == model.id() && run.prompt_version == version),
        );
    }
    Ok(runs)
}

/// The newest successful run, if any.
fn latest(runs: &[RunRecord], copy: CopyId) -> Option<&RunRecord> {
    runs.iter().find(|run| run.copy == copy && run.status == ModelRunStatus::Succeeded)
}

/// `min / median / max` of `values`.
fn spread(mut values: Vec<u32>) -> String {
    values.sort_unstable();
    match (values.first(), values.get(values.len() / 2), values.last()) {
        (Some(min), Some(median), Some(max)) => format!("{min} / {median} / {max}"),
        _ => "–".to_owned(),
    }
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

/// The comparison of `models` on `copies` as Markdown.
#[allow(clippy::cast_precision_loss)] // Run counts are small.
pub fn report(store: &Store, copies: &[CopyId], models: &[ModelAlias]) -> store::Result<String> {
    let mut out = String::new();
    let tasks = [Task::Structure, Task::Glance];
    // Writing to a String cannot fail.
    let _ = writeln!(
        out,
        "| Model | Task | Calls | OK | Failures | Cost | Cost per call | Wall s (mean / max) | Input tokens (fresh / cache write / cache read) | Output tokens | Admitted | Units per paper (min / median / max) | Pages per unit (min / median / max) |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|"
    );
    for task in tasks {
        for &model in models {
            let runs = current_runs(store, copies, task, model)?;
            let ok: Vec<&RunRecord> =
                runs.iter().filter(|run| run.status == ModelRunStatus::Succeeded).collect();
            let failures: Vec<String> = RunFailure::ALL
                .iter()
                .filter_map(|&kind| {
                    let count = runs.iter().filter(|run| run.failure == Some(kind)).count();
                    (count > 0).then(|| format!("{kind} {count}"))
                })
                .collect();
            let cost: f64 = runs.iter().filter_map(|run| run.cost).map(Usd::get).sum();
            let walls: Vec<f64> = runs.iter().filter_map(RunRecord::wall_seconds).collect();
            let mean = |values: &[f64]| {
                if values.is_empty() { 0.0 } else { values.iter().sum::<f64>() / values.len() as f64 }
            };
            let max_wall = walls.iter().copied().fold(0.0, f64::max);
            let sum = |pick: fn(&RunRecord) -> u64| runs.iter().map(pick).sum::<u64>();
            let (admitted, dropped) =
                ok.iter().fold((0, 0), |(a, d), run| (a + run.admitted, d + run.dropped));
            let rate = if admitted + dropped == 0 {
                "–".to_owned()
            } else {
                format!(
                    "{admitted}/{} ({:.0}%)",
                    admitted + dropped,
                    100.0 * f64::from(admitted) / f64::from(admitted + dropped)
                )
            };
            let (mut unit_counts, mut unit_pages) = (Vec::new(), Vec::new());
            if task == Task::Structure {
                for run in &ok {
                    let units: Vec<_> = store
                        .run_sections(run.id)?
                        .into_iter()
                        .filter(|s| s.kind == SectionKind::Unit)
                        .collect();
                    unit_counts.push(units.len() as u32);
                    unit_pages.extend(
                        units
                            .iter()
                            .filter_map(|unit| Some(unit.page_end?.get() - unit.page_start?.get() + 1)),
                    );
                }
            }
            let _ = writeln!(
                out,
                "| {} | {task} | {} | {} | {} | ${cost:.3} | ${:.4} | {:.0} / {max_wall:.0} | {} / {} / {} | {} | {rate} | {} | {} |",
                model.name(),
                runs.len(),
                ok.len(),
                if failures.is_empty() { "–".to_owned() } else { failures.join(", ") },
                if runs.is_empty() { 0.0 } else { cost / runs.len() as f64 },
                mean(&walls),
                sum(|run| run.usage.input_tokens),
                sum(|run| run.usage.cache_write_tokens),
                sum(|run| run.usage.cache_read_tokens),
                sum(|run| run.usage.output_tokens),
                if task == Task::Structure { spread(unit_counts) } else { "–".to_owned() },
                if task == Task::Structure { spread(unit_pages) } else { "–".to_owned() },
            );
        }
    }
    for &copy in copies {
        paper(store, copy, models, &mut out)?;
    }
    Ok(out)
}

/// One paper's theses, judgments and units, a column per model.
fn paper(store: &Store, copy: CopyId, models: &[ModelAlias], out: &mut String) -> store::Result<()> {
    let card = store.copy_card(copy)?;
    let title = match card.work {
        Some(work) => store.work(work)?.title,
        None => card.path.to_string(),
    };
    let _ = writeln!(out, "\n### {} (copy {copy}, {} pages)\n", cell(&title), card.page_count.unwrap_or(0));
    let names: Vec<&str> = models.iter().map(|model| model.name()).collect();
    let _ = writeln!(out, "| | {} |\n|---|{}", names.join(" | "), "---|".repeat(models.len()));
    let mut rows: [(&str, Vec<String>); 6] = [
        ("Thesis", vec![]),
        ("Type", vec![]),
        ("Judgment", vec![]),
        ("Headline", vec![]),
        ("Headings kept", vec![]),
        ("Units", vec![]),
    ];
    for &model in models {
        let glance_runs = current_runs(store, &[copy], Task::Glance, model)?;
        let mut glance =
            [String::from("(no run)"), String::new(), String::new(), String::from("(quote not verbatim)")];
        if let Some(run) = latest(&glance_runs, copy) {
            glance[0].clear();
            for RunField { field, anchor, .. } in store.run_fields(run.id)? {
                match field {
                    ModelField::Thesis(text) => glance[0] = text,
                    ModelField::PaperType(kind) => kind.as_str().clone_into(&mut glance[1]),
                    ModelField::Judgment { depth, reason } => glance[2] = format!("**{depth}**: {reason}"),
                    ModelField::HeadlineResult(text) => {
                        glance[3] =
                            format!("{text}<br>“{}”", anchor.map(|anchor| anchor.text).unwrap_or_default());
                    }
                    ModelField::GlossaryTerm { .. } => {}
                }
            }
        }
        for (row, value) in rows.iter_mut().zip(glance) {
            row.1.push(value);
        }
        let structure_runs = current_runs(store, &[copy], Task::Structure, model)?;
        let (kept, units) = match latest(&structure_runs, copy) {
            Some(run) => {
                let sections = store.run_sections(run.id)?;
                let units: Vec<String> = sections
                    .iter()
                    .filter(|section| section.kind == SectionKind::Unit)
                    .map(|unit| {
                        let pages = match (unit.page_start, unit.page_end) {
                            (Some(start), Some(end)) => format!(" (pp. {start}–{end})"),
                            _ => String::new(),
                        };
                        format!("{}. {}{pages}", unit.ordinal + 1, unit.title)
                    })
                    .collect();
                (format!("{} of {}", run.admitted, run.admitted + run.dropped), units.join("<br>"))
            }
            None => ("(no run)".to_owned(), "(no run)".to_owned()),
        };
        rows[4].1.push(kept);
        rows[5].1.push(units);
    }
    for (label, values) in rows {
        let values: Vec<String> = values.iter().map(|value| cell(value)).collect();
        let _ = writeln!(out, "| {label} | {} |", values.join(" | "));
    }
    Ok(())
}
