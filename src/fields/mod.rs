//! Model fields: tasks a model runs on one paper, and admission of what it returns.
//!
//! Each task has a prompt and a JSON schema in `prompts/`; its prompt version is a hash
//! of both and the shared system prompt. A run is recorded in the ledger before and
//! after the call. Headings and quotes are kept only when verbatim on the page they
//! name or a neighbour (`admit`); each kept one becomes a passage. Nothing is checked
//! twice or repaired: a run that breaks the schema fails and says why.

mod admit;
mod batch;
mod provider;
mod report;

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

pub use admit::{Found, PageIndex};
pub use batch::Unfunded;
pub use provider::{CallError, Clients, Document, Effort, ModelAlias, PageImage, Provider, Reply, Request};
pub use report::report;

use crate::model::{
    CopyId, ModelRunId, ModelRunStatus, PageNumber, PaperType, ProviderKind, ReadingDepth, RunFailure, Task,
    Term, Usd, WorkId,
};
use crate::store::{
    self, ModelField, NewOutline, NewRun, NewUnit, PageSpan, PromptVersion, RunEnd, RunWrites, Store,
};

const SYSTEM: &str = include_str!("../../prompts/system.md");
/// A printed heading must have at least this many letters and digits to be matched.
const MIN_HEADING_CHARS: usize = 3;
/// A quote must have at least this many letters and digits to be matched.
const MIN_QUOTE_CHARS: usize = 15;
/// The most glossary terms a run may return.
const MAX_GLOSSARY_TERMS: usize = 15;

#[derive(Debug, thiserror::Error)]
pub enum FieldsError {
    #[error(transparent)]
    Store(#[from] store::Error),
    #[error("copy {0} has no extracted pages")]
    NotExtracted(CopyId),
    #[error("copy {0} is not identified, so it has no work to hold model fields")]
    NoWork(CopyId),
    #[error("could not read {}: {source}", path.display())]
    ReadPdf { path: PathBuf, source: std::io::Error },
    #[error("no {0} key could be read; check [providers.{0}] api_key_file in the config file")]
    NoKey(ProviderKind),
    #[error("the batch was not accepted: {0}")]
    BatchRefused(String),
    #[error("could not follow a batch: {0}")]
    Batch(CallError),
    #[error("a task panicked or was cancelled: {0}")]
    Join(#[from] tokio::task::JoinError),
}

pub type Result<T> = std::result::Result<T, FieldsError>;

/// A task's prompt and the schema of its reply.
fn task_files(task: Task) -> (&'static str, &'static str) {
    match task {
        Task::Structure => {
            (include_str!("../../prompts/structure.md"), include_str!("../../prompts/structure.schema.json"))
        }
        Task::Glance => {
            (include_str!("../../prompts/glance.md"), include_str!("../../prompts/glance.schema.json"))
        }
        Task::Glossary => {
            (include_str!("../../prompts/glossary.md"), include_str!("../../prompts/glossary.schema.json"))
        }
    }
}

pub const TASKS: [Task; 3] = [Task::Structure, Task::Glance, Task::Glossary];

/// One reply schema for every task: an object with a field per task, holding that
/// task's reply or null. The API renders the schema ahead of the paper, so a schema per
/// task would make each task write the paper to the cache again; with one schema, the
/// tasks after the first on a paper read it from the cache.
static REPLY_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    let mut properties = serde_json::Map::new();
    for task in TASKS {
        let schema: Value = serde_json::from_str(task_files(task).1).unwrap_or_default();
        properties.insert(task.as_str().to_owned(), json!({"anyOf": [schema, {"type": "null"}]}));
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": TASKS.map(Term::as_str),
        "properties": properties,
    })
});

/// The task's prompt and where its answer goes.
fn instructions(task: Task) -> String {
    format!(
        "{}\nPut your answer in the `{task}` field and set the other top-level fields to null.\n",
        task_files(task).0
    )
}

