//! `lysilogy extract`: resources, pass 1, optional self-check, admission.
//!
//! Every outcome is written to one JSON record per paper, including partial
//! output and the reason a stage failed or was skipped, so a benchmark run
//! never silently drops a paper.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use futures_util::{StreamExt as _, stream};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ABSTRACT_SCHEMA, ANALYSIS_SCHEMA, CARD_SCHEMA, CHECK_SCHEMA, CITATIONS_SCHEMA, CONTEXT_SCHEMA,
    GLOSSARY_SCHEMA, IDENTITY_SCHEMA, OBJECTS_SCHEMA, OUTLINE_SCHEMA, QUESTION_SCHEMA,
    REFERENCES_SCHEMA, RELATIONS_SCHEMA, REPAIR_SCHEMA, SECTIONS_GROUPED_SCHEMA, SECTIONS_SCHEMA,
    SUPERCUT_SCHEMA, TYPE_SCHEMA,
    admission::{
        CheckCounts, LOCAL_REPAIR_SIMILARITY, QuoteSite, SiteKind, SourceText, Verdict,
        apply_removals, check, quote_sites,
    },
    checkpoint::{self, CallInputs, Checkpoint},
    config::{
        Call, Effort, Input, InputFormat, Models, Repair as RepairMode, RunConfig,
        SelfCheck as SelfCheckMode, Verify, scope_pages,
    },
    context,
    core_fields::CORE_FIELDS,
    corrections::{self, CheckResponse, Correction, CorrectionOutcome},
    dossier::{self, Dossier},
    features::Features,
    objects::{self, ChunkObjects, MergeStats},
    outline,
    pipeline::{PipelineInputs, pipeline_version},
    plausibility,
    resources::{self, PageResources},
    structure::{self, OutlineAdmission},
    title,
    verification::{StageStatus, Verification},
};
use crate::{
    Error, Result,
    abstracts::AbstractAgreement,
    analysis::{
        LocalCliAnalyzer,
        openrouter::{self, ChatRequest, ContentPart, CostSource, ProgressSink, ReasoningEffort},
        spend::SpendLedger,
    },
    domain::{AnalysisProvider, ContextCounts, QualityWarning, QualityWarningKind},
    extract::PdfExtractor,
    store::write_atomic,
};

const FIELDS_PROMPT: &str = include_str!("../../prompts/paper-fields.md");
/// How quotes are checked and what may not be invented, after the paper, for
/// the calls that extract rather than judge.
const EXTRACTION_RULES: &str = include_str!("../../prompts/extraction-rules.md");
const SECTIONS_POLICY: &str = include_str!("../../prompts/sectioning.md");
const SECTIONS_FROM_OUTLINE: &str = include_str!("../../prompts/sectioning-outline.md");
const SECTIONS_FROM_PAGES: &str = include_str!("../../prompts/sectioning-pages.md");
const OUTLINE_PROMPT: &str = include_str!("../../prompts/outline.md");
const OBJECTS_PROMPT: &str = include_str!("../../prompts/paper-objects.md");
const CHECK_PROMPT: &str = include_str!("../../prompts/paper-artifacts-check.md");
const REPAIR_PROMPT: &str = include_str!("../../prompts/paper-artifacts-repair.md");
const CONTEXT_PROMPT: &str = include_str!("../../prompts/context.md");

/// Bump when the record shape changes.
const RECORD_VERSION: u16 = 9;

/// Object chunks in flight at once.
const CHUNK_CONCURRENCY: usize = 3;

/// Independent plan calls in flight at once.
const PLAN_CONCURRENCY: usize = 3;

// Output ceilings per call, reasoning included, so a looping answer fails
// fast instead of running to the provider limit (131k tokens, 16 cents).
const CORE_TOKEN_FLOOR: u32 = 65_536;
const CORE_TOKEN_CEILING: u32 = 131_072;
const CORE_TOKENS_PER_PAGE: u32 = 3_000;
const CORE_TOKEN_OVERHEAD: u32 = 8_192;
const CHECK_MAX_TOKENS: u32 = 49_152;
const OBJECTS_MAX_TOKENS: u32 = 32_768;
const REPAIR_MAX_TOKENS: u32 = 32_768;
const FEATURE_MAX_TOKENS: u32 = 24_576;
/// The context node reasons at high effort before a short answer.
const CONTEXT_MAX_TOKENS: u32 = 49_152;

/// How many times a call is tried when the provider drops or cuts the answer.
const CALL_ATTEMPTS: u32 = 2;

/// The most pages sent with a repair request.
const REPAIR_PAGE_LIMIT: usize = 10;

/// How much unparseable model output a failure keeps.
const RAW_PREVIEW_CHARS: usize = 2_000;

#[derive(Clone, Debug)]
pub struct ExtractOptions {
    pub pdf: PathBuf,
    pub model: String,
    /// A stronger model for judgment calls: the self-check, and plan calls
    /// that name the `strong` tier when the plan sets none. `None` uses
    /// `model` throughout.
    pub judgment_model: Option<String>,
    /// 1 or 2; pass 2 is the self-check.
    pub passes: u8,
    pub dpi: u32,
    /// Where page images and text are written.
    pub work_directory: PathBuf,
    /// The JSON record.
    pub output: PathBuf,
    /// No further model call starts once this paper has spent this much.
    /// Calls already in flight finish, so concurrent object chunks can pass
    /// it by up to `CHUNK_CONCURRENCY - 1` calls.
    pub paper_budget_usd: f64,
    pub timeout: Duration,
    /// The optional feature passes to run after the core pass.
    pub features: Features,
    /// Pages per chunk for the chunked object pass.
    pub object_pages: usize,
    /// How much reasoning every model call may spend.
    pub reasoning: ReasoningEffort,
    /// How the core fields are requested: one combined call or one per field.
    pub core_mode: CoreMode,
    /// Providers to try in order; empty lets `OpenRouter` choose.
    pub providers: Vec<String>,
    /// A configured call plan; when set it replaces the core/feature paths.
    pub plan: Option<RunConfig>,
    /// Told how far each streamed model answer has got.
    pub progress: Option<ProgressSink>,
    /// Where answered calls are saved and replayed from, so a retry does not
    /// pay for them again. `None` runs every call fresh.
    pub checkpoints: Option<PathBuf>,
    /// What Lysilogy knows locally about the works around the paper, for the
    /// context node. Empty when the paper is not in the citation graph.
    pub dossier: Dossier,
    /// Fields from an earlier run that the plan's calls build on, merged into
    /// the draft before the first call: the core fields when only the context
    /// is refreshed. `None` starts from nothing.
    pub seed: Option<Value>,
}

/// How the core record's fields are asked for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CoreMode {
    /// One call fills every core field at once.
    #[default]
    Combined,
    /// One call per field, all sharing the same paper prefix so a provider
    /// cache can serve it repeatedly.
    Fanout,
}

