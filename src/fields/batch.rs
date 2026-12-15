//! Backfills through Anthropic's Message Batches API, at half the list price. Each
//! request is a run in the ledger, reserved against the budget before the batch is
//! sent and marked with the batch's ID once it is accepted, so a later command can
//! collect a batch that the process which sent it never saw end.

use std::collections::HashMap;
use std::time::Duration;

use super::{FieldsError, Outcome, Paper, Result, Runner, instructions, lock, prompt_version, settle};
use crate::model::{CopyId, ModelRunId, ProviderKind, RunFailure, Task, Usd};
use crate::store::{self, BatchId, NewRun, RunEnd};

use super::provider::{Anthropic, BatchPhase, ModelAlias};

/// The API takes up to 256 MB in one batch; stay well below it.
const MAX_BATCH_BYTES: usize = 200_000_000;
/// How long to wait between checks on a batch that has not ended.
const POLL_INTERVAL: Duration = Duration::from_secs(30);

/// A run's ID as the batch knows it.
fn custom_id(run: ModelRunId) -> String {
    format!("run-{}", run.0)
}

fn run_of(custom_id: &str) -> Option<ModelRunId> {
    custom_id.strip_prefix("run-")?.parse().ok().map(ModelRunId)
}

/// A run that ended without a usable reply, billed `cost`.
fn request_failed(error: String, cost: Option<Usd>) -> RunEnd {
    RunEnd {
        usage: None,
        cost,
        failure: Some((RunFailure::Request, error)),
        output: None,
        admitted: 0,
        dropped: 0,
    }
}

/// What a backfill did not run because the budget could not cover it.
pub type Unfunded = Vec<(CopyId, Task)>;

/// Requests ready to send in one batch.
#[derive(Default)]
struct Pending {
    runs: Vec<ModelRunId>,
    requests: Vec<(String, serde_json::Value)>,
    bytes: usize,
}

impl Runner {
    /// Sends `jobs` (each an Anthropic model) in batches as far as the budget allows,
    /// collects them, and repeats with what did not fit while collecting frees budget.
    /// Returns the jobs that never fit.
    pub async fn run_batched(
        &self,
        jobs: Vec<(CopyId, Task, ModelAlias)>,
        progress: &(impl Fn(Result<&Outcome>) + Sync),
    ) -> Result<Unfunded> {
        if jobs.is_empty() {
            return Ok(Vec::new());
        }
        if !self.clients.has(ProviderKind::Anthropic) {
            return Err(FieldsError::NoKey(ProviderKind::Anthropic));
        }
        let mut left = jobs;
        loop {
            let (sent, unfunded) = self.send_batches(left, progress).await?;
            self.collect_pending(progress).await?;
            if sent == 0 || unfunded.is_empty() {
                return Ok(unfunded.into_iter().map(|(copy, task, _)| (copy, task)).collect());
            }
            left = unfunded;
        }
    }

