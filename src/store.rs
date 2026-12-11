use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::fs;

use crate::{
    Result,
    domain::{
        AgentSession, AnalysisJob, AnalysisProvider, CitationStatus, DocumentLayout,
        ExperimentJudgment, ExperimentRun, ExperimentStatus, ExtractedPage, ExtractedPaper,
        FeedbackRecord, Highlight, HighlightOrigin, PaperAnalysis, PaperId, PaperMetadata,
        RemotePdfSource,
    },
    error::Error,
    markdown,
};

static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const EXTRACTION_SCHEMA_VERSION: u16 = 8;

#[derive(Clone, Debug)]
pub struct ArtifactStore {
    root: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
struct ExtractionMetadata {
    schema_version: u16,
    metadata: PaperMetadata,
}

impl ArtifactStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub async fn initialize(&self) -> Result<()> {
        fs::create_dir_all(self.root.join("papers"))
            .await
            .map_err(|error| Error::io(&self.root, error))?;
        self.recover_running_experiments().await
    }

    /// Serialize identity transactions across scans, store handles, and processes.
    /// The lock is released when the returned file is dropped.
    pub(crate) async fn lock_identities(&self) -> Result<std::fs::File> {
        fs::create_dir_all(&self.root)
            .await
            .map_err(|error| Error::io(&self.root, error))?;
        let path = self.root.join("paper-identity.lock");
        tokio::task::spawn_blocking(move || {
            let file: std::fs::File = rustix::fs::open(
                &path,
                rustix::fs::OFlags::RDWR
                    | rustix::fs::OFlags::CREATE
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            )
            .map_err(|error| Error::io(&path, error.into()))?
            .into();
            rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)
                .map_err(|error| Error::io(&path, error.into()))?;
            Ok(file)
        })
        .await
        .map_err(|error| Error::Task(error.to_string()))?
    }

    pub(crate) async fn load_identities(&self) -> Result<Option<crate::library::IdentityRegistry>> {
        read_json_if_present(&self.root.join("paper-identity.json")).await
    }

    /// Canonical identity state is synced before it replaces the previous file.
    /// No paper artifact is moved, rewritten, or removed by an identity update.
    pub(crate) async fn save_identities(
        &self,
        registry: &crate::library::IdentityRegistry,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let path = self.root.join("paper-identity.json");
        let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = self.root.join(format!(
            "paper-identity.tmp-{}-{sequence}",
            std::process::id()
        ));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .await
            .map_err(|error| Error::io(&temporary, error))?;
        let mut json = serde_json::to_vec_pretty(registry)?;
        json.push(b'\n');
        file.write_all(&json)
            .await
            .map_err(|error| Error::io(&temporary, error))?;
        file.sync_all()
            .await
            .map_err(|error| Error::io(&temporary, error))?;
        drop(file);
        fs::rename(&temporary, &path)
            .await
            .map_err(|error| Error::io(&path, error))?;
        fs::File::open(&self.root)
            .await
            .map_err(|error| Error::io(&self.root, error))?
            .sync_all()
            .await
            .map_err(|error| Error::io(&self.root, error))
    }

    pub async fn load_reader_tools(
        &self,
        id: &PaperId,
    ) -> Result<crate::reader_tools::ReaderTools> {
        Ok(
            read_json_if_present(&self.paper_dir(id).join("reader-tools.json"))
                .await?
                .unwrap_or_default(),
        )
    }

    pub async fn save_reader_tools(
        &self,
        id: &PaperId,
        tools: &crate::reader_tools::ReaderTools,
    ) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        write_atomic(
            &directory.join("reader-tools.json"),
            &serde_json::to_vec_pretty(tools)?,
        )
        .await
    }

    async fn recover_running_experiments(&self) -> Result<()> {
        let papers_directory = self.root.join("papers");
        let mut paper_entries = fs::read_dir(&papers_directory)
            .await
            .map_err(|error| Error::io(&papers_directory, error))?;
        while let Some(paper_entry) = paper_entries
            .next_entry()
            .await
            .map_err(|error| Error::io(&papers_directory, error))?
        {
            let tools_path = paper_entry.path().join("reader-tools.json");
            if let Some(mut tools) =
                read_json_if_present::<crate::reader_tools::ReaderTools>(&tools_path).await?
            {
                for job in &mut tools.jobs {
                    if job.status == crate::reader_tools::ToolJobStatus::Running {
                        job.status = crate::reader_tools::ToolJobStatus::Failed;
                        job.error = Some("Lysilogos was interrupted; retry this task.".to_owned());
                    }
                }
                write_atomic(&tools_path, &serde_json::to_vec_pretty(&tools)?).await?;
            }
            let experiments_directory = paper_entry.path().join("experiments");
            let mut entries = match fs::read_dir(&experiments_directory).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(Error::io(&experiments_directory, error)),
            };
            while let Some(entry) = entries
                .next_entry()
                .await
                .map_err(|error| Error::io(&experiments_directory, error))?
            {
                let path = entry.path();
                if !experiment_run_artifact(&path) {
                    continue;
                }
                let Some(mut run) = read_json_if_present::<ExperimentRun>(&path).await? else {
                    continue;
                };
                if run.status != ExperimentStatus::Running {
                    continue;
                }
                run.status = ExperimentStatus::Failed;
                run.completed_at = Some(Utc::now());
                for arm in &mut run.arms {
                    if arm.output.is_none() && arm.error.is_none() {
                        arm.error = Some(
                            "experiment process ended when the previous server or CLI stopped"
                                .to_owned(),
                        );
                    }
                }
                self.save_experiment_run(&run).await?;
            }
        }
        Ok(())
    }

    pub async fn load_analysis(&self, id: &PaperId) -> Result<Option<PaperAnalysis>> {
        read_json_if_present(&self.analysis_path(id)).await
    }

    pub async fn load_jobs(&self) -> Result<Vec<AnalysisJob>> {
        let papers_directory = self.root.join("papers");
        let mut entries = match fs::read_dir(&papers_directory).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io(papers_directory, error)),
        };
        let mut jobs = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| Error::io(&papers_directory, error))?
        {
            if !entry
                .file_type()
                .await
                .map_err(|error| Error::io(entry.path(), error))?
                .is_dir()
            {
                continue;
            }
            let job_path = entry.path().join("job.json");
            match read_json_if_present(&job_path).await {
                Ok(Some(job)) => jobs.push(job),
                Ok(None) => {}
                Err(Error::Json(error)) => {
                    tracing::warn!(path = %job_path.display(), %error, "ignoring malformed persisted job");
                }
                Err(error) => return Err(error),
            }
        }
        Ok(jobs)
    }

    pub async fn save_job(&self, job: &AnalysisJob) -> Result<()> {
        let directory = self.paper_dir(&job.paper_id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        let mut json = serde_json::to_vec_pretty(job)?;
        json.push(b'\n');
        write_atomic(&directory.join("job.json"), &json).await
    }

    /// Extra library directories the user added, in the order they were added.
    pub async fn load_extra_libraries(&self) -> Result<Vec<crate::library::ExtraLibrary>> {
        Ok(read_json_if_present(&self.root.join("libraries.json"))
            .await?
            .unwrap_or_default())
    }

    pub async fn save_extra_libraries(
        &self,
        libraries: &[crate::library::ExtraLibrary],
    ) -> Result<()> {
        let mut json = serde_json::to_vec_pretty(libraries)?;
        json.push(b'\n');
        write_atomic(&self.root.join("libraries.json"), &json).await
    }

    pub async fn save_remote_source(&self, id: &PaperId, source: &RemotePdfSource) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        let mut json = serde_json::to_vec_pretty(source)?;
        json.push(b'\n');
        write_atomic(&directory.join("origin.json"), &json).await
    }

    pub async fn load_tasklist(&self, id: &PaperId) -> Result<Option<String>> {
        read_string_if_present(&self.tasklist_path(id)).await
    }

    pub async fn save_tasklist(&self, id: &PaperId, tasklist: &str) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        write_atomic(&self.tasklist_path(id), tasklist.as_bytes()).await
    }

    pub async fn load_agent_session(&self, id: &PaperId) -> Result<Option<AgentSession>> {
        read_json_if_present(&self.agent_session_path(id)).await
    }

    pub async fn save_agent_session(&self, id: &PaperId, session: &AgentSession) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        let mut json = serde_json::to_vec_pretty(session)?;
        json.push(b'\n');
        write_atomic(&self.agent_session_path(id), &json).await
    }

    pub async fn load_feedback(&self, id: &PaperId) -> Result<Vec<FeedbackRecord>> {
        let contents = self.load_feedback_text(id).await?.unwrap_or_default();
        contents
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Error::from)
    }

    pub async fn save_feedback(&self, id: &PaperId, feedback: &[FeedbackRecord]) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        let mut jsonl = String::new();
        for record in feedback {
            jsonl.push_str(&serde_json::to_string(record)?);
            jsonl.push('\n');
        }
        write_atomic(&self.feedback_path(id), jsonl.as_bytes()).await
    }

    pub async fn save_experiment_run(&self, run: &ExperimentRun) -> Result<()> {
        let directory = self.experiments_dir(&run.paper_id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        let mut json = serde_json::to_vec_pretty(run)?;
        json.push(b'\n');
        write_atomic(&directory.join(format!("{}.json", run.id)), &json).await
    }

    pub async fn load_experiment_run(
        &self,
        id: &PaperId,
        run_id: &str,
    ) -> Result<Option<ExperimentRun>> {
        if !valid_artifact_id(run_id) {
            return Err(Error::InvalidRequest(
                "invalid experiment run ID".to_owned(),
            ));
        }
        read_json_if_present(&self.experiments_dir(id).join(format!("{run_id}.json"))).await
    }

    pub async fn load_experiment_runs(&self, id: &PaperId) -> Result<Vec<ExperimentRun>> {
        let directory = self.experiments_dir(id);
        let mut entries = match fs::read_dir(&directory).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io(&directory, error)),
        };
        let mut runs = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| Error::io(&directory, error))?
        {
            let path = entry.path();
            if !experiment_run_artifact(&path) {
                continue;
            }
            match read_json_if_present(&path).await {
                Ok(Some(run)) => runs.push(run),
                Ok(None) => {}
                Err(Error::Json(error)) => {
                    tracing::warn!(path = %path.display(), %error, "ignoring malformed experiment run");
                }
                Err(error) => return Err(error),
            }
        }
        runs.sort_by(|left: &ExperimentRun, right: &ExperimentRun| {
            right.created_at.cmp(&left.created_at)
        });
        Ok(runs)
    }

    pub async fn load_experiment_judgments(&self, id: &PaperId) -> Result<Vec<ExperimentJudgment>> {
        read_json_if_present(&self.experiment_judgments_path(id))
            .await
            .map(Option::unwrap_or_default)
    }

    pub async fn save_experiment_judgments(
        &self,
        id: &PaperId,
        judgments: &[ExperimentJudgment],
    ) -> Result<()> {
        let directory = self.experiments_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        let mut json = serde_json::to_vec_pretty(judgments)?;
        json.push(b'\n');
        write_atomic(&self.experiment_judgments_path(id), &json).await
    }

    async fn load_feedback_text(&self, id: &PaperId) -> Result<Option<String>> {
        read_string_if_present(&self.feedback_path(id)).await
    }

    pub async fn save_analysis(&self, id: &PaperId, analysis: &PaperAnalysis) -> Result<()> {
        self.save_analysis_projection(id, analysis).await?;
        self.sync_ai_highlights(id, analysis).await
    }

    /// Component refreshes preserve highlight records byte-for-byte.
    pub(crate) async fn save_analysis_projection(
        &self,
        id: &PaperId,
        analysis: &PaperAnalysis,
    ) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;

        let mut json = serde_json::to_vec_pretty(analysis)?;
        json.push(b'\n');
        write_atomic(&self.analysis_path(id), &json).await?;
        write_atomic(&self.digest_path(id), render_digest(analysis).as_bytes()).await
    }

    pub async fn load_extraction_metadata(&self, id: &PaperId) -> Result<Option<PaperMetadata>> {
        let metadata_path = self.extraction_metadata_path(id);
        let Some(manifest) = read_json_if_present::<ExtractionMetadata>(&metadata_path).await?
        else {
            return Ok(None);
        };
        if manifest.schema_version != EXTRACTION_SCHEMA_VERSION {
            return Ok(None);
        }
        Ok(Some(manifest.metadata))
    }

    pub async fn load_extraction(&self, id: &PaperId) -> Result<Option<ExtractedPaper>> {
        let Some(metadata) = self.load_extraction_metadata(id).await? else {
            return Ok(None);
        };

        let text_path = self.text_path(id);
        let text = match fs::read_to_string(&text_path).await {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::io(text_path, error)),
        };
        let pages = text
            .split('\u{000c}')
            .enumerate()
            .filter_map(|(index, text)| {
                let text = text.trim().to_owned();
                (!text.is_empty()).then(|| ExtractedPage {
                    number: u32::try_from(index + 1).unwrap_or(u32::MAX),
                    text,
                })
            })
            .collect();
        let Some(layout) = read_json_if_present::<DocumentLayout>(&self.layout_path(id)).await?
        else {
            return Ok(None);
        };
        Ok(Some(ExtractedPaper {
            metadata,
            pages,
            layout,
        }))
    }

    pub async fn save_extraction(&self, id: &PaperId, paper: &ExtractedPaper) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;

        let text = paper
            .pages
            .iter()
            .map(|page| page.text.trim())
            .collect::<Vec<_>>()
            .join("\n\u{000c}\n");
        write_atomic(&self.text_path(id), text.as_bytes()).await?;
        write_atomic(
            &self.markdown_path(id),
            markdown::render_source(paper).as_bytes(),
        )
        .await?;
        let mut layout = serde_json::to_vec_pretty(&paper.layout)?;
        layout.push(b'\n');
        write_atomic(&self.layout_path(id), &layout).await?;

        let manifest = ExtractionMetadata {
            schema_version: EXTRACTION_SCHEMA_VERSION,
            metadata: paper.metadata.clone(),
        };
        let mut json = serde_json::to_vec_pretty(&manifest)?;
        json.push(b'\n');
        write_atomic(&self.extraction_metadata_path(id), &json).await
    }

    pub async fn load_markdown(&self, id: &PaperId) -> Result<Option<String>> {
        let path = self.markdown_path(id);
        match fs::read_to_string(&path).await {
            Ok(markdown) => Ok(Some(markdown)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::io(path, error)),
        }
    }

    pub async fn ensure_markdown(&self, id: &PaperId, paper: &ExtractedPaper) -> Result<String> {
        if let Some(markdown) = self.load_markdown(id).await? {
            return Ok(markdown);
        }
        let markdown = markdown::render_source(paper);
        write_atomic(&self.markdown_path(id), markdown.as_bytes()).await?;
        Ok(markdown)
    }

    pub async fn load_highlights(&self, id: &PaperId) -> Result<Vec<Highlight>> {
        let path = self.highlights_path(id);
        let contents = match fs::read_to_string(&path).await {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io(path, error)),
        };
        contents
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Error::from)
    }

    pub async fn save_highlights(&self, id: &PaperId, highlights: &[Highlight]) -> Result<()> {
        let directory = self.paper_dir(id);
        fs::create_dir_all(&directory)
            .await
            .map_err(|error| Error::io(&directory, error))?;
        let mut ordered = highlights.to_vec();
        ordered.sort_by(|left, right| left.id.cmp(&right.id));
        let mut jsonl = String::new();
        for highlight in &ordered {
            jsonl.push_str(&serde_json::to_string(highlight)?);
            jsonl.push('\n');
        }
        write_atomic(&self.highlights_path(id), jsonl.as_bytes()).await?;
        write_atomic(
            &self.highlights_markdown_path(id),
            render_highlights(&ordered).as_bytes(),
        )
        .await
    }

    async fn sync_ai_highlights(&self, id: &PaperId, analysis: &PaperAnalysis) -> Result<()> {
        let mut highlights = self.load_highlights(id).await?;
        highlights.retain(|highlight| matches!(highlight.origin, HighlightOrigin::User));
        for section in &analysis.sections {
            for (index, quote) in section.key_quotes.iter().enumerate() {
                if !matches!(
                    quote.validation,
                    CitationStatus::Exact | CitationStatus::Normalized
                ) {
                    continue;
                }
                let Some(anchor) = quote.anchor.clone() else {
                    continue;
                };
                highlights.push(Highlight {
                    id: format!("ai-{}-{index}", section.id),
                    origin: HighlightOrigin::Ai {
                        provider: analysis.provider,
                        section_id: section.id.clone(),
                        quote_index: u32::try_from(index).unwrap_or(u32::MAX),
                    },
                    kind: quote.significance.into(),
                    anchor,
                    text: quote.text.clone(),
                    note: quote.explanation.clone(),
                    created_at: analysis.generated_at,
                });
            }
        }
        self.save_highlights(id, &highlights).await
    }

    #[must_use]
    pub fn paper_dir(&self, id: &PaperId) -> PathBuf {
        self.root.join("papers").join(id.as_str())
    }

    fn analysis_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("analysis.json")
    }

    fn digest_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("digest.md")
    }

    fn text_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("source.txt")
    }

    fn markdown_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("source.md")
    }

    fn layout_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("layout.json")
    }

    fn highlights_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("highlights.jsonl")
    }

    fn highlights_markdown_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("highlights.md")
    }

    fn extraction_metadata_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("extraction.json")
    }

    fn tasklist_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("analysis-tasklist.md")
    }

    fn agent_session_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("agent-session.json")
    }

    fn feedback_path(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("feedback.jsonl")
    }

    fn experiments_dir(&self, id: &PaperId) -> PathBuf {
        self.paper_dir(id).join("experiments")
    }

    fn experiment_judgments_path(&self, id: &PaperId) -> PathBuf {
        self.experiments_dir(id).join("judgments.json")
    }
}