impl CoreMode {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Combined => "combined",
            Self::Fanout => "fanout",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ChunkRecord {
    pub first_page: u32,
    pub last_page: u32,
    /// Objects returned before merging; `None` when the call failed.
    pub objects: Option<usize>,
    /// Equation numbers the text-layer checklist offered.
    pub checklist: usize,
    /// The first answer failed or listed under half the checklist.
    pub retried: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CallRecord {
    pub stage: String,
    pub max_tokens: u32,
    pub provider: Option<String>,
    pub finish_reason: Option<String>,
    pub prompt_tokens: u64,
    /// Prompt tokens served from the provider's prefix cache.
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_usd: f64,
    pub cost_source: CostSource,
    pub latency_s: f64,
}

/// One call's reasoning text, for reading back how the model worked.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReasoningTrace {
    pub stage: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Failure {
    pub stage: String,
    /// The object chunk, as `p7-12`, when the failure belongs to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk: Option<String>,
    pub error: String,
    /// The start of the model output when it could not be parsed.
    pub raw: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteStatus {
    Verbatim,
    RepairedLocal,
    RepairedModel,
    Withdrawn,
    Dropped,
}

#[derive(Clone, Debug, Serialize)]
pub struct SiteOutcome {
    pub kind: SiteKind,
    pub pointer: String,
    pub status: SiteStatus,
    pub original: String,
    pub admitted: Option<String>,
    pub similarity: Option<f64>,
    pub cited_page: Option<u32>,
    pub matched_page: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Totals {
    pub calls: usize,
    pub prompt_tokens: u64,
    /// Prompt tokens served from the provider's prefix cache.
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub cost_usd: f64,
    pub model_latency_s: f64,
    pub wall_s: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExtractRecord {
    pub record_version: u16,
    pub started_at: DateTime<Utc>,
    pub pdf: PathBuf,
    pub model: String,
    pub passes_requested: u8,
    /// The optional feature passes that ran, in a stable order.
    pub features: String,
    /// How the core fields were requested: `combined` or `fanout`.
    pub core_mode: String,
    /// The reasoning effort every call was asked to use.
    pub reasoning: String,
    pub dpi: u32,
    pub pages: usize,
    pub calls: Vec<CallRecord>,
    pub totals: Totals,
    /// Why a later stage did not run, when the paper budget stopped it.
    pub budget_stopped: Option<String>,
    pub failures: Vec<Failure>,
    /// Object-chunk failures a retry made good; not counted as failures.
    pub recovered_failures: Vec<Failure>,
    pub object_chunks: Vec<ChunkRecord>,
    pub object_merge: Option<MergeStats>,
    /// Where the model's reasoning traces were written, when it returned any.
    pub reasoning_trace: Option<String>,
    /// Pass 1 with the merged object inventory, before the self-check.
    pub pass1: Option<Value>,
    pub pass1_check: Option<CheckCounts>,
    pub corrections: Vec<Correction>,
    pub correction_outcomes: Vec<CorrectionOutcome>,
    pub pass2_check: Option<CheckCounts>,
    pub admission: Vec<SiteOutcome>,
    pub admission_counts: BTreeMap<String, usize>,
    pub artifacts: Option<Value>,
    /// The stronger model used for judgment calls, when one was configured.
    pub judgment_model: Option<String>,
    /// Providers asked, in order; empty when `OpenRouter` chose freely.
    pub providers: Vec<String>,
    /// The spend cap no further call could start past.
    pub paper_budget_usd: f64,
    /// Model, providers and a digest of every prompt, schema and plan setting
    /// the run used, so a later review can be tied to what produced it.
    pub pipeline_version: String,
    /// Which verification stages ran, were skipped, or failed.
    pub verification: Verification,
    /// Plan calls asked a second time because the first answer looked
    /// degenerate.
    pub plausibility_retries: Vec<PlausibilityRetry>,
    /// Deterministic sanity checks the final record failed, including any
    /// verification stage that did not run.
    pub warnings: Vec<QualityWarning>,
    /// What settling the context node's answer kept and downgraded; `None`
    /// when the plan has no context call or it returned nothing.
    pub context: Option<ContextCounts>,
    /// The model's abstract against the deterministic extraction; `None`
    /// when the plan does not ask for the abstract.
    pub abstract_agreement: Option<AbstractAgreement>,
    /// What admitting the outline answer kept and dropped; `None` when the
    /// plan has no outline call or it returned nothing.
    pub outline_admission: Option<OutlineAdmission>,
}

impl ExtractRecord {
    /// Artifacts, no failed call, and every verification stage that was
    /// meant to run did.
    #[must_use]
    pub const fn succeeded(&self) -> bool {
        self.artifacts.is_some() && self.failures.is_empty() && self.verification.complete()
    }

    /// Artifacts exist but are not a clean success: a call failed or a
    /// verification stage was skipped. Show them, flagged.
    #[must_use]
    pub const fn degraded(&self) -> bool {
        self.artifacts.is_some() && !self.succeeded()
    }
}

/// A plan call asked again because its first answer failed a plausibility
/// gate that usually means a degenerate answer.
#[derive(Clone, Debug, Serialize)]
pub struct PlausibilityRetry {
    pub call: String,
    /// What the first answer failed.
    pub warnings: Vec<QualityWarning>,
    /// Whether the second answer was better and replaced the first.
    pub kept_retry: bool,
}

#[derive(Debug, Deserialize)]
struct RepairResponse {
    repairs: Vec<Repair>,
}

#[derive(Debug, Deserialize)]
struct Repair {
    id: String,
    action: RepairAction,
    quote: Option<String>,
    page: Option<u32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum RepairAction {
    ReplaceQuote,
    Withdraw,
}

/// Where a structured model call runs.
pub enum Backend<'a> {
    /// Metered `OpenRouter` chat completions.
    OpenRouter {
        client: reqwest::Client,
        ledger: &'a SpendLedger,
    },
    /// A plan harness: one structured call through the Codex or Claude CLI.
    Plan {
        analyzer: &'a LocalCliAnalyzer,
        provider: AnalysisProvider,
        directory: PathBuf,
    },
}

/// The model calls for one paper, with its own spend cap. Calls take `&self`
/// so independent calls can run concurrently.
struct Session<'a> {
    backend: Backend<'a>,
    model: &'a str,
    paper_budget_usd: f64,
    reasoning: ReasoningEffort,
    /// Providers to try in order, so a shared prefix can hit one cache.
    providers: Vec<String>,
    progress: Option<ProgressSink>,
    checkpoints: Option<PathBuf>,
    /// The neighbour dossier the context node reads.
    dossier: Dossier,
    state: Mutex<SessionState>,
}

#[derive(Default)]
struct SessionState {
    spent_usd: f64,
    calls: Vec<CallRecord>,
    reasoning: Vec<ReasoningTrace>,
    failures: Vec<Failure>,
    recovered: Vec<Failure>,
    budget_stopped: Option<String>,
    /// Every stage the budget kept from starting, in order.
    skipped: Vec<String>,
}

impl<'a> Session<'a> {
    fn new(
        backend: Backend<'a>,
        model: &'a str,
        paper_budget_usd: f64,
        reasoning: ReasoningEffort,
        providers: Vec<String>,
    ) -> Self {
        Self {
            backend,
            model,
            paper_budget_usd,
            reasoning,
            providers,
            progress: None,
            checkpoints: None,
            dossier: Dossier::default(),
            state: Mutex::new(SessionState::default()),
        }
    }

    fn with_dossier(mut self, dossier: Dossier) -> Self {
        self.dossier = dossier;
        self
    }

    fn with_progress(mut self, progress: Option<ProgressSink>) -> Self {
        self.progress = progress;
        self
    }

    fn with_checkpoints(mut self, directory: Option<PathBuf>) -> Self {
        self.checkpoints = directory;
        self
    }

    fn backend_label(&self) -> String {
        match &self.backend {
            Backend::OpenRouter { .. } => "openrouter".to_owned(),
            Backend::Plan { provider, .. } => format!("plan:{provider:?}"),
        }
    }

    fn state(&self) -> MutexGuard<'_, SessionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn into_state(self) -> SessionState {
        self.state
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// One call parsed as JSON; `None` after recording why there is no value.
    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        stage: &str,
        parts: &[ContentPart],
        schema: &str,
        max_tokens: u32,
    ) -> Option<T> {
        self.call_for(stage, None, parts, schema, max_tokens).await
    }

    /// A call whose failure belongs to `chunk`, so a later retry can recover it.
    async fn call_for<T: serde::de::DeserializeOwned>(
        &self,
        stage: &str,
        chunk: Option<&str>,
        parts: &[ContentPart],
        schema: &str,
        max_tokens: u32,
    ) -> Option<T> {
        self.call_with(
            stage,
            chunk,
            parts,
            schema,
            max_tokens,
            self.model,
            self.reasoning,
        )
        .await
    }

    /// Dispatch one request to the configured backend.
    async fn complete(&self, request: &ChatRequest<'_>) -> Result<openrouter::Completion> {
        match &self.backend {
            Backend::OpenRouter { client, ledger } => {
                openrouter::complete_with_progress(client, ledger, request, self.progress.as_ref())
                    .await
            }
            Backend::Plan {
                analyzer,
                provider,
                directory,
            } => Box::pin(analyzer.plan_completion(*provider, directory, request)).await,
        }
    }

    /// One call with an explicit model and effort, for a configured plan.
    #[allow(clippy::too_many_arguments)]
    async fn call_with<T: serde::de::DeserializeOwned>(
        &self,
        stage: &str,
        chunk: Option<&str>,
        parts: &[ContentPart],
        schema: &str,
        max_tokens: u32,
        model: &str,
        reasoning: ReasoningEffort,
    ) -> Option<T> {
        let checkpoint = match &self.checkpoints {
            Some(directory) => {
                let key = CallInputs {
                    backend: &self.backend_label(),
                    model,
                    reasoning,
                    max_tokens,
                    providers: &self.providers,
                    schema,
                    parts,
                }
                .key();
                if let Some(saved) = checkpoint::load(directory, &key).await
                    && let Ok(value) = serde_json::from_str(&saved.content)
                {
                    self.record_replay(&saved, max_tokens);
                    return Some(value);
                }
                Some((directory, key))
            }
            None => None,
        };
        if !self.within_budget(stage) {
            return None;
        }
        let schema: Value = match serde_json::from_str(schema) {
            Ok(schema) => schema,
            Err(error) => {
                self.fail(stage, chunk, format!("schema is not JSON: {error}"), None);
                return None;
            }
        };
        let request = ChatRequest {
            model,
            parts,
            schema: &schema,
            stage,
            max_tokens: Some(max_tokens),
            reasoning: Some(reasoning),
            provider_order: &self.providers,
        };
        let mut attempt = 1;
        loop {
            let completion = match self.complete(&request).await {
                Ok(completion) => completion,
                Err(error) => {
                    if attempt < CALL_ATTEMPTS && self.within_budget(stage) {
                        attempt += 1;
                        continue;
                    }
                    self.fail(stage, chunk, error.to_string(), None);
                    return None;
                }
            };
            let parsed = completion.parsed;
            self.record_call(stage, &parsed, completion.latency, max_tokens);
            let dropped = parsed.content.trim().is_empty()
                || matches!(parsed.finish_reason.as_deref(), Some("length" | "error"));
            if dropped {
                if attempt < CALL_ATTEMPTS && self.within_budget(stage) {
                    attempt += 1;
                    continue;
                }
                let reason = if parsed.finish_reason.as_deref() == Some("length") {
                    "output was cut off at the length limit"
                } else {
                    "the provider returned no complete answer"
                };
                self.fail(stage, chunk, reason.to_owned(), Some(&parsed.content));
                return None;
            }
            return match serde_json::from_str(&parsed.content) {
                Ok(value) => {
                    if let Some((directory, key)) = &checkpoint {
                        let saved = Checkpoint {
                            stage: stage.to_owned(),
                            content: parsed.content.clone(),
                            provider: parsed.provider.clone(),
                            prompt_tokens: parsed.prompt_tokens,
                            cached_tokens: parsed.cached_tokens,
                            completion_tokens: parsed.completion_tokens,
                            reasoning_tokens: parsed.reasoning_tokens,
                        };
                        checkpoint::save(directory, key, &saved).await;
                    }
                    Some(value)
                }
                Err(error) => {
                    self.fail(
                        stage,
                        chunk,
                        format!("output does not match the schema: {error}"),
                        Some(&parsed.content),
                    );
                    None
                }
            };
        }
    }

    /// Record a call answered from a checkpoint: its tokens, but no cost.
    fn record_replay(&self, saved: &Checkpoint, max_tokens: u32) {
        self.state().calls.push(CallRecord {
            stage: saved.stage.clone(),
            max_tokens,
            provider: saved.provider.clone(),
            finish_reason: Some("checkpoint".to_owned()),
            prompt_tokens: saved.prompt_tokens,
            cached_tokens: saved.cached_tokens,
            completion_tokens: saved.completion_tokens,
            reasoning_tokens: saved.reasoning_tokens,
            cost_usd: 0.0,
            cost_source: CostSource::Checkpoint,
            latency_s: 0.0,
        });
    }

    /// Whether another call may start; records why not when it may not.
    fn within_budget(&self, stage: &str) -> bool {
        let mut guard = self.state();
        if guard.spent_usd < self.paper_budget_usd {
            return true;
        }
        let reason = format!(
            "{stage} skipped: ${:.4} spent of the ${:.2} paper budget",
            guard.spent_usd, self.paper_budget_usd
        );
        guard.budget_stopped.get_or_insert(reason);
        if !guard.skipped.iter().any(|skipped| skipped == stage) {
            guard.skipped.push(stage.to_owned());
        }
        drop(guard);
        false
    }

    /// Whether the budget kept `stage` from starting.
    fn was_skipped(&self, stage: &str) -> bool {
        self.state().skipped.iter().any(|skipped| skipped == stage)
    }

    fn record_call(
        &self,
        stage: &str,
        parsed: &openrouter::ParsedCompletion,
        latency: Duration,
        max_tokens: u32,
    ) {
        let mut guard = self.state();
        guard.spent_usd += parsed.cost_usd;
        guard.calls.push(CallRecord {
            stage: stage.to_owned(),
            max_tokens,
            provider: parsed.provider.clone(),
            finish_reason: parsed.finish_reason.clone(),
            prompt_tokens: parsed.prompt_tokens,
            cached_tokens: parsed.cached_tokens,
            completion_tokens: parsed.completion_tokens,
            reasoning_tokens: parsed.reasoning_tokens,
            cost_usd: parsed.cost_usd,
            cost_source: parsed.cost_source,
            latency_s: latency.as_secs_f64(),
        });
        if let Some(text) = &parsed.reasoning {
            guard.reasoning.push(ReasoningTrace {
                stage: stage.to_owned(),
                text: text.clone(),
            });
        }
    }

    /// Move the failures of a chunk whose retry succeeded out of the failures.
    fn recover(&self, chunk: &str) {
        let mut guard = self.state();
        let (recovered, failures) = std::mem::take(&mut guard.failures)
            .into_iter()
            .partition(|failure| failure.chunk.as_deref() == Some(chunk));
        guard.failures = failures;
        guard.recovered.extend::<Vec<Failure>>(recovered);
    }

    fn fail(&self, stage: &str, chunk: Option<&str>, error: String, raw: Option<&str>) {
        self.state().failures.push(Failure {
            stage: stage.to_owned(),
            chunk: chunk.map(str::to_owned),
            error,
            raw: raw.map(|raw| raw.chars().take(RAW_PREVIEW_CHARS).collect()),
        });
    }
}

#[derive(Deserialize)]
struct ObjectsResponse {
    objects: Vec<Value>,
}

/// Extract one paper through `OpenRouter` and write its record to `options.output`.
pub async fn extract(options: &ExtractOptions, ledger: &SpendLedger) -> Result<ExtractRecord> {
    let backend = Backend::OpenRouter {
        client: openrouter::client(options.timeout)?,
        ledger,
    };
    extract_with(options, backend).await
}

/// Extract one paper with a chosen backend and write its record to `options.output`.
///
/// # Errors
/// Fails only when the options are invalid, the PDF cannot be turned into
/// page resources, or the record cannot be written. Model failures are
/// recorded in the returned record instead.
#[allow(clippy::too_many_lines)]
pub async fn extract_with(options: &ExtractOptions, backend: Backend<'_>) -> Result<ExtractRecord> {
    if !(1..=2).contains(&options.passes) {
        return Err(Error::InvalidRequest(format!(
            "passes must be 1 or 2, not {}",
            options.passes
        )));
    }
    let started = Instant::now();
    let started_at = Utc::now();
    let resources = resources::build(
        &PdfExtractor::default(),
        &options.pdf,
        &options.work_directory,
        options.dpi,
    )
    .await?;
    let source = SourceText::new(&resources.paper.pages);
    let session = Session::new(
        backend,
        &options.model,
        options.paper_budget_usd,
        options.reasoning,
        options.providers.clone(),
    )
    .with_progress(options.progress.clone())
    .with_checkpoints(options.checkpoints.clone())
    .with_dossier(options.dossier.clone());

    let mut plan = options.plan.clone().unwrap_or_else(|| {
        let mut plan = default_pipeline(options.core_mode, options.features);
        if options.passes == 1 {
            plan.verify.self_check = SelfCheckMode::None;
        }
        plan
    });
    // A plan that names no model tier runs on the requested model.
    plan.models
        .cheap
        .get_or_insert_with(|| options.model.clone());
    if let Some(judge) = &options.judgment_model {
        plan.models.strong.get_or_insert_with(|| judge.clone());
    }
    let model_label = match &session.backend {
        Backend::OpenRouter { .. } => options.model.clone(),
        Backend::Plan { .. } => session.backend_label(),
    };
    let version = pipeline_version(&PipelineInputs {
        model: &model_label,
        judgment_model: options.judgment_model.as_deref(),
        providers: &options.providers,
        texts: &pipeline_texts(&plan, options.reasoning),
    });
    let PlanRun {
        draft: core,
        chunks: object_chunks,
        merge: object_merge,
        retries: plausibility_retries,
        warnings: structure_warnings,
        outline_admission,
    } = run_plan_from(
        &session,
        &resources,
        &plan,
        options.object_pages,
        options.seed.as_ref(),
    )
    .await;
    let pass1_check = core.as_ref().map(|draft| check(&source, draft));

    let mut draft = core.clone();
    let self_check_enabled = plan.verify.self_check == SelfCheckMode::Full;
    let repair_model = plan.verify.repair == RepairMode::Model;
    let hide_objects = plan.calls.iter().any(|call| !object_kinds(call).is_empty());
    let schema = plan_schema(&plan);
    let judge = options.judgment_model.as_deref().unwrap_or(&options.model);
    // The self-check reads the paper as the plan calls did, so their cached
    // prefix serves it; page images are left out, because it checks text.
    let text = if plan.input.format == InputFormat::Raw && !plan.input.images {
        rendered_parts(&resources, &plan.input, None).await?
    } else {
        text_parts(&resources)
    };
    let check_pass = match draft.as_mut() {
        Some(current) if self_check_enabled => {
            let view = CheckView {
                text: &text,
                source: &source,
                hide_objects,
                schema: &schema,
                model: judge,
            };
            self_check(current, &view, &session).await?
        }
        None if self_check_enabled => SelfCheck {
            status: StageStatus::NotNeeded,
            ..SelfCheck::default()
        },
        Some(_) | None => SelfCheck::default(),
    };
    let (admission, repair_status) = match draft.as_mut() {
        Some(current) => admit(current, &source, &resources, &session, repair_model).await,
        None => (Vec::new(), StageStatus::NotNeeded),
    };
    let verification = Verification {
        self_check: check_pass.status,
        admission: if draft.is_some() {
            StageStatus::Ran
        } else {
            StageStatus::NotNeeded
        },
        repair: repair_status,
    };
    let mut warnings = verification.warnings();
    warnings.extend(structure_warnings);
    // The context's quotes have been admitted; check its dossier ids and
    // move claims whose support failed to the background class.
    let context_counts = draft
        .as_mut()
        .and_then(|current| context::settle(current, &options.dossier));
    if let Some(counts) = &context_counts {
        warnings.extend(context_warning(counts));
    }
    let fields = plan_fields(&plan);
    let abstract_agreement =
        draft
            .as_ref()
            .filter(|_| fields.contains("abstract"))
            .map(|current| {
                crate::abstracts::agreement(
                    current.pointer("/abstract/text").and_then(Value::as_str),
                    &crate::abstracts::extract(&resources.paper),
                )
            });
    if let Some(agreement) = abstract_agreement
        .as_ref()
        .filter(|agreement| agreement.disagrees())
    {
        warnings.push(QualityWarning {
            kind: QualityWarningKind::AbstractDisagreement,
            field: "abstract".to_owned(),
            message: format!(
                "The model's abstract and the deterministic extraction share little text (token F1 {:.2}); one of them is wrong.",
                agreement.token_f1.unwrap_or_default()
            ),
        });
    }
    if let Some(current) = draft.as_mut() {
        // The self-check may only flag structure, but settle again so the
        // stored outline and units are consistent whatever it changed.
        warnings.extend(structure::settle_draft(current, &resources.paper.pages));
    }
    if let Some(current) = &draft {
        warnings.extend(plausibility::check(
            current,
            &fields,
            &resources.paper.pages,
        ));
    }
    let mut admission_counts = BTreeMap::new();
    for outcome in &admission {
        let key = serde_json::to_value(outcome.status)?
            .as_str()
            .unwrap_or_default()
            .to_owned();
        *admission_counts.entry(key).or_insert(0) += 1;
    }

    let session = session.into_state();
    warnings.extend(call_warnings(&plan, &session.failures, &session.skipped));
    let reasoning_trace = write_reasoning_traces(&options.output, &session.reasoning).await?;
    let totals = Totals {
        calls: session.calls.len(),
        prompt_tokens: session.calls.iter().map(|call| call.prompt_tokens).sum(),
        cached_tokens: session.calls.iter().map(|call| call.cached_tokens).sum(),
        completion_tokens: session
            .calls
            .iter()
            .map(|call| call.completion_tokens)
            .sum(),
        cost_usd: session.spent_usd,
        model_latency_s: session.calls.iter().map(|call| call.latency_s).sum(),
        wall_s: started.elapsed().as_secs_f64(),
    };
    let record = ExtractRecord {
        record_version: RECORD_VERSION,
        started_at,
        pdf: options.pdf.clone(),
        model: options.model.clone(),
        passes_requested: options.passes,
        features: options.features.label(),
        core_mode: options.plan.as_ref().map_or_else(
            || options.core_mode.label().to_owned(),
            |_| "plan".to_owned(),
        ),
        reasoning: options.reasoning.label().to_owned(),
        dpi: resources.dpi,
        pages: resources.paper.pages.len(),
        calls: session.calls,
        totals,
        budget_stopped: session.budget_stopped,
        failures: session.failures,
        recovered_failures: session.recovered,
        object_chunks,
        object_merge,
        reasoning_trace,
        pass1: core,
        pass1_check,
        corrections: check_pass.corrections,
        correction_outcomes: check_pass.outcomes,
        pass2_check: check_pass.counts,
        admission,
        admission_counts,
        artifacts: draft,
        judgment_model: options.judgment_model.clone(),
        providers: options.providers.clone(),
        paper_budget_usd: options.paper_budget_usd,
        pipeline_version: version,
        verification,
        plausibility_retries,
        warnings,
        context: context_counts,
        abstract_agreement,
        outline_admission,
    };
    write_record(&options.output, &record).await?;
    Ok(record)
}

/// One warning per field that a failed or budget-skipped plan call was
/// meant to fill, so a record with a missing outline or context does not
/// read as clean. Verification stages report through [`Verification`], and a
/// failed plausibility retry leaves the first answer standing, so neither is
/// counted here.
fn call_warnings(
    plan: &RunConfig,
    failures: &[Failure],
    skipped: &[String],
) -> Vec<QualityWarning> {
    let mut warnings = Vec::new();
    for call in &plan.calls {
        let objects = !object_kinds(call).is_empty();
        let owns = |stage: &str| stage == call.name || (objects && stage == "extract.objects");
        let failure = failures.iter().find(|failure| owns(&failure.stage));
        let (kind, why) = if let Some(failure) = failure {
            (
                QualityWarningKind::CallFailed,
                format!("failed ({})", failure.error),
            )
        } else if skipped.iter().any(|stage| owns(stage)) {
            (
                QualityWarningKind::CallSkipped,
                "was not run because the paper budget was spent".to_owned(),
            )
        } else {
            continue;
        };
        for field in &call.fields {
            warnings.push(QualityWarning {
                kind,
                field: field.clone(),
                message: format!(
                    "The `{}` model call {why}, so `{field}` is missing or incomplete.",
                    call.name
                ),
            });
        }
    }
    warnings
}

/// A warning when settling the context moved claims to the background class.
fn context_warning(counts: &ContextCounts) -> Option<QualityWarning> {
    let downgraded = counts.downgraded_quote_not_found + counts.downgraded_unknown_work;
    (downgraded > 0).then(|| QualityWarning {
        kind: QualityWarningKind::ContextClaimsDowngraded,
        field: context::FIELD.to_owned(),
        message: format!(
            "{downgraded} context claim(s) are shown as unverified background: {} quoted the paper but no quote was found, {} cited a work not in the dossier.",
            counts.downgraded_quote_not_found, counts.downgraded_unknown_work
        ),
    })
}

/// Write one JSON line per call's reasoning beside the result, for later reading.
async fn write_reasoning_traces(
    output: &Path,
    traces: &[ReasoningTrace],
) -> Result<Option<String>> {
    if traces.is_empty() {
        return Ok(None);
    }
    let path = output.with_extension("reasoning.jsonl");
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| Error::io(parent, error))?;
    }
    let mut text = String::new();
    for trace in traces {
        text.push_str(&serde_json::to_string(trace)?);
        text.push('\n');
    }
    tokio::fs::write(&path, text)
        .await
        .map_err(|error| Error::io(&path, error))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

async fn write_record(output: &Path, record: &ExtractRecord) -> Result<()> {
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| Error::io(parent, error))?;
    }
    write_atomic(output, &serde_json::to_vec_pretty(record)?).await
}

