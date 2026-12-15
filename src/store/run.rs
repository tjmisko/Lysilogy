//! Model runs: the spend ledger, the budget guard, and what a run writes (sections,
//! passages and model assertions) in the transaction that finishes it.

use std::fmt::Write;

use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::field::{ModelField, Provenance, assert_model_in};
use super::reader::{PageSpan, insert_passage};
use super::{Error, Record, Result, Store};
use crate::model::{
    AssertionId, CopyId, ModelRunId, ModelRunStatus, PageNumber, ProviderKind, RunFailure, SectionId,
    SectionKind, Source, Task, Timestamp, Usd, WordIndex, WorkId,
};

/// The first 12 hex digits of a SHA-256 over a task's prompts and schema, so a run
/// records exactly which instructions produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct PromptVersion(String);

impl PromptVersion {
    #[must_use]
    pub fn of(parts: &[&str]) -> Self {
        let mut hash = Sha256::new();
        for part in parts {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        let digest = hash.finalize();
        Self(digest[..6].iter().fold(String::new(), |mut hex, byte| {
            // Writing to a String cannot fail.
            let _ = write!(hex, "{byte:02x}");
            hex
        }))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl rusqlite::types::FromSql for PromptVersion {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Ok(Self(value.as_str()?.to_owned()))
    }
}

/// A Message Batches ID as Anthropic returns it (`msgbatch_...`). Only ASCII letters,
/// digits and underscores, so it can go in a URL path as it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct BatchId(String);

impl BatchId {
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        let valid =
            !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        valid.then(|| Self(id.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BatchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl rusqlite::types::FromSql for BatchId {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Self::parse(value.as_str()?).ok_or(rusqlite::types::FromSqlError::InvalidType)
    }
}

/// A run about to start.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRun<'a> {
    pub provider: ProviderKind,
    pub model: &'a str,
    pub task: Task,
    pub prompt_version: &'a PromptVersion,
    pub copy: CopyId,
    /// A cost the call will not exceed, reserved against the budget until it finishes.
    pub estimate: Usd,
}

/// Tokens a provider billed for one call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// Input read fresh, not from or into the cache.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq)]
pub struct RunEnd {
    pub usage: Option<Usage>,
    /// `None` when the cost is unknown; the run then keeps counting at its estimate.
    pub cost: Option<Usd>,
    pub failure: Option<(RunFailure, String)>,
    /// The JSON the model returned.
    pub output: Option<String>,
    /// Quotes and headings found verbatim on the page, and those that were not.
    pub admitted: u32,
    pub dropped: u32,
}

/// An outline entry whose printed line was found on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutline {
    pub number: Option<String>,
    pub title: String,
    pub level: u8,
    pub anchor: PageSpan,
    /// The position in `units` of the logical unit holding the entry.
    pub unit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUnit {
    pub title: String,
    pub summary: String,
    pub question: String,
    pub page_start: PageNumber,
    pub page_end: PageNumber,
}

/// What a successful run adds to the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunWrites {
    Structure {
        outline: Vec<NewOutline>,
        units: Vec<NewUnit>,
    },
    /// Model fields of the copy's work, each with the span of its admitted quote.
    Fields {
        work: WorkId,
        fields: Vec<(ModelField, Option<PageSpan>)>,
    },
}

/// One row of the ledger.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunRecord {
    pub id: ModelRunId,
    pub copy: CopyId,
    pub provider: ProviderKind,
    pub model: String,
    pub task: Task,
    pub prompt_version: PromptVersion,
    pub status: ModelRunStatus,
    pub failure: Option<RunFailure>,
    pub error: Option<String>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub usage: Usage,
    pub cost: Option<Usd>,
    pub admitted: u32,
    pub dropped: u32,
    /// The batch the run was sent in, when it went through the Message Batches API.
    pub batch: Option<BatchId>,
}

impl RunRecord {
    /// Seconds from start to finish.
    #[must_use]
    pub fn wall_seconds(&self) -> Option<f64> {
        let finished = self.finished_at?.get();
        Some((finished - self.started_at.get()).as_seconds_f64())
    }
}

/// Where a heading or quote sits in the copy: copy-wide words `start_word` through
/// `end_word` of one page, and their text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Anchor {
    pub page: PageNumber,
    pub start_word: WordIndex,
    pub end_word: WordIndex,
    pub text: String,
}

/// Reads an anchor from four columns starting at `at`: page, start, end and text.
fn anchor(row: &rusqlite::Row, at: usize) -> rusqlite::Result<Option<Anchor>> {
    let Some(page) = row.get(at)? else { return Ok(None) };
    Ok(Some(Anchor {
        page,
        start_word: row.get(at + 1)?,
        end_word: row.get(at + 2)?,
        text: row.get(at + 3)?,
    }))
}

