//! Reads for browsing: the library, work and copy details, search, and the graph pages
//! of works, people and venues. Every type here is what the HTTP API serves.

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::Serialize;

use super::curation::{work_mark, work_tag_ids};
use super::query::{Neighbours, PersonCount, PersonVenue, WorkTopic, YearCount};
use super::write::WorkIds;
use super::{Error, Record, Result, Store};
use crate::model::{
    ContentHash, CopyFormat, CopyId, CopyVersion, Identification, LibraryPath, OpenAlexAuthorId,
    OpenAlexSourceId, Orcid, PersonId, ReadingStatus, TagId, Timestamp, VenueId, VenueKind, WorkId, WorkKind,
    WorkMark, Year,
};

/// Authors shown on a work card; `author_count` tells how many more there are.
const CARD_AUTHORS: u32 = 5;
/// Search terms beyond this many are ignored.
const MAX_TERMS: usize = 8;
/// The most works a person read returns: library works first, then the most cited.
const MAX_PERSON_WORKS: u32 = 500;
/// The most co-authors a person read returns.
const MAX_COAUTHORS: usize = 100;
/// The most venues a person read returns.
const MAX_PERSON_VENUES: u32 = 50;
/// The most library works a venue read returns.
const MAX_VENUE_LIBRARY_WORKS: u32 = 200;
/// The most frequent authors a venue read returns.
const MAX_VENUE_AUTHORS: u32 = 50;

/// A window into a long result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paging {
    pub offset: u32,
    pub limit: u32,
}

/// One window of a result, with the size of the whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Paged<T> {
    pub total: u32,
    pub offset: u32,
    pub items: Vec<T>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthorRef {
    pub id: PersonId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VenueRef {
    pub id: VenueId,
    pub name: String,
    pub kind: Option<VenueKind>,
}

/// What a list of works shows for each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkCard {
    pub id: WorkId,
    pub title: String,
    pub year: Option<Year>,
    pub kind: Option<WorkKind>,
    pub venue: Option<VenueRef>,
    /// The first authors in byline order.
    pub authors: Vec<AuthorRef>,
    pub author_count: u32,
    /// OpenAlex's count of citing works, which the graph holds only some of.
    pub cited_by_count: Option<u32>,
    /// Whether a file of this work is in the library.
    pub in_library: bool,
    pub mark: Option<WorkMark>,
    pub tags: Vec<TagId>,
}

/// A file in the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CopyCard {
    pub id: CopyId,
    pub work: Option<WorkId>,
    pub path: LibraryPath,
    pub format: CopyFormat,
    pub version: CopyVersion,
    pub page_count: Option<u32>,
    pub identified_by: Option<Identification>,
    /// Why Poppler could not read the file, if it could not.
    pub extract_error: Option<String>,
}

/// What the reader needs to serve a copy's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopySource {
    pub path: LibraryPath,
    pub hash: ContentHash,
    pub format: CopyFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReadingState {
    pub status: ReadingStatus,
    pub updated_at: Timestamp,
}

/// One entry of the library: a work with its files, or a file whose work is unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryEntry {
    pub title: String,
    pub work: Option<WorkCard>,
    pub copies: Vec<CopyCard>,
    pub reading_state: Option<ReadingState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Authorship {
    pub id: PersonId,
    pub name: String,
    pub orcid: Option<Orcid>,
    pub position: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Venue {
    pub id: VenueId,
    pub openalex: Option<OpenAlexSourceId>,
    pub name: String,
    pub kind: Option<VenueKind>,
    pub publisher: Option<String>,
}

/// Everything the graph holds about a work, without model fields.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkDetail {
    pub id: WorkId,
    pub ids: WorkIds,
    pub title: String,
    pub year: Option<Year>,
    pub kind: Option<WorkKind>,
    /// The abstract as OpenAlex gives it.
    #[serde(rename = "abstract")]
    pub abstract_text: Option<String>,
    pub venue: Option<Venue>,
    pub authors: Vec<Authorship>,
    pub topics: Vec<WorkTopic>,
    pub cited_by_count: Option<u32>,
    /// Citation edges in the graph, each way.
    pub references_in_graph: u32,
    pub cited_by_in_graph: u32,
    pub copies: Vec<CopyCard>,
    pub reading_state: Option<ReadingState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CopyDetail {
    #[serde(flatten)]
    pub copy: CopyCard,
    pub pdf_title: Option<String>,
    pub pdf_author: Option<String>,
    pub added_at: Timestamp,
    pub work_card: Option<WorkCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Person {
    pub id: PersonId,
    pub openalex: Option<OpenAlexAuthorId>,
    pub orcid: Option<Orcid>,
    pub name: String,
    /// Other spellings of the name seen in bylines.
    pub aliases: Vec<String>,
}

/// A person over time: works per year, their works oldest first (library works and the
/// most cited when there are too many), who they wrote with and where they published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonDetail {
    pub person: Person,
    pub timeline: Vec<YearCount>,
    pub works: Vec<WorkCard>,
    pub work_total: u32,
    /// Most shared works first.
    pub coauthors: Vec<PersonCount>,
    pub coauthor_total: u32,
    pub venues: Vec<PersonVenue>,
}

/// A venue over time: works per year, one window of its works newest first, its library
/// works newest first, and the people with the most works there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VenueDetail {
    pub venue: Venue,
    pub timeline: Vec<YearCount>,
    pub works: Paged<WorkCard>,
    pub library_works: Vec<WorkCard>,
    pub authors: Vec<PersonCount>,
}

