use std::{collections::BTreeMap, sync::Arc, time::Duration};

use chrono::Utc;
use tokio::{sync::RwLock, task::JoinHandle};

use crate::{
    Result,
    analysis::openrouter::{ProgressSink, StreamProgress},
    domain::{
        AnalysisJob, AnalysisJobKind, AnalysisJobStatus, AnalysisProvider, AnalysisTask,
        AnalysisTaskStatus, PaperId, ProcessingQueue, ProcessingStage,
    },
    error::Error,
    store::ArtifactStore,
};

/// The least time between two progress writes to a task's detail line.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub struct JobTracker {
    jobs: Arc<RwLock<BTreeMap<PaperId, AnalysisJob>>>,
    store: ArtifactStore,
}

impl JobTracker {
    pub async fn load(store: ArtifactStore) -> Result<Self> {
        let mut jobs = BTreeMap::new();
        for mut job in store.load_jobs().await? {
            if job.status.is_active() {
                job.status = AnalysisJobStatus::Failed {
                    stage: ProcessingStage::Analysis,
                    message:
                        "The server stopped while this run was active. Retry the paper to continue."
                            .to_owned(),
                    retryable: true,
                };
                job.updated_at = Utc::now();
                for task in &mut job.tasks {
                    if task.status == AnalysisTaskStatus::Active {
                        task.status = AnalysisTaskStatus::Failed;
                        task.detail = Some("Interrupted by a server restart".to_owned());
                    }
                }
                job.progress = progress(&job.tasks, &job.status);
                store
                    .save_tasklist(&job.paper_id, &render_tasklist(&job))
                    .await?;
                store.save_job(&job).await?;
            }
            jobs.insert(job.paper_id.clone(), job);
        }
        Ok(Self {
            jobs: Arc::new(RwLock::new(jobs)),
            store,
        })
    }

    pub async fn begin(
        &self,
        paper_id: PaperId,
        paper_title: String,
        provider: AnalysisProvider,
        kind: AnalysisJobKind,
        feedback: Option<String>,
    ) -> Result<AnalysisJob> {
        let now = Utc::now();
        let tasks = tasks_for(kind);
        let resumable = if kind == AnalysisJobKind::Revision {
            match self.store.load_agent_session(&paper_id).await {
                Ok(Some(session)) => session.provider == provider,
                Ok(None) => false,
                Err(error) => {
                    tracing::warn!(paper_id = %paper_id, %error, "could not inspect saved agent session");
                    false
                }
            }
        } else {
            false
        };
        let job = AnalysisJob {
            paper_id: paper_id.clone(),
            paper_title: compact_line(&paper_title),
            provider,
            kind,
            status: AnalysisJobStatus::Queued,
            progress: 0,
            tasks,
            resumable,
            feedback,
            created_at: now,
            updated_at: now,
        };
        self.store
            .save_tasklist(&paper_id, &render_tasklist(&job))
            .await?;
        self.store.save_job(&job).await?;
        self.jobs.write().await.insert(paper_id, job.clone());
        Ok(job)
    }

    pub async fn transition(
        &self,
        paper_id: &PaperId,
        stage: ProcessingStage,
        active_task: &str,
    ) -> Result<()> {
        self.update_task(paper_id, active_task, AnalysisTaskStatus::Active, None)
            .await?;
        self.update_job(paper_id, |job| {
            job.status = AnalysisJobStatus::Running { stage };
        })
        .await
    }

    pub async fn task_completed(&self, paper_id: &PaperId, task_id: &str) -> Result<()> {
        self.update_task(paper_id, task_id, AnalysisTaskStatus::Completed, None)
            .await
    }

    pub async fn task_active(
        &self,
        paper_id: &PaperId,
        task_id: &str,
        detail: Option<String>,
    ) -> Result<()> {
        self.update_task(paper_id, task_id, AnalysisTaskStatus::Active, detail)
            .await
    }