    /// Reserves and sends what the budget covers, grouped by copy so each PDF is read
    /// once. Returns how many requests went out and the jobs that did not fit.
    async fn send_batches(
        &self,
        jobs: Vec<(CopyId, Task, ModelAlias)>,
        progress: &(impl Fn(Result<&Outcome>) + Sync),
    ) -> Result<(usize, Vec<(CopyId, Task, ModelAlias)>)> {
        let mut by_copy: Vec<(CopyId, Vec<(Task, ModelAlias)>)> = Vec::new();
        for (copy, task, model) in jobs {
            match by_copy.last_mut() {
                Some((last, plan)) if *last == copy => plan.push((task, model)),
                _ => by_copy.push((copy, vec![(task, model)])),
            }
        }
        let (mut pending, mut sent, mut unfunded) = (Pending::default(), 0, Vec::new());
        for (copy, plan) in by_copy {
            let mut todo = Vec::with_capacity(plan.len());
            for (task, model) in plan {
                if !self.done(copy, task, model)? {
                    todo.push((task, model));
                }
            }
            let plan = todo;
            if plan.is_empty() {
                continue;
            }
            let paper = match Paper::load(&self.store, &self.library, copy) {
                Ok(paper) => paper,
                Err(error) => {
                    progress(Err(error));
                    continue;
                }
            };
            for (task, model) in plan {
                if task != Task::Structure && paper.work.is_none() {
                    progress(Err(FieldsError::NoWork(copy)));
                    continue;
                }
                let instructions = instructions(task);
                let request = paper.request(model, &instructions);
                let params = Anthropic::batch_params(&request);
                let bytes = params.to_string().len();
                if pending.bytes + bytes > MAX_BATCH_BYTES && !pending.runs.is_empty() {
                    sent += self.send(std::mem::take(&mut pending)).await?;
                }
                let version = prompt_version(task);
                let new = NewRun {
                    provider: ProviderKind::Anthropic,
                    model: model.id(),
                    task,
                    prompt_version: &version,
                    copy,
                    estimate: request.batch_estimate(),
                };
                let run = match lock(&self.store).begin_run(&new, self.budget) {
                    Ok(run) => run,
                    Err(store::Error::OverBudget { .. }) => {
                        unfunded.push((copy, task, model));
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                pending.requests.push((custom_id(run), params));
                pending.runs.push(run);
                pending.bytes += bytes;
            }
        }
        if !pending.runs.is_empty() {
            sent += self.send(pending).await?;
        }
        Ok((sent, unfunded))
    }

    /// Sends one batch and marks its runs; if the API refuses it, the runs fail at no cost.
    async fn send(&self, pending: Pending) -> Result<usize> {
        let count = pending.runs.len();
        let refused = match self.clients.submit_batch(pending.requests).await {
            Ok(status) => match BatchId::parse(&status.id) {
                Some(batch) => {
                    lock(&self.store).set_run_batch(&pending.runs, &batch)?;
                    eprintln!("  sent batch {batch} with {count} requests");
                    return Ok(count);
                }
                None => format!("the API returned an unusable batch ID {:?}", status.id),
            },
            Err(error) => error.to_string(),
        };
        let mut store = lock(&self.store);
        for &run in &pending.runs {
            store.finish_run(run, &request_failed(refused.clone(), Some(Usd::ZERO)), None)?;
        }
        Err(FieldsError::BatchRefused(refused))
    }

    /// Waits for every batch the ledger still waits on and records its results.
    pub async fn collect_pending(&self, progress: &(impl Fn(Result<&Outcome>) + Sync)) -> Result<()> {
        let batches = lock(&self.store).pending_batches()?;
        for batch in batches {
            loop {
                let status = self.clients.batch_status(&batch).await.map_err(FieldsError::Batch)?;
                if status.processing_status == BatchPhase::Ended {
                    break;
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            self.collect(&batch, progress).await?;
        }
        Ok(())
    }

    async fn collect(&self, batch: &BatchId, progress: &(impl Fn(Result<&Outcome>) + Sync)) -> Result<()> {
        let lines = self.clients.batch_results(batch).await.map_err(FieldsError::Batch)?;
        let mut outcomes: HashMap<ModelRunId, _> =
            lines.into_iter().filter_map(|line| Some((run_of(&line.custom_id)?, line.result))).collect();
        let runs = lock(&self.store).batch_runs(batch)?;
        let mut paper: Option<Paper> = None;
        for run in runs {
            let Some(model) = ModelAlias::from_id(&run.model) else {
                let end =
                    request_failed(format!("{} is not a model this build knows", run.model), Some(Usd::ZERO));
                lock(&self.store).finish_run(run.id, &end, None)?;
                continue;
            };
            let reply = match outcomes.remove(&run.id) {
                Some(outcome) => outcome.reply(model.id()).map_err(|error| (error, Some(Usd::ZERO))),
                None => Err(("the batch results do not include this request".to_owned(), Some(Usd::ZERO))),
            };
            let loaded = match paper.take() {
                Some(loaded) if loaded.copy == run.copy => loaded,
                _ => match Paper::load(&self.store, &self.library, run.copy) {
                    Ok(loaded) => loaded,
                    Err(error) => {
                        // The reply cannot be admitted, but the run still ends, billed for
                        // the reply, so the batch is not waited on again.
                        let cost = reply.as_ref().map_or(Some(Usd::ZERO), |reply| reply.cost);
                        let end = request_failed(format!("could not load the paper: {error}"), cost);
                        lock(&self.store).finish_run(run.id, &end, None)?;
                        progress(Err(error));
                        continue;
                    }
                },
            };
            let (end, writes) = settle(run.task, reply, &loaded.text());
            lock(&self.store).finish_run(run.id, &end, writes.as_ref())?;
            paper = Some(loaded);
            let seconds = (crate::model::Timestamp::now().get() - run.started_at.get()).as_seconds_f64();
            let outcome = Outcome { copy: run.copy, task: run.task, model, run: run.id, end, seconds };
            progress(Ok(&outcome));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_back_the_run_when_parsing_its_custom_id() {
        assert_eq!(run_of(&custom_id(ModelRunId(42))), Some(ModelRunId(42)));
        for other in ["run-", "run-x", "42", "batch-42", "run--1x", ""] {
            assert_eq!(run_of(other), None, "{other}");
        }
    }

    #[test]
    fn should_fail_at_no_cost_when_a_batch_request_has_no_reply() {
        let end = request_failed("expired".to_owned(), Some(Usd::ZERO));
        assert_eq!(end.cost, Some(Usd::ZERO));
        assert!(matches!(end.failure, Some((RunFailure::Request, _))));
    }
}
