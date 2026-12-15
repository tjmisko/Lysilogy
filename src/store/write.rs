//! Writing nodes and edges into the graph.

use std::collections::HashSet;

use rusqlite::types::FromSql;
use rusqlite::{Connection, OptionalExtension, ToSql, params};

use super::field::{WorkField, assert_work_in};
use super::{Error, Result, Store};
use crate::model::{
    ArxivId, CitesId, Doi, IssnL, OpenAlexAuthorId, OpenAlexSourceId, OpenAlexTopicId, OpenAlexWorkId, Orcid,
    PersonId, Source, TopicId, VenueId, VenueKind, WorkId, WorkKind, Year,
};

/// External identifiers. Any one that matches an existing work identifies it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct WorkIds {
    pub openalex: Option<OpenAlexWorkId>,
    pub doi: Option<Doi>,
    pub arxiv: Option<ArxivId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewWork {
    pub ids: WorkIds,
    pub title: String,
    pub year: Option<Year>,
    pub kind: Option<WorkKind>,
    pub abstract_text: Option<String>,
    pub venue: Option<VenueId>,
    pub cited_by_count: Option<u32>,
}

impl NewWork {
    /// The descriptive values this work carries, as field assertions.
    fn fields(&self) -> impl Iterator<Item = WorkField> {
        [
            Some(WorkField::Title(self.title.clone())),
            self.year.map(WorkField::Year),
            self.kind.map(WorkField::Kind),
            self.abstract_text.clone().map(WorkField::Abstract),
            self.venue.map(WorkField::Venue),
            self.cited_by_count.map(WorkField::CitedByCount),
        ]
        .into_iter()
        .flatten()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewPerson {
    pub openalex: Option<OpenAlexAuthorId>,
    pub orcid: Option<Orcid>,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewVenue {
    pub openalex: Option<OpenAlexSourceId>,
    pub issn_l: Option<IssnL>,
    pub name: String,
    pub kind: Option<VenueKind>,
    pub publisher: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewTopic {
    pub openalex: Option<OpenAlexTopicId>,
    pub name: String,
    pub field: Option<String>,
    pub domain: Option<String>,
}

impl Store {
    /// Finds the work matching any identifier, fills in identifiers it lacked, and records
    /// the descriptive values as assertions from `source`. Creates the work if none matches.
    pub fn upsert_work(&mut self, work: &NewWork, source: Source) -> Result<WorkId> {
        let WorkIds { openalex, doi, arxiv } = &work.ids;
        let tx = self.db.transaction()?;
        let matched = find_by_ids(
            &tx,
            "work",
            &[
                ("openalex_id", optional(openalex.as_ref())),
                ("doi", optional(doi.as_ref())),
                ("arxiv_id", optional(arxiv.as_ref())),
            ],
            Error::IdConflict,
        )?;
        let id = if let Some(id) = matched {
            tx.execute(
                "UPDATE work SET openalex_id = COALESCE(openalex_id, ?2), doi = COALESCE(doi, ?3), \
                 arxiv_id = COALESCE(arxiv_id, ?4) WHERE id = ?1",
                params![id, openalex, doi, arxiv],
            )?;
            id
        } else {
            tx.execute(
                "INSERT INTO work (openalex_id, doi, arxiv_id, title) VALUES (?1, ?2, ?3, ?4)",
                params![openalex, doi, arxiv, work.title],
            )?;
            WorkId(tx.last_insert_rowid())
        };
        for field in work.fields() {
            assert_work_in(&tx, id, &field, source.into())?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Finds the person by OpenAlex ID or ORCID, filling in the one it lacked, or creates
    /// them. Every name seen is kept as an alias.
    pub fn upsert_person(&mut self, person: &NewPerson) -> Result<PersonId> {
        let NewPerson { openalex, orcid, name } = person;
        let tx = self.db.transaction()?;
        let existing = find_by_ids(
            &tx,
            "person",
            &[("openalex_id", optional(openalex.as_ref())), ("orcid", optional(orcid.as_ref()))],
            Error::PersonIdConflict,
        )?;
        let id = if let Some(id) = existing {
            tx.execute(
                "UPDATE person SET openalex_id = COALESCE(openalex_id, ?2), orcid = COALESCE(orcid, ?3) \
                 WHERE id = ?1",
                params![id, openalex, orcid],
            )?;
            id
        } else {
            tx.execute(
                "INSERT INTO person (openalex_id, orcid, name) VALUES (?1, ?2, ?3)",
                params![openalex, orcid, name],
            )?;
            PersonId(tx.last_insert_rowid())
        };
        tx.execute(
            "INSERT OR IGNORE INTO person_alias (person_id, name) VALUES (?1, ?2)",
            params![id, name],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Finds the venue by OpenAlex ID or ISSN-L, filling in the one it lacked, or creates it.
    pub fn upsert_venue(&mut self, venue: &NewVenue) -> Result<VenueId> {
        let NewVenue { openalex, issn_l, name, kind, publisher } = venue;
        let tx = self.db.transaction()?;
        let existing = find_by_ids(
            &tx,
            "venue",
            &[("openalex_id", optional(openalex.as_ref())), ("issn_l", optional(issn_l.as_ref()))],
            Error::VenueIdConflict,
        )?;
        let id = if let Some(id) = existing {
            tx.execute(
                "UPDATE venue SET openalex_id = COALESCE(openalex_id, ?2), issn_l = COALESCE(issn_l, ?3) \
                 WHERE id = ?1",
                params![id, openalex, issn_l],
            )?;
            id
        } else {
            tx.execute(
                "INSERT INTO venue (openalex_id, issn_l, name, kind, publisher) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![openalex, issn_l, name, kind, publisher],
            )?;
            VenueId(tx.last_insert_rowid())
        };
        tx.commit()?;
        Ok(id)
    }

    /// Finds the topic by OpenAlex ID, or creates it.
    pub fn upsert_topic(&mut self, topic: &NewTopic) -> Result<TopicId> {
        let NewTopic { openalex, name, field, domain } = topic;
        let existing: Option<TopicId> = self
            .db
            .query_row("SELECT id FROM topic WHERE openalex_id = ?1", [openalex], |row| row.get(0))
            .optional()?;
        if let Some(id) = existing {
            return Ok(id);
        }
        self.db.execute(
            "INSERT INTO topic (openalex_id, name, field, domain) VALUES (?1, ?2, ?3, ?4)",
            params![openalex, name, field, domain],
        )?;
        Ok(TopicId(self.db.last_insert_rowid()))
    }

    /// Replaces a work's author list. A person listed twice keeps their first position.
    pub fn set_authors(&mut self, work: WorkId, authors: &[PersonId]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM authorship WHERE work_id = ?1", [work])?;
        let mut seen = HashSet::new();
        for (position, person) in authors.iter().filter(|p| seen.insert(**p)).enumerate() {
            tx.execute(
                "INSERT INTO authorship (work_id, position, person_id) VALUES (?1, ?2, ?3)",
                params![work, position as i64, person],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Replaces a work's topics, each with OpenAlex's score.
    pub fn set_topics(&mut self, work: WorkId, topics: &[(TopicId, f64)]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM work_topic WHERE work_id = ?1", [work])?;
        for (topic, score) in topics {
            tx.execute(
                "INSERT OR REPLACE INTO work_topic (work_id, topic_id, score) VALUES (?1, ?2, ?3)",
                params![work, topic, score],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds a citation edge, or returns the existing one.
    pub fn add_citation(&mut self, citing: WorkId, cited: WorkId, source: Source) -> Result<CitesId> {
        if citing == cited {
            return Err(Error::SelfCitation(citing));
        }
        self.db.execute(
            "INSERT INTO cites (citing_id, cited_id, source) VALUES (?1, ?2, ?3) \
             ON CONFLICT (citing_id, cited_id) DO NOTHING",
            params![citing, cited, source],
        )?;
        let id = self.db.query_row(
            "SELECT id FROM cites WHERE citing_id = ?1 AND cited_id = ?2",
            params![citing, cited],
            |row| row.get(0),
        )?;
        Ok(id)
    }
}

fn optional<T: ToSql>(id: Option<&T>) -> Option<&dyn ToSql> {
    id.map(|id| id as &dyn ToSql)
}

/// Finds the row of `table` that any of the given `(column, identifier)` pairs names.
/// Two identifiers naming different rows are refused with `conflict`.
fn find_by_ids<T: FromSql + Copy + Eq>(
    db: &Connection,
    table: &str,
    ids: &[(&str, Option<&dyn ToSql>)],
    conflict: fn(T, T) -> Error,
) -> Result<Option<T>> {
    let mut matched = None;
    for &(column, id) in ids {
        let Some(id) = id else { continue };
        let found: Option<T> = db
            .query_row(&format!("SELECT id FROM {table} WHERE {column} = ?1"), [id], |row| row.get(0))
            .optional()?;
        match (matched, found) {
            (Some(first), Some(second)) if first != second => return Err(conflict(first, second)),
            (None, Some(_)) => matched = found,
            _ => {}
        }
    }
    Ok(matched)
}
