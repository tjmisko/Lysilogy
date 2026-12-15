//! The SQLite store: opening, migrations, writes and graph queries.

use std::fmt;
use std::path::Path;

use rusqlite::Connection;

use crate::model::{AssertionId, PersonId, SubjectKind, VenueId, WorkId};

mod copy;
mod field;
mod query;
mod write;

pub use copy::{CopyChange, CopyFile, FileStamp, NewCopy, PageText, PdfInfo, Stats};
pub use field::{CitesField, Provenance, WorkField};
pub use query::{Citation, Coauthor, Neighbour, VenueYear, WorkSummary, WorkTopic};
pub use write::{NewPerson, NewTopic, NewVenue, NewWork, WorkIds};

/// Migrations in order. The store's `user_version` is the number applied.
const MIGRATIONS: &[&str] =
    &[include_str!("../../migrations/0001_graph.sql"), include_str!("../../migrations/0002_ingest.sql")];

/// A kind of row a lookup can fail to find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    Work,
    Citation,
    Assertion,
}

impl fmt::Display for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Work => "work",
            Self::Citation => "citation",
            Self::Assertion => "assertion",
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
    #[error("store schema version {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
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
        let mut store = Self { db };
        store.migrate()?;
        Ok(store)
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.db.pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    fn migrate(&mut self) -> Result<()> {
        let supported = MIGRATIONS.len() as i64;
        let found = self.schema_version()?;
        if found > supported {
            return Err(Error::SchemaTooNew { found, supported });
        }
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = self.db.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as i64 + 1)?;
            tx.commit()?;
        }
        Ok(())
    }
}
