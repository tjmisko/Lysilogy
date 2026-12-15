//! Field assertions: every candidate value for a descriptive field, and the column that
//! holds the current one.

use std::fmt::Write;
use std::sync::LazyLock;

use rusqlite::{OptionalExtension, ToSql, Transaction, params};

use super::{Error, Record, Result, Store};
use crate::model::{
    AssertionId, CitationRole, CitesId, Engagement, ModelRunId, PaperType, PassageId, ReadingDepth, Source,
    SubjectKind, Term, VenueId, WorkId, WorkKind, Year,
};

/// A value for one descriptive field of a work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkField {
    Title(String),
    Year(Year),
    Kind(WorkKind),
    Abstract(String),
    Venue(VenueId),
    CitedByCount(u32),
}

impl WorkField {
    fn column(&self) -> Column {
        match self {
            Self::Title(_) => Column::WorkTitle,
            Self::Year(_) => Column::WorkYear,
            Self::Kind(_) => Column::WorkKind,
            Self::Abstract(_) => Column::WorkAbstract,
            Self::Venue(_) => Column::WorkVenue,
            Self::CitedByCount(_) => Column::WorkCitedByCount,
        }
    }

    fn value(&self) -> &dyn ToSql {
        match self {
            Self::Title(text) | Self::Abstract(text) => text,
            Self::Year(year) => year,
            Self::Kind(kind) => kind,
            Self::Venue(venue) => venue,
            Self::CitedByCount(count) => count,
        }
    }
}

/// A value for one label of a citation edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CitesField {
    Role(CitationRole),
    Engagement(Engagement),
}

impl CitesField {
    fn column(self) -> Column {
        match self {
            Self::Role(_) => Column::CitesRole,
            Self::Engagement(_) => Column::CitesEngagement,
        }
    }

    fn value(&self) -> &dyn ToSql {
        match self {
            Self::Role(role) => role,
            Self::Engagement(engagement) => engagement,
        }
    }
}

/// A value a model proposes for a work. These fields have no column: every proposal is
/// kept, each with its run and, for a quoted value, the passage that supports it. A
/// judgment from a model is a model judgment; the reader's own has source `user`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "field", content = "value")]
pub enum ModelField {
    Thesis(String),
    PaperType(PaperType),
    HeadlineResult(String),
    Judgment { depth: ReadingDepth, reason: String },
    GlossaryTerm { term: String, definition: String },
}

impl ModelField {
    const NAMES: [&str; 5] = ["thesis", "paper_type", "headline_result", "judgment", "glossary_term"];

    fn name(&self) -> &'static str {
        let index = match self {
            Self::Thesis(_) => 0,
            Self::PaperType(_) => 1,
            Self::HeadlineResult(_) => 2,
            Self::Judgment { .. } => 3,
            Self::GlossaryTerm { .. } => 4,
        };
        Self::NAMES[index]
    }

    /// The stored value: text for a single value, a JSON object for a compound one.
    fn stored(&self) -> String {
        let json = serde_json::to_value(self).unwrap_or_default();
        match json.get("value") {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(value) => value.to_string(),
            None => String::new(),
        }
    }

    /// Reads back a stored value; `None` if the field or value is not one of these.
    pub(super) fn parse(name: &str, stored: &str) -> Option<Self> {
        let value = match name {
            "judgment" | "glossary_term" => serde_json::from_str(stored).ok()?,
            _ => serde_json::Value::String(stored.to_owned()),
        };
        serde_json::from_value(serde_json::json!({ "field": name, "value": value })).ok()
    }
}

/// Records a model's proposal for a work inside an open transaction.
pub(super) fn assert_model_in(
    tx: &Transaction,
    work: WorkId,
    field: &ModelField,
    provenance: Provenance,
) -> Result<AssertionId> {
    tx.execute(
        "INSERT INTO assertion (subject_kind, subject_id, field, value, source, run_id, passage_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        params![
            SubjectKind::Work,
            work,
            field.name(),
            field.stored(),
            provenance.source,
            provenance.run_id,
            provenance.passage_id
        ],
    )?;
    Ok(AssertionId(tx.last_insert_rowid()))
}

/// Where an asserted value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provenance {
    pub source: Source,
    /// The model run that produced the value.
    pub run_id: Option<ModelRunId>,
    /// The passage that supports the value.
    pub passage_id: Option<PassageId>,
}

impl From<Source> for Provenance {
    fn from(source: Source) -> Self {
        Self { source, run_id: None, passage_id: None }
    }
}

/// A column whose current value is recomputed from assertions. The column name doubles
/// as the assertion's field name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    WorkTitle,
    WorkYear,
    WorkKind,
    WorkAbstract,
    WorkVenue,
    WorkCitedByCount,
    CitesRole,
    CitesEngagement,
}

struct Layout {
    subject: SubjectKind,
    record: Record,
    table: &'static str,
    column: &'static str,
    /// A NOT NULL column keeps its value when every assertion is rejected.
    required: bool,
}

impl Column {
    const ALL: [Self; 8] = [
        Self::WorkTitle,
        Self::WorkYear,
        Self::WorkKind,
        Self::WorkAbstract,
        Self::WorkVenue,
        Self::WorkCitedByCount,
        Self::CitesRole,
        Self::CitesEngagement,
    ];