#[derive(Default)]
struct SelfCheck {
    corrections: Vec<Correction>,
    outcomes: Vec<CorrectionOutcome>,
    counts: Option<CheckCounts>,
    status: StageStatus,
}

/// What the self-check reads and which model answers it.
struct CheckView<'a> {
    text: &'a [ContentPart],
    source: &'a SourceText<'a>,
    hide_objects: bool,
    schema: &'a Value,
    model: &'a str,
}

/// The stage name of the self-check call.
const CHECK_STAGE: &str = "extract.pass2";

/// Pass 2: the model may only correct or flag the draft.
async fn self_check(
    draft: &mut Value,
    check_view: &CheckView<'_>,
    session: &Session<'_>,
) -> Result<SelfCheck> {
    let CheckView {
        text,
        source,
        hide_objects,
        schema,
        model,
    } = *check_view;
    // Objects are verified against the page images elsewhere; the text-only
    // self-check spends nothing on them.
    let mut view = draft.clone();
    if let Some(fields) = view.as_object_mut() {
        if hide_objects {
            fields.remove("objects");
        }
        // The context is judgment, not extraction, and is checked against
        // the dossier and quote admission instead.
        fields.remove(context::FIELD);
    }
    // The paper comes first, after the same preamble the plan calls use, so
    // a provider's prefix cache can serve the paper bytes; the draft, which
    // differs on every run, comes last.
    let mut parts = vec![ContentPart::Text(FIELDS_PROMPT.to_owned())];
    parts.extend(text.iter().cloned());
    parts.extend([
        ContentPart::Text(CHECK_PROMPT.to_owned()),
        ContentPart::Text(EXTRACTION_RULES.to_owned()),
        ContentPart::Text(format!(
            "Draft:\n```json\n{}\n```",
            serde_json::to_string(&view)?
        )),
    ]);
    let Some(response) = session
        .call_with::<CheckResponse>(
            CHECK_STAGE,
            None,
            &parts,
            CHECK_SCHEMA,
            CHECK_MAX_TOKENS,
            model,
            session.reasoning,
        )
        .await
    else {
        let status = if session.was_skipped(CHECK_STAGE) {
            StageStatus::SkippedBudget
        } else {
            StageStatus::Failed
        };
        return Ok(SelfCheck {
            status,
            ..SelfCheck::default()
        });
    };
    // The outline and the grouping are settled deterministically; patches to
    // them are recorded as flags.
    let mut guarded = structure::guard_corrections(&response.corrections, draft);
    for correction in &mut guarded {
        let path = correction.path.as_str();
        if path == "/context" || path.starts_with("/context/") {
            correction.action = corrections::Action::Flag;
            correction.value_json = None;
        }
    }
    let outcomes = corrections::apply_with_schema(draft, &guarded, source, Some(schema));
    Ok(SelfCheck {
        corrections: guarded,
        outcomes,
        counts: Some(check(source, draft)),
        status: StageStatus::Ran,
    })
}

/// Whether a config field name is one a call can fill.
#[must_use]
pub fn is_unit(name: &str) -> bool {
    unit_schema(name).is_some()
}

/// Whether a config field name is one of the nine core fields.
#[must_use]
fn is_core_field(name: &str) -> bool {
    super::core_fields::CORE_FIELDS
        .iter()
        .any(|field| field.name == name)
}

/// The core ceiling for a paper, scaled by length: about three thousand tokens
/// per page for the record and its reasoning, plus a fixed overhead, never
/// below the fixed floor that ordinary papers need and never above the
/// provider limit.
#[must_use]
fn core_max_tokens(page_count: usize) -> u32 {
    let pages = u32::try_from(page_count).unwrap_or(u32::MAX);
    pages
        .saturating_mul(CORE_TOKENS_PER_PAGE)
        .saturating_add(CORE_TOKEN_OVERHEAD)
        .clamp(CORE_TOKEN_FLOOR, CORE_TOKEN_CEILING)
}

/// The output ceiling for a plan call: explicit, else by the fields it carries.
fn plan_max_tokens(call: &super::config::Call, page_count: usize) -> u32 {
    call.max_tokens.unwrap_or_else(|| {
        if call.fields.iter().any(|field| is_core_field(field)) {
            core_max_tokens(page_count)
        } else {
            FEATURE_MAX_TOKENS
        }
    })
}

fn unit_schema(name: &str) -> Option<&'static str> {
    Some(match name {
        "identity" => IDENTITY_SCHEMA,
        "type" => TYPE_SCHEMA,
        "abstract" => ABSTRACT_SCHEMA,
        "card" => CARD_SCHEMA,
        "question" => QUESTION_SCHEMA,
        "outline" => OUTLINE_SCHEMA,
        "sections" => SECTIONS_SCHEMA,
        "references" => REFERENCES_SCHEMA,
        "citations" => CITATIONS_SCHEMA,
        "relations" => RELATIONS_SCHEMA,
        "objects" | "figures" | "tables" | "algorithms" | "equations" => OBJECTS_SCHEMA,
        "supercut" => SUPERCUT_SCHEMA,
        "analysis" => ANALYSIS_SCHEMA,
        "glossary" => GLOSSARY_SCHEMA,
        "context" => CONTEXT_SCHEMA,
        _ => return None,
    })
}

/// How the logical units are asked for: as ranges of a usable outline, or
/// as page spans when the paper has no usable outline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SectionsMode {
    Outline,
    Pages,
}

fn unit_instruction(name: &str, main_pages: usize, mode: SectionsMode) -> String {
    let instruction = CORE_FIELDS
        .iter()
        .find(|field| field.name == name)
        .map_or_else(
            || match name {
                "objects" => "Return the `objects` field.",
                "figures" => "Return the `objects` field, figures only.",
                "tables" => "Return the `objects` field, tables only.",
                "algorithms" => "Return the `objects` field, algorithms only.",
                "equations" => "Return the `objects` field, equations only.",
                "supercut" => "Return the `supercut` field: the argument as ordered source and connector segments.",
                "analysis" => "Return the `analysis` fields: claims, method, key numbers, limitations, open questions, headline results, and the read signal.",
                "glossary" => "Return the `notation` and `glossary` fields.",
                "context" => CONTEXT_PROMPT,
                _ => "",
            },
            |field| field.instruction,
        );
    instruction
        .replace("{{sections}}", &sections_guidance(main_pages, mode))
        .replace("{{outline}}", OUTLINE_PROMPT)
}

/// The union schema for the fields one call asks for. Logical units drawn
/// from an outline are asked for as ranges only.
fn call_schema(call: &super::config::Call, mode: SectionsMode) -> Value {
    let mut schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": [],
        "properties": {}
    });
    for field in &call.fields {
        let text = match (field.as_str(), mode) {
            ("sections", SectionsMode::Outline) => Some(SECTIONS_GROUPED_SCHEMA),
            _ => unit_schema(field),
        };
        if let Some(text) = text {
            merge_properties(&mut schema, text);
        }
    }
    schema
}

/// The union schema for every field a plan asks for.
fn plan_schema(plan: &RunConfig) -> Value {
    let mut schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": [],
        "properties": {}
    });
    for call in &plan.calls {
        for field in &call.fields {
            if let Some(text) = unit_schema(field) {
                merge_properties(&mut schema, text);
            }
        }
    }
    schema
}

/// Every field a plan asks for.
fn plan_fields(plan: &RunConfig) -> BTreeSet<String> {
    plan.calls
        .iter()
        .flat_map(|call| call.fields.iter().cloned())
        .collect()
}

/// Every text that shapes what the model is asked, in a stable order, for
/// the pipeline version: prompts, per-field instructions and schemas, the
/// calls, and the verification settings.
fn pipeline_texts(plan: &RunConfig, reasoning: ReasoningEffort) -> Vec<String> {
    let mut texts = vec![
        FIELDS_PROMPT.to_owned(),
        sections_guidance(1, SectionsMode::Outline),
        sections_guidance(1, SectionsMode::Pages),
        EXTRACTION_RULES.to_owned(),
        OUTLINE_PROMPT.to_owned(),
        SECTIONS_GROUPED_SCHEMA.to_owned(),
        title_hint("{title}"),
        format!("{:?}", plan.input),
        format!("{:?}", plan.models),
        format!("{:?}", plan.verify),
        reasoning.label().to_owned(),
    ];
    for call in &plan.calls {
        texts.push(format!("{call:?}"));
        if !object_kinds(call).is_empty() {
            texts.push(OBJECTS_PROMPT.to_owned());
        }
        for field in &call.fields {
            texts.push(unit_instruction(field, 1, SectionsMode::Pages));
            texts.push(unit_schema(field).unwrap_or_default().to_owned());
        }
    }
    if plan.verify.self_check == SelfCheckMode::Full {
        texts.extend([CHECK_PROMPT.to_owned(), CHECK_SCHEMA.to_owned()]);
    }
    if plan.verify.repair == RepairMode::Model {
        texts.extend([REPAIR_PROMPT.to_owned(), REPAIR_SCHEMA.to_owned()]);
    }
    texts
}

/// What running a plan produced.
struct PlanRun {
    draft: Option<Value>,
    chunks: Vec<ChunkRecord>,
    merge: Option<MergeStats>,
    retries: Vec<PlausibilityRetry>,
    /// What settling the outline and the grouping repaired.
    warnings: Vec<QualityWarning>,
    /// What admitting the kept outline answer dropped.
    outline_admission: Option<OutlineAdmission>,
}

/// Run the plan from an empty draft.
#[cfg(test)]
async fn run_plan(
    session: &Session<'_>,
    resources: &PageResources,
    plan: &RunConfig,
    object_pages: usize,
) -> PlanRun {
    run_plan_from(session, resources, plan, object_pages, None).await
}

/// Run the configured calls in dependency order, independent calls together,
/// over a draft that starts with the fields of `seed`. A call whose answer
/// fails a degenerate-answer gate is asked once more, told what looked wrong,
/// and the better answer is kept.
async fn run_plan_from(
    session: &Session<'_>,
    resources: &PageResources,
    plan: &RunConfig,
    object_pages: usize,
    seed: Option<&Value>,
) -> PlanRun {
    let dependencies = plan.dependencies();
    let mut completed = BTreeSet::new();
    let mut draft = seed.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut chunks = Vec::new();
    let mut merge = None;
    let mut retries = Vec::new();
    let mut warnings = Vec::new();
    let mut outline_admission = None;
    while completed.len() < plan.calls.len() {
        let ready: Vec<&Call> = plan
            .calls
            .iter()
            .filter(|call| {
                !completed.contains(call.name.as_str())
                    && dependencies
                        .get(call.name.as_str())
                        .is_none_or(|deps| deps.iter().all(|dep| completed.contains(*dep)))
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for batch in ready.chunks(PLAN_CONCURRENCY) {
            let results = futures_util::future::join_all(batch.iter().map(|call| {
                let draft = draft.clone();
                plan_call(session, resources, plan, call, object_pages, draft, None)
            }))
            .await;
            for (call, mut result) in batch.iter().zip(results) {
                let retry = retry_if_degenerate(
                    session,
                    resources,
                    plan,
                    call,
                    object_pages,
                    &draft,
                    &mut result,
                )
                .await;
                if let Some(retry) = retry {
                    retries.push(retry);
                }
                completed.insert(result.name);
                warnings.extend(result.warnings);
                if result.outline.is_some() {
                    outline_admission = result.outline;
                }
                if let Some(value) = result.value {
                    merge_fields(&mut draft, &value);
                }
                chunks.extend(result.chunks);
                if result.merge.is_some() {
                    merge = result.merge;
                }
            }
        }
    }
    let draft = (!draft.is_empty()).then_some(Value::Object(draft));
    PlanRun {
        draft,
        chunks,
        merge,
        retries,
        warnings,
        outline_admission,
    }
}

/// Ask `call` once more when its answer fails a degenerate-answer gate, and
/// keep the retry only when it fails fewer gates. A failed retry is not a
/// run failure: the first answer stands.
async fn retry_if_degenerate(
    session: &Session<'_>,
    resources: &PageResources,
    plan: &RunConfig,
    call: &Call,
    object_pages: usize,
    draft: &serde_json::Map<String, Value>,
    result: &mut PlanCallResult,
) -> Option<PlausibilityRetry> {
    let fields = call.fields.iter().cloned().collect::<BTreeSet<_>>();
    let pages = &resources.paper.pages;
    let warnings = plausibility::degenerate(result.value.as_ref()?, &fields, pages);
    if warnings.is_empty() {
        return None;
    }
    let note = retry_note(&warnings);
    let retry = plan_call(
        session,
        resources,
        plan,
        call,
        object_pages,
        draft.clone(),
        Some(&note),
    )
    .await;
    session.recover(&retry_stage(call));
    let kept_retry = retry.value.as_ref().is_some_and(|value| {
        plausibility::degenerate(value, &fields, pages).len() < warnings.len()
    });
    if kept_retry {
        result.value = retry.value;
        result.warnings = retry.warnings;
        result.outline = retry.outline;
    }
    Some(PlausibilityRetry {
        call: call.name.clone(),
        warnings,
        kept_retry,
    })
}

/// The stage, and failure tag, of a call's plausibility retry.
fn retry_stage(call: &Call) -> String {
    format!("{}.retry", call.name)
}

/// What a retried call is told about its first answer.
fn retry_note(warnings: &[QualityWarning]) -> String {
    let problems = warnings
        .iter()
        .map(|warning| format!("- {}", warning.message))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "An earlier answer to this same request was checked against the page text and looked incomplete:\n{problems}\n\
         Answer the whole request again from the paper. These checks are rough, so if the paper really is shaped this way, say so through your answer rather than inventing structure; \
         but usually it means part of the paper was skipped."
    )
}

/// One plan call's merged fragment and bookkeeping.
struct PlanCallResult {
    name: String,
    value: Option<Value>,
    chunks: Vec<ChunkRecord>,
    merge: Option<MergeStats>,
    /// What settling this answer's outline or grouping repaired.
    warnings: Vec<QualityWarning>,
    /// What admitting this answer's outline dropped, when it had one.
    outline: Option<OutlineAdmission>,
}

impl PlanCallResult {
    fn failed(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            value: None,
            chunks: Vec::new(),
            merge: None,
            warnings: Vec::new(),
            outline: None,
        }
    }
}

/// The object kinds a call asks for; empty when it is not an object call.
fn object_kinds(call: &Call) -> Vec<&'static str> {
    if call.fields.iter().any(|field| field == "objects") {
        return vec!["figure", "table", "algorithm", "equation"];
    }
    call.fields
        .iter()
        .filter_map(|field| match field.as_str() {
            "figures" => Some("figure"),
            "tables" => Some("table"),
            "algorithms" => Some("algorithm"),
            "equations" => Some("equation"),
            _ => None,
        })
        .collect()
}

