//! The SQLite store: opening, migrations, writes and graph queries.

use std::fmt;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::model::{
    AssertionId, CopyId, ListEdgeKind, ListId, ListNodeId, PersonId, SubjectKind, VenueId, WordIndex, WorkId,
};

mod browse;
mod copy;
mod curation;
mod field;
mod list;
mod query;
mod reader;
mod run;
mod write;

pub use browse::{
    AuthorRef, Authorship, CopyCard, CopyDetail, CopySource, LibraryEntry, NeighbourCard, Neighbourhood,
    Paged, Paging, Person, PersonDetail, ReadingState, Search, Venue, VenueDetail, VenueRef, WorkCard,
    WorkDetail,
};
pub use curation::{MarkState, Tag};
pub use list::{
    ListDetail, ListEdge, ListNode, ListNodePatch, ListOrder, ListPatch, ListSummary, NewListNode,
    OrderStrategy, StatusCounts,
};
pub use reader::{
    Event, EventsRecorded, Highlight, HistoryQuery, InspectedWork, NewEvent, NewHighlight, PageSpan,
    PageWords, Passage, Position, Session, Timeline, WorkHistory,
};

pub use copy::{CopyChange, CopyFile, FileStamp, NewCopy, PageText, PdfInfo, Stats};
pub use field::{CitesField, ModelField, Provenance, WorkField};
pub use query::{
    Citation, MAX_HOPS, MAX_NEIGHBOURS, Neighbour, Neighbours, PersonCount, PersonVenue, WorkSummary,
    WorkTopic, YearCount,
};
pub use run::{
    Anchor, BatchId, CopyFields, NewOutline, NewRun, NewUnit, PromptVersion, RunEnd, RunField, RunRecord,
    RunSection, RunWrites, Shown, TaskRuns, Usage,
};
pub use write::{NewPerson, NewTopic, NewVenue, NewWork, WorkIds};

/// Migrations in order. The store's `user_version` is the number applied.
const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_graph.sql"),
    include_str!("../../migrations/0002_ingest.sql"),
    include_str!("../../migrations/0003_reader.sql"),
    include_str!("../../migrations/0004_curation.sql"),
    include_str!("../../migrations/0005_model_fields.sql"),
    include_str!("../../migrations/0006_batches.sql"),
    include_str!("../../migrations/0007_work_kinds.sql"),
    include_str!("../../migrations/0008_meta.sql"),
    include_str!("../../migrations/0009_work_search.sql"),
];

/// The `meta` key holding the OpenAlex mapping version.
const OPENALEX_MAPPING_KEY: &str = "openalex_mapping";

/// A kind of row a lookup can fail to find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    Work,
    Citation,
    Assertion,
    Copy,
    Person,
    Venue,
    Highlight,
    List,
    ListNode,
    Tag,
    ModelRun,
}

impl fmt::Display for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Work => "work",
            Self::Citation => "citation",
            Self::Assertion => "assertion",
            Self::Copy => "copy",
            Self::Person => "person",
            Self::Venue => "venue",
            Self::Highlight => "highlight",
            Self::List => "list",
            Self::ListNode => "list node",
            Self::Tag => "tag",
            Self::ModelRun => "model run",
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error("{record} {id} not found")]
    NotFound { record: Record, id: i64 },
    #[error("identifiers point at different works: {0} and {1}")]
    IdConflict(WorkId, WorkId),
    #[error("identifiers point at different people: {0} and {1}")]
    PersonIdConflict(PersonId, PersonId),
    #[error("identifiers point at different venues: {0} and {1}")]
    VenueIdConflict(VenueId, VenueId),
    #[error("work {0} cannot cite itself")]
    SelfCitation(WorkId),
    #[error("assertion {assertion} names field {field:?}, which a {subject} does not have")]
    UnknownField { assertion: AssertionId, subject: SubjectKind, field: String },
    #[error("words {start} to {end} of copy {copy} are not on one extracted page")]
    PassageOutsidePage { copy: CopyId, start: WordIndex, end: WordIndex },
    #[error("a name or label must not be empty")]
    EmptyName,
    #[error("a list named {0:?} already exists")]
    ListNameTaken(String),
    #[error("a tag named {0:?} already exists")]
    TagNameTaken(String),
    #[error("work {work} is already in list {list}")]
    WorkAlreadyInList { list: ListId, work: WorkId },
    #[error("list node {0} stands for a work, whose title is its label")]
    WorkNodeLabel(ListNodeId),
    #[error("list {list} has no {kind} edge from node {from} to node {to}")]
    ListEdgeNotFound { list: ListId, from: ListNodeId, to: ListNodeId, kind: ListEdgeKind },
    #[error("the edge would close a cycle through nodes {}", join_ids(.0))]
    EdgeCycle(Vec<ListNodeId>),
    #[error("the order must name each node of list {0} exactly once")]
    OrderMismatch(ListId),
    #[error(
        "model budget: {spent:.2} USD spent or reserved, this call may cost up to {estimate:.2}, the budget is {budget:.2} (budget.max_usd)"
    )]
    OverBudget { spent: f64, estimate: f64, budget: f64 },
    #[error("migration {version} would leave a row of {table} pointing at a missing row")]
    MigrationForeignKey { version: i64, table: String },
    #[error("store schema version {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },
}