fn valid_artifact_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

fn experiment_run_artifact(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };
    let is_json = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("json"));
    let lower_name = name.to_ascii_lowercase();
    name.starts_with("run-")
        && is_json
        && !lower_name.contains(".schema.")
        && !lower_name.contains("-agent-output.")
}

async fn read_string_if_present(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path).await {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(path, error)),
    }
}

async fn read_json_if_present<T>(path: &Path) -> Result<Option<T>>
where
    T: for<'de> Deserialize<'de>,
{
    let bytes = match fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(path, error)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(Error::from)
}

pub(crate) async fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let extension = format!("tmp-{}-{sequence}", std::process::id());
    let temporary = path.with_extension(extension);
    fs::write(&temporary, bytes)
        .await
        .map_err(|error| Error::io(&temporary, error))?;
    fs::rename(&temporary, path)
        .await
        .map_err(|error| Error::io(path, error))
}

fn render_digest(analysis: &PaperAnalysis) -> String {
    use std::fmt::Write;

    let mut markdown = format!("# Paper digest\n\n## TL;DR\n\n> {}\n\n", analysis.thesis);
    if let Some(author_abstract) = &analysis.author_abstract {
        let _ = write!(markdown, "## Author abstract\n\n{author_abstract}\n\n");
    }
    markdown.push_str("## Contextual supplement\n\n");
    if analysis.context_notes.is_empty() && analysis.provider == AnalysisProvider::Heuristic {
        let _ = write!(markdown, "{}\n\n", analysis.outsider_brief);
    } else if analysis.context_notes.is_empty() {
        markdown.push_str(
            "No externally grounded field-history, reception, or later-interpretation note passed the complete source and link checks.\n\n",
        );
    } else {
        for note in &analysis.context_notes {
            let citations = note
                .source_ids
                .iter()
                .filter_map(|source_id| {
                    analysis
                        .context_sources
                        .iter()
                        .position(|source| source.id == *source_id)
                        .map(|index| format!("[{}]", index + 1))
                })
                .collect::<String>();
            let label = match note.kind {
                crate::domain::ContextKind::Before => "Before the paper",
                crate::domain::ContextKind::After => "After the paper",
                crate::domain::ContextKind::Legacy => "Earlier context",
            };
            let _ = writeln!(markdown, "- **{label}:** {} {citations}", note.text);
        }
        markdown.push('\n');
    }
    if !analysis.context_sources.is_empty() {
        markdown.push_str("## Context sources\n\n");
        for (index, source) in analysis.context_sources.iter().enumerate() {
            let authors = if source.authors.is_empty() {
                "Author unknown".to_owned()
            } else {
                source.authors.join(", ")
            };
            let year = source
                .year
                .map_or_else(|| "year unknown".to_owned(), |year| year.to_string());
            let _ = write!(
                markdown,
                "{}. [{}]({}) — {authors} ({year}).\n   - Used for: {}\n   - Link checked: {}\n",
                index + 1,
                source.title,
                source.url,
                source.supports,
                source.verified_at.to_rfc3339()
            );
        }
        markdown.push_str(
            "\n_Link verification means Lysilogy followed redirects to a public destination and received an HTTP success response at the recorded time. It does not independently establish that a source proves the contextual note._\n\n",
        );
    }
    markdown.push_str("## Reading path\n\n");
    for item in &analysis.reading_path {
        let _ = writeln!(markdown, "- {item}");
    }
    for section in &analysis.sections {
        let _ = write!(
            markdown,
            "\n## {}\n\n_Pages {}–{}_\n\n{}\n\n",
            section.title, section.pages.start, section.pages.end, section.digest
        );
        for quote in &section.key_quotes {
            let _ = write!(
                markdown,
                "> {}\n>\n> — p. {}\n\n{}\n\n",
                quote.text.replace('\n', " "),
                quote.page,
                quote.explanation
            );
        }
    }
    if !analysis.glossary.is_empty() {
        markdown.push_str("\n## Gloss\n\n");
        for entry in &analysis.glossary {
            let _ = writeln!(markdown, "- **{}** — {}", entry.term, entry.plain_language);
        }
    }
    markdown
}