/// One plan call: the chunked object pass, or one text call over the paper.
#[allow(clippy::too_many_lines)]
async fn plan_call(
    session: &Session<'_>,
    resources: &PageResources,
    plan: &RunConfig,
    call: &Call,
    object_pages: usize,
    draft: serde_json::Map<String, Value>,
    retry_note: Option<&str>,
) -> PlanCallResult {
    let kinds = object_kinds(call);
    if !kinds.is_empty() {
        let page_parts = match page_parts(resources).await {
            Ok(parts) => parts,
            Err(error) => {
                session.fail(&call.name, None, error.to_string(), None);
                return PlanCallResult::failed(&call.name);
            }
        };
        let (inventory, merge, chunks) =
            object_pass(session, resources, &page_parts, &kinds, object_pages).await;
        return PlanCallResult {
            name: call.name.clone(),
            value: Some(serde_json::json!({"objects": inventory})),
            chunks,
            merge: Some(merge),
            warnings: Vec::new(),
            outline: None,
        };
    }
    let pages = &resources.paper.pages;
    // Logical units are grouped from the outline when an earlier call left
    // a usable one in the draft.
    let grouping_outline = call
        .fields
        .iter()
        .any(|field| field == "sections")
        .then(|| structure::usable_outline(draft.get("outline"), pages))
        .flatten();
    let mode = if grouping_outline.is_some() {
        SectionsMode::Outline
    } else {
        SectionsMode::Pages
    };
    let schema = call_schema(call, mode);
    let Ok(schema) = serde_json::to_string(&schema) else {
        return PlanCallResult::failed(&call.name);
    };
    let main_pages = grouping_outline.as_ref().map_or_else(
        || plausibility::main_text_pages(pages),
        |entries| outline::body_pages(entries, pages.len()),
    );
    let instruction = call
        .fields
        .iter()
        .map(|field| unit_instruction(field, main_pages, mode))
        .collect::<Vec<_>>()
        .join("\n");
    let mut parts = vec![ContentPart::Text(FIELDS_PROMPT.to_owned())];
    match rendered_parts(resources, &plan.input, scope_pages(call.scope.as_deref())).await {
        Ok(mut paper) => parts.append(&mut paper),
        Err(error) => {
            session.fail(&call.name, None, error.to_string(), None);
            return PlanCallResult::failed(&call.name);
        }
    }
    if call.fields.iter().any(|field| field == "identity")
        && let Some(title) = likely_title(resources)
    {
        parts.push(ContentPart::Text(title_hint(&title)));
    }
    if call.include_draft
        && let Some(current) = draft_subset(&draft, &call.fields)
    {
        parts.push(ContentPart::Text(format!(
            "The current draft for these fields is:\n{current}\nMerge and adjust this draft to the target range; do not start over."
        )));
    }
    if call.fields.iter().any(|field| field == "outline") {
        let candidates = outline::candidates(pages, &resources.paper.layout);
        parts.push(ContentPart::Text(outline::render_candidates(&candidates)));
    }
    if let Some(entries) = &grouping_outline {
        parts.push(ContentPart::Text(outline::render_outline(entries)));
    }
    let judgment = call.fields.iter().all(|field| field == context::FIELD);
    if call.fields.iter().any(|field| field == context::FIELD) {
        parts.push(ContentPart::Text(context::dates(
            &draft,
            &session.dossier,
            resources.paper.metadata.year,
            Utc::now().date_naive(),
        )));
        if let Some(brief) = context::core_brief(&draft) {
            parts.push(ContentPart::Text(brief));
        }
        parts.push(ContentPart::Text(dossier::render(&session.dossier)));
    }
    if !judgment {
        parts.push(ContentPart::Text(EXTRACTION_RULES.to_owned()));
    }
    parts.push(ContentPart::Text(instruction));
    if let Some(note) = retry_note {
        parts.push(ContentPart::Text(note.to_owned()));
    }
    let model = plan.model_for(call);
    let max_tokens = plan_max_tokens(call, resources.paper.pages.len());
    let stage = retry_note.map_or_else(|| call.name.clone(), |_| retry_stage(call));
    let mut value = session
        .call_with::<Value>(
            &stage,
            retry_note.map(|_| stage.as_str()),
            &parts,
            &schema,
            max_tokens,
            &model,
            call.effort.reasoning(),
        )
        .await;
    let settled = value
        .as_mut()
        .map(|value| structure::settle_fragment(value, &draft, pages))
        .unwrap_or_default();
    PlanCallResult {
        name: call.name.clone(),
        value,
        chunks: Vec::new(),
        merge: None,
        warnings: settled.warnings,
        outline: settled.outline,
    }
}

/// The reader's default pipeline: one combined core call, the outline call
/// beside it, the logical-units call after the outline, and any opted-in
/// features, over the raw page text the experiments used.
#[must_use]
pub fn default_pipeline(core_mode: CoreMode, features: Features) -> RunConfig {
    let call = |name: &str, fields: Vec<String>, requires: Vec<String>| Call {
        name: name.to_owned(),
        fields,
        effort: Effort::Low,
        model: None,
        max_tokens: None,
        include_draft: false,
        scope: None,
        requires,
    };
    let mut calls = match core_mode {
        // One call for every field but the structure, and the outline call
        // beside it; the logical units are grouped once the outline is in.
        CoreMode::Combined => vec![
            call(
                "core",
                CORE_FIELDS
                    .iter()
                    .map(|field| field.name)
                    .filter(|name| !matches!(*name, "outline" | "sections"))
                    .map(str::to_owned)
                    .collect(),
                Vec::new(),
            ),
            call("outline", vec!["outline".to_owned()], Vec::new()),
            call(
                "sections",
                vec!["sections".to_owned()],
                vec!["outline".to_owned()],
            ),
        ],
        CoreMode::Fanout => {
            let mut calls = Vec::new();
            let mut requires = Vec::new();
            for field in CORE_FIELDS {
                calls.push(Call {
                    name: field.name.to_owned(),
                    fields: vec![field.name.to_owned()],
                    effort: Effort::Low,
                    model: None,
                    max_tokens: None,
                    include_draft: false,
                    scope: field.page_limit.map(|limit| format!("first{limit}")),
                    requires: requires.clone(),
                });
                requires = vec![field.name.to_owned()];
            }
            calls
        }
    };
    let core_names: Vec<String> = calls.iter().map(|call| call.name.clone()).collect();
    let feature = |name: &str, fields: Vec<String>| Call {
        name: name.to_owned(),
        fields,
        effort: Effort::Low,
        model: None,
        max_tokens: None,
        include_draft: false,
        scope: None,
        requires: core_names.clone(),
    };
    if features.any_objects() {
        let fields = features
            .object_kinds()
            .into_iter()
            .map(|kind| format!("{kind}s"))
            .collect();
        calls.push(feature("objects", fields));
    }
    if features.supercut {
        calls.push(feature("supercut", vec!["supercut".to_owned()]));
    }
    if features.analysis {
        calls.push(feature("analysis", vec!["analysis".to_owned()]));
    }
    if features.glossary {
        calls.push(feature("glossary", vec!["glossary".to_owned()]));
    }
    if features.context {
        calls.push(context_call(&calls));
    }
    RunConfig {
        input: Input::default(),
        calls,
        verify: Verify::default(),
        models: Models::default(),
    }
}

/// The context node: judgment work, so it asks for the strong tier at high
/// effort, and it waits only for the calls that write what it reads (the
/// identity, thesis, position, relations and references), so it can run
/// beside the logical units.
fn context_call(calls: &[Call]) -> Call {
    const READS: [&str; 6] = [
        "identity",
        "type",
        "card",
        "question",
        "relations",
        "references",
    ];
    Call {
        name: context::FIELD.to_owned(),
        fields: vec![context::FIELD.to_owned()],
        effort: Effort::High,
        model: Some("strong".to_owned()),
        max_tokens: Some(CONTEXT_MAX_TOKENS),
        include_draft: false,
        scope: None,
        requires: calls
            .iter()
            .filter(|call| {
                call.fields
                    .iter()
                    .any(|field| READS.contains(&field.as_str()))
            })
            .map(|call| call.name.clone())
            .collect(),
    }
}

/// The context node alone: what a context refresh runs.
///
/// It runs over a draft seeded with an earlier run's core fields. There is no
/// self-check, because the context is judgment rather than extraction; its
/// quotes are still admitted and repaired.
#[must_use]
pub fn context_pipeline() -> RunConfig {
    RunConfig {
        input: Input::default(),
        calls: vec![context_call(&[])],
        verify: Verify {
            self_check: SelfCheckMode::None,
            repair: RepairMode::Model,
        },
        models: Models::default(),
    }
}

/// The reader's default pipeline: the combined core plus opted-in features.
#[must_use]
pub fn core_pipeline(features: Features) -> RunConfig {
    default_pipeline(CoreMode::Combined, features)
}

/// The paper as the model sees it: raw page-marked text or markdown, first
/// pages only when scoped, page images optional, with a metadata block first.
async fn rendered_parts(
    resources: &PageResources,
    input: &Input,
    scope: Option<usize>,
) -> Result<Vec<ContentPart>> {
    let limit = scope.unwrap_or(usize::MAX);
    let mut parts = Vec::new();
    if input.priors {
        parts.push(ContentPart::Text(front_matter(resources)));
    }
    match input.format {
        InputFormat::Raw => {
            for (index, page) in resources.paper.pages.iter().enumerate() {
                if index >= limit {
                    break;
                }
                parts.push(ContentPart::Text(format!(
                    "<<page {}>>\n{}",
                    page.number,
                    page.text.trim()
                )));
                if input.images {
                    let image = &resources.images[index];
                    let bytes = tokio::fs::read(image)
                        .await
                        .map_err(|error| Error::io(image, error))?;
                    parts.push(ContentPart::Png(bytes));
                }
            }
        }
        InputFormat::Markdown => {
            let mut paper = resources.paper.clone();
            if let Some(limit) = scope {
                paper.pages.truncate(limit);
            }
            parts.push(ContentPart::Text(crate::markdown::render_source(&paper)));
        }
    }
    Ok(parts)
}

/// A short deterministic front-matter block, when the PDF metadata has any.
fn front_matter(resources: &PageResources) -> String {
    use std::fmt::Write as _;
    let metadata = &resources.paper.metadata;
    let mut text =
        String::from("Deterministic front matter from the PDF (may be incomplete or wrong):");
    if !metadata.title.is_empty() {
        let _ = write!(text, "\n- title: {}", metadata.title);
    }
    if !metadata.authors.is_empty() {
        let _ = write!(text, "\n- authors: {}", metadata.authors.join(", "));
    }
    if let Some(year) = metadata.year {
        let _ = write!(text, "\n- year: {year}");
    }
    text.push_str("\nEnd of front matter.\n");
    text
}

/// Merge a feature answer into the draft. Headline results and the read
/// signal belong under `card`.
fn merge_fields(draft: &mut serde_json::Map<String, Value>, fields: &Value) {
    let Some(fields) = fields.as_object() else {
        return;
    };
    for (key, value) in fields {
        if matches!(key.as_str(), "headline_results" | "read_signal") {
            if let Some(card) = draft.get_mut("card").and_then(Value::as_object_mut) {
                card.insert(key.clone(), value.clone());
            }
        } else {
            draft.insert(key.clone(), value.clone());
        }
    }
}

/// Add the properties and required keys of `extra` to `base`.
fn merge_properties(base: &mut Value, extra: &str) {
    let Ok(extra) = serde_json::from_str::<Value>(extra) else {
        return;
    };
    let Some(extra_properties) = extra.get("properties").and_then(Value::as_object) else {
        return;
    };
    if let Some(base_properties) = base.get_mut("properties").and_then(Value::as_object_mut) {
        for (key, value) in extra_properties {
            base_properties.insert(key.clone(), value.clone());
        }
    }
    let extra_required = extra
        .get("required")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(base_required) = base.get_mut("required").and_then(Value::as_array_mut) {
        for key in extra_required {
            if !base_required.contains(&key) {
                base_required.push(key);
            }
        }
    }
}

/// The deterministic title candidate from the first layout page.
fn likely_title(resources: &PageResources) -> Option<String> {
    title::likely_title(resources.paper.layout.pages.first()?)
}

/// How the title candidate is offered to the model: as a guess to check
/// against the printed heading, never as the answer.
fn title_hint(title: &str) -> String {
    format!(
        "Read the title from the title heading on page 1. For comparison, a layout heuristic picked this line as the largest text near the top: \"{title}\". \
         It is often wrong (it can be a journal banner, an arXiv stamp, a running head or part of a long title), so use it only if it is the same text as the printed title heading."
    )
}

/// The current draft values for the fields a call asks for.
fn draft_subset(draft: &serde_json::Map<String, Value>, fields: &[String]) -> Option<Value> {
    let mut subset = serde_json::Map::new();
    for field in fields {
        if let Some(value) = draft.get(field) {
            subset.insert(field.clone(), value.clone());
        }
    }
    (!subset.is_empty()).then_some(Value::Object(subset))
}

/// The sectioning policy, how units are marked in this mode, and a rough
/// unit count for calibration, for `{{sections}}`. The count is drawn from
/// the main-text pages only, so a long bibliography or appendix does not
/// push the model to cut the argument finer.
fn sections_guidance(main_pages: usize, mode: SectionsMode) -> String {
    let pages = main_pages.max(1);
    let lower = pages.div_ceil(5);
    let upper = pages.div_ceil(2).max(lower);
    let marking = match mode {
        SectionsMode::Outline => SECTIONS_FROM_OUTLINE,
        SectionsMode::Pages => SECTIONS_FROM_PAGES,
    };
    format!(
        "{SECTIONS_POLICY}\n{marking}\nThe paper's main text runs to about {pages} pages, before the references and appendices. For calibration only: papers of this length usually have somewhere between {lower} and {upper} main-text units. Do not merge or split to hit this number; the question each unit answers decides."
    )
}

/// The object inventory, read a chunk of pages at a time and merged.
async fn object_pass(
    session: &Session<'_>,
    resources: &PageResources,
    pages: &[ContentPart],
    kinds: &[&str],
    pages_per_chunk: usize,
) -> (Vec<Value>, MergeStats, Vec<ChunkRecord>) {
    let loads = resources
        .paper
        .pages
        .iter()
        .map(|page| (page.number, objects::equation_candidates(&page.text).len()))
        .collect::<Vec<_>>();
    let chunks = objects::page_chunks(&loads, pages_per_chunk, objects::CHUNK_EQUATION_LOAD);
    let prompt = OBJECTS_PROMPT.replace("{{kinds}}", &kinds.join(", "));
    let mut start = 0;
    let requests = chunks
        .into_iter()
        .map(|chunk| {
            // `pages` holds a text part and an image part per page, in order.
            let chunk_pages = &resources.paper.pages[start..start + chunk.len()];
            let mut parts = vec![ContentPart::Text(prompt.clone())];
            parts.extend(pages[start * 2..(start + chunk.len()) * 2].iter().cloned());
            parts.push(ContentPart::Text(checklist(chunk_pages)));
            let candidates = chunk_pages
                .iter()
                .map(|page| objects::equation_candidates(&page.text).len())
                .sum::<usize>();
            start += chunk.len();
            (chunk, parts, candidates)
        })
        .collect::<Vec<_>>();
    let answers = stream::iter(
        requests
            .into_iter()
            .map(|(chunk, parts, candidates)| async move {
                let tag = format!(
                    "p{}-{}",
                    chunk.first().copied().unwrap_or_default(),
                    chunk.last().copied().unwrap_or_default()
                );
                let ask = |stage| {
                    let (parts, tag) = (&parts, &tag);
                    async move {
                        session
                            .call_for::<ObjectsResponse>(
                                stage,
                                Some(tag),
                                parts,
                                OBJECTS_SCHEMA,
                                OBJECTS_MAX_TOKENS,
                            )
                            .await
                            .map(|response| response.objects)
                    }
                };
                let first = ask("extract.objects").await;
                let retried = objects::needs_retry(first.as_deref(), candidates);
                let objects = if retried {
                    let objects = objects::better(first, ask("extract.objects.retry").await);
                    if objects.is_some() {
                        session.recover(&tag);
                    }
                    objects
                } else {
                    first
                };
                // Keep only the kinds that were requested, whatever the model returned.
                let objects = objects.map(|objects| keep_requested_kinds(objects, kinds));
                (
                    ChunkObjects {
                        pages: chunk,
                        objects,
                    },
                    candidates,
                    retried,
                )
            }),
    )
    .buffered(CHUNK_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    let records = answers
        .iter()
        .map(|(chunk, candidates, retried)| ChunkRecord {
            first_page: chunk.pages.first().copied().unwrap_or_default(),
            last_page: chunk.pages.last().copied().unwrap_or_default(),
            objects: chunk.objects.as_ref().map(Vec::len),
            checklist: *candidates,
            retried: *retried,
        })
        .collect();
    let results = answers.into_iter().map(|(chunk, _, _)| chunk).collect();
    let (inventory, merge) = objects::merge(results);
    (inventory, merge, records)
}

/// The objects whose kind was actually requested.
fn keep_requested_kinds(objects: Vec<Value>, kinds: &[&str]) -> Vec<Value> {
    objects
        .into_iter()
        .filter(|object| {
            object
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|kind| kinds.contains(&kind))
        })
        .collect()
}