/// A model field as a run asserted it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunField {
    pub assertion: AssertionId,
    #[serde(flatten)]
    pub field: ModelField,
    /// The passage that supports it.
    pub anchor: Option<Anchor>,
}

/// A section as a run wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunSection {
    pub id: SectionId,
    pub kind: SectionKind,
    pub ordinal: u32,
    pub parent: Option<SectionId>,
    pub level: Option<u8>,
    pub number: Option<String>,
    pub title: String,
    pub summary: Option<String>,
    pub question: Option<String>,
    pub page_start: Option<PageNumber>,
    pub page_end: Option<PageNumber>,
    /// An outline entry's printed heading; a unit's first kept heading.
    pub anchor: Option<Anchor>,
}

/// The fields one run wrote, as the reader is shown them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shown<T> {
    pub run: ModelRunId,
    pub model: String,
    pub items: Vec<T>,
}

/// A task's newest run on a copy, and the run whose fields are shown.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskRuns {
    pub task: Task,
    pub latest: Option<RunRecord>,
    pub shown: Option<ModelRunId>,
}

/// A copy's model fields: for each task, the newest successful run of the preferred
/// model, else the newest successful run of any model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CopyFields {
    pub copy: CopyId,
    pub work: Option<WorkId>,
    pub tasks: Vec<TaskRuns>,
    /// Logical units first, then outline entries, each in order.
    pub sections: Option<Shown<RunSection>>,
    pub glance: Option<Shown<RunField>>,
    pub glossary: Option<Shown<RunField>>,
}

const RUN_COLUMNS: &str = "id, subject_id, provider, model, task, prompt_version, status, failure, error, \
     started_at, finished_at, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, \
     admitted, dropped, batch_id";

fn run_record(row: &rusqlite::Row) -> rusqlite::Result<RunRecord> {
    let tokens =
        |at: usize| -> rusqlite::Result<u64> { Ok(row.get::<_, Option<i64>>(at)?.unwrap_or(0) as u64) };
    let cost: Option<f64> = row.get(15)?;
    Ok(RunRecord {
        id: row.get(0)?,
        copy: row.get(1)?,
        provider: row.get(2)?,
        model: row.get(3)?,
        task: row.get(4)?,
        prompt_version: row.get(5)?,
        status: row.get(6)?,
        failure: row.get(7)?,
        error: row.get(8)?,
        started_at: row.get(9)?,
        finished_at: row.get(10)?,
        usage: Usage {
            input_tokens: tokens(11)?,
            output_tokens: tokens(12)?,
            cache_read_tokens: tokens(13)?,
            cache_write_tokens: tokens(14)?,
        },
        cost: cost.and_then(|cost| Usd::try_from(cost).ok()),
        admitted: row.get::<_, Option<u32>>(16)?.unwrap_or(0),
        dropped: row.get::<_, Option<u32>>(17)?.unwrap_or(0),
        batch: row.get(18)?,
    })
}