pub type Result<T> = std::result::Result<T, Error>;

/// Node IDs as `3 → 2 → 3`, for messages a reader sees.
fn join_ids(ids: &[ListNodeId]) -> String {
    ids.iter().map(ToString::to_string).collect::<Vec<_>>().join(" → ")
}

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    /// Opens a connection that refuses writes, for serving reads beside one writer.
    pub fn open_reader(path: &Path) -> Result<Self> {
        let store = Self::open(path)?;
        store.db.pragma_update(None, "query_only", true)?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> Result<Self> {
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // In WAL mode a commit then waits for no fsync; a crash loses at most the last
        // commits, never the database. Ingest commits many small writes.
        db.pragma_update(None, "synchronous", "NORMAL")?;
        // The server reads while ingest may write; wait for a lock instead of failing.
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut store = Self { db };
        store.migrate()?;
        Ok(store)
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.db.pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    /// The version of the OpenAlex-to-graph mapping the store's OpenAlex values were last
    /// derived with, or `None` if none was recorded.
    pub fn openalex_mapping(&self) -> Result<Option<u32>> {
        let version: Option<i64> = self
            .db
            .query_row("SELECT value FROM meta WHERE key = ?1", [OPENALEX_MAPPING_KEY], |row| row.get(0))
            .optional()?;
        Ok(version.map(|version| version as u32))
    }

    pub fn set_openalex_mapping(&mut self, version: u32) -> Result<()> {
        self.db.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
            params![OPENALEX_MAPPING_KEY, version],
        )?;
        Ok(())
    }

    fn migrate(&mut self) -> Result<()> {
        let supported = MIGRATIONS.len() as i64;
        let found = self.schema_version()?;
        if found > supported {
            return Err(Error::SchemaTooNew { found, supported });
        }
        if found == supported {
            return Ok(());
        }
        // A migration that rebuilds a table drops the old one, which with foreign keys on
        // would delete or null every row that points at it. Keys are off while migrations
        // run (the pragma has no effect inside a transaction) and checked before each commit.
        self.db.pragma_update(None, "foreign_keys", false)?;
        let migrated = self.apply_migrations(found as usize);
        self.db.pragma_update(None, "foreign_keys", true)?;
        migrated
    }

    fn apply_migrations(&mut self, from: usize) -> Result<()> {
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(from) {
            let version = index as i64 + 1;
            // Another process opening the store at the same time may have applied it since
            // the version was read; the write lock makes the second reading final.
            let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let applied: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
            if applied >= version {
                continue;
            }
            tx.execute_batch(sql)?;
            let broken: Option<String> =
                tx.query_row("PRAGMA foreign_key_check", [], |row| row.get(0)).optional()?;
            if let Some(table) = broken {
                return Err(Error::MigrationForeignKey { version, table });
            }
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_name_cycle_nodes_by_id_when_an_edge_closes_a_cycle() {
        let error = Error::EdgeCycle(vec![ListNodeId(3), ListNodeId(2), ListNodeId(3)]);
        assert_eq!(error.to_string(), "the edge would close a cycle through nodes 3 → 2 → 3");
    }
}