/// The equation numbers the text layer shows on each page of a chunk.
fn checklist(pages: &[crate::domain::ExtractedPage]) -> String {
    use std::fmt::Write as _;
    let mut text = "Checklist of equation numbers in the text layer:".to_owned();
    let mut any = false;
    for page in pages {
        let candidates = objects::equation_candidates(&page.text);
        if candidates.is_empty() {
            continue;
        }
        any = true;
        let labels = candidates
            .iter()
            .map(|label| format!("({label})"))
            .collect::<Vec<_>>()
            .join(" ");
        // Writing to a String cannot fail.
        let _ = write!(text, "\n- page {}: {labels}", page.number);
    }
    if !any {
        text.push_str(" none found.");
    }
    text
}

/// Each page's text part alone, for the text-only core and feature passes.
fn text_parts(resources: &PageResources) -> Vec<ContentPart> {
    resources
        .paper
        .pages
        .iter()
        .map(|page| ContentPart::Text(format!("<<page {}>>\n{}", page.number, page.text.trim())))
        .collect()
}

/// Each page's text followed by its image.
async fn page_parts(resources: &PageResources) -> Result<Vec<ContentPart>> {
    let mut parts = Vec::with_capacity(resources.images.len() * 2);
    for (page, image) in resources.paper.pages.iter().zip(&resources.images) {
        parts.push(ContentPart::Text(format!(
            "<<page {}>>\n{}",
            page.number,
            page.text.trim()
        )));
        let bytes = tokio::fs::read(image)
            .await
            .map_err(|error| Error::io(image, error))?;
        parts.push(ContentPart::Png(bytes));
    }
    Ok(parts)
}

/// Admit every quote: verbatim, repaired locally, repaired once by the
/// model, or removed.
async fn admit(
    draft: &mut Value,
    source: &SourceText<'_>,
    resources: &PageResources,
    session: &Session<'_>,
    repair_model: bool,
) -> (Vec<SiteOutcome>, StageStatus) {
    let mut outcomes = Vec::new();
    let mut failing = Vec::<(usize, QuoteSite)>::new();
    for site in quote_sites(draft) {
        let original = site.quote(draft).unwrap_or_default().to_owned();
        let cited = site.page(draft);
        let mut outcome = SiteOutcome {
            kind: site.kind,
            pointer: site.quote_pointer.clone(),
            status: SiteStatus::Dropped,
            original: original.clone(),
            admitted: None,
            similarity: None,
            cited_page: cited,
            matched_page: None,
        };
        match source.verdict(&original, cited) {
            Verdict::Verbatim { page } => {
                set_page(draft, &site, page);
                outcome.status = SiteStatus::Verbatim;
                outcome.admitted = Some(original);
                outcome.matched_page = Some(page);
            }
            Verdict::Near(found) if found.similarity() >= LOCAL_REPAIR_SIMILARITY => {
                set_quote(draft, &site, &found.text, found.page);
                outcome.status = SiteStatus::RepairedLocal;
                outcome.similarity = Some(found.similarity());
                outcome.admitted = Some(found.text);
                outcome.matched_page = Some(found.page);
            }
            Verdict::Near(found) => {
                outcome.similarity = Some(found.similarity());
                failing.push((outcomes.len(), site));
            }
            Verdict::Missing => failing.push((outcomes.len(), site)),
        }
        outcomes.push(outcome);
    }
    let repair_status = if !repair_model {
        StageStatus::Disabled
    } else if failing.is_empty() {
        StageStatus::NotNeeded
    } else {
        let repairs = request_repairs(&failing, &outcomes, resources, session).await;
        let status = if repairs.is_some() {
            StageStatus::Ran
        } else if session.was_skipped(REPAIR_STAGE) {
            StageStatus::SkippedBudget
        } else {
            StageStatus::Failed
        };
        let repairs = repairs.unwrap_or_default();
        for (index, site) in &failing {
            let outcome = &mut outcomes[*index];
            let repair = repairs.get(&format!("q{index}"));
            match repair {
                Some(Repair {
                    action: RepairAction::Withdraw,
                    ..
                }) => outcome.status = SiteStatus::Withdrawn,
                Some(Repair {
                    action: RepairAction::ReplaceQuote,
                    quote: Some(quote),
                    page,
                    ..
                }) => match source.verdict(quote, page.or(outcome.cited_page)) {
                    Verdict::Verbatim { page } => {
                        set_quote(draft, site, quote, page);
                        outcome.status = SiteStatus::RepairedModel;
                        outcome.admitted = Some(quote.clone());
                        outcome.matched_page = Some(page);
                    }
                    Verdict::Near(found) if found.similarity() >= LOCAL_REPAIR_SIMILARITY => {
                        set_quote(draft, site, &found.text, found.page);
                        outcome.status = SiteStatus::RepairedModel;
                        outcome.admitted = Some(found.text);
                        outcome.matched_page = Some(found.page);
                    }
                    Verdict::Near(_) | Verdict::Missing => {}
                },
                _ => {}
            }
        }
        status
    };
    let removals = failing
        .iter()
        .filter(|(index, _)| {
            matches!(
                outcomes[*index].status,
                SiteStatus::Withdrawn | SiteStatus::Dropped
            )
        })
        .map(|(_, site)| site.removal.clone())
        .collect::<Vec<_>>();
    apply_removals(draft, &removals);
    (outcomes, repair_status)
}

/// The stage name of the quote repair call.
const REPAIR_STAGE: &str = "extract.repair";

async fn request_repairs(
    failing: &[(usize, QuoteSite)],
    outcomes: &[SiteOutcome],
    resources: &PageResources,
    session: &Session<'_>,
) -> Option<BTreeMap<String, Repair>> {
    let items = failing
        .iter()
        .map(|(index, site)| {
            serde_json::json!({
                "id": format!("q{index}"),
                "for": site.kind,
                "quote": outcomes[*index].original,
                "page": outcomes[*index].cited_page,
            })
        })
        .collect::<Vec<_>>();
    let mut wanted = BTreeSet::new();
    for (index, _) in failing {
        if let Some(page) = outcomes[*index].cited_page {
            wanted.extend([page.saturating_sub(1), page, page + 1]);
        }
    }
    let mut parts = vec![
        ContentPart::Text(REPAIR_PROMPT.to_owned()),
        ContentPart::Text(format!(
            "Quotes:\n```json\n{}\n```",
            serde_json::to_string_pretty(&items).unwrap_or_default()
        )),
    ];
    parts.extend(
        resources
            .paper
            .pages
            .iter()
            .filter(|page| wanted.is_empty() || wanted.contains(&page.number))
            .take(REPAIR_PAGE_LIMIT)
            .map(|page| {
                ContentPart::Text(format!("<<page {}>>\n{}", page.number, page.text.trim()))
            }),
    );
    session
        .call::<RepairResponse>(REPAIR_STAGE, &parts, REPAIR_SCHEMA, REPAIR_MAX_TOKENS)
        .await
        .map(|response| {
            response
                .repairs
                .into_iter()
                .map(|repair| (repair.id.clone(), repair))
                .collect()
        })
}

fn set_quote(draft: &mut Value, site: &QuoteSite, quote: &str, page: u32) {
    if let Some(slot) = draft.pointer_mut(&site.quote_pointer) {
        *slot = Value::String(quote.to_owned());
    }
    set_page(draft, site, page);
}