#[must_use]
pub fn prompt_version(task: Task) -> PromptVersion {
    let instructions = instructions(task);
    let mut parts = vec![SYSTEM, instructions.as_str()];
    parts.extend(TASKS.map(|task| task_files(task).1));
    PromptVersion::of(&parts)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StructureReply {
    outline: Vec<OutlineReply>,
    units: Vec<UnitReply>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OutlineReply {
    number: Option<String>,
    title: String,
    level: u8,
    page: PageNumber,
    printed_line: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitReply {
    title: String,
    synthesis: String,
    question: String,
    first_entry: Option<u32>,
    last_entry: Option<u32>,
    page_start: PageNumber,
    page_end: PageNumber,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlanceReply {
    thesis: String,
    paper_type: PaperType,
    headline_result: String,
    headline_quote: String,
    headline_page: PageNumber,
    judgment: ReadingDepth,
    judgment_reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlossaryReply {
    terms: Vec<TermReply>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TermReply {
    term: String,
    definition: String,
    first_use_quote: String,
    page: PageNumber,
}

/// What admission kept from a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admitted {
    pub writes: RunWrites,
    pub admitted: u32,
    pub dropped: u32,
}

/// A paper's pages as admission sees them.
pub struct PaperText<'a> {
    pub index: &'a PageIndex,
    pub page_count: u32,
    pub work: Option<WorkId>,
}

fn blank(texts: &[&str]) -> bool {
    texts.iter().any(|text| text.trim().is_empty())
}

/// Whether a title has at least `MIN_HEADING_CHARS` letters and digits, so that a
/// placeholder such as `x` fails.
fn named(title: &str) -> bool {
    title.chars().filter(|c| c.is_alphanumeric()).count() >= MIN_HEADING_CHARS
}

/// Admission's view of a paper, counting what it keeps and drops.
struct Checker<'a> {
    paper: &'a PaperText<'a>,
    admitted: u32,
    dropped: u32,
}

type Checked<T> = std::result::Result<T, String>;

impl Checker<'_> {
    fn find(&mut self, text: &str, page: PageNumber, min_chars: usize) -> Option<PageSpan> {
        let found = self.paper.index.find(text, page, min_chars);
        if found.is_some() {
            self.admitted += 1;
        } else {
            self.dropped += 1;
        }
        found.map(|found| PageSpan {
            page: found.page,
            first_word: found.first_word,
            last_word: found.last_word,
        })
    }

    fn past_end(&self, page: PageNumber) -> bool {
        page.get() > self.paper.page_count
    }

    fn work(&self) -> Checked<WorkId> {
        self.paper.work.ok_or_else(|| "the copy has no work".to_owned())
    }

    fn structure(&mut self, reply: StructureReply) -> Checked<RunWrites> {
        let mut units = Vec::with_capacity(reply.units.len());
        let mut ranges = Vec::with_capacity(reply.units.len());
        let mut next_entry = 0;
        for (at, unit) in reply.units.into_iter().enumerate() {
            if blank(&[&unit.synthesis, &unit.question]) || !named(&unit.title) {
                return Err(format!("unit {at} has a placeholder title or an empty synthesis or question"));
            }
            if unit.page_start > unit.page_end || self.past_end(unit.page_end) {
                return Err(format!("unit {at} spans pages {} to {}", unit.page_start, unit.page_end));
            }
            let range = match (unit.first_entry, unit.last_entry) {
                (None, None) => None,
                (Some(first), Some(last))
                    if first >= next_entry && first <= last && (last as usize) < reply.outline.len() =>
                {
                    next_entry = last + 1;
                    Some(first..=last)
                }
                (first, last) => {
                    return Err(format!("unit {at} names outline entries {first:?} to {last:?}"));
                }
            };
            ranges.push(range);
            units.push(NewUnit {
                title: unit.title,
                summary: unit.synthesis,
                question: unit.question,
                page_start: unit.page_start,
                page_end: unit.page_end,
            });
        }
        if units.is_empty() {
            return Err("no logical units".to_owned());
        }
        let mut outline = Vec::with_capacity(reply.outline.len());
        for (at, entry) in reply.outline.into_iter().enumerate() {
            if entry.level == 0 || self.past_end(entry.page) || blank(&[&entry.title]) {
                return Err(format!("outline entry {at} has level {}, page {}", entry.level, entry.page));
            }
            let Some(anchor) = self.find(&entry.printed_line, entry.page, MIN_HEADING_CHARS) else {
                continue;
            };
            let unit = ranges
                .iter()
                .position(|range| range.as_ref().is_some_and(|range| range.contains(&(at as u32))));
            outline.push(NewOutline {
                number: entry.number,
                title: entry.title,
                level: entry.level,
                anchor,
                unit,
            });
        }
        Ok(RunWrites::Structure { outline, units })
    }

    fn glance(&mut self, reply: GlanceReply) -> Checked<RunWrites> {
        if blank(&[&reply.thesis, &reply.headline_result, &reply.judgment_reason])
            || self.past_end(reply.headline_page)
        {
            return Err("an empty thesis, headline or reason, or a headline page past the end".to_owned());
        }
        let mut fields = vec![
            (ModelField::Thesis(reply.thesis), None),
            (ModelField::PaperType(reply.paper_type), None),
            (ModelField::Judgment { depth: reply.judgment, reason: reply.judgment_reason }, None),
        ];
        if let Some(quote) = self.find(&reply.headline_quote, reply.headline_page, MIN_QUOTE_CHARS) {
            fields.push((ModelField::HeadlineResult(reply.headline_result), Some(quote)));
        }
        Ok(RunWrites::Fields { work: self.work()?, fields })
    }

    fn glossary(&mut self, reply: GlossaryReply) -> Checked<RunWrites> {
        if reply.terms.len() > MAX_GLOSSARY_TERMS {
            return Err(format!("{} terms, more than {MAX_GLOSSARY_TERMS}", reply.terms.len()));
        }
        let mut fields = Vec::with_capacity(reply.terms.len());
        for term in reply.terms {
            if blank(&[&term.term, &term.definition]) || self.past_end(term.page) {
                return Err(format!("term {:?} is empty or on a page past the end", term.term));
            }
            if let Some(quote) = self.find(&term.first_use_quote, term.page, MIN_QUOTE_CHARS) {
                let field = ModelField::GlossaryTerm { term: term.term, definition: term.definition };
                fields.push((field, Some(quote)));
            }
        }
        Ok(RunWrites::Fields { work: self.work()?, fields })
    }
}

/// The task's field of a reply.
fn parse<T: serde::de::DeserializeOwned>(reply: &str, task: Task) -> Checked<T> {
    let mut reply: Value = serde_json::from_str(reply).map_err(|error| error.to_string())?;
    match reply.get_mut(task.as_str()).map(Value::take) {
        None | Some(Value::Null) => Err(format!("the reply has no `{task}` field")),
        Some(answer) => serde_json::from_value(answer).map_err(|error| format!("`{task}`: {error}")),
    }
}

/// Checks a reply against the rules its schema cannot state and keeps what is verbatim
/// on the page; `Err` says why the reply fails as a whole.
pub fn admit(task: Task, reply: &str, paper: &PaperText) -> Checked<Admitted> {
    let mut checker = Checker { paper, admitted: 0, dropped: 0 };
    let writes = match task {
        Task::Structure => checker.structure(parse(reply, task)?)?,
        Task::Glance => checker.glance(parse(reply, task)?)?,
        Task::Glossary => checker.glossary(parse(reply, task)?)?,
    };
    Ok(Admitted { writes, admitted: checker.admitted, dropped: checker.dropped })
}

/// `count` copies spread evenly over page counts, shortest to longest; every copy when
/// there are no more than `count`.
#[must_use]
pub fn spread_sample(mut copies: Vec<(CopyId, u32)>, count: usize) -> Vec<CopyId> {
    copies.sort_by_key(|&(id, pages)| (pages, id));
    let picks = count.min(copies.len());
    if picks == 0 {
        return Vec::new();
    }
    let (last, steps) = (copies.len() - 1, (picks - 1).max(1));
    (0..picks).map(|at| copies[at * last / steps].0).collect()
}

/// A paper loaded for model calls.
pub struct Paper {
    pub copy: CopyId,
    pub work: Option<WorkId>,
    pub page_count: u32,
    pub index: PageIndex,
    /// What Anthropic models get: the PDF, or the text when the PDF is too large.
    pub for_anthropic: Document,
    /// What OpenRouter models get.
    pub text: Document,
}

impl Paper {
    /// Reads the copy's pages from the store, holding its lock only for that, then the PDF.
    pub fn load(store: &Mutex<Store>, library: &Path, copy: CopyId) -> Result<Self> {
        let (card, pages, text) = {
            let store = lock(store);
            let card = store.copy_card(copy)?;
            let last =
                PageNumber::new(card.page_count.unwrap_or(0)).ok_or(FieldsError::NotExtracted(copy))?;
            let pages = store.pages(copy, PageNumber::FIRST, last)?;
            (card, pages, store.page_marked_text(copy)?)
        };
        if pages.is_empty() {
            return Err(FieldsError::NotExtracted(copy));
        }
        let page_count = card.page_count.unwrap_or(0);
        let index = PageIndex::new(pages.iter().map(|page| (page.number, page.text.as_str())));
        let path = library.join(card.path.as_str());
        let pdf = std::fs::read(&path).map_err(|source| FieldsError::ReadPdf { path, source })?;
        Ok(Self {
            copy,
            work: card.work,
            page_count,
            index,
            for_anthropic: Document::for_anthropic(&pdf, page_count, &text),
            text: Document::Text(text),
        })
    }

    fn text(&self) -> PaperText<'_> {
        PaperText { index: &self.index, page_count: self.page_count, work: self.work }
    }

    /// The call that runs a task's `instructions` on this paper with `model`.
    fn request<'a>(&'a self, model: ModelAlias, instructions: &'a str) -> Request<'a> {
        let document = match model.provider() {
            ProviderKind::Anthropic => &self.for_anthropic,
            ProviderKind::OpenRouter => &self.text,
        };
        Request {
            model,
            system: SYSTEM,
            document,
            instructions,
            schema_name: "fields",
            schema: &REPLY_SCHEMA,
            effort: Effort::Medium,
        }
    }
}

/// How a run ended and what it writes, from the provider's reply or why there is none
/// (with the cost of the failed call, when known).
fn settle(
    task: Task,
    reply: std::result::Result<Reply, (String, Option<Usd>)>,
    paper: &PaperText,
) -> (RunEnd, Option<RunWrites>) {
    let failed = |usage, cost, failure, output| RunEnd {
        usage,
        cost,
        failure: Some(failure),
        output,
        admitted: 0,
        dropped: 0,
    };
    match reply {
        Err((error, cost)) => (failed(None, cost, (RunFailure::Request, error), None), None),
        Ok(Reply { usage, cost, output: Err(failure), text }) => {
            (failed(Some(usage), cost, failure, (!text.is_empty()).then_some(text)), None)
        }
        Ok(Reply { usage, cost, output: Ok(output), .. }) => match admit(task, &output, paper) {
            Ok(kept) => {
                let end = RunEnd {
                    usage: Some(usage),
                    cost,
                    failure: None,
                    output: Some(output),
                    admitted: kept.admitted,
                    dropped: kept.dropped,
                };
                (end, Some(kept.writes))
            }
            Err(error) => (failed(Some(usage), cost, (RunFailure::Schema, error), Some(output)), None),
        },
    }
}

/// Shared state for running tasks.
pub struct Runner {
    pub store: Arc<Mutex<Store>>,
    pub clients: Arc<Clients>,
    pub library: PathBuf,
    pub budget: Usd,
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    // A panic while holding the lock leaves the store usable: every write is one
    // transaction, rolled back if it did not commit.
    store.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One finished run, for progress lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub copy: CopyId,
    pub task: Task,
    pub model: ModelAlias,
    pub run: ModelRunId,
    pub end: RunEnd,
    pub seconds: f64,
}

impl Runner {
    /// Runs `task` on `paper` with `model` and records it.
    pub async fn run(&self, paper: &Paper, task: Task, model: ModelAlias) -> Result<Outcome> {
        if !self.clients.has(model.provider()) {
            return Err(FieldsError::NoKey(model.provider()));
        }
        let version = prompt_version(task);
        let instructions = instructions(task);
        let request = paper.request(model, &instructions);
        let new = NewRun {
            provider: model.provider(),
            model: model.id(),
            task,
            prompt_version: &version,
            copy: paper.copy,
            estimate: request.estimate(),
        };
        let run = lock(&self.store).begin_run(&new, self.budget)?;
        let started = std::time::Instant::now();
        let reply = self.clients.complete(&request).await.map_err(|error| (error.to_string(), None));
        let (end, writes) = settle(task, reply, &paper.text());
        lock(&self.store).finish_run(run, &end, writes.as_ref())?;
        Ok(Outcome { copy: paper.copy, task, model, run, end, seconds: started.elapsed().as_secs_f64() })
    }

    /// Whether `task` already succeeded on `copy` with `model` and the current prompt, or
    /// waits in a batch.
    fn done(&self, copy: CopyId, task: Task, model: ModelAlias) -> Result<bool> {
        let version = prompt_version(task);
        let runs = lock(&self.store).runs(Some(copy), Some(task))?;
        Ok(runs.iter().any(|run| {
            let waiting = run.status == ModelRunStatus::Running && run.batch.is_some();
            let succeeded = run.status == ModelRunStatus::Succeeded;
            run.model == model.id() && run.prompt_version == version && (waiting || succeeded)
        }))
    }

    /// Runs each copy's `(task, model)` plan in order, so later tasks read the cached
    /// paper, with at most `parallel` copies at once. Tasks that already succeeded with
    /// the current prompt are skipped. `progress` sees each outcome or error as it arrives.
    pub async fn run_jobs(
        self: Arc<Self>,
        jobs: Vec<(CopyId, Vec<(Task, ModelAlias)>)>,
        parallel: usize,
        progress: impl Fn(Result<&Outcome>) + Send + Sync + 'static,
    ) -> Result<Vec<Outcome>> {
        let permits = Arc::new(Semaphore::new(parallel.max(1)));
        let progress = Arc::new(progress);
        let mut set = JoinSet::new();
        for (copy, plan) in jobs {
            let (runner, permits, progress) =
                (Arc::clone(&self), Arc::clone(&permits), Arc::clone(&progress));
            set.spawn(async move {
                let _permit = permits.acquire_owned().await;
                let mut outcomes = Vec::new();
                let mut paper = None;
                for (task, model) in plan {
                    match runner.job_task(&mut paper, copy, task, model).await {
                        Ok(None) => {}
                        Ok(Some(outcome)) => {
                            progress(Ok(&outcome));
                            outcomes.push(outcome);
                        }
                        Err(error) => progress(Err(error)),
                    }
                }
                outcomes
            });
        }
        let mut outcomes = Vec::new();
        while let Some(done) = set.join_next().await {
            outcomes.extend(done?);
        }
        Ok(outcomes)
    }

    async fn job_task(
        &self,
        paper: &mut Option<Paper>,
        copy: CopyId,
        task: Task,
        model: ModelAlias,
    ) -> Result<Option<Outcome>> {
        if self.done(copy, task, model)? {
            return Ok(None);
        }
        let paper = match paper {
            Some(paper) => paper,
            None => paper.insert(Paper::load(&self.store, &self.library, copy)?),
        };
        if task != Task::Structure && paper.work.is_none() {
            return Err(FieldsError::NoWork(copy));
        }
        self.run(paper, task, model).await.map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(number: u32) -> PageNumber {
        PageNumber::new(number).unwrap()
    }

    fn index() -> PageIndex {
        PageIndex::new([
            (
                page(1),
                "Sparse Models\nAbstract\nWe show that sparse models generalize better than dense ones.\n1 Introduction\nText.",
            ),
            (
                page(2),
                "2 Method\nA lasso is a penalized regression that sets small weights to zero.\n3 Results\nDone.",
            ),
        ])
    }

    fn paper(index: &PageIndex) -> PaperText<'_> {
        PaperText { index, page_count: 2, work: Some(WorkId(7)) }
    }

    /// A reply with `answer` in the task's field and null in the others.
    fn wrap(task: Task, answer: &str) -> String {
        let others: Vec<String> =
            TASKS.iter().filter(|&&other| other != task).map(|other| format!(r#""{other}":null"#)).collect();
        format!(r#"{{"{task}":{answer},{}}}"#, others.join(","))
    }

    const STRUCTURE: &str = r#"{"outline":[
        {"number":null,"title":"Abstract","level":1,"page":1,"printed_line":"Abstract"},
        {"number":"1","title":"Introduction","level":1,"page":1,"printed_line":"1 Introduction"},
        {"number":"2","title":"Method","level":1,"page":2,"printed_line":"2 Methods and Data"},
        {"number":"3","title":"Results","level":1,"page":1,"printed_line":"3 Results"}],
      "units":[
        {"title":"Claim","synthesis":"One. Two.","question":"What?","first_entry":0,"last_entry":1,"page_start":1,"page_end":1},
        {"title":"Evidence","synthesis":"One. Two.","question":"How?","first_entry":2,"last_entry":3,"page_start":2,"page_end":2}]}"#;

    #[test]
    fn should_keep_headings_found_on_their_page_or_a_neighbour_and_drop_the_rest() {
        let index = index();
        let kept = admit(Task::Structure, &wrap(Task::Structure, STRUCTURE), &paper(&index)).unwrap();
        assert_eq!((kept.admitted, kept.dropped), (3, 1), "\"2 Methods and Data\" is not printed");
        let RunWrites::Structure { outline, units } = kept.writes else { panic!("structure writes") };
        assert_eq!(units.len(), 2);
        let titles: Vec<_> =
            outline.iter().map(|entry| (entry.title.as_str(), entry.unit, entry.anchor.page.get())).collect();
        assert_eq!(titles, [("Abstract", Some(0), 1), ("Introduction", Some(0), 1), ("Results", Some(1), 2)]);
        assert_eq!(outline[1].anchor.first_word, 13);
    }

    #[test]
    fn should_fail_the_reply_when_units_overlap_run_backwards_or_leave_the_paper() {
        let index = index();
        let broken = [
            STRUCTURE.replace(r#""first_entry":2,"last_entry":3"#, r#""first_entry":1,"last_entry":3"#),
            STRUCTURE.replace(r#""first_entry":2,"last_entry":3"#, r#""first_entry":3,"last_entry":2"#),
            STRUCTURE.replace(r#""first_entry":2,"last_entry":3"#, r#""first_entry":2,"last_entry":9"#),
            STRUCTURE.replace(r#""first_entry":2,"last_entry":3"#, r#""first_entry":2,"last_entry":null"#),
            STRUCTURE.replace(r#""page_start":2,"page_end":2"#, r#""page_start":2,"page_end":3"#),
            STRUCTURE.replace(r#""page":2,"#, r#""page":0,"#),
            STRUCTURE.replace(r#""level":1,"page":2"#, r#""level":0,"page":2"#),
            STRUCTURE.replace(r#""title":"Claim""#, r#""title":" ""#),
            STRUCTURE.replace(r#""title":"Claim""#, r#""title":"x""#),
            STRUCTURE.replace(r#""title":"Claim""#, r#""title":"—…""#),
            STRUCTURE.replace(r#""units":["#, r#""extra":1,"units":["#),
            r#"{"outline":[],"units":[]}"#.to_owned(),
            "not json".to_owned(),
        ];
        for answer in broken {
            assert!(
                admit(Task::Structure, &wrap(Task::Structure, &answer), &paper(&index)).is_err(),
                "{answer}"
            );
        }
        let unanswered = [wrap(Task::Glance, "null"), r#"{"glance":null}"#.to_owned(), STRUCTURE.to_owned()];
        for answer in unanswered {
            assert!(admit(Task::Structure, &answer, &paper(&index)).is_err(), "{answer}");
        }
    }

    #[test]
    fn should_accept_page_spans_when_the_paper_has_no_usable_outline() {
        let index = index();
        let reply = r#"{"outline":[],"units":[{"title":"All","synthesis":"A. B.","question":"Why?",
            "first_entry":null,"last_entry":null,"page_start":1,"page_end":2}]}"#;
        let kept = admit(Task::Structure, &wrap(Task::Structure, reply), &paper(&index)).unwrap();
        assert_eq!((kept.admitted, kept.dropped), (0, 0));
    }

    fn glance(quote: &str, page_number: u32) -> String {
        let answer = format!(
            r#"{{"thesis":"Sparse models generalize better.","paper_type":"empirical",
            "headline_result":"Sparse beats dense.","headline_quote":"{quote}","headline_page":{page_number},
            "judgment":"skim","judgment_reason":"One result."}}"#
        );
        wrap(Task::Glance, &answer)
    }

    #[test]
    fn should_attach_the_quote_passage_to_the_headline_when_the_quote_is_verbatim() {
        let index = index();
        let kept = admit(
            Task::Glance,
            &glance("sparse models generalize better than dense ones", 1),
            &paper(&index),
        )
        .unwrap();
        assert_eq!((kept.admitted, kept.dropped), (1, 0));
        let RunWrites::Fields { work, fields } = kept.writes else { panic!("field writes") };
        assert_eq!(work, WorkId(7));
        assert_eq!(fields.len(), 4);
        assert!(matches!(&fields[2].0, ModelField::Judgment { depth: ReadingDepth::Skim, .. }));
        assert!(
            matches!((&fields[3].0, fields[3].1), (ModelField::HeadlineResult(_), Some(span)) if span.page == page(1))
        );
    }

    #[test]
    fn should_drop_the_headline_and_count_it_when_the_quote_is_not_on_the_page() {
        let index = index();
        let kept = admit(Task::Glance, &glance("sparse models always generalize better", 1), &paper(&index))
            .unwrap();
        assert_eq!((kept.admitted, kept.dropped), (0, 1));
        let RunWrites::Fields { fields, .. } = kept.writes else { panic!("field writes") };
        assert!(fields.iter().all(|(field, _)| !matches!(field, ModelField::HeadlineResult(_))));
        assert!(admit(Task::Glance, &glance("x", 3), &paper(&index)).is_err(), "page past the end");
        assert!(admit(Task::Glance, &glance("x", 1).replace("empirical", "essay"), &paper(&index)).is_err());
        let orphan = PaperText { work: None, ..paper(&index) };
        assert!(admit(Task::Glance, &glance("x", 1), &orphan).is_err());
    }

    #[test]
    fn should_keep_terms_with_verbatim_first_use_and_refuse_more_than_fifteen() {
        let index = index();
        let term = |quote: &str| {
            format!(
                r#"{{"term":"lasso","definition":"A penalized regression.","first_use_quote":"{quote}","page":2}}"#
            )
        };
        let reply = format!(
            r#"{{"terms":[{},{}]}}"#,
            term("A lasso is a penalized regression"),
            term("the lasso was invented")
        );
        let kept = admit(Task::Glossary, &wrap(Task::Glossary, &reply), &paper(&index)).unwrap();
        assert_eq!((kept.admitted, kept.dropped), (1, 1));
        let many = vec![term("A lasso is a penalized regression"); 16].join(",");
        assert!(
            admit(Task::Glossary, &wrap(Task::Glossary, &format!(r#"{{"terms":[{many}]}}"#)), &paper(&index))
                .is_err()
        );
    }

    #[test]
    fn should_spread_the_sample_over_lengths_when_picking_fewer_copies_than_exist() {
        let copies: Vec<(CopyId, u32)> = (1..=9).map(|id| (CopyId(id), 100 - id as u32)).collect();
        let ids = |picked: Vec<CopyId>| picked.into_iter().map(|copy| copy.0).collect::<Vec<_>>();
        assert_eq!(ids(spread_sample(copies.clone(), 3)), [9, 5, 1], "shortest, middle, longest");
        assert_eq!(ids(spread_sample(copies.clone(), 1)), [9]);
        assert!(spread_sample(copies, 0).is_empty());
        assert!(spread_sample(Vec::new(), 4).is_empty());
    }

    #[test]
    fn should_take_every_copy_when_the_sample_is_larger_than_the_library() {
        let copies = vec![(CopyId(1), 30), (CopyId(2), 10), (CopyId(3), 20)];
        assert_eq!(spread_sample(copies, 8), [CopyId(2), CopyId(3), CopyId(1)]);
    }

    #[test]
    fn should_change_the_prompt_version_when_the_task_differs() {
        assert_ne!(prompt_version(Task::Structure), prompt_version(Task::Glance));
        assert_eq!(prompt_version(Task::Glance), prompt_version(Task::Glance));
        assert_eq!(prompt_version(Task::Glance).as_str().len(), 12);
        for task in [Task::Structure, Task::Glance, Task::Glossary] {
            let schema: Value = serde_json::from_str(task_files(task).1).unwrap();
            assert_eq!(schema["additionalProperties"], false);
        }
    }
}