    const fn layout(self) -> Layout {
        let (column, required) = match self {
            Self::WorkTitle => ("title", true),
            Self::WorkYear => ("year", false),
            Self::WorkKind => ("kind", false),
            Self::WorkAbstract => ("abstract", false),
            Self::WorkVenue => ("venue_id", false),
            Self::WorkCitedByCount => ("cited_by_count", false),
            Self::CitesRole => ("role", false),
            Self::CitesEngagement => ("engagement", false),
        };
        match self {
            Self::CitesRole | Self::CitesEngagement => Layout {
                subject: SubjectKind::Cites,
                record: Record::Citation,
                table: "cites",
                column,
                required,
            },
            _ => Layout { subject: SubjectKind::Work, record: Record::Work, table: "work", column, required },
        }
    }

    fn find(subject: SubjectKind, name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|column| {
            let layout = column.layout();
            layout.subject == subject && layout.column == name
        })
    }
}

impl Store {
    /// Records a value for a field of a work and recomputes the field's current value.
    pub fn assert_work_field(
        &mut self,
        work: WorkId,
        field: &WorkField,
        provenance: Provenance,
    ) -> Result<AssertionId> {
        let tx = self.db.transaction()?;
        let id = assert_in(&tx, field.column(), work.0, field.value(), provenance)?;
        tx.commit()?;
        Ok(id)
    }

    /// Records a label for a citation edge and recomputes its current value.
    pub fn assert_cites_field(
        &mut self,
        cites: CitesId,
        field: CitesField,
        provenance: Provenance,
    ) -> Result<AssertionId> {
        let tx = self.db.transaction()?;
        let id = assert_in(&tx, field.column(), cites.0, field.value(), provenance)?;
        tx.commit()?;
        Ok(id)
    }

    /// Rejects an assertion; the field falls back to the next-ranked value.
    pub fn reject_assertion(&mut self, assertion: AssertionId) -> Result<()> {
        let tx = self.db.transaction()?;
        let (subject, subject_id, name): (SubjectKind, i64, String) = tx
            .query_row(
                "UPDATE assertion SET status = 'rejected' WHERE id = ?1 \
                 RETURNING subject_kind, subject_id, field",
                [assertion],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound { record: Record::Assertion, id: assertion.0 })?;
        match Column::find(subject, &name) {
            Some(column) => recompute(&tx, column, subject_id)?,
            None if subject == SubjectKind::Work && ModelField::NAMES.contains(&name.as_str()) => {}
            None => return Err(Error::UnknownField { assertion, subject, field: name }),
        }
        tx.commit()?;
        Ok(())
    }
}

/// Inserts a work field assertion inside an open transaction.
pub(super) fn assert_work_in(
    tx: &Transaction,
    work: WorkId,
    field: &WorkField,
    provenance: Provenance,
) -> Result<AssertionId> {
    assert_in(tx, field.column(), work.0, field.value(), provenance)
}

fn assert_in(
    tx: &Transaction,
    column: Column,
    subject_id: i64,
    value: &dyn ToSql,
    provenance: Provenance,
) -> Result<AssertionId> {
    let layout = column.layout();
    let exists: Option<i64> = tx
        .query_row(&format!("SELECT 1 FROM {} WHERE id = ?1", layout.table), [subject_id], |row| row.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(Error::NotFound { record: layout.record, id: subject_id });
    }
    // The newest assertion from this source, if it says the same thing with the same
    // support, is this assertion: asserting again neither duplicates it nor revives it
    // after a rejection.
    let newest: Option<(AssertionId, bool)> = tx
        .query_row(
            "SELECT id, value IS ?5 AND run_id IS ?6 AND passage_id IS ?7 FROM assertion \
             WHERE subject_kind = ?1 AND subject_id = ?2 AND field = ?3 AND source = ?4 \
             ORDER BY id DESC LIMIT 1",
            params![
                layout.subject,
                subject_id,
                layout.column,
                provenance.source,
                value,
                provenance.run_id,
                provenance.passage_id
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((id, true)) = newest {
        return Ok(id);
    }
    tx.execute(
        "INSERT INTO assertion (subject_kind, subject_id, field, value, source, run_id, passage_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        params![
            layout.subject,
            subject_id,
            layout.column,
            value,
            provenance.source,
            provenance.run_id,
            provenance.passage_id
        ],
    )?;
    let id = AssertionId(tx.last_insert_rowid());
    recompute(tx, column, subject_id)?;
    Ok(id)
}

/// SQL that ranks an assertion's source by precedence, built from `Source::ALL`.
static SOURCE_RANK: LazyLock<String> = LazyLock::new(|| {
    let arms = Source::ALL.iter().enumerate().fold(String::new(), |mut arms, (rank, source)| {
        // Writing to a String cannot fail.
        let _ = write!(arms, " WHEN '{source}' THEN {rank}");
        arms
    });
    format!("CASE source{arms} END")
});

/// Sets the column to the best non-rejected assertion: highest-precedence source, then newest.
fn recompute(tx: &Transaction, column: Column, subject_id: i64) -> Result<()> {
    let Layout { subject, table, column, required, .. } = column.layout();
    let best = format!(
        "(SELECT value FROM assertion WHERE subject_kind = '{subject}' AND subject_id = ?1 \
         AND field = '{column}' AND status <> 'rejected' ORDER BY {rank}, id DESC LIMIT 1)",
        rank = *SOURCE_RANK,
    );
    let value = if required { format!("COALESCE({best}, {column})") } else { best };
    tx.execute(&format!("UPDATE {table} SET {column} = {value} WHERE id = ?1"), [subject_id])?;
    Ok(())
}