fn set_page(draft: &mut Value, site: &QuoteSite, page: u32) {
    if let Some(pointer) = &site.page_pointer
        && let Some(slot) = draft.pointer_mut(pointer)
    {
        *slot = Value::from(page);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::domain::{DocumentLayout, ExtractedPage, ExtractedPaper, PaperMetadata};

    fn resources() -> PageResources {
        PageResources {
            paper: ExtractedPaper {
                metadata: PaperMetadata::default(),
                pages: vec![
                    ExtractedPage {
                        number: 1,
                        text: "Sparse Models Under Noise\nWe show that pruning preserves accuracy.".to_owned(),
                    },
                    ExtractedPage {
                        number: 2,
                        text: "Table 1: Accuracy after pruning.\nPruning half the weights costs one point.".to_owned(),
                    },
                ],
                layout: DocumentLayout::default(),
            },
            images: Vec::new(),
            dpi: resources::DEFAULT_DPI,
        }
    }

    fn session(ledger: &SpendLedger, paper_budget_usd: f64) -> Session<'_> {
        Session::new(
            Backend::OpenRouter {
                client: reqwest::Client::new(),
                ledger,
            },
            openrouter::DEFAULT_MODEL,
            paper_budget_usd,
            ReasoningEffort::Low,
            Vec::new(),
        )
    }

    fn draft() -> Value {
        json!({
            "abstract": {"text": "We show that pruning preserves accuracy.", "page": 2},
            "claims": [{"id": "c1", "evidence": [
                {"quote": "Pruning half of the weights costs one point.", "page": 2},
                {"quote": "Pruning always improves robustness to adversaries.", "page": 2}
            ]}],
            "supercut": [
                {"kind": "connector", "text": "The paper asks whether pruning hurts.", "page": null},
                {"kind": "source", "text": "An invented sentence the paper never says at all.", "page": 1}
            ],
            "objects": [{"caption": "Table 1: Accuracy after pruning.", "page": 2}]
        })
    }

    #[tokio::test]
    async fn should_drop_failing_quotes_when_the_budget_forbids_a_repair_call() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let ledger = SpendLedger::new(directory.path().join("spend.jsonl"), 1.0);
        let resources = resources();
        let source = SourceText::new(&resources.paper.pages);
        let session = session(&ledger, 0.0);
        let mut value = draft();
        let (outcomes, repair) = admit(&mut value, &source, &resources, &session, true).await;
        assert_eq!(repair, StageStatus::SkippedBudget);
        let statuses = outcomes
            .iter()
            .map(|outcome| (outcome.pointer.as_str(), outcome.status))
            .collect::<Vec<_>>();
        assert_eq!(
            statuses,
            [
                ("/abstract/text", SiteStatus::Verbatim),
                ("/claims/0/evidence/0/quote", SiteStatus::RepairedLocal),
                ("/claims/0/evidence/1/quote", SiteStatus::Dropped),
                ("/supercut/1/text", SiteStatus::Dropped),
                ("/objects/0/caption", SiteStatus::Verbatim),
            ]
        );
        assert!(
            session.state().budget_stopped.is_some(),
            "the repair call must be skipped"
        );
        assert!(session.state().calls.is_empty());
        // The verbatim abstract's page is corrected to where it actually is.
        assert_eq!(value["abstract"]["page"], 1);
        assert_eq!(
            value["claims"][0]["evidence"],
            json!([{"quote": "Pruning half the weights costs one point.", "page": 2}])
        );
        assert_eq!(value["supercut"].as_array().map(Vec::len), Some(1));
        assert_eq!(value["supercut"][0]["kind"], "connector");
    }

    #[tokio::test]
    async fn should_make_no_call_when_every_quote_is_admitted_locally() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let ledger = SpendLedger::new(directory.path().join("spend.jsonl"), 1.0);
        let resources = resources();
        let source = SourceText::new(&resources.paper.pages);
        let session = session(&ledger, 1.0);
        let mut value =
            json!({"objects": [{"caption": "Table 1: Accuracy after pruning.", "page": 2}]});
        let (outcomes, repair) = admit(&mut value, &source, &resources, &session, true).await;
        assert_eq!(outcomes.len(), 1);
        assert_eq!(repair, StageStatus::NotNeeded);
        assert!(session.state().calls.is_empty() && session.state().failures.is_empty());
        assert!(session.state().budget_stopped.is_none());
    }

    #[tokio::test]
    async fn should_record_why_a_call_was_skipped_when_the_paper_budget_is_spent() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let ledger = SpendLedger::new(directory.path().join("spend.jsonl"), 1.0);
        let session = session(&ledger, 0.25);
        session.state().spent_usd = 0.30;
        let value: Option<Value> = session
            .call(
                "extract.pass2",
                &[ContentPart::Text("x".to_owned())],
                CHECK_SCHEMA,
                CHECK_MAX_TOKENS,
            )
            .await;
        assert!(value.is_none());
        let reason = session.state().budget_stopped.clone().expect("reason");
        assert!(reason.starts_with("extract.pass2 skipped"), "{reason}");
        assert!(
            session.state().failures.is_empty(),
            "a budget stop is not a failure"
        );
    }

    #[test]
    fn should_list_candidates_by_page_and_say_when_there_are_none() {
        let resources = resources();
        assert_eq!(
            checklist(&resources.paper.pages),
            "Checklist of equation numbers in the text layer: none found."
        );
        let pages = [crate::domain::ExtractedPage {
            number: 4,
            text: "a = b (3)\nc = d (4)".to_owned(),
        }];
        assert_eq!(
            checklist(&pages),
            "Checklist of equation numbers in the text layer:\n- page 4: (3) (4)"
        );
    }

    #[tokio::test]
    async fn should_start_no_object_chunk_once_the_paper_budget_is_spent() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let ledger = SpendLedger::new(directory.path().join("spend.jsonl"), 1.0);
        let resources = resources();
        let pages = resources
            .paper
            .pages
            .iter()
            .flat_map(|page| {
                [
                    ContentPart::Text(page.text.clone()),
                    ContentPart::Png(Vec::new()),
                ]
            })
            .collect::<Vec<_>>();
        let session = session(&ledger, 0.15);
        session.state().spent_usd = 0.15;
        let (inventory, merge, chunks) =
            object_pass(&session, &resources, &pages, &["equation"], 1).await;
        assert!(inventory.is_empty());
        assert_eq!(merge.chunks, 2);
        assert_eq!(merge.failed_chunks, 2);
        assert_eq!(
            chunks
                .iter()
                .map(|chunk| (
                    chunk.first_page,
                    chunk.last_page,
                    chunk.objects,
                    chunk.retried
                ))
                .collect::<Vec<_>>(),
            [(1, 1, None, true), (2, 2, None, true)]
        );
        let state = session.into_state();
        assert!(state.calls.is_empty());
        assert!(
            state
                .budget_stopped
                .is_some_and(|reason| reason.starts_with("extract.objects skipped"))
        );
    }

    #[test]
    fn should_move_only_the_recovered_chunks_failures() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let ledger = SpendLedger::new(directory.path().join("spend.jsonl"), 1.0);
        let session = session(&ledger, 1.0);
        session.fail("extract.objects", Some("p7-12"), "cut off".to_owned(), None);
        session.fail(
            "extract.objects",
            Some("p13-18"),
            "cut off".to_owned(),
            None,
        );
        session.fail("extract.pass1", None, "bad json".to_owned(), None);
        session.recover("p7-12");
        let state = session.into_state();
        let stages = |failures: &[Failure]| {
            failures
                .iter()
                .map(|failure| (failure.stage.clone(), failure.chunk.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            stages(&state.failures),
            [
                ("extract.objects".to_owned(), Some("p13-18".to_owned())),
                ("extract.pass1".to_owned(), None)
            ]
        );
        assert_eq!(
            stages(&state.recovered),
            [("extract.objects".to_owned(), Some("p7-12".to_owned()))]
        );
    }

    #[test]
    fn should_put_headline_results_and_read_signal_under_card() {
        let draft = serde_json::json!({"card": {"thesis": {"text": "t"}}});
        let mut fields = draft.as_object().expect("object").clone();
        merge_fields(
            &mut fields,
            &serde_json::json!({
                "claims": [{"id": "c1"}],
                "headline_results": [{"statement": "s"}],
                "read_signal": {"judgment": "skim"}
            }),
        );
        let merged = serde_json::Value::Object(fields);
        assert_eq!(merged["claims"][0]["id"], "c1");
        assert_eq!(merged["card"]["headline_results"][0]["statement"], "s");
        assert_eq!(merged["card"]["read_signal"]["judgment"], "skim");
        assert!(merged.get("headline_results").is_none());
    }

    #[test]
    fn should_build_one_text_part_per_page_for_the_text_passes() {
        let resources = resources();
        let parts = text_parts(&resources);
        assert_eq!(parts.len(), 2);
        for (part, page) in parts.iter().zip(&resources.paper.pages) {
            match part {
                ContentPart::Text(text) => {
                    assert!(text.starts_with(&format!("<<page {}>>", page.number)));
                }
                ContentPart::Png(_) => panic!("text passes must not send images"),
            }
        }
    }

    #[test]
    fn should_scope_the_abstract_call_in_a_fanout_pipeline() {
        let plan = default_pipeline(CoreMode::Fanout, Features::default());
        assert_eq!(plan.calls.len(), CORE_FIELDS.len());
        let sections = plan
            .calls
            .iter()
            .find(|call| call.name == "sections")
            .expect("sections");
        assert_eq!(sections.requires, vec!["outline"]);
        let abstract_call = plan
            .calls
            .iter()
            .find(|call| call.name == "abstract")
            .expect("abstract");
        assert_eq!(abstract_call.scope.as_deref(), Some("first3"));
        assert_eq!(abstract_call.requires, vec!["type"]);
    }

    #[test]
    fn should_name_every_core_field_once() {
        let names = CORE_FIELDS
            .iter()
            .map(|field| field.name)
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "identity",
                "type",
                "abstract",
                "card",
                "question",
                "outline",
                "sections",
                "references",
                "citations",
                "relations"
            ]
        );
        let stages = CORE_FIELDS
            .iter()
            .map(|field| field.stage)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(stages.len(), CORE_FIELDS.len());
    }

    #[test]
    fn should_keep_only_the_requested_object_kinds() {
        let objects = vec![
            serde_json::json!({"kind": "figure", "number": "1"}),
            serde_json::json!({"kind": "equation", "number": "2"}),
            serde_json::json!({"kind": "table", "number": "3"}),
        ];
        let kept = keep_requested_kinds(objects, &["figure", "equation"]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1]["kind"], "equation");
    }

    #[test]
    fn should_offer_the_title_candidate_as_a_hint_that_may_be_wrong() {
        let hint = title_hint("Attention Is All You Need");
        assert!(hint.contains("\"Attention Is All You Need\""));
        assert!(hint.starts_with("Read the title from the title heading on page 1"));
        assert!(hint.contains("It is often wrong"));
        assert!(
            !hint.contains("usually right"),
            "the hint must not prime the guess"
        );
        assert!(!hint.to_lowercase().contains("authoritative"));
    }

    #[test]
    fn should_give_a_unit_count_for_calibration_only_from_the_main_text() {
        for mode in [SectionsMode::Outline, SectionsMode::Pages] {
            let guidance = sections_guidance(10, mode);
            assert!(guidance.contains("about 10 pages, before the references"));
            assert!(guidance.contains("between 2 and 5 main-text units"));
            assert!(guidance.contains("Do not merge or split to hit this number"));
            assert!(!guidance.contains("Prefer the smaller number"));
            assert!(guidance.starts_with(SECTIONS_POLICY));
        }
        assert!(sections_guidance(8, SectionsMode::Outline).contains(SECTIONS_FROM_OUTLINE));
        assert!(sections_guidance(8, SectionsMode::Pages).contains(SECTIONS_FROM_PAGES));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_put_the_paper_before_the_draft_in_the_self_check() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("temporary directory");
        let script = directory.path().join("stub-codex");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
cat > "{prompt}"
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output-last-message" ]; then shift; output="$1"; fi
  shift
done
printf '%s' '{{"corrections":[]}}' > "$output"
"#,
                prompt = directory.path().join("prompt.txt").display(),
            ),
        )
        .expect("stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let session = checkpointed_session(&cli, directory.path());
        let resources = resources();
        let text = text_parts(&resources);
        let source = SourceText::new(&resources.paper.pages);
        let schema = json!({});
        let view = CheckView {
            text: &text,
            source: &source,
            hide_objects: false,
            schema: &schema,
            model: "m",
        };
        let mut current = draft();
        let checked = self_check(&mut current, &view, &session)
            .await
            .expect("self-check");
        assert_eq!(checked.status, StageStatus::Ran);
        let prompt = std::fs::read_to_string(directory.path().join("prompt.txt")).expect("prompt");
        let preamble = prompt.find(FIELDS_PROMPT.trim()).expect("preamble");
        let paper = prompt.find("<<page 1>>").expect("paper");
        let task = prompt
            .find("You are checking a draft record")
            .expect("task");
        let draft = prompt.find("Draft:").expect("draft");
        assert!(
            preamble < paper && paper < task && task < draft,
            "the shared prefix (preamble, paper) comes first and the draft last"
        );
    }

    #[test]
    fn should_recognize_the_fillable_units() {
        for name in [
            "identity",
            "type",
            "abstract",
            "card",
            "question",
            "outline",
            "sections",
            "references",
            "citations",
            "relations",
            "objects",
            "supercut",
            "analysis",
            "glossary",
        ] {
            assert!(is_unit(name), "{name}");
        }
        assert!(!is_unit("vibes"));
    }

    #[test]
    fn should_size_a_plan_call_by_the_fields_it_carries() {
        let make = |name: &str, field: &str, max_tokens: Option<u32>| {
            crate::paper_artifacts::config::Call {
                name: name.to_owned(),
                fields: vec![field.to_owned()],
                effort: crate::paper_artifacts::config::Effort::Low,
                model: None,
                max_tokens,
                include_draft: false,
                scope: None,
                requires: Vec::new(),
            }
        };
        assert_eq!(
            plan_max_tokens(&make("core", "sections", None), 30),
            core_max_tokens(30)
        );
        assert_eq!(
            plan_max_tokens(&make("feature", "analysis", None), 30),
            FEATURE_MAX_TOKENS
        );
        assert_eq!(
            plan_max_tokens(&make("short", "identity", Some(4_096)), 30),
            4_096
        );
    }

    #[test]
    fn should_scale_the_core_ceiling_with_paper_length() {
        assert_eq!(core_max_tokens(4), CORE_TOKEN_FLOOR);
        assert!(core_max_tokens(4) <= core_max_tokens(30));
        assert!(core_max_tokens(30) < core_max_tokens(55));
        assert_eq!(
            core_max_tokens(30),
            30 * CORE_TOKENS_PER_PAGE + CORE_TOKEN_OVERHEAD
        );
        assert_eq!(core_max_tokens(1_000), CORE_TOKEN_CEILING);
    }

    #[test]
    fn should_union_the_schemas_of_a_call() {
        let call = crate::paper_artifacts::config::Call {
            name: "graph".to_owned(),
            fields: vec!["references".to_owned(), "citations".to_owned()],
            effort: crate::paper_artifacts::config::Effort::Low,
            model: None,
            max_tokens: None,
            include_draft: false,
            scope: None,
            requires: Vec::new(),
        };
        let schema = call_schema(&call, SectionsMode::Pages);
        assert!(schema["properties"].get("references").is_some());
        assert!(schema["properties"].get("citations").is_some());
        assert!(schema["properties"].get("sections").is_none());
        let required = schema["required"].as_array().expect("required");
        assert!(required.contains(&serde_json::json!("references")));
    }

    #[tokio::test]
    async fn should_scope_and_mark_raw_pages() {
        let resources = resources();
        let input = Input {
            format: InputFormat::Raw,
            images: false,
            priors: false,
        };
        let parts = rendered_parts(&resources, &input, Some(1))
            .await
            .expect("parts");
        assert_eq!(parts.len(), 1);
        match &parts[0] {
            ContentPart::Text(text) => {
                assert!(text.contains("<<page 1>>"));
                assert!(!text.contains("<<page 2>>"));
            }
            ContentPart::Png(_) => panic!("no images were asked for"),
        }
    }

    #[tokio::test]
    async fn should_prepend_front_matter_when_priors_are_on() {
        let mut resources = resources();
        resources.paper.metadata.title = "Sparse Models Under Noise".to_owned();
        let input = Input {
            format: InputFormat::Raw,
            images: false,
            priors: true,
        };
        let parts = rendered_parts(&resources, &input, None)
            .await
            .expect("parts");
        match &parts[0] {
            ContentPart::Text(text) => assert!(text.contains("Sparse Models Under Noise")),
            ContentPart::Png(_) => panic!("front matter is text"),
        }
        assert_eq!(parts.len(), 3, "front matter plus two pages");
    }

    #[tokio::test]
    async fn should_reject_a_pass_count_other_than_one_or_two() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let ledger = SpendLedger::new(directory.path().join("spend.jsonl"), 1.0);
        for passes in [0, 3] {
            let options = ExtractOptions {
                pdf: directory.path().join("missing.pdf"),
                model: openrouter::DEFAULT_MODEL.to_owned(),
                judgment_model: None,
                passes,
                dpi: resources::DEFAULT_DPI,
                work_directory: directory.path().join("work"),
                output: directory.path().join("out.json"),
                paper_budget_usd: 0.25,
                timeout: Duration::from_secs(1),
                features: Features::default(),
                object_pages: 6,
                reasoning: ReasoningEffort::Low,
                core_mode: CoreMode::Combined,
                providers: Vec::new(),
                plan: None,
                progress: None,
                checkpoints: None,
                dossier: Dossier::default(),
                seed: None,
            };
            assert!(matches!(
                extract(&options, &ledger).await,
                Err(Error::InvalidRequest(_))
            ));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_merge_independent_plan_calls() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("temporary directory");
        let script = directory.path().join("stub-codex");
        std::fs::write(
            &script,
            r#"#!/bin/sh
prompt=$(cat)
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output-last-message" ]; then shift; output="$1"; fi
  shift
done
case "$prompt" in
  *glossary*) printf '{"glossary":[]}' > "$output" ;;
  *supercut*) printf '{"supercut":[]}' > "$output" ;;
  *) printf '{}' > "$output" ;;
