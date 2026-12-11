//! Queue for the slow, graphics-aware object derivation.
//!
//! One worker drains it, so at most one paper's graphics run at a time (the
//! graphics module also holds a process-wide permit). Requests from the open
//! reader jump ahead of background work, the most recent first; background
//! requests run oldest first, and idle backfill requests run last. Finished
//! states are remembered per index generation so nothing reruns until the
//! reading index changes.

use std::{collections::HashMap, sync::Arc};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify};

use crate::domain::PaperId;

/// Pending background requests beyond this drop their oldest entry.
pub(super) const MAX_PENDING: usize = 256;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectsPriority {
    /// Library backfill while nothing else runs. Never requested by a client.
    #[serde(skip_deserializing)]
    Idle,
    #[default]
    Background,
    Interactive,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectsPhase {
    /// Never requested in this process and nothing usable on disk.
    Idle,
    Pending,
    Running,
    /// Graphics-aware regions exist for the current reading index.
    Ready,
    Failed,
    /// The graphics tool is missing; text-layout regions stay in use.
    Unavailable,
}

#[derive(Clone, Debug, Serialize)]
pub struct ObjectsState {
    pub phase: ObjectsPhase,
    /// Why a result is partial, failed or unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Papers that will run before this one; only while pending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ahead: Option<usize>,
}

impl ObjectsState {
    pub(super) const fn idle() -> Self {
        Self {
            phase: ObjectsPhase::Idle,
            message: None,
            ahead: None,
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    phase: ObjectsPhase,
    message: Option<String>,
    priority: ObjectsPriority,
    /// Logical time of the latest request, for ordering within a priority.
    requested: u64,
    /// Reading-index generation a finished result belongs to.
    generation: Option<String>,
}

impl Entry {
    const fn finished(&self) -> bool {
        matches!(
            self.phase,
            ObjectsPhase::Ready | ObjectsPhase::Failed | ObjectsPhase::Unavailable
        )
    }

    /// Larger runs first: interactive before background before idle, then
    /// the most recent interactive request, or the oldest of the others.
    fn rank(&self) -> (ObjectsPriority, i128) {
        let time = i128::from(self.requested);
        match self.priority {
            ObjectsPriority::Interactive => (self.priority, time),
            ObjectsPriority::Background | ObjectsPriority::Idle => (self.priority, -time),
        }
    }
}

#[derive(Debug, Default)]
struct Queue {
    entries: HashMap<PaperId, Entry>,
    clock: u64,
    worker: bool,
}

impl Queue {
    const fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn pending(&self) -> impl Iterator<Item = (&PaperId, &Entry)> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.phase == ObjectsPhase::Pending)
    }

    fn state(&self, id: &PaperId) -> Option<ObjectsState> {
        let entry = self.entries.get(id)?;
        let ahead = (entry.phase == ObjectsPhase::Pending).then(|| {
            let rank = entry.rank();
            self.pending()
                .filter(|(other, candidate)| *other != id && candidate.rank() > rank)
                .count()
                + usize::from(
                    self.entries
                        .values()
                        .any(|candidate| candidate.phase == ObjectsPhase::Running),
                )
        });
        Some(ObjectsState {
            phase: entry.phase,
            message: entry.message.clone(),
            ahead,
        })
    }

    fn evict_oldest_background(&mut self) {
        let oldest = self
            .pending()
            .filter(|(_, entry)| entry.priority == ObjectsPriority::Background)
            .min_by_key(|(_, entry)| entry.requested)
            .map(|(id, _)| id.clone());
        if let Some(id) = oldest {
            self.entries.remove(&id);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(in crate::api) struct ObjectJobs {
    queue: Arc<Mutex<Queue>>,
    wake: Arc<Notify>,
}

impl ObjectJobs {
    /// Queue `id` unless a result for `generation` is already known. A known
    /// result for another generation (the index was rebuilt) runs again.
    pub(super) async fn request(
        &self,
        id: &PaperId,
        priority: ObjectsPriority,
        generation: Option<&str>,
    ) -> ObjectsState {
        let mut queue = self.queue.lock().await;
        let now = queue.tick();
        match queue.entries.get_mut(id) {
            Some(entry) if entry.phase == ObjectsPhase::Pending => {
                if priority >= entry.priority {
                    entry.priority = priority;
                    entry.requested = now;
                }
            }
            Some(entry) if entry.phase == ObjectsPhase::Running => {}
            Some(entry)
                if entry.finished()
                    && (generation.is_none() || entry.generation.as_deref() == generation) => {}
            _ => {
                if queue.pending().count() >= MAX_PENDING {
                    queue.evict_oldest_background();
                }
                queue.entries.insert(
                    id.clone(),
                    Entry {
                        phase: ObjectsPhase::Pending,
                        message: None,
                        priority,
                        requested: now,
                        generation: None,
                    },
                );
                self.wake.notify_one();
            }
        }
        queue.state(id).unwrap_or_else(ObjectsState::idle)
    }

    pub(super) async fn state(&self, id: &PaperId) -> Option<ObjectsState> {
        self.queue.lock().await.state(id)
    }

    /// True while any paper is pending or running, at any priority.
    pub(super) async fn busy(&self) -> bool {
        self.queue
            .lock()
            .await
            .entries
            .values()
            .any(|entry| matches!(entry.phase, ObjectsPhase::Pending | ObjectsPhase::Running))
    }

    /// The finished phase recorded for `id` against `generation`, if any.
    /// `None` for `generation` matches a result recorded without an index,
    /// such as a reading-index build that failed.
    pub(super) async fn finished_for(
        &self,
        id: &PaperId,
        generation: Option<&str>,
    ) -> Option<ObjectsPhase> {
        let queue = self.queue.lock().await;
        let phase = queue.entries.get(id).and_then(|entry| {
            (entry.finished() && entry.generation.as_deref() == generation).then_some(entry.phase)
        });
        drop(queue);
        phase
    }

    /// Record a result found on disk without running anything.
    pub(super) async fn remember_ready(&self, id: &PaperId, generation: &str) {
        let mut queue = self.queue.lock().await;
        if queue.entries.contains_key(id) {
            return;
        }
        let now = queue.tick();
        queue.entries.insert(
            id.clone(),
            Entry {
                phase: ObjectsPhase::Ready,
                message: None,
                priority: ObjectsPriority::Background,
                requested: now,
                generation: Some(generation.to_owned()),
            },
        );
    }

    /// True for the one caller that should start the worker.
    pub(super) async fn claim_worker(&self) -> bool {
        let mut queue = self.queue.lock().await;
        !std::mem::replace(&mut queue.worker, true)
    }

    /// The highest-ranked pending paper, now marked running; waits when idle.
    pub(super) async fn next(&self) -> (PaperId, ObjectsPriority) {
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(next) = self.take_next().await {
                return next;
            }
            notified.await;
        }
    }

    async fn take_next(&self) -> Option<(PaperId, ObjectsPriority)> {
        let mut queue = self.queue.lock().await;
        let id = queue
            .pending()
            .max_by_key(|(_, entry)| entry.rank())
            .map(|(id, _)| id.clone())?;
        let entry = queue.entries.get_mut(&id)?;
        entry.phase = ObjectsPhase::Running;
        let priority = entry.priority;
        drop(queue);
        Some((id, priority))
    }

    /// Record a finished state directly, as if a run had produced it.
    #[cfg(test)]
    pub(in crate::api) async fn record_finished(
        &self,
        id: &PaperId,
        phase: ObjectsPhase,
        generation: Option<&str>,
    ) {
        let mut queue = self.queue.lock().await;
        let now = queue.tick();
        queue.entries.insert(
            id.clone(),
            Entry {
                phase,
                message: None,
                priority: ObjectsPriority::Idle,
                requested: now,
                generation: generation.map(str::to_owned),
            },
        );
    }

    pub(super) async fn finish(
        &self,
        id: &PaperId,
        phase: ObjectsPhase,
        message: Option<String>,
        generation: Option<String>,
    ) {
        let mut queue = self.queue.lock().await;
        // Only the running entry takes a result. The generation recorded is the
        // one derived, so a request for a newer index runs again.
        if let Some(entry) = queue.entries.get_mut(id)
            && entry.phase == ObjectsPhase::Running
        {
            entry.phase = phase;
            entry.message = message;
            entry.generation = generation;
        }
        drop(queue);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn id(name: &str) -> PaperId {
        PaperId::from_relative_path(Path::new(name))
    }

    async fn take(jobs: &ObjectJobs) -> Option<PaperId> {
        jobs.take_next().await.map(|(id, _)| id)
    }

    #[tokio::test]
    async fn should_run_the_open_paper_first_when_background_work_is_queued() {
        let jobs = ObjectJobs::default();
        jobs.request(&id("a.pdf"), ObjectsPriority::Background, None)
            .await;
        jobs.request(&id("b.pdf"), ObjectsPriority::Background, None)
            .await;
        let state = jobs
            .request(&id("open.pdf"), ObjectsPriority::Interactive, None)
            .await;
        assert_eq!(state.phase, ObjectsPhase::Pending);
        assert_eq!(state.ahead, Some(0));
        assert_eq!(take(&jobs).await, Some(id("open.pdf")));
        assert_eq!(take(&jobs).await, Some(id("a.pdf")), "background is FIFO");
        assert_eq!(take(&jobs).await, Some(id("b.pdf")));
        assert_eq!(take(&jobs).await, None);
    }

    #[tokio::test]
    async fn should_run_the_most_recently_opened_paper_first_when_several_are_interactive() {
        let jobs = ObjectJobs::default();
        jobs.request(&id("first.pdf"), ObjectsPriority::Interactive, None)
            .await;
        jobs.request(&id("second.pdf"), ObjectsPriority::Interactive, None)
            .await;
        assert_eq!(take(&jobs).await, Some(id("second.pdf")));
        assert_eq!(take(&jobs).await, Some(id("first.pdf")));
    }

    #[tokio::test]
    async fn should_promote_a_background_request_when_the_reader_opens_that_paper() {
        let jobs = ObjectJobs::default();
        jobs.request(&id("a.pdf"), ObjectsPriority::Background, None)
            .await;
        jobs.request(&id("b.pdf"), ObjectsPriority::Background, None)
            .await;
        let state = jobs
            .request(&id("b.pdf"), ObjectsPriority::Interactive, None)
            .await;
        assert_eq!(state.ahead, Some(0));
        // A later background request never demotes it.
        jobs.request(&id("b.pdf"), ObjectsPriority::Background, None)
            .await;
        assert_eq!(take(&jobs).await, Some(id("b.pdf")));
    }

    #[tokio::test]
    async fn should_not_rerun_a_finished_paper_when_its_index_generation_is_unchanged() {
        let jobs = ObjectJobs::default();
        let paper = id("a.pdf");
        jobs.request(&paper, ObjectsPriority::Interactive, Some("g1"))
            .await;
        assert_eq!(take(&jobs).await, Some(paper.clone()));
        jobs.finish(&paper, ObjectsPhase::Ready, None, Some("g1".into()))
            .await;
        let state = jobs
            .request(&paper, ObjectsPriority::Interactive, Some("g1"))
            .await;
        assert_eq!(state.phase, ObjectsPhase::Ready);
        assert_eq!(take(&jobs).await, None);
        let state = jobs
            .request(&paper, ObjectsPriority::Interactive, Some("g2"))
            .await;
        assert_eq!(state.phase, ObjectsPhase::Pending, "a rebuilt index reruns");
        assert_eq!(take(&jobs).await, Some(paper));
    }

    #[tokio::test]
    async fn should_report_running_and_queue_position_when_work_is_in_flight() {
        let jobs = ObjectJobs::default();
        jobs.request(&id("a.pdf"), ObjectsPriority::Background, None)
            .await;
        jobs.request(&id("b.pdf"), ObjectsPriority::Background, None)
            .await;
        assert_eq!(take(&jobs).await, Some(id("a.pdf")));
        assert_eq!(
            jobs.state(&id("a.pdf")).await.unwrap().phase,
            ObjectsPhase::Running
        );
        assert_eq!(jobs.state(&id("b.pdf")).await.unwrap().ahead, Some(1));
        assert!(jobs.state(&id("never.pdf")).await.is_none());
    }

    #[tokio::test]
    async fn should_drop_the_oldest_background_request_when_the_queue_is_full() {
        let jobs = ObjectJobs::default();
        jobs.request(&id("open.pdf"), ObjectsPriority::Interactive, None)
            .await;
        for n in 0..MAX_PENDING {
            jobs.request(&id(&format!("{n}.pdf")), ObjectsPriority::Background, None)
                .await;
        }
        assert!(jobs.state(&id("0.pdf")).await.is_none(), "oldest dropped");
        assert!(jobs.state(&id("open.pdf")).await.is_some());
        assert!(jobs.state(&id("1.pdf")).await.is_some());
    }

    #[tokio::test]
    async fn should_wake_the_worker_when_a_request_arrives_while_it_waits() {
        let jobs = ObjectJobs::default();
        let worker = {
            let jobs = jobs.clone();
            tokio::spawn(async move { jobs.next().await })
        };
        tokio::task::yield_now().await;
        jobs.request(&id("a.pdf"), ObjectsPriority::Background, None)
            .await;
        let (paper, _) = tokio::time::timeout(std::time::Duration::from_secs(1), worker)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(paper, id("a.pdf"));
    }

    #[tokio::test]
    async fn should_run_background_and_open_papers_before_idle_backfill_when_both_are_queued() {
        let jobs = ObjectJobs::default();
        jobs.request(&id("backfill.pdf"), ObjectsPriority::Idle, None)
            .await;
        jobs.request(&id("grade-next.pdf"), ObjectsPriority::Background, None)
            .await;
        let open = jobs
            .request(&id("open.pdf"), ObjectsPriority::Interactive, None)
            .await;
        assert_eq!(open.ahead, Some(0), "idle backfill never counts as ahead");
        assert_eq!(take(&jobs).await, Some(id("open.pdf")));
        assert_eq!(take(&jobs).await, Some(id("grade-next.pdf")));
        assert_eq!(take(&jobs).await, Some(id("backfill.pdf")));
    }

    #[tokio::test]
    async fn should_promote_a_backfill_paper_when_the_reader_opens_it() {
        let jobs = ObjectJobs::default();
        jobs.request(&id("a.pdf"), ObjectsPriority::Background, None)
            .await;
        jobs.request(&id("backfill.pdf"), ObjectsPriority::Idle, None)
            .await;
        jobs.request(&id("backfill.pdf"), ObjectsPriority::Interactive, None)
            .await;
        assert_eq!(take(&jobs).await, Some(id("backfill.pdf")));
    }

    #[tokio::test]
    async fn should_reject_the_idle_priority_when_a_client_asks_for_it() {
        assert!(serde_json::from_str::<ObjectsPriority>("\"idle\"").is_err());
        assert_eq!(
            serde_json::from_str::<ObjectsPriority>("\"background\"").unwrap(),
            ObjectsPriority::Background
        );
    }

    #[tokio::test]
    async fn should_report_busy_when_any_paper_is_pending_or_running() {
        let jobs = ObjectJobs::default();
        assert!(!jobs.busy().await);
        jobs.request(&id("a.pdf"), ObjectsPriority::Background, Some("g1"))
            .await;
        assert!(jobs.busy().await);
        take(&jobs).await;
        assert!(jobs.busy().await, "running counts as busy");
        jobs.finish(&id("a.pdf"), ObjectsPhase::Failed, None, Some("g1".into()))
            .await;
        assert!(!jobs.busy().await);
    }

    #[tokio::test]
    async fn should_not_retry_a_failed_paper_until_its_index_generation_changes() {
        let jobs = ObjectJobs::default();
        let paper = id("a.pdf");
        jobs.request(&paper, ObjectsPriority::Idle, Some("g1"))
            .await;
        take(&jobs).await;
        jobs.finish(
            &paper,
            ObjectsPhase::Failed,
            Some("boom".into()),
            Some("g1".into()),
        )
        .await;
        assert_eq!(
            jobs.finished_for(&paper, Some("g1")).await,
            Some(ObjectsPhase::Failed)
        );
        let again = jobs
            .request(&paper, ObjectsPriority::Idle, Some("g1"))
            .await;
        assert_eq!(again.phase, ObjectsPhase::Failed);
        assert!(!jobs.busy().await, "same key does not requeue");
        assert_eq!(jobs.finished_for(&paper, Some("g2")).await, None);
        let rebuilt = jobs
            .request(&paper, ObjectsPriority::Idle, Some("g2"))
            .await;
        assert_eq!(rebuilt.phase, ObjectsPhase::Pending);
    }

    #[tokio::test]
    async fn should_start_one_worker_when_several_callers_claim_it() {
        let jobs = ObjectJobs::default();
        assert!(jobs.claim_worker().await);
        assert!(!jobs.claim_worker().await);
    }
}
