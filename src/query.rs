//! Read-only graph queries.

use rusqlite::{OptionalExtension, params};

use crate::graph::{CitesId, PersonId, TopicId, VenueId, WorkId};
use crate::store::{Error, Result, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Citation {
    pub id: CitesId,
    pub citing: WorkId,
    pub cited: WorkId,
    pub role: Option<String>,
    pub engagement: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkSummary {
    pub id: WorkId,
    pub title: String,
    pub year: Option<i64>,
}

/// A work reached from a starting work by following citations in either direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbour {
    pub work: WorkId,
    /// Fewest citation edges between the start and this work.
    pub hops: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coauthor {
    pub person: PersonId,
    pub name: String,
    pub shared_works: u32,
}

fn summary(row: &rusqlite::Row) -> rusqlite::Result<WorkSummary> {
    Ok(WorkSummary { id: WorkId(row.get(0)?), title: row.get(1)?, year: row.get(2)? })
}

impl Store {
    pub fn work(&self, work: WorkId) -> Result<WorkSummary> {
        self.db
            .query_row("SELECT id, title, year FROM work WHERE id = ?1", [work.0], summary)
            .optional()?
            .ok_or(Error::NotFound("work"))
    }

    /// Works this work cites, oldest first.
    pub fn references(&self, work: WorkId) -> Result<Vec<WorkSummary>> {
        self.collect(
            "SELECT w.id, w.title, w.year FROM cites c JOIN work w ON w.id = c.cited_id \
             WHERE c.citing_id = ?1 ORDER BY w.year IS NULL, w.year, w.id",
            work.0,
        )
    }

    /// Works that cite this work, oldest first.
    pub fn cited_by(&self, work: WorkId) -> Result<Vec<WorkSummary>> {
        self.collect(
            "SELECT w.id, w.title, w.year FROM cites c JOIN work w ON w.id = c.citing_id \
             WHERE c.cited_id = ?1 ORDER BY w.year IS NULL, w.year, w.id",
            work.0,
        )
    }

    /// Every work within `max_hops` citation edges of `work`, ignoring direction,
    /// nearest first. The start itself is excluded.
    pub fn citation_neighbourhood(&self, work: WorkId, max_hops: u32) -> Result<Vec<Neighbour>> {
        let mut statement = self.db.prepare(
            "WITH RECURSIVE walk(id, hops) AS ( \
                 SELECT ?1, 0 \
                 UNION \
                 SELECT CASE WHEN c.citing_id = walk.id THEN c.cited_id ELSE c.citing_id END, walk.hops + 1 \
                 FROM walk JOIN cites c ON c.citing_id = walk.id OR c.cited_id = walk.id \
                 WHERE walk.hops < ?2 \
             ) \
             SELECT id, MIN(hops) AS hops FROM walk WHERE id <> ?1 GROUP BY id ORDER BY hops, id",
        )?;
        let rows = statement.query_map(params![work.0, max_hops], |row| {
            Ok(Neighbour { work: WorkId(row.get(0)?), hops: row.get(1)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A person's works, oldest first.
    pub fn author_works(&self, person: PersonId) -> Result<Vec<WorkSummary>> {
        self.collect(
            "SELECT w.id, w.title, w.year FROM authorship a JOIN work w ON w.id = a.work_id \
             WHERE a.person_id = ?1 ORDER BY w.year IS NULL, w.year, w.id",
            person.0,
        )
    }

    /// People who share a work with `person`, most shared works first. With `since`, only
    /// works from that year on count, and works without a year are left out.
    pub fn coauthors(&self, person: PersonId, since: Option<i64>) -> Result<Vec<Coauthor>> {
        let mut statement = self.db.prepare(
            "SELECT p.id, p.name, COUNT(DISTINCT w.id) AS shared \
             FROM authorship mine \
             JOIN authorship theirs ON theirs.work_id = mine.work_id AND theirs.person_id <> mine.person_id \
             JOIN work w ON w.id = mine.work_id \
             JOIN person p ON p.id = theirs.person_id \
             WHERE mine.person_id = ?1 AND (?2 IS NULL OR w.year >= ?2) \
             GROUP BY p.id ORDER BY shared DESC, p.name, p.id",
        )?;
        let rows = statement.query_map(params![person.0, since], |row| {
            Ok(Coauthor { person: PersonId(row.get(0)?), name: row.get(1)?, shared_works: row.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many works a venue published each year, in year order. Works without a year
    /// are left out.
    pub fn venue_timeline(&self, venue: VenueId) -> Result<Vec<(i64, u32)>> {
        let mut statement = self.db.prepare(
            "SELECT year, COUNT(*) FROM work WHERE venue_id = ?1 AND year IS NOT NULL \
             GROUP BY year ORDER BY year",
        )?;
        let rows = statement.query_map([venue.0], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A citation edge with its current labels.
    pub fn citation(&self, cites: CitesId) -> Result<Citation> {
        self.db
            .query_row(
                "SELECT citing_id, cited_id, role, engagement FROM cites WHERE id = ?1",
                [cites.0],
                |row| {
                    Ok(Citation {
                        id: cites,
                        citing: WorkId(row.get(0)?),
                        cited: WorkId(row.get(1)?),
                        role: row.get(2)?,
                        engagement: row.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound("citation"))
    }

    /// A work's topics, strongest first.
    pub fn work_topics(&self, work: WorkId) -> Result<Vec<(TopicId, String, f64)>> {
        let mut statement = self.db.prepare(
            "SELECT t.id, t.name, wt.score FROM work_topic wt JOIN topic t ON t.id = wt.topic_id \
             WHERE wt.work_id = ?1 ORDER BY wt.score DESC, t.id",
        )?;
        let rows =
            statement.query_map([work.0], |row| Ok((TopicId(row.get(0)?), row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn collect(&self, sql: &str, id: i64) -> Result<Vec<WorkSummary>> {
        let mut statement = self.db.prepare(sql)?;
        let rows = statement.query_map([id], summary)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