    /// A sink that shows how far a streamed model answer has got on `task_id`'s
    /// detail line, at most once per [`PROGRESS_INTERVAL`]. Stop the forwarder
    /// before completing the task so a late update cannot reopen it.
    #[must_use]
    pub fn progress_reporter(
        &self,
        paper_id: &PaperId,
        task_id: &str,
    ) -> (ProgressSink, ProgressForwarder) {
        let (sender, mut receiver) = tokio::sync::watch::channel(None::<StreamProgress>);
        let sink = ProgressSink::new(move |progress| {
            let _ = sender.send(Some(progress));
        });
        let tracker = self.clone();
        let paper_id = paper_id.clone();
        let task_id = task_id.to_owned();
        let handle = tokio::spawn(async move {
            while receiver.changed().await.is_ok() {
                let Some(progress) = receiver.borrow_and_update().clone() else {
                    continue;
                };
                // Progress is best effort; a failed write must not fail the run.
                let _ = tracker
                    .task_active(&paper_id, &task_id, Some(describe_progress(&progress)))
                    .await;
                tokio::time::sleep(PROGRESS_INTERVAL).await;
            }
        });
        (sink, ProgressForwarder(handle))
    }

    /// Finish a task with a closing line that stays when the job completes,
    /// e.g. what the edge labels step did or why it was skipped.
    pub async fn task_finished(
        &self,
        paper_id: &PaperId,
        task_id: &str,
        status: AnalysisTaskStatus,
        detail: String,
    ) -> Result<()> {
        self.update_task(paper_id, task_id, status, Some(detail))
            .await
    }

    pub async fn complete(&self, paper_id: &PaperId, resumable: bool) -> Result<()> {
        let mut tasklist = self.tasks_from_job(paper_id).await?;
        for task in &mut tasklist {
            // A task that finished with its own closing line keeps it, and a
            // step that failed without failing the job stays failed.
            let finished = matches!(
                task.status,
                AnalysisTaskStatus::Completed
                    | AnalysisTaskStatus::Warning
                    | AnalysisTaskStatus::Failed
            ) && task.detail.is_some();
            if finished {
                continue;
            }
            task.status = AnalysisTaskStatus::Completed;
            task.detail = None;
        }
        self.save_tasks(paper_id, tasklist).await?;
        self.update_job(paper_id, |job| {
            job.status = AnalysisJobStatus::Completed;
            job.resumable = resumable;
        })
        .await
    }

    pub async fn fail(
        &self,
        paper_id: &PaperId,
        stage: ProcessingStage,
        error: &Error,
    ) -> Result<()> {
        let mut tasklist = self.tasks_from_job(paper_id).await?;
        for task in tasklist
            .iter_mut()
            .filter(|task| task.status == AnalysisTaskStatus::Active)
        {
            task.status = AnalysisTaskStatus::Failed;
            task.detail = Some(compact_line(&error.to_string()));
        }
        self.save_tasks(paper_id, tasklist).await?;
        self.update_job(paper_id, |job| {
            job.status = AnalysisJobStatus::Failed {
                stage,
                message: error.to_string(),
                retryable: error.retryable(),
            };
        })
        .await
    }

    /// True while any analysis run is queued or running.
    pub async fn any_active(&self) -> bool {
        self.jobs
            .read()
            .await
            .values()
            .any(|job| job.status.is_active())
    }

    pub async fn queue(&self) -> Result<ProcessingQueue> {
        let mut jobs = self.jobs.read().await.values().cloned().collect::<Vec<_>>();
        jobs.sort_by(|left, right| {
            let left_active = left.status.is_active();
            let right_active = right.status.is_active();
            right_active
                .cmp(&left_active)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
        });
        Ok(ProcessingQueue { jobs })
    }

    async fn update_task(
        &self,
        paper_id: &PaperId,
        task_id: &str,
        status: AnalysisTaskStatus,
        detail: Option<String>,
    ) -> Result<()> {
        let mut tasks = self.tasks_from_job(paper_id).await?;
        let task = tasks
            .iter_mut()
            .find(|task| task.id == task_id)
            .ok_or_else(|| Error::Task(format!("analysis task `{task_id}` was not found")))?;
        task.status = status;
        task.detail = detail.map(|value| compact_line(&value));
        self.save_tasks(paper_id, tasks).await
    }