esac
"#,
        )
        .expect("stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let session = Session::new(
            Backend::Plan {
                analyzer: &cli,
                provider: AnalysisProvider::Codex,
                directory: directory.path().to_path_buf(),
            },
            openrouter::DEFAULT_MODEL,
            1.0,
            ReasoningEffort::Low,
            Vec::new(),
        );
        let plan = RunConfig::parse(
            r#"{"calls":[
                {"name":"cut","fields":["supercut"]},
                {"name":"words","fields":["glossary"]}
            ]}"#,
        )
        .expect("plan");
        let PlanRun { draft, .. } = run_plan(&session, &resources(), &plan, 6).await;
        let draft = draft.expect("merged draft");
        assert!(draft.get("supercut").is_some_and(Value::is_array));
        assert!(draft.get("glossary").is_some_and(Value::is_array));
        Ok(())
    }

    /// A stub plan harness that logs each invocation and answers with `answer`.
    #[cfg(unix)]
    fn counting_stub(directory: &Path, answer: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let script = directory.join("stub-codex");
        let log = directory.join("invocations.log");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
cat > /dev/null
echo run >> "{log}"
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output-last-message" ]; then shift; output="$1"; fi
  shift
done
printf '%s' '{answer}' > "$output"
"#,
                log = log.display(),
            ),
        )
        .expect("stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        (script, log)
    }

    #[cfg(unix)]
    fn invocations(log: &Path) -> usize {
        std::fs::read_to_string(log).map_or(0, |text| text.lines().count())
    }

    #[cfg(unix)]
    fn checkpointed_session<'a>(cli: &'a LocalCliAnalyzer, directory: &Path) -> Session<'a> {
        Session::new(
            Backend::Plan {
                analyzer: cli,
                provider: AnalysisProvider::Codex,
                directory: directory.to_path_buf(),
            },
            openrouter::DEFAULT_MODEL,
            1.0,
            ReasoningEffort::Low,
            Vec::new(),
        )
        .with_checkpoints(Some(directory.join("checkpoints")))
    }

    #[cfg(unix)]
    fn two_call_plan() -> RunConfig {
        RunConfig::parse(
            r#"{"calls":[
                {"name":"cut","fields":["supercut"]},
                {"name":"words","fields":["glossary"]}
            ]}"#,
        )
        .expect("plan")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_replay_answered_calls_without_calling_the_model_when_a_run_is_retried() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (script, log) = counting_stub(directory.path(), r#"{"supercut":[],"glossary":[]}"#);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let plan = two_call_plan();

        let first = checkpointed_session(&cli, directory.path());
        let PlanRun { draft, .. } = run_plan(&first, &resources(), &plan, 6).await;
        assert_eq!(invocations(&log), 2);

        let second = checkpointed_session(&cli, directory.path());
        let PlanRun {
            draft: replayed, ..
        } = run_plan(&second, &resources(), &plan, 6).await;
        assert_eq!(invocations(&log), 2, "the retry should not call the model");
        assert_eq!(replayed, draft);
        let state = second.into_state();
        assert_eq!(state.calls.len(), 2);
        assert!(
            state
                .calls
                .iter()
                .all(|call| call.cost_source == CostSource::Checkpoint && call.cost_usd == 0.0)
        );
        assert!(state.failures.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_call_the_model_again_when_the_prompt_changes() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (script, log) = counting_stub(directory.path(), r#"{"supercut":[]}"#);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let plan =
            RunConfig::parse(r#"{"calls":[{"name":"cut","fields":["supercut"]}]}"#).expect("plan");

        let session = checkpointed_session(&cli, directory.path());
        run_plan(&session, &resources(), &plan, 6).await;
        assert_eq!(invocations(&log), 1);

        let mut changed = resources();
        changed.paper.pages[0].text.push_str(" A different page.");
        let session = checkpointed_session(&cli, directory.path());
        run_plan(&session, &changed, &plan, 6).await;
        assert_eq!(invocations(&log), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_not_save_a_call_that_returned_no_usable_answer() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (script, log) = counting_stub(directory.path(), "not json");
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let plan =
            RunConfig::parse(r#"{"calls":[{"name":"cut","fields":["supercut"]}]}"#).expect("plan");

        let session = checkpointed_session(&cli, directory.path());
        let PlanRun { draft, .. } = run_plan(&session, &resources(), &plan, 6).await;
        assert!(draft.is_none());
        let failed = invocations(&log);

        let session = checkpointed_session(&cli, directory.path());
        run_plan(&session, &resources(), &plan, 6).await;
        assert!(invocations(&log) > failed, "a failure must be retried");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_not_save_anything_when_checkpoints_are_off() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (script, log) = counting_stub(directory.path(), r#"{"supercut":[]}"#);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let plan =
            RunConfig::parse(r#"{"calls":[{"name":"cut","fields":["supercut"]}]}"#).expect("plan");
        for _ in 0..2 {
            let session = checkpointed_session(&cli, directory.path()).with_checkpoints(None);
            run_plan(&session, &resources(), &plan, 6).await;
        }
        assert_eq!(invocations(&log), 2);
        assert!(!directory.path().join("checkpoints").exists());
    }

    /// A stub plan harness for the whole pipeline: the self-check finds
    /// nothing, the fixture prints no headings so the outline is empty, a
    /// plausibility retry gets a full section map, and the first sections
    /// answer maps only page 1 of the two-page fixture.
    #[cfg(unix)]
    fn pipeline_stub(directory: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = directory.join("stub-codex");
        let identity = r#""identity":{"title":"Paragraph Continuation","authors":[{"name":"A. Author","affiliation":null}]},"abstract":{"text":null,"page":null},"references":[]"#;
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
prompt=$(cat)
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output-last-message" ]; then shift; output="$1"; fi
  shift
done
case "$prompt" in
  *"You are checking a draft record"*) printf '%s' '{{"corrections":[]}}' > "$output" ;;
  *"Heading candidates"*) printf '%s' '{{"outline":[]}}' > "$output" ;;
  *"looked incomplete"*) printf '%s' '{{"sections":[{{"title":"Setup","kind":"methods","pages":{{"start":1,"end":1}}}},{{"title":"Comparison","kind":"results","pages":{{"start":2,"end":2}}}}]}}' > "$output" ;;
  *"logical reading units"*) printf '%s' '{{"sections":[{{"title":"Front matter","kind":"other","pages":{{"start":1,"end":1}}}}]}}' > "$output" ;;
  *) printf '%s' '{{{identity}}}' > "$output" ;;
esac
"#
            ),
        )
        .expect("stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        script
    }

    #[cfg(unix)]
    fn pipeline_options(directory: &Path, passes: u8, budget: f64) -> ExtractOptions {
        ExtractOptions {
            pdf: Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/paragraph-continuation.pdf"),
            model: openrouter::DEFAULT_MODEL.to_owned(),
            judgment_model: None,
            passes,
            dpi: 40,
            work_directory: directory.join("work"),
            output: directory.join("record.json"),
            paper_budget_usd: budget,
            timeout: Duration::from_secs(30),
            features: Features::default(),
            object_pages: 6,
            reasoning: ReasoningEffort::Low,
            core_mode: CoreMode::Combined,
            providers: vec!["deepinfra".to_owned()],
            plan: None,
            progress: None,
            checkpoints: Some(directory.join("checkpoints")),
            dossier: Dossier::default(),
            seed: None,
        }
    }

    #[cfg(unix)]
    fn plan_backend<'a>(cli: &'a LocalCliAnalyzer, directory: &Path) -> Backend<'a> {
        Backend::Plan {
            analyzer: cli,
            provider: AnalysisProvider::Codex,
            directory: directory.to_path_buf(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_retry_a_degenerate_section_map_and_keep_the_better_answer() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let script = pipeline_stub(directory.path());
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let options = pipeline_options(directory.path(), 2, 1.0);
        let record = extract_with(&options, plan_backend(&cli, directory.path()))
            .await
            .expect("record");
        assert_eq!(record.record_version, RECORD_VERSION);
        assert_eq!(record.plausibility_retries.len(), 1);
        let retry = &record.plausibility_retries[0];
        assert_eq!(retry.call, "sections");
        assert!(retry.kept_retry);
        assert_eq!(
            retry.warnings[0].kind,
            crate::domain::QualityWarningKind::SectionsLowCoverage
        );
        let artifacts = record.artifacts.as_ref().expect("artifacts");
        assert_eq!(artifacts["sections"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            artifacts["outline"],
            json!([]),
            "the fixture prints no headings"
        );
        assert!(artifacts["sections"][0]["outline_first"].is_null());
        assert_eq!(record.verification.self_check, StageStatus::Ran);
        assert_eq!(record.verification.admission, StageStatus::Ran);
        assert!(record.warnings.is_empty(), "{:#?}", record.warnings);
        assert!(record.succeeded() && !record.degraded());
        assert!(
            record.pipeline_version.starts_with("plan:Codex@deepinfra#"),
            "{}",
            record.pipeline_version
        );
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&options.output).expect("record file"))
                .expect("record JSON");
        assert_eq!(saved["pipeline_version"], record.pipeline_version.as_str());
        assert_eq!(saved["verification"]["self_check"], "ran");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_mark_a_record_degraded_when_the_budget_skips_the_self_check() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let script = pipeline_stub(directory.path());
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        // A single-pass run saves the core answers; the two-pass run replays
        // them for free and then has no budget left for the self-check.
        let first = pipeline_options(directory.path(), 1, 1.0);
        let record = extract_with(&first, plan_backend(&cli, directory.path()))
            .await
            .expect("record");
        assert_eq!(record.verification.self_check, StageStatus::Disabled);
        assert!(record.succeeded());

        let second = pipeline_options(directory.path(), 2, 0.0);
        let record = extract_with(&second, plan_backend(&cli, directory.path()))
            .await
            .expect("record");
        assert!(record.artifacts.is_some());
        assert_eq!(record.verification.self_check, StageStatus::SkippedBudget);
        assert!(record.failures.is_empty(), "a budget stop is not a failure");
        assert!(record.degraded() && !record.succeeded());
        assert!(
            record.warnings.iter().any(|warning| warning.kind
                == crate::domain::QualityWarningKind::VerificationSkipped
                && warning.field == "self_check"),
            "{:#?}",
            record.warnings
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_report_a_self_check_that_returned_no_usable_answer_as_failed() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (script, _) = counting_stub(directory.path(), "not json");
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let session = Session::new(
            plan_backend(&cli, directory.path()),
            openrouter::DEFAULT_MODEL,
            1.0,
            ReasoningEffort::Low,
            Vec::new(),
        );
        let resources = resources();
        let source = SourceText::new(&resources.paper.pages);
        let text = text_parts(&resources);
        let schema = json!({});
        let view = CheckView {
            text: &text,
            source: &source,
            hide_objects: false,
            schema: &schema,
            model: openrouter::DEFAULT_MODEL,
        };
        let mut draft = json!({});
        let result = self_check(&mut draft, &view, &session)
            .await
            .expect("check");
        assert_eq!(result.status, StageStatus::Failed);

        let broke = Session::new(
            plan_backend(&cli, directory.path()),
            openrouter::DEFAULT_MODEL,
            0.0,
            ReasoningEffort::Low,
            Vec::new(),
        );
        let result = self_check(&mut draft, &view, &broke).await.expect("check");
        assert_eq!(result.status, StageStatus::SkippedBudget);
    }

    /// A four-page numbered paper: abstract, five numbered sections with one
    /// subsection, and references.
    fn numbered_resources() -> PageResources {
        let texts = [
            "Sparse Models Under Noise\nAbstract\nWe show that pruning preserves accuracy.\n1 Introduction\nPruning is an old idea with many uses today.",
            "2 Method\nWe prune the smallest weights in each layer first.\n2.1 Schedules\nThe schedule removes weights gradually during training.",
            "3 Experiments\nWe train on three standard benchmarks for vision.\n4 Results\nPruning half the weights costs one point of accuracy.",
            "5 Conclusion\nPruning is cheap and it works well in practice.\nReferences\n[1] A. Author. A paper on pruning. Journal of Pruning, 2019.",
        ];
        let mut resources = resources();
        resources.paper.pages = texts
            .iter()
            .enumerate()
            .map(|(index, text)| ExtractedPage {
                number: u32::try_from(index + 1).expect("page"),
                text: (*text).to_owned(),
            })
            .collect();
        resources
    }

    /// The model's outline for `numbered_resources`, out of order, with one
    /// invented heading and a wrong page.
    const NUMBERED_OUTLINE: &str = r#"{"outline":[
        {"number":null,"title":"Abstract","level":1,"page":1,"role":"front_matter"},
        {"number":"2","title":"Method","level":1,"page":2,"role":"main"},
        {"number":"1","title":"Introduction","level":1,"page":1,"role":"main"},
        {"number":"2.1","title":"Schedules","level":2,"page":2,"role":"main"},
        {"number":"3","title":"Experiments","level":1,"page":2,"role":"main"},
        {"number":"4","title":"Results","level":1,"page":3,"role":"main"},
        {"number":"6","title":"Future Work","level":1,"page":4,"role":"main"},
        {"number":"5","title":"Conclusion","level":1,"page":4,"role":"main"},
        {"number":null,"title":"References","level":1,"page":4,"role":"references"}]}"#;

    /// A stub that answers the outline call and the logical-units call, and
    /// logs every prompt it is sent.
    #[cfg(unix)]
    fn structure_stub(directory: &Path, outline: &str, sections: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let script = directory.join("stub-codex");
        let log = directory.join("prompts.log");
        let compact = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
prompt=$(cat)
printf '%s\n=====\n' "$prompt" >> "{log}"
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output-last-message" ]; then shift; output="$1"; fi
  shift
done
case "$prompt" in
  *"Heading candidates"*) printf '%s' '{outline}' > "$output" ;;
  *"logical reading units"*) printf '%s' '{sections}' > "$output" ;;
  *) printf '{{}}' > "$output" ;;
esac
"#,
                log = log.display(),
                outline = compact(outline),
                sections = compact(sections),
            ),
        )
        .expect("stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        (script, log)
    }

    #[cfg(unix)]
    fn structure_plan() -> RunConfig {
        RunConfig::parse(
            r#"{"calls":[
                {"name":"outline","fields":["outline"]},
                {"name":"sections","fields":["sections"],"requires":["outline"]}
            ]}"#,
        )
        .expect("plan")
    }

    #[cfg(unix)]
    fn stub_session<'a>(cli: &'a LocalCliAnalyzer, directory: &Path) -> Session<'a> {
        Session::new(
            Backend::Plan {
                analyzer: cli,
                provider: AnalysisProvider::Codex,
                directory: directory.to_path_buf(),
            },
            openrouter::DEFAULT_MODEL,
            1.0,
            ReasoningEffort::Low,
            Vec::new(),
        )
    }

    fn ranges(draft: &Value) -> Vec<(u64, u64)> {
        draft["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|unit| {
                (
                    unit["outline_first"].as_u64().unwrap_or(99),
                    unit["outline_last"].as_u64().unwrap_or(99),
                )
            })
            .collect()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_group_logical_units_from_the_admitted_outline_of_a_numbered_paper() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let sections = r#"{"sections":[
            {"title":"Pruning keeps accuracy","kind":"background","family":"context","outline_first":1,"outline_last":1,
             "summary":"Why pruning matters.","question":"Why prune?"},
            {"title":"Gradual magnitude pruning","kind":"methods","family":"method","outline_first":2,"outline_last":3,
             "summary":"Smallest weights go first, on a schedule.","question":"How are weights removed?"},
            {"title":"Half the weights cost one point","kind":"results","family":"evidence","outline_first":4,"outline_last":6,
             "summary":"Benchmarks show a one-point loss.","question":"What does pruning cost?"},
            {"title":"References","kind":"references","family":"reference","outline_first":7,"outline_last":7,
             "summary":"The bibliography.","question":"What is cited?"}]}"#;
        let (script, log) = structure_stub(directory.path(), NUMBERED_OUTLINE, sections);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let session = stub_session(&cli, directory.path());
        let resources = numbered_resources();
        let run = run_plan(&session, &resources, &structure_plan(), 6).await;
        let draft = run.draft.expect("draft");

        let anchors = draft["outline"]
            .as_array()
            .expect("outline")
            .iter()
            .map(|entry| entry["anchor"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            anchors,
            [
                "Abstract",
                "1 Introduction",
                "2 Method",
                "2.1 Schedules",
                "3 Experiments",
                "4 Results",
                "5 Conclusion",
                "References"
            ],
            "ordered, the invented heading dropped, the wrong page corrected"
        );
        assert_eq!(draft["outline"][4]["page"], 3);
        assert_eq!(ranges(&draft), [(1, 1), (2, 3), (4, 6), (7, 7)]);
        assert_eq!(draft["sections"][1]["pages"], json!({"start": 2, "end": 2}));
        assert_eq!(draft["sections"][2]["pages"], json!({"start": 3, "end": 4}));
        assert_eq!(
            draft["sections"][2]["source_span"]["start_text"],
            "3 Experiments"
        );
        let dropped = run
            .warnings
            .iter()
            .map(|warning| (warning.kind, warning.message.contains("\"Future Work\"")))
            .collect::<Vec<_>>();
        assert_eq!(
            dropped,
            [(QualityWarningKind::OutlineEntriesDropped, true)],
            "the invented heading is reported, not dropped silently"
        );
        let admission = run.outline_admission.as_ref().expect("outline admission");
        assert_eq!((admission.returned, admission.kept), (9, 8));
        let fields = plan_fields(&structure_plan());
        let warnings = plausibility::check(&draft, &fields, &resources.paper.pages);
        assert!(warnings.is_empty(), "{warnings:#?}");

        let prompts = std::fs::read_to_string(log).expect("log");
        assert!(
            prompts.contains("- page 1: \"1 Introduction\" [numbered]"),
            "{prompts}"
        );
        assert!(prompts.contains("[1] page 1: 1 Introduction"));
        assert!(prompts.contains("[3] page 2:   2.1 Schedules"));
        assert!(prompts.contains(SECTIONS_FROM_OUTLINE.trim()));
        assert!(!prompts.contains(SECTIONS_FROM_PAGES.trim()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_keep_page_span_units_for_a_paper_without_headings() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let sections = r#"{"sections":[{"title":"Pruning keeps accuracy","kind":"results","family":"evidence",
            "outline_first":null,"outline_last":null,"pages":{"start":1,"end":2},
            "source_span":{"start_text":"We show that pruning preserves accuracy.","start_page":1,
                           "end_text":"Pruning half the weights costs one point.","end_page":2},
            "summary":"One point of accuracy for half the weights.","question":"Does pruning hurt?"}]}"#;
        let (script, log) = structure_stub(directory.path(), r#"{"outline":[]}"#, sections);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let session = stub_session(&cli, directory.path());
        let resources = resources();
        let run = run_plan(&session, &resources, &structure_plan(), 6).await;
        let draft = run.draft.expect("draft");
        assert_eq!(draft["outline"], json!([]));
        assert_eq!(draft["sections"][0]["pages"], json!({"start": 1, "end": 2}));
        assert!(draft["sections"][0]["outline_first"].is_null());
        assert!(run.warnings.is_empty());
        let fields = plan_fields(&structure_plan());
        assert!(plausibility::check(&draft, &fields, &resources.paper.pages).is_empty());
        let prompts = std::fs::read_to_string(log).expect("log");
        assert!(prompts.contains("none were found"));
        assert!(prompts.contains(SECTIONS_FROM_PAGES.trim()));
        assert!(!prompts.contains(SECTIONS_FROM_OUTLINE.trim()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_repair_a_grouping_with_a_gap_and_an_overlap() {
        let directory = tempfile::tempdir().expect("temporary directory");
        // Entry 3 (2.1 Schedules) is in both of the first two units, entry 6
        // (5 Conclusion) is in none, and the references unit runs past the end.
        let sections = r#"{"sections":[
            {"title":"Results","kind":"results","family":"evidence","outline_first":3,"outline_last":5,
             "summary":"s","question":"q"},
            {"title":"Setup","kind":"methods","family":"method","outline_first":1,"outline_last":3,
             "summary":"s","question":"q"},
            {"title":"Bibliography","kind":"references","family":"reference","outline_first":7,"outline_last":12,
             "summary":"s","question":"q"}]}"#;
        let (script, _) = structure_stub(directory.path(), NUMBERED_OUTLINE, sections);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let session = stub_session(&cli, directory.path());
        let run = run_plan(&session, &numbered_resources(), &structure_plan(), 6).await;
        let draft = run.draft.expect("draft");
        assert_eq!(ranges(&draft), [(1, 3), (4, 6)]);
        assert_eq!(draft["sections"][0]["title"], "Setup");
        let repairs = run
            .warnings
            .iter()
            .filter(|warning| warning.kind != QualityWarningKind::OutlineEntriesDropped)
            .collect::<Vec<_>>();
        assert_eq!(repairs.len(), 1);
        let message = &repairs[0].message;
        assert_eq!(
            repairs[0].kind,
            crate::domain::QualityWarningKind::SectionsGroupingRepaired
        );
        assert!(message.contains("Bibliography"), "{message}");
        assert!(message.contains("Clipped \"Results\""), "{message}");
        assert!(message.contains("\"5 Conclusion\""), "{message}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_record_self_check_patches_to_the_grouping_as_flags() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let evidence = r#"[{"quote":"We show that pruning preserves accuracy.","page":1}]"#;
        let answer = format!(
            r#"{{"corrections":[
                {{"path":"/sections/0/pages","action":"replace","value_json":"{{\"start\":1,\"end\":1}}","reason":"r","evidence":{evidence}}},
                {{"path":"/sections/0/title","action":"replace","value_json":"\"Pruning preserves accuracy\"","reason":"r","evidence":{evidence}}}
            ]}}"#
        )
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
        let (script, _) = counting_stub(directory.path(), &answer);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let session = stub_session(&cli, directory.path());
        let resources = resources();
        let source = SourceText::new(&resources.paper.pages);
        let text = text_parts(&resources);
        let schema = plan_schema(&structure_plan());
        let view = CheckView {
            text: &text,
            source: &source,
            hide_objects: false,
            schema: &schema,
            model: openrouter::DEFAULT_MODEL,
        };
        let mut draft = json!({"outline": [], "sections": [{
            "title": "Results", "kind": "results", "family": "evidence",
            "outline_first": 0, "outline_last": 1, "pages": {"start": 1, "end": 2},
            "source_span": {"start_text": "a", "start_page": 1, "end_text": "b", "end_page": 2},
            "summary": "s", "question": "q"}]});
        let result = self_check(&mut draft, &view, &session)
            .await
            .expect("check");
        assert_eq!(result.status, StageStatus::Ran);
        assert_eq!(result.corrections[0].action, corrections::Action::Flag);
        assert_eq!(draft["sections"][0]["pages"], json!({"start": 1, "end": 2}));
        assert_eq!(draft["sections"][0]["title"], "Pruning preserves accuracy");
    }

    /// The context node's stub answer: a verbatim paper claim, a paper claim
    /// whose quote is not in the fixture, a dossier claim citing a known
    /// record, a dossier claim citing an invented one, and a background claim.
    const CONTEXT_ANSWER: &str = r#"{"context":{
        "lead":[
            {"text":"It compares a single-view estimator with a standard baseline.","basis":"paper",
             "evidence":[{"quote":"We compare our single-view estimator to the","page":1}],"work_ids":[]},
            {"text":"It claims optimality.","basis":"paper",
             "evidence":[{"quote":"Our estimator is provably optimal for every camera ever built.","page":1}],"work_ids":[]}],
        "before":[
            {"text":"UmeTrack was the multi-view tracker to beat.","basis":"dossier","evidence":[],"work_ids":["wumetrack"]},
            {"text":"An earlier tracker did the same.","basis":"dossier","evidence":[],"work_ids":["wnowhere"]}],
        "contribution":[{"text":"One view turns out to be enough.","basis":"background","evidence":[],"work_ids":[]}],
        "after":[],
        "read_alongside":[{"work_id":"wumetrack","title":"umetrack","authors":null,"year":null,
                           "relation":"predecessor","why":"The baseline it beats.","basis":"dossier"}],
        "reception_note":"Too recent to say how it was received."}}"#;

    /// A stub for the whole pipeline with the context node: every call has a
    /// usable answer and every prompt is logged.
    #[cfg(unix)]
    fn context_stub(directory: &Path) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let script = directory.join("stub-codex");
        let log = directory.join("prompts.log");
        let compact = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let core = r#"{"identity":{"title":"Paragraph Continuation","authors":[{"name":"A. Author","affiliation":null}]},"card":{"thesis":{"text":"One view is enough to beat the baseline.","evidence":[],"confidence":"high"}},"abstract":{"text":null,"page":null},"references":[]}"#;
        let sections = r#"{"sections":[{"title":"Setup","kind":"methods","pages":{"start":1,"end":1}},{"title":"Comparison","kind":"results","pages":{"start":2,"end":2}}]}"#;
        let body = r#"#!/bin/sh
