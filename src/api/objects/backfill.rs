//! Library-wide idle backfill of the graphics step.
//!
//! Off unless `objects.idle_backfill` is set. When on, one driver walks the
//! catalog and queues a single paper at a time at idle priority, and only
//! while nothing else is queued or running: no opened or grade-queued paper,
//! and no analysis run. A request from the reader therefore always runs
//! before the next backfill paper; a paper already running is never killed
//! except at shutdown.
//!
//! Nothing is persisted beyond each paper's `objects.json`, so a restart
//! simply resumes from the first paper without a current result. A paper that
//! failed is skipped for the rest of the server run unless its reading index
//! changes; after a restart it is tried once more.
//!
//! Each pass would otherwise read every paper's reading index again, so a
//! paper found current or failed is remembered for the rest of the run by
//! its content hash, and later passes skip it without touching disk until
//! its bytes change.

use std::{collections::HashMap, sync::Arc, time::Duration};

use serde::Serialize;
use tokio::sync::Mutex;

use super::jobs::{ObjectsPhase, ObjectsPriority};
use crate::{
    api::AppState,
    domain::PaperId,
    objects::load_ready,
    source_index::{graphics, load_cached},
};

/// How often the driver looks again while the server is busy.
const IDLE_POLL: Duration = Duration::from_secs(5);
/// How often the driver checks on the paper it queued.
const FINISH_POLL: Duration = Duration::from_secs(1);
/// Pause after a full pass before scanning the catalog again.
const PASS_INTERVAL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Debug)]
pub(in crate::api) struct BackfillTiming {
    idle_poll: Duration,
    finish_poll: Duration,
    pass_interval: Duration,
}

