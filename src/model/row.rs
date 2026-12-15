//! Row IDs: one type per table, so a person's ID cannot be passed where a work's is meant.

use std::fmt;

use rusqlite::types::{Assign, FromSql, FromSqlResult, ToSql, ValueRef};
use serde::{Deserialize, Serialize};

macro_rules! row_id {
    ($($(#[$meta:meta])* $name:ident),* $(,)?) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub i64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl ToSql for $name {
            fn to_sql(&self, assign: Assign) -> rusqlite::Result<()> {
                self.0.to_sql(assign)
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                i64::column_result(value).map(Self)
            }
        }
    )*};
}

row_id!(
    /// A row of `work`.
    WorkId,
    /// A row of `person`.
    PersonId,
    /// A row of `venue`.
    VenueId,
    /// A row of `topic`.
    TopicId,
    /// A row of `cites`: one citation edge.
    CitesId,
    /// A row of `copy`: one file in the library.
    CopyId,
    /// A row of `passage`.
    PassageId,
    /// A row of `section`.
    SectionId,
    /// A row of `model_run`.
    ModelRunId,
    /// A row of `assertion`: one candidate value for a field.
    AssertionId,
    /// A row of `highlight`.
    HighlightId,
    /// A row of `list`: one reading list.
    ListId,
    /// A row of `list_node`.
    ListNodeId,
    /// A row of `event`: one reader action.
    EventId,
    /// A row of `tag`.
    TagId,
);