/// A work in a citation neighbourhood.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NeighbourCard {
    pub hops: u32,
    #[serde(flatten)]
    pub work: WorkCard,
}

/// Works near a start work, and the citation edges among them and the start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Neighbourhood {
    pub start: WorkCard,
    pub works: Vec<NeighbourCard>,
    /// `[citing, cited]` pairs.
    pub edges: Vec<(WorkId, WorkId)>,
    /// Whether works beyond the limit were left out.
    pub truncated: bool,
}

/// A search query: whitespace-separated terms, each of which must match.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Search {
    patterns: Vec<String>,
}

impl Search {
    /// Splits `query` into at most `MAX_TERMS` terms. `%`, `_` and `\` match themselves.
    #[must_use]
    pub fn new(query: &str) -> Self {
        let escape = |term: &str| {
            let mut pattern = String::from("%");
            for c in term.chars() {
                if matches!(c, '%' | '_' | '\\') {
                    pattern.push('\\');
                }
                pattern.push(c);
            }
            pattern.push('%');
            pattern
        };
        Self { patterns: query.split_whitespace().take(MAX_TERMS).map(escape).collect() }
    }

    pub(super) fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// `AND` of one condition per term, each built by `condition` from the parameter
    /// name; `TRUE` with no terms.
    pub(super) fn sql(&self, condition: impl Fn(&str) -> String) -> String {
        if self.patterns.is_empty() {
            return "TRUE".to_owned();
        }
        let parts: Vec<String> =
            (1..=self.patterns.len()).map(|index| format!("({})", condition(&format!("?{index}")))).collect();
        parts.join(" AND ")
    }
}

/// A term matches a work's title or an author's name.
fn work_matches(work: &str, param: &str) -> String {
    format!(
        "{work}.title LIKE {param} ESCAPE '\\' OR EXISTS (SELECT 1 FROM authorship a JOIN person p \
         ON p.id = a.person_id WHERE a.work_id = {work}.id AND p.name LIKE {param} ESCAPE '\\')"
    )
}

const COPY_COLUMNS: &str = "id, work_id, path, format, version, pages, identified_by, extract_error";

fn copy_card(row: &rusqlite::Row) -> rusqlite::Result<CopyCard> {
    Ok(CopyCard {
        id: row.get(0)?,
        work: row.get(1)?,
        path: row.get(2)?,
        format: row.get(3)?,
        version: row.get(4)?,
        page_count: row.get(5)?,
        identified_by: row.get(6)?,
        extract_error: row.get(7)?,
    })
}

const VENUE_COLUMNS: &str = "id, openalex_id, name, kind, publisher";

fn venue(row: &rusqlite::Row) -> rusqlite::Result<Venue> {
    Ok(Venue {
        id: row.get(0)?,
        openalex: row.get(1)?,
        name: row.get(2)?,
        kind: row.get(3)?,
        publisher: row.get(4)?,
    })
}