    async fn tasks_from_job(&self, paper_id: &PaperId) -> Result<Vec<AnalysisTask>> {
        self.jobs
            .read()
            .await
            .get(paper_id)
            .map(|job| job.tasks.clone())
            .ok_or_else(|| Error::Task(format!("analysis job for `{paper_id}` was not found")))
    }

    async fn save_tasks(&self, paper_id: &PaperId, tasks: Vec<AnalysisTask>) -> Result<()> {
        let job = {
            let mut jobs = self.jobs.write().await;
            let job = jobs.get_mut(paper_id).ok_or_else(|| {
                Error::Task(format!("analysis job for `{paper_id}` was not found"))
            })?;
            job.tasks = tasks;
            job.updated_at = Utc::now();
            job.progress = progress(&job.tasks, &job.status);
            let job = job.clone();
            drop(jobs);
            job
        };
        self.store
            .save_tasklist(paper_id, &render_tasklist(&job))
            .await?;
        self.store.save_job(&job).await
    }

    async fn update_job<F>(&self, paper_id: &PaperId, update: F) -> Result<()>
    where
        F: FnOnce(&mut AnalysisJob),
    {
        let job = {
            let mut jobs = self.jobs.write().await;
            let job = jobs.get_mut(paper_id).ok_or_else(|| {
                Error::Task(format!("analysis job for `{paper_id}` was not found"))
            })?;
            update(job);
            job.updated_at = Utc::now();
            job.progress = progress(&job.tasks, &job.status);
            let job = job.clone();
            drop(jobs);
            job
        };
        self.store.save_job(&job).await
    }
}

/// Cancels its progress task when stopped or dropped.
pub struct ProgressForwarder(JoinHandle<()>);