prompt=$(cat)
printf '%s\n=====\n' "$prompt" >> "LOG"
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output-last-message" ]; then shift; output="$1"; fi
  shift
done
case "$prompt" in
  *"You are checking a draft record"*) printf '%s' '{"corrections":[]}' > "$output" ;;
  *"Some quotes in a record"*) printf '%s' '{"repairs":[]}' > "$output" ;;
  *"why this paper matters"*) printf '%s' 'CONTEXT' > "$output" ;;
  *"Heading candidates"*) printf '%s' '{"outline":[]}' > "$output" ;;
  *"logical reading units"*) printf '%s' 'SECTIONS' > "$output" ;;
  *) printf '%s' 'CORE' > "$output" ;;
esac
"#
        .replace("LOG", &log.display().to_string())
        .replace("CONTEXT", &compact(CONTEXT_ANSWER))
        .replace("SECTIONS", sections)
        .replace("CORE", core);
        std::fs::write(&script, body).expect("stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        (script, log)
    }

    fn umetrack_dossier() -> Dossier {
        Dossier {
            subject: None,
            references: vec![dossier::DossierWork {
                id: "wumetrack".to_owned(),
                title: Some("UmeTrack: Unified multi-view hand tracking".to_owned()),
                year: Some(2022),
                cited_by_count: Some(120),
                ..dossier::DossierWork::default()
            }],
            citing: Vec::new(),
            status: crate::domain::DossierStatus::Ok,
        }
    }

    #[cfg(unix)]
    async fn run_with_context(directory: &Path, dossier: Dossier) -> (ExtractRecord, String) {
        let (script, log) = context_stub(directory);
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let mut options = pipeline_options(directory, 2, 1.0);
        options.plan = Some(core_pipeline(Features::parse("context").expect("features")));
        options.dossier = dossier;
        let record = extract_with(&options, plan_backend(&cli, directory))
            .await
            .expect("record");
        (record, std::fs::read_to_string(log).expect("log"))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_downgrade_a_paper_claim_whose_quote_is_not_verbatim() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (record, _) = run_with_context(directory.path(), umetrack_dossier()).await;
        assert!(record.failures.is_empty(), "{:#?}", record.failures);
        assert!(record.succeeded(), "{:#?}", record.verification);
        let context = &record.artifacts.as_ref().expect("artifacts")["context"];
        assert_eq!(context["lead"][0]["basis"], "paper");
        assert_eq!(context["lead"][0]["evidence"][0]["page"], 1);
        assert_eq!(context["lead"][1]["basis"], "background");
        assert_eq!(context["lead"][1]["downgraded"], "quote_not_found");
        assert_eq!(context["lead"][1]["evidence"], json!([]));
        assert!(
            record
                .admission
                .iter()
                .any(|site| site.pointer == "/context/lead/1/evidence/0/quote"
                    && site.status == SiteStatus::Dropped),
            "the failing quote went through the ordinary admission"
        );
        assert_eq!(record.verification.repair, StageStatus::Ran);
        let counts = record.context.as_ref().expect("context counts");
        assert_eq!(counts.downgraded_quote_not_found, 1);
        assert_eq!(counts.paper_claims, 1);
        assert!(
            record
                .warnings
                .iter()
                .any(|warning| warning.kind == QualityWarningKind::ContextClaimsDowngraded)
        );
        assert_eq!(
            context["reception_note"],
            "Too recent to say how it was received."
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_downgrade_a_dossier_claim_that_cites_an_unknown_work() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (record, prompts) = run_with_context(directory.path(), umetrack_dossier()).await;
        let context = &record.artifacts.as_ref().expect("artifacts")["context"];
        assert_eq!(context["before"][0]["basis"], "dossier");
        assert_eq!(context["before"][0]["work_ids"], json!(["wumetrack"]));
        assert_eq!(context["before"][1]["basis"], "background");
        assert_eq!(context["before"][1]["downgraded"], "unknown_work");
        assert_eq!(context["before"][1]["work_ids"], json!([]));
        assert_eq!(
            context["contribution"][0]["basis"], "background",
            "background is shown, not withheld"
        );
        assert_eq!(
            context["read_alongside"][0]["title"],
            "UmeTrack: Unified multi-view hand tracking"
        );
        assert_eq!(context["read_alongside"][0]["year"], 2022);
        let counts = record.context.as_ref().expect("context counts");
        assert_eq!(counts.dossier_works, 1);
        assert_eq!(counts.dossier_claims, 1);
        assert_eq!(counts.background_claims, 3);
        assert_eq!(counts.downgraded_unknown_work, 1);
        assert_eq!(counts.unknown_work_ids, 1);

        let context_prompt = prompts
            .split("=====")
            .find(|prompt| prompt.contains("why this paper matters"))
            .expect("context prompt");
        assert!(
            context_prompt
                .contains("- [wumetrack] UmeTrack: Unified multi-view hand tracking (2022)")
        );
        assert!(context_prompt.contains("\"thesis\":\"One view is enough to beat the baseline.\""));
        assert!(
            context_prompt.contains("<<page 1>>"),
            "the paper itself is in the prompt"
        );
        let checks = prompts
            .split("=====")
            .filter(|prompt| prompt.contains("You are checking a draft record"))
            .collect::<Vec<_>>();
        assert_eq!(checks.len(), 1);
        assert!(
            !checks[0].contains("multi-view tracker to beat"),
            "the self-check does not see the context"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_run_the_context_node_with_an_empty_dossier() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (record, prompts) = run_with_context(directory.path(), Dossier::default()).await;
        assert!(record.succeeded(), "{:#?}", record.failures);
        let context = &record.artifacts.as_ref().expect("artifacts")["context"];
        assert_eq!(context["lead"][0]["basis"], "paper");
        assert_eq!(context["before"][0]["basis"], "background");
        assert_eq!(context["before"][0]["downgraded"], "unknown_work");
        assert!(context["read_alongside"][0]["work_id"].is_null());
        assert_eq!(context["read_alongside"][0]["basis"], "background");
        let counts = record.context.as_ref().expect("context counts");
        assert_eq!(counts.dossier_works, 0);
        assert_eq!(counts.dossier_claims, 0);
        assert_eq!(counts.downgraded_unknown_work, 2);
        assert!(prompts.contains("The dossier is empty"));
        let agreement = record.abstract_agreement.as_ref().expect("agreement");
        assert!(!agreement.model_found);
        assert_eq!(agreement.token_f1, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_refresh_only_the_context_over_a_seeded_core() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let (script, log) = context_stub(directory.path());
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let mut options = pipeline_options(directory.path(), 1, 1.0);
        options.plan = Some(context_pipeline());
        options.dossier = umetrack_dossier();
        options.seed = Some(
            json!({"card": {"thesis": {"text": "A seeded thesis.", "evidence": [], "confidence": "high"}}}),
        );
        let record = extract_with(&options, plan_backend(&cli, directory.path()))
            .await
            .expect("record");
        let prompts = std::fs::read_to_string(log).expect("log");
        assert_eq!(
            prompts.matches("=====").count(),
            2,
            "the context call and the quote repair only"
        );
        assert!(prompts.contains("A seeded thesis."));
        let artifacts = record.artifacts.as_ref().expect("artifacts");
        assert_eq!(artifacts["card"]["thesis"]["text"], "A seeded thesis.");
        assert_eq!(artifacts["context"]["before"][0]["basis"], "dossier");
        assert_eq!(record.verification.self_check, StageStatus::Disabled);
        assert!(record.abstract_agreement.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn should_fail_a_context_refresh_whose_context_call_failed() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("temporary directory");
        let script = directory.path().join("stub-codex");
        std::fs::write(
            &script,
            r#"#!/bin/sh
prompt=$(cat)
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output-last-message" ]; then shift; output="$1"; fi
  shift
done
printf '%s' 'not json' > "$output"
"#,
        )
        .expect("stub script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("executable");
        let cli = LocalCliAnalyzer::with_commands(&script, &script);
        let mut options = pipeline_options(directory.path(), 1, 1.0);
        options.plan = Some(context_pipeline());
        options.seed = Some(json!({
            "card": {"thesis": {"text": "A seeded thesis.", "evidence": [], "confidence": "high"}}
        }));
        let record = extract_with(&options, plan_backend(&cli, directory.path()))
            .await
            .expect("record");
        assert!(
            record.warnings.iter().any(|warning| {
                warning.kind == QualityWarningKind::CallFailed && warning.field == "context"
            }),
            "{:#?}",
            record.warnings
        );
        let outcome = crate::analysis::context_outcome(record);
        assert!(
            outcome.is_err_and(|error| error.to_string().contains("context refresh failed")),
            "a failed refresh is an error, not an old or empty context"
        );
    }

    #[test]
    fn should_warn_for_each_field_of_a_failed_or_skipped_plan_call() {
        let plan = core_pipeline(Features::parse("context").expect("features"));
        let failure = |stage: &str| Failure {
            stage: stage.to_owned(),
            chunk: None,
            error: "bad json".to_owned(),
            raw: None,
        };
        let failures = [failure("outline"), failure(CHECK_STAGE)];
        let skipped = ["context".to_owned(), "sections.retry".to_owned()];
        let warnings = call_warnings(&plan, &failures, &skipped);
        let shown = warnings
            .iter()
            .map(|warning| (warning.kind, warning.field.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            [
                (QualityWarningKind::CallFailed, "outline"),
                (QualityWarningKind::CallSkipped, "context"),
            ],
            "verification stages and plausibility retries report elsewhere"
        );
        assert!(warnings[0].message.contains("bad json"));
        assert!(warnings.iter().all(|warning| warning.kind.degrades()));
    }

    #[test]
    fn should_hash_every_prompt_and_schema_a_plan_uses() {
        let core = pipeline_texts(&core_pipeline(Features::default()), ReasoningEffort::Low);
        assert!(core.iter().any(|text| text == FIELDS_PROMPT));
        assert!(core.iter().any(|text| text == SECTIONS_SCHEMA));
        assert!(core.iter().any(|text| text == SECTIONS_GROUPED_SCHEMA));
        assert!(core.iter().any(|text| text == OUTLINE_SCHEMA));
        assert!(core.iter().any(|text| text == OUTLINE_PROMPT));
        assert!(core.iter().any(|text| text.contains(SECTIONS_FROM_OUTLINE)));
        assert!(core.iter().any(|text| text == CHECK_PROMPT));
        assert!(core.iter().any(|text| text.starts_with(SECTIONS_POLICY)));
        assert!(!core.iter().any(|text| text == OBJECTS_PROMPT));
        let all = pipeline_texts(&core_pipeline(Features::all()), ReasoningEffort::Low);
        assert!(all.iter().any(|text| text == OBJECTS_PROMPT));
        assert_ne!(
            core,
            pipeline_texts(&core_pipeline(Features::default()), ReasoningEffort::Medium)
        );
    }

    #[test]
    fn should_build_the_core_pipeline_and_its_optional_features() {
        let core = core_pipeline(Features::default());
        let names = core
            .calls
            .iter()
            .map(|call| call.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["core", "outline", "sections"]);
        assert!(!core.calls[0].fields.iter().any(|field| field == "sections"));
        assert!(!core.calls[0].fields.iter().any(|field| field == "outline"));
        assert_eq!(core.calls[0].fields.len(), CORE_FIELDS.len() - 2);
        assert!(core.calls.iter().all(|call| call.effort == Effort::Low));
        assert!(core.calls[0].requires.is_empty() && core.calls[1].requires.is_empty());
        assert_eq!(core.calls[2].requires, vec!["outline"]);

        let all = core_pipeline(Features::all());
        assert_eq!(all.calls.len(), 8);
        for call in &all.calls[3..7] {
            assert_eq!(call.requires, vec!["core", "outline", "sections"]);
        }
        for name in ["objects", "supercut", "analysis", "glossary", "context"] {
            assert!(all.calls.iter().any(|call| call.name == name), "{name}");
        }
    }

    #[test]
    fn should_run_the_context_node_on_the_strong_tier_after_the_calls_it_reads() {
        let mut plan = core_pipeline(Features::parse("context").expect("features"));
        let context = plan.calls.last().expect("context call").clone();
        assert_eq!(context.name, "context");
        assert_eq!(
            context.requires,
            vec!["core"],
            "it may run beside the logical units"
        );
        assert_eq!(context.effort, Effort::High);
        assert_eq!(plan.calls[0].effort, Effort::Low);
        assert_eq!(plan.model_for(&context), openrouter::DEFAULT_MODEL);
        plan.models.cheap = Some("cheap/model".to_owned());
        assert_eq!(plan.model_for(&context), "cheap/model");
        plan.models.strong = Some("strong/model".to_owned());
        assert_eq!(plan.model_for(&context), "strong/model");
        assert_eq!(plan.model_for(&plan.calls[0]), "cheap/model");

        let fanout = default_pipeline(
            CoreMode::Fanout,
            Features::parse("context").expect("features"),
        );
        let context = fanout.calls.last().expect("context call");
        assert_eq!(
            context.requires,
            [
                "identity",
                "type",
                "card",
                "question",
                "references",
                "relations"
            ]
        );
        let only = context_pipeline();
        assert_eq!(only.calls.len(), 1);
        assert!(only.calls[0].requires.is_empty());
        assert_eq!(only.verify.self_check, SelfCheckMode::None);
    }
}