impl Default for BackfillTiming {
    fn default() -> Self {
        Self {
            idle_poll: IDLE_POLL,
            finish_poll: FINISH_POLL,
            pass_interval: PASS_INTERVAL,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackfillPhase {
    /// `objects.idle_backfill` is off.
    #[default]
    Disabled,
    /// On, but waiting for the server to be idle.
    Waiting,
    /// Deriving graphics for `current`.
    Running,
    /// The last pass found nothing left to do; the next starts later.
    Done,
    /// The graphics tool is missing, so there is nothing to backfill.
    Unavailable,
}

/// Cheap, in-memory progress for the current pass.
#[derive(Clone, Debug, Default, Serialize)]
pub struct BackfillProgress {
    pub enabled: bool,
    pub phase: BackfillPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Papers examined in this pass, of `total`.
    pub position: usize,
    pub total: usize,
    /// This pass: papers derived, already current, and failed.
    pub derived: usize,
    pub current_already: usize,
    pub failed: usize,
}

#[derive(Clone, Debug, Default)]
pub(in crate::api) struct Backfill {
    enabled: bool,
    progress: Arc<Mutex<BackfillProgress>>,
    /// Papers that need nothing more this run, by the content hash they had.
    settled: Arc<Mutex<HashMap<PaperId, Settled>>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Settled {
    content_hash: String,
    failed: bool,
}

impl Backfill {
    pub(in crate::api) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            progress: Arc::new(Mutex::new(BackfillProgress {
                enabled,
                phase: if enabled {
                    BackfillPhase::Waiting
                } else {
                    BackfillPhase::Disabled
                },
                ..BackfillProgress::default()
            })),
            settled: Arc::default(),
        }
    }

    /// Whether `id` settled earlier this run with the same bytes; `Some(true)`
    /// when it failed.
    async fn settled(&self, id: &PaperId, content_hash: Option<&str>) -> Option<bool> {
        let content_hash = content_hash?;
        let settled = self.settled.lock().await;
        let failed = settled
            .get(id)
            .filter(|entry| entry.content_hash == content_hash)
            .map(|entry| entry.failed);
        drop(settled);
        failed
    }

    async fn settle(&self, id: &PaperId, content_hash: Option<&str>, failed: bool) {
        let Some(content_hash) = content_hash else {
            return;
        };
        self.settled.lock().await.insert(
            id.clone(),
            Settled {
                content_hash: content_hash.to_owned(),
                failed,
            },
        );
    }

    pub(in crate::api) const fn enabled(&self) -> bool {
        self.enabled
    }

    pub(in crate::api) async fn progress(&self) -> BackfillProgress {
        self.progress.lock().await.clone()
    }

    async fn update(&self, change: impl FnOnce(&mut BackfillProgress)) {
        change(&mut *self.progress.lock().await);
    }
}

/// What one paper needs from the backfill.
#[derive(Debug, Eq, PartialEq)]
pub(in crate::api) enum Need {
    /// A current result is on disk, or this run already finished it.
    Current,
    /// This run already failed it for the same reading index.
    Failed,
    /// Queue it against this reading-index generation (`None`: no index yet).
    Derive(Option<String>),
}

impl AppState {
    /// Start the backfill driver if the config turned it on. Returns whether
    /// it started. The driver ends when the runtime drops at shutdown, and
    /// every graphics child process is killed on drop.
    #[must_use = "false means the config left the backfill off"]
    pub fn start_idle_backfill(&self) -> bool {
        self.start_idle_backfill_with(BackfillTiming::default())
    }

    pub(in crate::api) fn start_idle_backfill_with(&self, timing: BackfillTiming) -> bool {
        if !self.object_backfill.enabled() {
            return false;
        }
        let state = self.clone();
        tokio::spawn(async move {
            loop {
                state.backfill_pass(timing).await;
                tokio::time::sleep(timing.pass_interval).await;
            }
        });
        true
    }

    /// True when no object work is queued or running and no analysis run is
    /// active, so a backfill paper would compete with nothing.
    pub(in crate::api) async fn backfill_idle(&self) -> bool {
        !self.object_jobs.busy().await && !self.jobs.any_active().await
    }

    /// Whether `id` still needs the graphics step, judged by the same keys
    /// the reader uses: the reading index, PDF bytes and tool version that
    /// `load_ready` checks, and this run's finished states.
    pub(in crate::api) async fn backfill_need(&self, id: &PaperId) -> crate::Result<Need> {
        let source = self.source_path(id).await?;
        let directory = self.store.paper_dir(id);
        let Some(document) = load_cached(&source, &directory).await? else {
            return Ok(match self.object_jobs.finished_for(id, None).await {
                Some(ObjectsPhase::Failed) => Need::Failed,
                Some(_) => Need::Current,
                None => Need::Derive(None),
            });
        };
        match self
            .object_jobs
            .finished_for(id, Some(&document.etag))
            .await
        {
            Some(ObjectsPhase::Failed) => return Ok(Need::Failed),
            Some(_) => return Ok(Need::Current),
            None => {}
        }
        if let Some(artifact) = load_ready(&directory, id, &document).await
            && !artifact
                .graphics
                .as_ref()
                .is_some_and(graphics::GraphicsEvidence::retryable)
        {
            self.object_jobs.remember_ready(id, &document.etag).await;
            return Ok(Need::Current);
        }
        Ok(Need::Derive(Some(document.etag)))
    }

    /// One walk over the catalog as it stands when the pass starts.
    pub(in crate::api) async fn backfill_pass(&self, timing: BackfillTiming) {
        if !graphics::tool_available() {
            self.object_backfill
                .update(|progress| progress.phase = BackfillPhase::Unavailable)
                .await;
            return;
        }
        let papers: Vec<(PaperId, Option<String>)> = self
            .catalog
            .read()
            .await
            .overviews()
            .into_iter()
            .map(|paper| (paper.id, paper.content_hash))
            .collect();
        let total = papers.len();
        self.object_backfill
            .update(|progress| {
                *progress = BackfillProgress {
                    enabled: true,
                    phase: BackfillPhase::Waiting,
                    total,
                    ..BackfillProgress::default()
                };
            })
            .await;
        for (position, (id, content_hash)) in papers.into_iter().enumerate() {
            let content_hash = content_hash.as_deref();
            if let Some(failed) = self.object_backfill.settled(&id, content_hash).await {
                self.object_backfill
                    .update(|progress| {
                        progress.position = position + 1;
                        if failed {
                            progress.failed += 1;
                        } else {
                            progress.current_already += 1;
                        }
                    })
                    .await;
                continue;
            }
            self.wait_until_idle(timing).await;
            self.object_backfill
                .update(|progress| progress.position = position + 1)
                .await;
            // A paper removed since the pass started, or one that cannot be
            // read, is simply passed over.
            if self.catalog.read().await.get(&id).is_none() {
                continue;
            }
            let need = match self.backfill_need(&id).await {
                Ok(need) => need,
                Err(error) => {
                    tracing::warn!(paper_id = %id, %error, "backfill skipped a paper");
                    self.object_backfill
                        .update(|progress| progress.failed += 1)
                        .await;
                    continue;
                }
            };
            match need {
                Need::Current => {
                    self.object_backfill.settle(&id, content_hash, false).await;
                    self.object_backfill
                        .update(|progress| progress.current_already += 1)
                        .await;
                }
                Need::Failed => {
                    self.object_backfill.settle(&id, content_hash, true).await;
                    self.object_backfill
                        .update(|progress| progress.failed += 1)
                        .await;
                }
                Need::Derive(generation) => {
                    let phase = self.backfill_one(&id, generation.as_deref(), timing).await;
                    self.object_backfill
                        .update(|progress| {
                            progress.current = None;
                            progress.phase = BackfillPhase::Waiting;
                            if phase == ObjectsPhase::Failed {
                                progress.failed += 1;
                            } else {
                                progress.derived += 1;
                            }
                        })
                        .await;
                    if phase == ObjectsPhase::Unavailable {
                        self.object_backfill
                            .update(|progress| progress.phase = BackfillPhase::Unavailable)
                            .await;
                        return;
                    }
                    self.object_backfill
                        .settle(&id, content_hash, phase == ObjectsPhase::Failed)
                        .await;
                }
            }
        }
        self.object_backfill
            .update(|progress| progress.phase = BackfillPhase::Done)
            .await;
    }

    async fn wait_until_idle(&self, timing: BackfillTiming) {
        while !self.backfill_idle().await {
            tokio::time::sleep(timing.idle_poll).await;
        }
    }

    /// Queue one paper at idle priority and wait for its result. The paper
    /// may be promoted meanwhile if the reader opens it.
    async fn backfill_one(
        &self,
        id: &PaperId,
        generation: Option<&str>,
        timing: BackfillTiming,
    ) -> ObjectsPhase {
        self.object_backfill
            .update(|progress| {
                progress.phase = BackfillPhase::Running;
                progress.current = Some(id.to_string());
            })
            .await;
        let mut state = self
            .object_jobs
            .request(id, ObjectsPriority::Idle, generation)
            .await;
        self.ensure_object_worker().await;
        while matches!(state.phase, ObjectsPhase::Pending | ObjectsPhase::Running) {
            tokio::time::sleep(timing.finish_poll).await;
            match self.object_jobs.state(id).await {
                Some(next) => state = next,
                None => return ObjectsPhase::Failed,
            }
        }
        state.phase
    }
}

#[cfg(test)]
pub(in crate::api) const fn test_timing() -> BackfillTiming {
    BackfillTiming {
        idle_poll: Duration::from_millis(10),
        finish_poll: Duration::from_millis(10),
        pass_interval: Duration::from_secs(3600),
    }
}