fn collect<T>(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    map: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut statement = db.prepare_cached(sql)?;
    let rows = statement.query_map(params, map)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn work_card(db: &Connection, work: WorkId) -> Result<WorkCard> {
    let card = db
        .prepare_cached(
            "SELECT w.title, w.year, w.kind, w.cited_by_count, v.id, v.name, v.kind, \
             EXISTS (SELECT 1 FROM copy c WHERE c.work_id = w.id), \
             (SELECT COUNT(*) FROM authorship a WHERE a.work_id = w.id) \
             FROM work w LEFT JOIN venue v ON v.id = w.venue_id WHERE w.id = ?1",
        )?
        .query_row([work], |row| {
            let venue = match row.get::<_, Option<VenueId>>(4)? {
                Some(id) => Some(VenueRef { id, name: row.get(5)?, kind: row.get(6)? }),
                None => None,
            };
            Ok(WorkCard {
                id: work,
                title: row.get(0)?,
                year: row.get(1)?,
                kind: row.get(2)?,
                cited_by_count: row.get(3)?,
                venue,
                in_library: row.get(7)?,
                author_count: row.get(8)?,
                authors: Vec::new(),
                mark: None,
                tags: Vec::new(),
            })
        })
        .optional()?;
    let mut card = card.ok_or(Error::NotFound { record: Record::Work, id: work.0 })?;
    card.authors = collect(
        db,
        "SELECT p.id, p.name FROM authorship a JOIN person p ON p.id = a.person_id \
         WHERE a.work_id = ?1 ORDER BY a.position LIMIT ?2",
        params![work, CARD_AUTHORS],
        |row| Ok(AuthorRef { id: row.get(0)?, name: row.get(1)? }),
    )?;
    card.mark = work_mark(db, work)?.map(|state| state.mark);
    card.tags = work_tag_ids(db, work)?;
    Ok(card)
}

fn work_cards(db: &Connection, works: &[WorkId]) -> Result<Vec<WorkCard>> {
    works.iter().map(|work| work_card(db, *work)).collect()
}

pub(super) fn reading_state(db: &Connection, work: WorkId) -> Result<Option<ReadingState>> {
    let state = db
        .prepare_cached("SELECT status, updated_at FROM reading_state WHERE work_id = ?1")?
        .query_row([work], |row| Ok(ReadingState { status: row.get(0)?, updated_at: row.get(1)? }))
        .optional()?;
    Ok(state)
}

fn count(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<u32> {
    Ok(db.prepare_cached(sql)?.query_row(params, |row| row.get(0))?)
}

/// The patterns, then the limit and offset, as positional parameters.
fn search_params(search: &Search, paging: Paging) -> impl Iterator<Item = rusqlite::types::Value> + '_ {
    search
        .patterns
        .iter()
        .map(|pattern| rusqlite::types::Value::Text(pattern.clone()))
        .chain([i64::from(paging.limit), i64::from(paging.offset)].map(rusqlite::types::Value::Integer))
}

impl Store {
    /// The library: each work with a file in it, and each file whose work is unknown,
    /// ordered by title (by path for a file without a work). Search terms match the
    /// title, an author's name or a file's path.
    pub fn library(&self, search: &Search, paging: Paging) -> Result<Paged<LibraryEntry>> {
        let condition = search.sql(|param| {
            format!(
                "entry.title LIKE {param} ESCAPE '\\' \
                 OR EXISTS (SELECT 1 FROM authorship a JOIN person p ON p.id = a.person_id \
                     WHERE a.work_id = entry.work_id AND p.name LIKE {param} ESCAPE '\\') \
                 OR EXISTS (SELECT 1 FROM copy c WHERE (c.work_id = entry.work_id OR c.id = entry.copy_id) \
                     AND c.path LIKE {param} ESCAPE '\\')"
            )
        });
        let entries = format!(
            "WITH entry(work_id, copy_id, title) AS ( \
                 SELECT w.id, NULL, w.title FROM work w \
                 WHERE w.id IN (SELECT work_id FROM copy WHERE work_id IS NOT NULL) \
                 UNION ALL SELECT NULL, c.id, c.path FROM copy c WHERE c.work_id IS NULL) \
             SELECT work_id, copy_id, title, COUNT(*) OVER () FROM entry WHERE {condition} \
             ORDER BY title COLLATE NOCASE, work_id, copy_id"
        );
        let terms = search.patterns.len();
        let sql = format!("{entries} LIMIT ?{} OFFSET ?{}", terms + 1, terms + 2);
        let rows: Vec<(Option<WorkId>, Option<CopyId>, String, u32)> =
            collect(&self.db, &sql, params_from_iter(search_params(search, paging)), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
        let total = match rows.first() {
            Some(row) => row.3,
            None if paging.offset == 0 => 0,
            None => {
                let sql = format!("SELECT COUNT(*) FROM ({entries})");
                count(&self.db, &sql, params_from_iter(search.patterns.iter()))?
            }
        };
        let mut items = Vec::with_capacity(rows.len());
        for (work, copy, title, _) in rows {
            items.push(match (work, copy) {
                (Some(work), _) => LibraryEntry {
                    title,
                    work: Some(work_card(&self.db, work)?),
                    copies: self.work_copies(work)?,
                    reading_state: reading_state(&self.db, work)?,
                },
                (None, Some(copy)) => {
                    let card = self.copy_card(copy)?;
                    let title = card.path.stem().to_owned();
                    LibraryEntry { title, work: None, copies: vec![card], reading_state: None }
                }
                (None, None) => continue,
            });
        }
        Ok(Paged { total, offset: paging.offset, items })
    }

    /// Works anywhere in the graph whose title or an author's name matches every term,
    /// library works first, then the most cited.
    pub fn search_works(&self, search: &Search, paging: Paging) -> Result<Paged<WorkCard>> {
        let condition = search.sql(|param| work_matches("w", param));
        let terms = search.patterns.len();
        let sql = format!(
            "SELECT w.id, COUNT(*) OVER () FROM work w WHERE {condition} \
             ORDER BY EXISTS (SELECT 1 FROM copy c WHERE c.work_id = w.id) DESC, \
             w.cited_by_count IS NULL, w.cited_by_count DESC, w.id LIMIT ?{} OFFSET ?{}",
            terms + 1,
            terms + 2
        );
        let rows: Vec<(WorkId, u32)> =
            collect(&self.db, &sql, params_from_iter(search_params(search, paging)), |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        let total = match rows.first() {
            Some(row) => row.1,
            None if paging.offset == 0 => 0,
            None => count(
                &self.db,
                &format!("SELECT COUNT(*) FROM work w WHERE {condition}"),
                params_from_iter(search.patterns.iter()),
            )?,
        };
        let works: Vec<WorkId> = rows.into_iter().map(|row| row.0).collect();
        Ok(Paged { total, offset: paging.offset, items: work_cards(&self.db, &works)? })
    }

    pub fn work_card(&self, work: WorkId) -> Result<WorkCard> {
        work_card(&self.db, work)
    }

    pub fn work_detail(&self, work: WorkId) -> Result<WorkDetail> {
        let found = self
            .db
            .query_row(
                "SELECT openalex_id, doi, arxiv_id, title, year, kind, abstract, venue_id, cited_by_count \
                 FROM work WHERE id = ?1",
                [work],
                |row| {
                    let detail = WorkDetail {
                        id: work,
                        ids: WorkIds { openalex: row.get(0)?, doi: row.get(1)?, arxiv: row.get(2)? },
                        title: row.get(3)?,
                        year: row.get(4)?,
                        kind: row.get(5)?,
                        abstract_text: row.get(6)?,
                        venue: None,
                        authors: Vec::new(),
                        topics: Vec::new(),
                        cited_by_count: row.get(8)?,
                        references_in_graph: 0,
                        cited_by_in_graph: 0,
                        copies: Vec::new(),
                        reading_state: None,
                    };
                    Ok((detail, row.get::<_, Option<VenueId>>(7)?))
                },
            )
            .optional()?;
        let (mut detail, venue_id) = found.ok_or(Error::NotFound { record: Record::Work, id: work.0 })?;
        if let Some(id) = venue_id {
            detail.venue = Some(self.venue(id)?);
        }
        let authors = collect(
            &self.db,
            "SELECT p.id, p.name, p.orcid, a.position FROM authorship a JOIN person p ON p.id = a.person_id \
             WHERE a.work_id = ?1 ORDER BY a.position",
            [work],
            |row| {
                Ok(Authorship {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    orcid: row.get(2)?,
                    position: row.get(3)?,
                })
            },
        )?;
        detail.authors = authors;
        detail.topics = self.work_topics(work)?;
        detail.references_in_graph =
            count(&self.db, "SELECT COUNT(*) FROM cites WHERE citing_id = ?1", [work])?;
        detail.cited_by_in_graph = count(&self.db, "SELECT COUNT(*) FROM cites WHERE cited_id = ?1", [work])?;
        detail.copies = self.work_copies(work)?;
        detail.reading_state = reading_state(&self.db, work)?;
        Ok(detail)
    }

    /// A work's files, oldest first.
    pub fn work_copies(&self, work: WorkId) -> Result<Vec<CopyCard>> {
        collect(
            &self.db,
            &format!("SELECT {COPY_COLUMNS} FROM copy WHERE work_id = ?1 ORDER BY id"),
            [work],
            copy_card,
        )
    }

    pub fn copy_card(&self, copy: CopyId) -> Result<CopyCard> {
        self.db
            .prepare_cached(&format!("SELECT {COPY_COLUMNS} FROM copy WHERE id = ?1"))?
            .query_row([copy], copy_card)
            .optional()?
            .ok_or(Error::NotFound { record: Record::Copy, id: copy.0 })
    }

    pub fn copy_detail(&self, copy: CopyId) -> Result<CopyDetail> {
        let card = self.copy_card(copy)?;
        let (pdf_title, pdf_author, added_at) = self.db.query_row(
            "SELECT pdf_title, pdf_author, added_at FROM copy WHERE id = ?1",
            [copy],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let work_card = match card.work {
            Some(work) => Some(work_card(&self.db, work)?),
            None => None,
        };
        Ok(CopyDetail { copy: card, pdf_title, pdf_author, added_at, work_card })
    }

    pub fn copy_source(&self, copy: CopyId) -> Result<CopySource> {
        self.db
            .query_row("SELECT path, sha256, format FROM copy WHERE id = ?1", [copy], |row| {
                Ok(CopySource { path: row.get(0)?, hash: row.get(1)?, format: row.get(2)? })
            })
            .optional()?
            .ok_or(Error::NotFound { record: Record::Copy, id: copy.0 })
    }

    /// Works this work cites, oldest first.
    pub fn cited_works(&self, work: WorkId, paging: Paging) -> Result<Paged<WorkCard>> {
        self.citation_page(work, "citing_id", "cited_id", paging)
    }

    /// Works that cite this work, oldest first.
    pub fn citing_works(&self, work: WorkId, paging: Paging) -> Result<Paged<WorkCard>> {
        self.citation_page(work, "cited_id", "citing_id", paging)
    }

    fn citation_page(&self, work: WorkId, from: &str, to: &str, paging: Paging) -> Result<Paged<WorkCard>> {
        work_card(&self.db, work)?;
        let total = count(&self.db, &format!("SELECT COUNT(*) FROM cites WHERE {from} = ?1"), [work])?;
        let works: Vec<WorkId> = collect(
            &self.db,
            &format!(
                "SELECT w.id FROM cites c JOIN work w ON w.id = c.{to} WHERE c.{from} = ?1 \
                 ORDER BY w.year IS NULL, w.year, w.id LIMIT ?2 OFFSET ?3"
            ),
            params![work, paging.limit, paging.offset],
            |row| row.get(0),
        )?;
        Ok(Paged { total, offset: paging.offset, items: work_cards(&self.db, &works)? })
    }

    /// Works within `max_hops` citation edges of `work`, nearest first, at most `limit`
    /// of them, with the edges among them and the start.
    pub fn neighbourhood(&self, work: WorkId, max_hops: u32, limit: u32) -> Result<Neighbourhood> {
        let start = work_card(&self.db, work)?;
        let Neighbours { works: near, truncated } = self.citation_neighbourhood(work, max_hops, limit)?;
        let members: std::collections::HashSet<WorkId> =
            near.iter().map(|neighbour| neighbour.work).chain([work]).collect();
        let mut edges = Vec::new();
        for citing in near.iter().map(|neighbour| neighbour.work).chain([work]) {
            let cited: Vec<WorkId> =
                collect(&self.db, "SELECT cited_id FROM cites WHERE citing_id = ?1", [citing], |row| {
                    row.get(0)
                })?;
            edges.extend(
                cited.into_iter().filter(|cited| members.contains(cited)).map(|cited| (citing, cited)),
            );
        }
        let works = near
            .into_iter()
            .map(|neighbour| {
                Ok(NeighbourCard { hops: neighbour.hops, work: work_card(&self.db, neighbour.work)? })
            })
            .collect::<Result<_>>()?;
        Ok(Neighbourhood { start, works, edges, truncated })
    }

    /// A person with their works, co-authors and venues; with `since`, co-authorship
    /// counts only works from that year on. Each part is capped (`MAX_PERSON_WORKS`, ...).
    pub fn person_detail(&self, person: PersonId, since: Option<Year>) -> Result<PersonDetail> {
        let found = self
            .db
            .query_row("SELECT openalex_id, orcid, name FROM person WHERE id = ?1", [person], |row| {
                Ok(Person {
                    id: person,
                    openalex: row.get(0)?,
                    orcid: row.get(1)?,
                    name: row.get(2)?,
                    aliases: vec![],
                })
            })
            .optional()?;
        let mut found = found.ok_or(Error::NotFound { record: Record::Person, id: person.0 })?;
        found.aliases = collect(
            &self.db,
            "SELECT name FROM person_alias WHERE person_id = ?1 AND name <> ?2 ORDER BY name",
            params![person, found.name],
            |row| row.get(0),
        )?;
        let work_total = count(&self.db, "SELECT COUNT(*) FROM authorship WHERE person_id = ?1", [person])?;
        let chosen: Vec<WorkId> = collect(
            &self.db,
            "SELECT w.id FROM authorship a JOIN work w ON w.id = a.work_id WHERE a.person_id = ?1 \
             ORDER BY EXISTS (SELECT 1 FROM copy c WHERE c.work_id = w.id) DESC, \
             w.cited_by_count IS NULL, w.cited_by_count DESC, w.id LIMIT ?2",
            params![person, MAX_PERSON_WORKS],
            |row| row.get(0),
        )?;
        let mut works = work_cards(&self.db, &chosen)?;
        works.sort_by_key(|card| (card.year.is_none(), card.year, card.id));
        let mut coauthors = self.coauthors(person, since)?;
        let coauthor_total = coauthors.len() as u32;
        coauthors.truncate(MAX_COAUTHORS);
        Ok(PersonDetail {
            person: found,
            timeline: self.author_timeline(person)?,
            works,
            work_total,
            coauthors,
            coauthor_total,
            venues: self.author_venues(person, MAX_PERSON_VENUES)?,
        })
    }

    pub fn venue(&self, venue_id: VenueId) -> Result<Venue> {
        self.db
            .query_row(&format!("SELECT {VENUE_COLUMNS} FROM venue WHERE id = ?1"), [venue_id], venue)
            .optional()?
            .ok_or(Error::NotFound { record: Record::Venue, id: venue_id.0 })
    }

    /// A venue's works per year and one window of its works, newest first; with `year`,
    /// only that year's works.
    pub fn venue_detail(&self, venue_id: VenueId, year: Option<Year>, paging: Paging) -> Result<VenueDetail> {
        let found = self.venue(venue_id)?;
        let filter = "venue_id = ?1 AND (?2 IS NULL OR year = ?2)";
        let total =
            count(&self.db, &format!("SELECT COUNT(*) FROM work WHERE {filter}"), params![venue_id, year])?;
        let works: Vec<WorkId> = collect(
            &self.db,
            &format!(
                "SELECT id FROM work WHERE {filter} ORDER BY year IS NULL, year DESC, id LIMIT ?3 OFFSET ?4"
            ),
            params![venue_id, year, paging.limit, paging.offset],
            |row| row.get(0),
        )?;
        let library: Vec<WorkId> = collect(
            &self.db,
            "SELECT id FROM work w WHERE venue_id = ?1 AND EXISTS (SELECT 1 FROM copy c WHERE c.work_id = w.id) \
             ORDER BY year IS NULL, year DESC, id LIMIT ?2",
            params![venue_id, MAX_VENUE_LIBRARY_WORKS],
            |row| row.get(0),
        )?;
        Ok(VenueDetail {
            venue: found,
            timeline: self.venue_timeline(venue_id)?,
            works: Paged { total, offset: paging.offset, items: work_cards(&self.db, &works)? },
            library_works: work_cards(&self.db, &library)?,
            authors: self.venue_authors(venue_id, MAX_VENUE_AUTHORS)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_escape_like_wildcards_when_building_search_patterns() {
        let search = Search::new("  100%  snake_case \\x ");
        assert_eq!(search.patterns, ["%100\\%%", "%snake\\_case%", "%\\\\x%"]);
        assert!(Search::new(" \t ").patterns.is_empty());
        assert_eq!(Search::new(&"a ".repeat(20)).patterns.len(), MAX_TERMS);
    }
}
