//! The graph's data model: row IDs, external identifiers, closed vocabularies and units.
//!
//! Every type here round-trips through SQLite (`ToSql`/`FromSql`) and serde with the
//! same text or number the schema stores, so a value read back is always valid.

/// Implements `ToSql`, `FromSql`, `Serialize` and `Deserialize` through `Display` and
/// `FromStr`, for types stored as text.
macro_rules! text_codec {
    ($($name:ty),* $(,)?) => {$(
        impl rusqlite::types::ToSql for $name {
            fn to_sql(&self, assign: rusqlite::types::Assign) -> rusqlite::Result<()> {
                self.to_string().to_sql(assign)
            }
        }

        impl rusqlite::types::FromSql for $name {
            fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
                value.as_str()?.parse().map_err(|error| rusqlite::types::FromSqlError::Other(Box::new(error)))
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    )*};
}

mod identifier;
mod row;
mod unit;
mod vocabulary;

pub use identifier::{
    ArxivId, ContentHash, Doi, IdProblem, InvalidId, IssnL, LibraryPath, OpenAlexAuthor, OpenAlexAuthorId,
    OpenAlexEntity, OpenAlexId, OpenAlexSource, OpenAlexSourceId, OpenAlexTopic, OpenAlexTopicId,
    OpenAlexWork, OpenAlexWorkId, Orcid,
};
pub use row::{
    AssertionId, CitesId, CopyId, ModelRunId, PassageId, PersonId, SectionId, TopicId, VenueId, WorkId,
};
pub use unit::{PageNumber, Rect, WordIndex, Year};
pub use vocabulary::{
    AssertionStatus, CitationRole, CopyFormat, CopyVersion, Engagement, HighlightOrigin, Identification,
    ListEdgeKind, ListNodeKind, ModelRunStatus, ReadingStatus, SectionKind, Source, SubjectKind, Term,
    UnknownTerm, VenueKind, WorkKind,
};