/// Recorded costs, plus the estimate of each run whose cost is unknown.
fn spent(db: &rusqlite::Connection) -> Result<f64> {
    let sql = "SELECT COALESCE(SUM(COALESCE(cost_usd, estimate_usd, 0)), 0) FROM model_run";
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

impl Store {
    /// Everything spent on models: recorded costs, and the estimate of each run whose
    /// cost is unknown (running, or failed in transport).
    pub fn model_spend(&self) -> Result<Usd> {
        Ok(Usd::try_from(spent(&self.db)?).unwrap_or(Usd::ZERO))
    }

    /// Records a run as started, unless spend so far plus its estimate would pass `budget`.
    pub fn begin_run(&mut self, run: &NewRun, budget: Usd) -> Result<ModelRunId> {
        let tx = self.db.transaction()?;
        let spent = spent(&tx)?;
        if spent + run.estimate.get() > budget.get() {
            return Err(Error::OverBudget { spent, estimate: run.estimate.get(), budget: budget.get() });
        }
        tx.execute(
            "INSERT INTO model_run (provider, model, task, prompt_version, subject_kind, subject_id, started_at, \
             status, estimate_usd) VALUES (?1, ?2, ?3, ?4, 'copy', ?5, ?6, ?7, ?8)",
            params![
                run.provider,
                run.model,
                run.task,
                run.prompt_version.as_str(),
                run.copy,
                Timestamp::now(),
                ModelRunStatus::Running,
                run.estimate.get()
            ],
        )?;
        let id = ModelRunId(tx.last_insert_rowid());
        tx.commit()?;
        Ok(id)
    }

    /// Finishes a run and, if it succeeded, writes what it found in the same transaction.
    pub fn finish_run(&mut self, id: ModelRunId, end: &RunEnd, writes: Option<&RunWrites>) -> Result<()> {
        let tx = self.db.transaction()?;
        let copy: CopyId = tx
            .query_row("SELECT subject_id FROM model_run WHERE id = ?1", [id], |row| row.get(0))
            .optional()?
            .ok_or(Error::NotFound { record: Record::ModelRun, id: id.0 })?;
        let usage = end.usage.unwrap_or_default();
        let status = if end.failure.is_some() { ModelRunStatus::Failed } else { ModelRunStatus::Succeeded };
        tx.execute(
            "UPDATE model_run SET finished_at = ?2, status = ?3, failure = ?4, error = ?5, input_tokens = ?6, \
             output_tokens = ?7, cache_read_tokens = ?8, cache_write_tokens = ?9, cost_usd = ?10, output = ?11, \
             admitted = ?12, dropped = ?13 WHERE id = ?1",
            params![
                id,
                Timestamp::now(),
                status,
                end.failure.as_ref().map(|(failure, _)| *failure),
                end.failure.as_ref().map(|(_, error)| error),
                end.usage.map(|_| usage.input_tokens as i64),
                end.usage.map(|_| usage.output_tokens as i64),
                end.usage.map(|_| usage.cache_read_tokens as i64),
                end.usage.map(|_| usage.cache_write_tokens as i64),
                end.cost.map(Usd::get),
                end.output,
                end.admitted,
                end.dropped
            ],
        )?;
        match writes {
            Some(RunWrites::Structure { outline, units }) => write_structure(&tx, id, copy, outline, units)?,
            Some(RunWrites::Fields { work, fields }) => {
                for (field, span) in fields {
                    let passage = match span {
                        Some(span) => insert_passage(&tx, copy, *span)?,
                        None => None,
                    };
                    let provenance =
                        Provenance { source: Source::Model, run_id: Some(id), passage_id: passage };
                    assert_model_in(&tx, *work, field, provenance)?;
                }
            }
            None => {}
        }
        tx.commit()?;
        Ok(())
    }

    /// The model fields of `copy`; `preferred` names the model ID wanted for a task.
    pub fn copy_fields(&self, copy: CopyId, preferred: impl Fn(Task) -> &'static str) -> Result<CopyFields> {
        let card = self.copy_card(copy)?;
        let mut fields = CopyFields {
            copy,
            work: card.work,
            tasks: Vec::new(),
            sections: None,
            glance: None,
            glossary: None,
        };
        for task in [Task::Structure, Task::Glance, Task::Glossary] {
            let runs = self.runs(Some(copy), Some(task))?;
            let succeeded = |run: &&RunRecord| run.status == ModelRunStatus::Succeeded;
            let shown = runs
                .iter()
                .filter(succeeded)
                .find(|run| run.model == preferred(task))
                .or_else(|| runs.iter().find(succeeded));
            if let Some(run) = shown {
                let (id, model) = (run.id, run.model.clone());
                match task {
                    Task::Structure => {
                        fields.sections = Some(Shown { run: id, model, items: self.run_sections(id)? });
                    }
                    Task::Glance => {
                        fields.glance = Some(Shown { run: id, model, items: self.run_fields(id)? });
                    }
                    Task::Glossary => {
                        fields.glossary = Some(Shown { run: id, model, items: self.run_fields(id)? });
                    }
                }
            }
            let shown = shown.map(|run| run.id);
            fields.tasks.push(TaskRuns { task, latest: runs.into_iter().next(), shown });
        }
        Ok(fields)
    }

    /// Marks runs as sent in `batch`.
    pub fn set_run_batch(&mut self, runs: &[ModelRunId], batch: &BatchId) -> Result<()> {
        let tx = self.db.transaction()?;
        for run in runs {
            tx.execute("UPDATE model_run SET batch_id = ?2 WHERE id = ?1", params![run, batch.as_str()])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Batches with runs still waiting for their results, oldest first.
    pub fn pending_batches(&self) -> Result<Vec<BatchId>> {
        let mut statement = self.db.prepare_cached(
            "SELECT batch_id FROM model_run WHERE batch_id IS NOT NULL AND status = 'running' \
             GROUP BY batch_id ORDER BY MIN(id)",
        )?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The runs of `batch` still waiting for their results.
    pub fn batch_runs(&self, batch: &BatchId) -> Result<Vec<RunRecord>> {
        let mut statement = self.db.prepare_cached(&format!(
            "SELECT {RUN_COLUMNS} FROM model_run WHERE batch_id = ?1 AND status = 'running' ORDER BY id"
        ))?;
        let rows = statement.query_map([batch.as_str()], run_record)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Extracted copies that belong to a work, with their page counts, by ID.
    pub fn identified_copies(&self) -> Result<Vec<(CopyId, u32)>> {
        let mut statement = self.db.prepare_cached(
            "SELECT id, pages FROM copy WHERE work_id IS NOT NULL AND extracted_at IS NOT NULL \
             AND extract_error IS NULL AND pages > 0 ORDER BY id",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Runs newest first; only those of `task` on `copy` when given.
    pub fn runs(&self, copy: Option<CopyId>, task: Option<Task>) -> Result<Vec<RunRecord>> {
        let mut statement = self.db.prepare_cached(&format!(
            "SELECT {RUN_COLUMNS} FROM model_run WHERE subject_kind = 'copy' \
             AND (?1 IS NULL OR subject_id = ?1) AND (?2 IS NULL OR task = ?2) ORDER BY id DESC"
        ))?;
        let rows = statement.query_map(params![copy, task], run_record)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The sections a run wrote, units first, each kind in order.
    pub fn run_sections(&self, run: ModelRunId) -> Result<Vec<RunSection>> {
        let mut statement = self.db.prepare_cached(
            "SELECT s.id, s.kind, s.ordinal, s.parent_id, s.level, s.number, s.title, s.summary, s.question, \
             s.page_start, s.page_end, p.page, p.start_word, p.end_word, p.text FROM section s \
             LEFT JOIN passage p ON p.id = s.start_passage_id WHERE s.run_id = ?1 \
             ORDER BY s.kind = 'outline', s.ordinal",
        )?;
        let rows = statement.query_map([run], |row| {
            Ok(RunSection {
                id: row.get(0)?,
                kind: row.get(1)?,
                ordinal: row.get(2)?,
                parent: row.get(3)?,
                level: row.get(4)?,
                number: row.get(5)?,
                title: row.get(6)?,
                summary: row.get(7)?,
                question: row.get(8)?,
                page_start: row.get(9)?,
                page_end: row.get(10)?,
                anchor: anchor(row, 11)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The model fields a run asserted, with the text of each supporting passage.
    pub fn run_fields(&self, run: ModelRunId) -> Result<Vec<RunField>> {
        let mut statement = self.db.prepare_cached(
            "SELECT a.id, a.field, a.value, p.page, p.start_word, p.end_word, p.text FROM assertion a \
             LEFT JOIN passage p ON p.id = a.passage_id WHERE a.run_id = ?1 AND a.status != 'rejected' \
             ORDER BY a.id",
        )?;
        let rows = statement.query_map([run], |row| {
            Ok((row.get(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, anchor(row, 3)?))
        })?;
        let mut fields = Vec::new();
        for row in rows {
            let (assertion, name, value, anchor) = row?;
            if let Some(field) = ModelField::parse(&name, &value) {
                fields.push(RunField { assertion, field, anchor });
            }
        }
        Ok(fields)
    }
}

fn write_structure(
    tx: &Transaction,
    run: ModelRunId,
    copy: CopyId,
    outline: &[NewOutline],
    units: &[NewUnit],
) -> Result<()> {
    let mut unit_ids = Vec::with_capacity(units.len());
    for (ordinal, unit) in units.iter().enumerate() {
        tx.execute(
            "INSERT INTO section (copy_id, run_id, kind, ordinal, title, summary, question, page_start, page_end) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                copy,
                run,
                SectionKind::Unit,
                ordinal as u32,
                unit.title,
                unit.summary,
                unit.question,
                unit.page_start,
                unit.page_end
            ],
        )?;
        unit_ids.push(SectionId(tx.last_insert_rowid()));
    }
    let mut first_passage: Vec<Option<i64>> = vec![None; units.len()];
    for (ordinal, entry) in outline.iter().enumerate() {
        let Some(passage) = insert_passage(tx, copy, entry.anchor)? else { continue };
        let parent = entry.unit.and_then(|unit| unit_ids.get(unit).copied());
        tx.execute(
            "INSERT INTO section (copy_id, run_id, kind, ordinal, parent_id, level, number, title, page_start, \
             page_end, start_passage_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10)",
            params![
                copy,
                run,
                SectionKind::Outline,
                ordinal as u32,
                parent,
                entry.level,
                entry.number,
                entry.title,
                entry.anchor.page,
                passage.0
            ],
        )?;
        if let Some(slot) = entry.unit.and_then(|unit| first_passage.get_mut(unit)) {
            slot.get_or_insert(passage.0);
        }
    }
    for (unit, passage) in unit_ids.iter().zip(first_passage) {
        if passage.is_some() {
            tx.execute("UPDATE section SET start_passage_id = ?2 WHERE id = ?1", params![unit, passage])?;
        }
    }
    Ok(())
}