fn render_highlights(highlights: &[Highlight]) -> String {
    use std::fmt::Write;

    let mut markdown = String::from(
        "# Highlights\n\n<!-- Generated view. highlights.jsonl is the canonical, line-oriented plaintext record. -->\n\n",
    );
    for highlight in highlights {
        let owner = match &highlight.origin {
            HighlightOrigin::Ai {
                provider,
                section_id,
                ..
            } => format!("AI ({provider}, section `{section_id}`)"),
            HighlightOrigin::User => "Reader".to_owned(),
        };
        let _ = write!(
            markdown,
            "## {} · p. {}\n\n> {}\n\n- Owner: {}\n- Kind: `{:?}`\n- Tokens: `{}`–`{}`\n",
            highlight.id,
            highlight.anchor.page,
            highlight.text.replace('\n', " "),
            owner,
            highlight.kind,
            highlight.anchor.start_token,
            highlight.anchor.end_token,
        );
        if !highlight.note.trim().is_empty() {
            let _ = writeln!(markdown, "- Note: {}", highlight.note.replace('\n', " "));
        }
        markdown.push('\n');
    }
    markdown
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use tempfile::tempdir;

    use super::*;
    use crate::domain::{
        AgentSession, AnalysisProvider, ContextNote, ContextSource, ExperimentArm, ExperimentRun,
        ExperimentStatus, FeedbackRecord, FeedbackStatus, LearningFoothold, LearningRamp,
        PaperAnalysis,
    };

    #[tokio::test]
    async fn extraction_round_trips_as_plain_text() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let id = PaperId::from_relative_path(Path::new("paper.pdf"));
        let paper = ExtractedPaper {
            metadata: PaperMetadata {
                title: "Test paper".to_owned(),
                ..PaperMetadata::default()
            },
            pages: vec![
                ExtractedPage {
                    number: 1,
                    text: "First page".to_owned(),
                },
                ExtractedPage {
                    number: 2,
                    text: "Second page".to_owned(),
                },
            ],
            layout: DocumentLayout {
                schema_version: 1,
                pages: Vec::new(),
            },
        };
        store.save_extraction(&id, &paper).await?;
        let loaded = store
            .load_extraction(&id)
            .await?
            .ok_or_else(|| Error::Task("missing extraction".to_owned()))?;
        assert_eq!(loaded.pages.len(), 2);
        assert_eq!(loaded.pages[1].text, "Second page");
        let markdown = store
            .load_markdown(&id)
            .await?
            .ok_or_else(|| Error::Task("missing source.md".to_owned()))?;
        assert!(markdown.contains("# Test paper"));
        assert!(markdown.contains("## PDF page 2"));
        Ok(())
    }

    #[tokio::test]
    async fn component_projection_never_reads_or_rewrites_highlights() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        let id = PaperId::from_relative_path(Path::new("fixture.pdf"));
        let analysis: PaperAnalysis = serde_json::from_value(serde_json::json!({
            "schema_version":5,"provider":"heuristic","generated_at":Utc::now(),
            "thesis":"A test claim.","outsider_brief":"A source-local orientation."
        }))?;
        fs::create_dir_all(store.paper_dir(&id))
            .await
            .map_err(|error| Error::io("fixture", error))?;
        let owned = b"reader-owned records in a format this stage need not understand\n";
        fs::write(store.highlights_path(&id), owned)
            .await
            .map_err(|error| Error::io("fixture", error))?;
        store.save_analysis_projection(&id, &analysis).await?;
        assert_eq!(
            fs::read(store.highlights_path(&id))
                .await
                .map_err(|error| Error::io("fixture", error))?,
            owned
        );
        Ok(())
    }

    #[tokio::test]
    async fn analysis_writes_json_and_markdown() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let id = PaperId::from_relative_path(Path::new("paper.pdf"));
        let verified_at = Utc::now();
        let analysis = PaperAnalysis {
            schema_version: 4,
            provider: AnalysisProvider::Codex,
            generated_at: Utc::now(),
            thesis: "A test thesis".to_owned(),
            outsider_brief: "A grounded contextual note".to_owned(),
            author_abstract: Some("The authors' own test abstract is preserved here.".to_owned()),
            abstract_extraction: None,
            context_assessment: None,
            context_notes: vec![ContextNote {
                kind: crate::domain::ContextKind::Legacy,
                text: "A grounded contextual note".to_owned(),
                source_ids: vec!["review".to_owned()],
                basis: None,
                work_ids: Vec::new(),
            }],
            context_sources: vec![ContextSource {
                excerpt: None,
                location: None,
                relationship: None,
                id: "review".to_owned(),
                title: "An exact source title".to_owned(),
                authors: vec!["A. Researcher".to_owned()],
                year: Some(2024),
                url: "https://example.com/review".to_owned(),
                supports: "The historical context in the note.".to_owned(),
                verified_at,
            }],
            prerequisites: Vec::new(),
            outline: Vec::new(),
            sections: Vec::new(),
            claims: Vec::new(),
            glossary: Vec::new(),
            caveats: Vec::new(),
            reading_path: Vec::new(),
            pipeline_version: None,
            quality_warnings: Vec::new(),
            context: None,
            abstract_agreement: None,
            component_versions: std::collections::BTreeMap::new(),
        };
        store.save_analysis(&id, &analysis).await?;
        assert!(store.load_analysis(&id).await?.is_some());
        let digest = fs::read_to_string(store.paper_dir(&id).join("digest.md"))
            .await
            .map_err(|error| Error::io("digest.md", error))?;
        assert!(digest.contains("A test thesis"));
        assert!(digest.contains("The authors' own test abstract"));
        assert!(digest.contains("[An exact source title](https://example.com/review)"));
        assert!(digest.contains("It does not independently establish"));
        Ok(())
    }

    #[tokio::test]
    async fn sessions_and_feedback_round_trip_as_plain_files() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let id = PaperId::from_relative_path(Path::new("paper.pdf"));
        let now = Utc::now();
        let session = AgentSession {
            provider: AnalysisProvider::Codex,
            session_id: "019c-test-session".to_owned(),
            updated_at: now,
        };
        store.save_agent_session(&id, &session).await?;
        assert_eq!(store.load_agent_session(&id).await?, Some(session));

        let records = vec![FeedbackRecord {
            id: "feedback-1".to_owned(),
            feedback: "Clarify the central result.".to_owned(),
            provider: AnalysisProvider::Codex,
            status: FeedbackStatus::Queued,
            submitted_at: now,
            completed_at: None,
            session_id: None,
            error: None,
        }];
        store.save_feedback(&id, &records).await?;
        let loaded = store.load_feedback(&id).await?;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].feedback, "Clarify the central result.");
        let jsonl = fs::read_to_string(store.paper_dir(&id).join("feedback.jsonl"))
            .await
            .map_err(|error| Error::io("feedback.jsonl", error))?;
        assert_eq!(jsonl.lines().count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn running_experiments_preserve_finished_arms_after_restart() -> Result<()> {
        let directory = tempdir().map_err(|error| Error::io("tempdir", error))?;
        let store = ArtifactStore::new(directory.path());
        store.initialize().await?;
        let id = PaperId::from_relative_path(Path::new("paper.pdf"));
        let run = ExperimentRun {
            schema_version: 1,
            id: "run-restart".to_owned(),
            paper_id: id.clone(),
            paper_title: "Paper".to_owned(),
            experiment_id: "conceptual-bridge".to_owned(),
            experiment_name: "Conceptual bridge".to_owned(),
            question: "Which ramp?".to_owned(),
            reader_baseline: vec!["mathematics".to_owned()],
            provider: AnalysisProvider::Codex,
            status: ExperimentStatus::Running,
            model: "fixed-model".to_owned(),
            reasoning_effort: "medium".to_owned(),
            created_at: Utc::now(),
            completed_at: None,
            arms: vec![
                ExperimentArm {
                    blind_label: "A".to_owned(),
                    variant_id: "direct".to_owned(),
                    variant_label: "Direct".to_owned(),
                    variant_instruction: "Explain directly.".to_owned(),
                    output: Some(LearningRamp {
                        foothold: LearningFoothold {
                            question: "Question".to_owned(),
                            answer: "Answer".to_owned(),
                            why_care: "Why care".to_owned(),
                            mechanism: "Mechanism".to_owned(),
                        },
                        concepts: Vec::new(),
                        essential_passages: Vec::new(),
                        reception: Vec::new(),
                        counterarguments: Vec::new(),
                        uncertainties: Vec::new(),
                    }),
                    error: None,
                },
                ExperimentArm {
                    blind_label: "B".to_owned(),
                    variant_id: "bridge".to_owned(),
                    variant_label: "Bridge".to_owned(),
                    variant_instruction: "Use a bridge.".to_owned(),
                    output: None,
                    error: None,
                },
            ],
        };
        store.save_experiment_run(&run).await?;

        let restarted = ArtifactStore::new(directory.path());
        restarted.initialize().await?;
        let recovered = restarted
            .load_experiment_run(&id, &run.id)
            .await?
            .ok_or_else(|| Error::Task("missing recovered experiment".to_owned()))?;
        assert_eq!(recovered.status, ExperimentStatus::Failed);
        assert!(recovered.completed_at.is_some());
        assert!(recovered.arms[0].output.is_some());
        assert!(recovered.arms[0].error.is_none());
        assert!(recovered.arms[1].output.is_none());
        assert!(recovered.arms[1].error.is_some());
        Ok(())
    }
}
