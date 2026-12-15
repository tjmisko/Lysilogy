//! Read-only graph queries.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, ToSql, params};
use serde::Serialize;

use super::browse::VenueRef;
use super::{Error, Record, Result, Store};
use crate::model::{CitationRole, CitesId, Engagement, PersonId, TopicId, VenueId, WorkId, Year};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Citation {
    pub id: CitesId,
    pub citing: WorkId,
    pub cited: WorkId,
    pub role: Option<CitationRole>,
    pub engagement: Option<Engagement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkSummary {
    pub id: WorkId,
    pub title: String,
    pub year: Option<Year>,
}

/// The most citation edges a neighbourhood read follows.
pub const MAX_HOPS: u32 = 3;
/// The most works a neighbourhood read returns.
pub const MAX_NEIGHBOURS: u32 = 2000;

/// Works near a starting work, nearest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbours {
    pub works: Vec<Neighbour>,
    /// Whether works within the hops were left out to keep to the limit.
    pub truncated: bool,
}

/// A work reached from a starting work by following citations in either direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Neighbour {
    pub work: WorkId,
    /// Fewest citation edges between the start and this work.
    pub hops: u32,
}

/// A person with how many works they share with someone: a co-author, or an author at a venue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonCount {
    pub person: PersonId,
    pub name: String,
    pub work_count: u32,
}

/// How many works a person or venue has in one year, and how many of them are in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct YearCount {
    pub year: Year,
    pub work_count: u32,
    pub library_count: u32,
}

/// A venue a person published in, with how many of their works and over which years.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonVenue {
    pub venue: VenueRef,
    pub work_count: u32,
    pub first_year: Option<Year>,
    pub last_year: Option<Year>,
}

/// A topic a work is about, with OpenAlex's score.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkTopic {
    pub topic: TopicId,
    pub name: String,
    pub score: f64,
}

fn summary(row: &rusqlite::Row) -> rusqlite::Result<WorkSummary> {
    Ok(WorkSummary { id: row.get(0)?, title: row.get(1)?, year: row.get(2)? })
}

impl Store {
    pub fn work(&self, work: WorkId) -> Result<WorkSummary> {
        self.db
            .query_row("SELECT id, title, year FROM work WHERE id = ?1", [work], summary)
            .optional()?
            .ok_or(Error::NotFound { record: Record::Work, id: work.0 })
    }

    /// Works this work cites, oldest first.
    pub fn references(&self, work: WorkId) -> Result<Vec<WorkSummary>> {
        self.collect(
            "SELECT w.id, w.title, w.year FROM cites c JOIN work w ON w.id = c.cited_id \
             WHERE c.citing_id = ?1 ORDER BY w.year IS NULL, w.year, w.id",
            &work,
        )
    }

    /// Works that cite this work, oldest first.
    pub fn cited_by(&self, work: WorkId) -> Result<Vec<WorkSummary>> {
        self.collect(
            "SELECT w.id, w.title, w.year FROM cites c JOIN work w ON w.id = c.citing_id \
             WHERE c.cited_id = ?1 ORDER BY w.year IS NULL, w.year, w.id",
            &work,
        )
    }