impl ProgressForwarder {
    /// Stop forwarding and wait until no write is in flight.
    pub async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for ProgressForwarder {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn describe_progress(progress: &StreamProgress) -> String {
    let thousands = |chars: usize| format!("{}.{}k", chars / 1000, chars % 1000 / 100);
    if progress.content_chars == 0 {
        if progress.reasoning_chars == 0 {
            return "Waiting for the model".to_owned();
        }
        return format!(
            "Thinking — {} characters of reasoning",
            thousands(progress.reasoning_chars)
        );
    }
    let fields = match (progress.top_level_keys, &progress.last_key) {
        (0, _) | (_, None) => String::new(),
        (count, Some(key)) => format!(" — {count} fields, now `{key}`"),
    };
    format!(
        "Drafting{fields} — {} characters written",
        thousands(progress.content_chars)
    )
}

fn tasks_for(kind: AnalysisJobKind) -> Vec<AnalysisTask> {
    let tasks = match kind {
        AnalysisJobKind::StructureRefresh => [
            ("extract", "Load the extracted source"),
            (
                "structure",
                "Group coherent reading units and verify their source boundaries",
            ),
            ("persist", "Save the map and update AI evidence marks"),
        ]
        .as_slice(),
        AnalysisJobKind::ContextRefresh => [
            ("extract", "Load the extracted source"),
            (
                "context",
                "Write why the paper matters from the paper, its core draft and its neighbours",
            ),
            ("persist", "Save context without changing the paper map"),
        ]
        .as_slice(),
        AnalysisJobKind::AbstractRefresh => [
            ("extract", "Load the extracted source"),
            (
                "abstract",
                "Locate, refine, review, and verify the authored abstract",
            ),
            ("persist", "Save abstract without changing the paper map"),
        ]
        .as_slice(),
        AnalysisJobKind::Initial => [
            ("extract", "Extract text and exact PDF page coordinates"),
            ("core", "Read the paper into one structured draft"),
            (
                "verify",
                "Self-check the draft and admit quotations against the source",
            ),
            ("persist", "Validate and save the finished paper atlas"),
            (
                "labels",
                "Label why the paper cites each work in the citation graph",
            ),
            (
                "context-labels",
                "Rewrite why the paper matters with the new citation labels",
            ),
        ]
        .as_slice(),
        AnalysisJobKind::Revision => [
            (
                "context",
                "Load the source, current atlas, and prior agent context",
            ),
            (
                "feedback",
                "Interpret the reader's feedback against the current state",
            ),
            (
                "revise",
                "Revise the structural map and contextual explanations",
            ),
            (
                "evidence",
                "Re-check every changed quotation and source boundary",
            ),
            ("persist", "Validate and save the revised paper atlas"),
        ]
        .as_slice(),
    };
    tasks
        .iter()
        .map(|(id, label)| AnalysisTask {
            id: (*id).to_owned(),
            label: (*label).to_owned(),
            status: AnalysisTaskStatus::Pending,
            detail: None,
        })
        .collect()
}

#[must_use]
pub fn render_tasklist(job: &AnalysisJob) -> String {
    use std::fmt::Write;

    let kind = match job.kind {
        AnalysisJobKind::Initial => "initial analysis",
        AnalysisJobKind::AbstractRefresh => "abstract refresh",
        AnalysisJobKind::ContextRefresh => "historical context refresh",
        AnalysisJobKind::StructureRefresh => "section map refresh",
        AnalysisJobKind::Revision => "feedback revision",
    };
    let mut markdown = format!(
        "# Analysis tasklist\n\n- Paper: {}\n- Provider: `{}`\n- Run: {kind}\n\n<!-- Generated by the Lysilogy backend. Manual edits are overwritten. -->\n",
        compact_line(&job.paper_title),
        job.provider,
    );
    for task in &job.tasks {
        let marker = match task.status {
            AnalysisTaskStatus::Pending => ' ',
            AnalysisTaskStatus::Active => '~',
            AnalysisTaskStatus::Completed => 'x',
            AnalysisTaskStatus::Warning => '?',
            AnalysisTaskStatus::Failed => '!',
        };
        let _ = write!(
            markdown,
            "- [{marker}] `{}` {}",
            compact_line(&task.id),
            compact_line(&task.label)
        );
        if let Some(detail) = &task.detail {
            let _ = write!(markdown, " — {}", compact_line(detail));
        }
        markdown.push('\n');
    }
    markdown
}

#[must_use]
pub fn parse_tasklist(markdown: &str) -> Vec<AnalysisTask> {
    markdown.lines().filter_map(parse_task).take(64).collect()
}

fn parse_task(line: &str) -> Option<AnalysisTask> {
    let line = line.trim();
    let (status, rest) = [
        (AnalysisTaskStatus::Pending, "- [ ] "),
        (AnalysisTaskStatus::Active, "- [~] "),
        (AnalysisTaskStatus::Completed, "- [x] "),
        (AnalysisTaskStatus::Completed, "- [X] "),
        (AnalysisTaskStatus::Warning, "- [?] "),
        (AnalysisTaskStatus::Failed, "- [!] "),
    ]
    .into_iter()
    .find_map(|(status, prefix)| line.strip_prefix(prefix).map(|rest| (status, rest)))?;
    let rest = rest.strip_prefix('`')?;
    let (id, rest) = rest.split_once("` ")?;
    if id.is_empty()
        || !id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
    {
        return None;
    }
    let (label, detail) = rest
        .split_once(" — ")
        .map_or((rest, None), |(label, detail)| (label, Some(detail)));
    let label = compact_line(label);
    if label.is_empty() {
        return None;
    }
    Some(AnalysisTask {
        id: id.to_owned(),
        label,
        status,
        detail: detail.map(compact_line).filter(|detail| !detail.is_empty()),
    })
}

fn progress(tasks: &[AnalysisTask], status: &AnalysisJobStatus) -> u8 {
    if matches!(status, AnalysisJobStatus::Completed) {
        return 100;
    }
    let denominator = u32::try_from(tasks.len()).unwrap_or(u32::MAX).max(1) * 100;
    let units = tasks
        .iter()
        .map(|task| match task.status {
            AnalysisTaskStatus::Pending => 0,
            AnalysisTaskStatus::Active | AnalysisTaskStatus::Failed => 50,
            AnalysisTaskStatus::Completed | AnalysisTaskStatus::Warning => 100,
        })
        .sum::<u32>();
    u8::try_from((units * 100) / denominator).unwrap_or(100)
}

fn compact_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn tasklist_round_trips_progress_and_details() {
        let now = Utc::now();
        let mut job = AnalysisJob {
            paper_id: PaperId::from_relative_path(std::path::Path::new("paper.pdf")),
            paper_title: "A paper".to_owned(),
            provider: AnalysisProvider::Codex,
            kind: AnalysisJobKind::Initial,
            status: AnalysisJobStatus::Running {
                stage: ProcessingStage::Analysis,
            },
            progress: 0,
            tasks: tasks_for(AnalysisJobKind::Initial),
            resumable: false,
            feedback: None,
            created_at: now,
            updated_at: now,
        };
        job.tasks[0].status = AnalysisTaskStatus::Completed;
        job.tasks[1].status = AnalysisTaskStatus::Active;
        job.tasks[1].detail = Some("page 4 of 12".to_owned());
        job.tasks[4].status = AnalysisTaskStatus::Warning;
        job.tasks[4].detail = Some("2 edges left unlabelled".to_owned());
        let parsed = parse_tasklist(&render_tasklist(&job));
        assert_eq!(parsed, job.tasks);
        assert_eq!(progress(&parsed, &job.status), 41);
    }

    #[tokio::test]
    async fn queue_ignores_external_tasklist_edits() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let tracker = JobTracker::load(store.clone()).await?;
        let id = PaperId::from_relative_path(std::path::Path::new("paper.pdf"));
        tracker
            .begin(
                id.clone(),
                "A paper".to_owned(),
                AnalysisProvider::Codex,
                AnalysisJobKind::Initial,
                None,
            )
            .await?;
        let tasklist = store
            .load_tasklist(&id)
            .await?
            .ok_or_else(|| Error::Task("tasklist was not written".to_owned()))?
            .replace("- [ ] `extract`", "- [x] `extract`")
            .replace(
                "- [ ] `core` Read the paper into one structured draft",
                "- [~] `core` Read the paper into one structured draft — page 4 of 12",
            );
        store.save_tasklist(&id, &tasklist).await?;
        let queue = tracker.queue().await?;
        let job = queue
            .jobs
            .first()
            .ok_or_else(|| Error::Task("queue was empty".to_owned()))?;
        assert_eq!(job.progress, 0);
        assert_eq!(job.tasks[0].status, AnalysisTaskStatus::Pending);
        assert_eq!(job.tasks[1].status, AnalysisTaskStatus::Pending);
        assert_eq!(job.tasks[1].detail, None);
        Ok(())
    }