    /// Works within `max_hops` citation edges of `work`, ignoring direction, nearest
    /// first and by ID within a hop. The start itself is excluded. At most `limit` works
    /// are returned; hops are capped at [`MAX_HOPS`] and works at [`MAX_NEIGHBOURS`]
    /// whatever the caller asks, so one read cannot walk the whole graph.
    pub fn citation_neighbourhood(&self, work: WorkId, max_hops: u32, limit: u32) -> Result<Neighbours> {
        let limit = limit.min(MAX_NEIGHBOURS) as usize;
        let mut adjacent = self.db.prepare_cached(
            "SELECT cited_id FROM cites WHERE citing_id = ?1 UNION SELECT citing_id FROM cites WHERE cited_id = ?1",
        )?;
        let mut seen = HashSet::from([work]);
        let mut frontier = vec![work];
        let mut found = Neighbours { works: Vec::new(), truncated: false };
        for hops in 1..=max_hops.min(MAX_HOPS) {
            let room = limit - found.works.len();
            let mut next = Vec::new();
            // One work past the room shows that the limit cut this hop.
            'expand: for from in &frontier {
                let rows = adjacent.query_map([from], |row| row.get::<_, WorkId>(0))?;
                for near in rows {
                    let near = near?;
                    if seen.insert(near) {
                        next.push(near);
                    }
                    if next.len() > room {
                        break 'expand;
                    }
                }
            }
            next.sort_unstable();
            found.truncated = next.len() > room;
            next.truncate(room);
            found.works.extend(next.iter().map(|&near| Neighbour { work: near, hops }));
            if found.truncated || next.is_empty() {
                break;
            }
            frontier = next;
        }
        Ok(found)
    }

    /// A person's works, oldest first.
    pub fn author_works(&self, person: PersonId) -> Result<Vec<WorkSummary>> {
        self.collect(
            "SELECT w.id, w.title, w.year FROM authorship a JOIN work w ON w.id = a.work_id \
             WHERE a.person_id = ?1 ORDER BY w.year IS NULL, w.year, w.id",
            &person,
        )
    }

    /// People who share a work with `person`, most shared works first. With `since`, only
    /// works from that year on count, and works without a year are left out.
    pub fn coauthors(&self, person: PersonId, since: Option<Year>) -> Result<Vec<PersonCount>> {
        let mut statement = self.db.prepare(
            "SELECT p.id, p.name, COUNT(DISTINCT w.id) AS shared \
             FROM authorship mine \
             JOIN authorship theirs ON theirs.work_id = mine.work_id AND theirs.person_id <> mine.person_id \
             JOIN work w ON w.id = mine.work_id \
             JOIN person p ON p.id = theirs.person_id \
             WHERE mine.person_id = ?1 AND (?2 IS NULL OR w.year >= ?2) \
             GROUP BY p.id ORDER BY shared DESC, p.name, p.id",
        )?;
        let rows = statement.query_map(params![person, since], |row| {
            Ok(PersonCount { person: row.get(0)?, name: row.get(1)?, work_count: row.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many works a person wrote each year, in year order. Works without a year are
    /// left out.
    pub fn author_timeline(&self, person: PersonId) -> Result<Vec<YearCount>> {
        self.year_counts("authorship a JOIN work w ON w.id = a.work_id WHERE a.person_id = ?1", &person)
    }

    /// How many works a venue published each year, in year order. Works without a year
    /// are left out.
    pub fn venue_timeline(&self, venue: VenueId) -> Result<Vec<YearCount>> {
        self.year_counts("work w WHERE w.venue_id = ?1", &venue)
    }

    fn year_counts(&self, source: &str, id: &dyn ToSql) -> Result<Vec<YearCount>> {
        let mut statement = self.db.prepare(&format!(
            "SELECT w.year, COUNT(*), SUM(EXISTS (SELECT 1 FROM copy c WHERE c.work_id = w.id)) \
             FROM {source} AND w.year IS NOT NULL GROUP BY w.year ORDER BY w.year"
        ))?;
        let rows = statement.query_map([id], |row| {
            Ok(YearCount { year: row.get(0)?, work_count: row.get(1)?, library_count: row.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The venues a person published in, most of their works first; at most `limit`.
    pub fn author_venues(&self, person: PersonId, limit: u32) -> Result<Vec<PersonVenue>> {
        let mut statement = self.db.prepare(
            "SELECT v.id, v.name, v.kind, COUNT(*) AS works, MIN(w.year), MAX(w.year) \
             FROM authorship a JOIN work w ON w.id = a.work_id JOIN venue v ON v.id = w.venue_id \
             WHERE a.person_id = ?1 GROUP BY v.id ORDER BY works DESC, v.name, v.id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![person, limit], |row| {
            Ok(PersonVenue {
                venue: VenueRef { id: row.get(0)?, name: row.get(1)?, kind: row.get(2)? },
                work_count: row.get(3)?,
                first_year: row.get(4)?,
                last_year: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The people with the most works at a venue, most first; at most `limit`.
    pub fn venue_authors(&self, venue: VenueId, limit: u32) -> Result<Vec<PersonCount>> {
        let mut statement = self.db.prepare(
            "SELECT p.id, p.name, COUNT(*) AS works FROM work w \
             JOIN authorship a ON a.work_id = w.id JOIN person p ON p.id = a.person_id \
             WHERE w.venue_id = ?1 GROUP BY p.id ORDER BY works DESC, p.name, p.id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![venue, limit], |row| {
            Ok(PersonCount { person: row.get(0)?, name: row.get(1)?, work_count: row.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A citation edge with its current labels.
    pub fn citation(&self, cites: CitesId) -> Result<Citation> {
        self.db
            .query_row(
                "SELECT citing_id, cited_id, role, engagement FROM cites WHERE id = ?1",
                [cites],
                |row| {
                    Ok(Citation {
                        id: cites,
                        citing: row.get(0)?,
                        cited: row.get(1)?,
                        role: row.get(2)?,
                        engagement: row.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound { record: Record::Citation, id: cites.0 })
    }

    /// A work's topics, strongest first.
    pub fn work_topics(&self, work: WorkId) -> Result<Vec<WorkTopic>> {
        let mut statement = self.db.prepare(
            "SELECT t.id, t.name, wt.score FROM work_topic wt JOIN topic t ON t.id = wt.topic_id \
             WHERE wt.work_id = ?1 ORDER BY wt.score DESC, t.id",
        )?;
        let rows = statement.query_map([work], |row| {
            Ok(WorkTopic { topic: row.get(0)?, name: row.get(1)?, score: row.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn collect(&self, sql: &str, id: &dyn ToSql) -> Result<Vec<WorkSummary>> {
        let mut statement = self.db.prepare(sql)?;
        let rows = statement.query_map([id], summary)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