    #[tokio::test]
    async fn active_jobs_become_retryable_failures_after_restart() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let tracker = JobTracker::load(store.clone()).await?;
        let id = PaperId::from_relative_path(std::path::Path::new("paper.pdf"));
        tracker
            .begin(
                id.clone(),
                "A paper".to_owned(),
                AnalysisProvider::Codex,
                AnalysisJobKind::Initial,
                None,
            )
            .await?;
        tracker
            .transition(&id, ProcessingStage::Analysis, "core")
            .await?;
        let restarted = JobTracker::load(store).await?;
        let queue = restarted.queue().await?;
        assert!(matches!(
            queue.jobs[0].status,
            AnalysisJobStatus::Failed {
                retryable: true,
                ..
            }
        ));
        assert_eq!(queue.jobs[0].tasks[1].status, AnalysisTaskStatus::Failed);
        Ok(())
    }

    #[tokio::test]
    async fn a_failure_marks_the_active_task_failed() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let tracker = JobTracker::load(store).await?;
        let id = PaperId::from_relative_path(std::path::Path::new("paper.pdf"));
        tracker
            .begin(
                id.clone(),
                "A paper".to_owned(),
                AnalysisProvider::Codex,
                AnalysisJobKind::Initial,
                None,
            )
            .await?;
        tracker
            .transition(&id, ProcessingStage::Analysis, "core")
            .await?;

        tracker
            .fail(
                &id,
                ProcessingStage::Analysis,
                &Error::Task("one scoped call failed".to_owned()),
            )
            .await?;

        let queue = tracker.queue().await?;
        let failed = queue.jobs[0]
            .tasks
            .iter()
            .filter(|task| task.status == AnalysisTaskStatus::Failed)
            .count();
        assert_eq!(failed, 1);
        assert_eq!(queue.jobs[0].tasks[1].id, "core");
        Ok(())
    }

    #[tokio::test]
    async fn should_keep_a_finished_tasks_closing_line_when_the_job_completes() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let tracker = JobTracker::load(store).await?;
        let id = PaperId::from_relative_path(std::path::Path::new("paper.pdf"));
        tracker
            .begin(
                id.clone(),
                "A paper".to_owned(),
                AnalysisProvider::OpenRouter,
                AnalysisJobKind::Initial,
                None,
            )
            .await?;
        tracker
            .transition(&id, ProcessingStage::Analysis, "core")
            .await?;
        tracker
            .task_finished(
                &id,
                "labels",
                AnalysisTaskStatus::Failed,
                "Failed: graph query".to_owned(),
            )
            .await?;
        tracker.complete(&id, false).await?;
        let queue = tracker.queue().await?;
        let job = &queue.jobs[0];
        assert_eq!(job.status, AnalysisJobStatus::Completed);
        let labels = job
            .tasks
            .iter()
            .find(|task| task.id == "labels")
            .expect("labels task");
        assert_eq!(labels.status, AnalysisTaskStatus::Failed);
        assert_eq!(labels.detail.as_deref(), Some("Failed: graph query"));
        let core = job
            .tasks
            .iter()
            .find(|task| task.id == "core")
            .expect("core task");
        assert_eq!(
            (core.status, core.detail.as_deref()),
            (AnalysisTaskStatus::Completed, None)
        );
        Ok(())
    }

    #[test]
    fn should_describe_progress_by_what_the_model_has_produced() {
        let describe = |content_chars, reasoning_chars, top_level_keys, last_key: Option<&str>| {
            describe_progress(&StreamProgress {
                stage: "core".to_owned(),
                content_chars,
                reasoning_chars,
                top_level_keys,
                last_key: last_key.map(str::to_owned),
            })
        };
        assert_eq!(describe(0, 0, 0, None), "Waiting for the model");
        assert_eq!(
            describe(0, 12_300, 0, None),
            "Thinking — 12.3k characters of reasoning"
        );
        assert_eq!(
            describe(4_200, 0, 3, Some("question")),
            "Drafting — 3 fields, now `question` — 4.2k characters written"
        );
        assert_eq!(
            describe(150, 0, 0, None),
            "Drafting — 0.1k characters written"
        );
    }

    #[tokio::test]
    async fn should_show_stream_progress_on_the_task_until_the_forwarder_stops() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let tracker = JobTracker::load(store).await?;
        let id = PaperId::from_relative_path(std::path::Path::new("paper.pdf"));
        tracker
            .begin(
                id.clone(),
                "A paper".to_owned(),
                AnalysisProvider::OpenRouter,
                AnalysisJobKind::Initial,
                None,
            )
            .await?;
        tracker
            .transition(&id, ProcessingStage::Analysis, "core")
            .await?;
        let detail = |tracker: &JobTracker| {
            let tracker = tracker.clone();
            async move {
                let queue = tracker.queue().await?;
                Ok::<_, Error>(queue.jobs[0].tasks[1].detail.clone())
            }
        };

        let (sink, forwarder) = tracker.progress_reporter(&id, "core");
        let report = |content_chars| {
            sink.report(StreamProgress {
                stage: "core".to_owned(),
                content_chars,
                ..StreamProgress::default()
            });
        };
        report(1_000);
        let mut shown = None;
        for _ in 0..40 {
            shown = detail(&tracker).await?;
            if shown.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(shown.as_deref(), Some("Drafting — 1.0k characters written"));

        forwarder.stop().await;
        report(9_000);
        tokio::time::sleep(PROGRESS_INTERVAL + Duration::from_millis(200)).await;
        assert_eq!(
            detail(&tracker).await?.as_deref(),
            Some("Drafting — 1.0k characters written")
        );
        Ok(())
    }
}
