//! Writing nodes, edges and field assertions into the graph.

use rusqlite::{OptionalExtension, params, types::Value};

use crate::store::{Error, Result, Store};

macro_rules! id_type {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub i64);
    )*};
}
id_type!(WorkId, PersonId, VenueId, TopicId, CitesId);

/// Where a value came from. Lower rank wins when sources disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    User,
    Publisher,
    OpenAlex,
    SemanticScholar,
    Paper,
    Model,
}

impl Source {
    const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Publisher => "publisher",
            Self::OpenAlex => "openalex",
            Self::SemanticScholar => "semantic_scholar",
            Self::Paper => "paper",
            Self::Model => "model",
        }
    }
}

/// SQL ordering expression that ranks assertions by source precedence.
const SOURCE_RANK: &str = "CASE source WHEN 'user' THEN 0 WHEN 'publisher' THEN 1 \
    WHEN 'openalex' THEN 2 WHEN 'semantic_scholar' THEN 3 WHEN 'paper' THEN 4 ELSE 5 END";

/// A field whose current value lives in a column and whose history lives in `assertion`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    WorkTitle,
    WorkYear,
    WorkKind,
    WorkAbstract,
    WorkVenue,
    WorkCitedByCount,
    CitesRole,
    CitesEngagement,
}

impl Field {
    /// (subject kind, table, column, whether the column is NOT NULL). The column name
    /// doubles as the assertion's field name.
    const fn layout(self) -> (&'static str, &'static str, &'static str, bool) {
        match self {
            Self::WorkTitle => ("work", "work", "title", true),
            Self::WorkYear => ("work", "work", "year", false),
            Self::WorkKind => ("work", "work", "kind", false),
            Self::WorkAbstract => ("work", "work", "abstract", false),
            Self::WorkVenue => ("work", "work", "venue_id", false),
            Self::WorkCitedByCount => ("work", "work", "cited_by_count", false),
            Self::CitesRole => ("cites", "cites", "role", false),
            Self::CitesEngagement => ("cites", "cites", "engagement", false),
        }
    }
}

/// Provenance attached to an assertion.
#[derive(Debug, Clone, Copy)]
pub struct Provenance {
    pub source: Source,
    pub run_id: Option<i64>,
    pub passage_id: Option<i64>,
}

impl From<Source> for Provenance {
    fn from(source: Source) -> Self {
        Self { source, run_id: None, passage_id: None }
    }
}

/// External identifiers. Any one that matches an existing work identifies it.
#[derive(Debug, Clone, Default)]
pub struct WorkIds {
    pub openalex: Option<String>,
    pub doi: Option<String>,
    pub arxiv: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NewWork {
    pub ids: WorkIds,
    pub title: String,
    pub year: Option<i64>,
    pub kind: Option<String>,
    pub abstract_text: Option<String>,
    pub venue: Option<VenueId>,
    pub cited_by_count: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct NewPerson {
    pub openalex: Option<String>,
    pub orcid: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct NewVenue {
    pub openalex: Option<String>,
    pub issn_l: Option<String>,
    pub name: String,
    pub kind: Option<String>,
    pub publisher: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NewTopic {
    pub openalex: Option<String>,
    pub name: String,
    pub field: Option<String>,
    pub domain: Option<String>,
}

/// `https://openalex.org/W123` and `w123` both become `W123`.
#[must_use]
pub fn normalize_openalex(raw: &str) -> Option<String> {
    let id = raw.trim().rsplit('/').next()?.to_ascii_uppercase();
    (id.len() > 1 && id[1..].bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// Lowercases a DOI and strips `https://doi.org/` or `doi:` prefixes.
#[must_use]
pub fn normalize_doi(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    let bare = ["https://doi.org/", "http://doi.org/", "https://dx.doi.org/", "doi:"]
        .iter()
        .find_map(|prefix| lower.strip_prefix(prefix))
        .unwrap_or(&lower)
        .trim();
    bare.starts_with("10.").then(|| bare.to_owned())
}

/// Strips an `arXiv:` prefix and a trailing version: `arXiv:2101.00001v3` becomes `2101.00001`.
#[must_use]
pub fn normalize_arxiv(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let bare = trimmed.strip_prefix("arXiv:").or_else(|| trimmed.strip_prefix("arxiv:")).unwrap_or(trimmed);
    let unversioned = match bare.rfind('v') {
        Some(at) if at > 0 && bare[at + 1..].bytes().all(|b| b.is_ascii_digit()) && at + 1 < bare.len() => {
            &bare[..at]
        }
        _ => bare,
    };
    (!unversioned.is_empty()).then(|| unversioned.to_owned())
}

impl Store {
    /// Finds the work matching any identifier, fills in identifiers it lacked, and records
    /// the descriptive values as assertions from `source`. Creates the work if none matches.
    pub fn upsert_work(&mut self, work: &NewWork, source: Source) -> Result<WorkId> {
        let openalex = work.ids.openalex.as_deref().and_then(normalize_openalex);
        let doi = work.ids.doi.as_deref().and_then(normalize_doi);
        let arxiv = work.ids.arxiv.as_deref().and_then(normalize_arxiv);
        let tx = self.db.transaction()?;
        let mut matched: Option<i64> = None;
        for (column, value) in [("openalex_id", &openalex), ("doi", &doi), ("arxiv_id", &arxiv)] {
            let Some(value) = value else { continue };
            let found: Option<i64> = tx
                .query_row(&format!("SELECT id FROM work WHERE {column} = ?1"), [value], |row| row.get(0))
                .optional()?;
            match (matched, found) {
                (Some(a), Some(b)) if a != b => return Err(Error::IdConflict(a, b)),
                (None, Some(b)) => matched = Some(b),
                _ => {}
            }
        }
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
            tx.last_insert_rowid()
        };
        let values = [
            (Field::WorkTitle, Some(Value::Text(work.title.clone()))),
            (Field::WorkYear, work.year.map(Value::Integer)),
            (Field::WorkKind, work.kind.clone().map(Value::Text)),
            (Field::WorkAbstract, work.abstract_text.clone().map(Value::Text)),
            (Field::WorkVenue, work.venue.map(|v| Value::Integer(v.0))),
            (Field::WorkCitedByCount, work.cited_by_count.map(Value::Integer)),
        ];
        for (field, value) in values {
            if let Some(value) = value {
                assert_in(&tx, field, id, &value, source.into())?;
            }
        }
        tx.commit()?;
        Ok(WorkId(id))
    }

    /// Records a value for a field of a work and recomputes the field's current value.
    pub fn assert_work_field(
        &mut self,
        work: WorkId,
        field: Field,
        value: &Value,
        provenance: Provenance,
    ) -> Result<i64> {
        self.assert_field(field, work.0, value, provenance)
    }

    /// Records a value for a field of a citation edge and recomputes its current value.
    pub fn assert_cites_field(
        &mut self,
        cites: CitesId,
        field: Field,
        value: &Value,
        provenance: Provenance,
    ) -> Result<i64> {
        self.assert_field(field, cites.0, value, provenance)
    }

    fn assert_field(
        &mut self,
        field: Field,
        subject: i64,
        value: &Value,
        provenance: Provenance,
    ) -> Result<i64> {
        let tx = self.db.transaction()?;
        let id = assert_in(&tx, field, subject, value, provenance)?;
        tx.commit()?;
        Ok(id)
    }

    /// Rejects an assertion; the field falls back to the next-ranked value.
    pub fn reject_assertion(&mut self, assertion: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        let (kind, subject, name): (String, i64, String) = tx
            .query_row(
                "UPDATE assertion SET status = 'rejected' WHERE id = ?1 RETURNING subject_kind, subject_id, field",
                [assertion],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound("assertion"))?;
        let field = ALL_FIELDS
            .into_iter()
            .find(|f| {
                let (k, _, column, _) = f.layout();
                k == kind && column == name
            })
            .ok_or(Error::NotFound("field"))?;
        recompute(&tx, field, subject)?;
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_person(&mut self, person: &NewPerson) -> Result<PersonId> {
        let openalex = person.openalex.as_deref().and_then(normalize_openalex);
        let orcid =
            person.orcid.as_deref().map(|o| o.trim().trim_start_matches("https://orcid.org/").to_owned());
        let existing: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM person WHERE openalex_id = ?1 OR orcid = ?2 ORDER BY id LIMIT 1",
                params![openalex, orcid],
                |row| row.get(0),
            )
            .optional()?;
        let id = if let Some(id) = existing {
            self.db.execute(
                "UPDATE person SET openalex_id = COALESCE(openalex_id, ?2), orcid = COALESCE(orcid, ?3) WHERE id = ?1",
                params![id, openalex, orcid],
            )?;
            id
        } else {
            self.db.execute(
                "INSERT INTO person (openalex_id, orcid, name) VALUES (?1, ?2, ?3)",
                params![openalex, orcid, person.name],
            )?;
            self.db.last_insert_rowid()
        };
        self.db.execute(
            "INSERT OR IGNORE INTO person_alias (person_id, name) VALUES (?1, ?2)",
            params![id, person.name],
        )?;
        Ok(PersonId(id))
    }

    pub fn upsert_venue(&mut self, venue: &NewVenue) -> Result<VenueId> {
        let openalex = venue.openalex.as_deref().and_then(normalize_openalex);
        let existing: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM venue WHERE openalex_id = ?1 OR issn_l = ?2 ORDER BY id LIMIT 1",
                params![openalex, venue.issn_l],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            return Ok(VenueId(id));
        }
        self.db.execute(
            "INSERT INTO venue (openalex_id, issn_l, name, kind, publisher) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![openalex, venue.issn_l, venue.name, venue.kind, venue.publisher],
        )?;
        Ok(VenueId(self.db.last_insert_rowid()))
    }

    pub fn upsert_topic(&mut self, topic: &NewTopic) -> Result<TopicId> {
        let openalex = topic.openalex.as_deref().and_then(normalize_openalex);
        let existing: Option<i64> = self
            .db
            .query_row("SELECT id FROM topic WHERE openalex_id = ?1", [&openalex], |row| row.get(0))
            .optional()?;
        if let Some(id) = existing {
            return Ok(TopicId(id));
        }
        self.db.execute(
            "INSERT INTO topic (openalex_id, name, field, domain) VALUES (?1, ?2, ?3, ?4)",
            params![openalex, topic.name, topic.field, topic.domain],
        )?;
        Ok(TopicId(self.db.last_insert_rowid()))
    }

    /// Replaces a work's author list. A person listed twice keeps their first position.
    pub fn set_authors(&mut self, work: WorkId, authors: &[PersonId]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM authorship WHERE work_id = ?1", [work.0])?;
        let mut seen = std::collections::HashSet::new();
        for (position, person) in authors.iter().filter(|p| seen.insert(**p)).enumerate() {
            tx.execute(
                "INSERT INTO authorship (work_id, position, person_id) VALUES (?1, ?2, ?3)",
                params![work.0, position as i64, person.0],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Replaces a work's topics.
    pub fn set_topics(&mut self, work: WorkId, topics: &[(TopicId, f64)]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM work_topic WHERE work_id = ?1", [work.0])?;
        for (topic, score) in topics {
            tx.execute(
                "INSERT OR REPLACE INTO work_topic (work_id, topic_id, score) VALUES (?1, ?2, ?3)",
                params![work.0, topic.0, score],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds a citation edge, or returns the existing one.
    pub fn add_citation(&mut self, citing: WorkId, cited: WorkId, source: Source) -> Result<CitesId> {
        if citing == cited {
            return Err(Error::SelfCitation);
        }
        self.db.execute(
            "INSERT INTO cites (citing_id, cited_id, source) VALUES (?1, ?2, ?3) \
             ON CONFLICT (citing_id, cited_id) DO NOTHING",
            params![citing.0, cited.0, source.as_str()],
        )?;
        let id = self.db.query_row(
            "SELECT id FROM cites WHERE citing_id = ?1 AND cited_id = ?2",
            params![citing.0, cited.0],
            |row| row.get(0),
        )?;
        Ok(CitesId(id))
    }
}

const ALL_FIELDS: [Field; 8] = [
    Field::WorkTitle,
    Field::WorkYear,
    Field::WorkKind,
    Field::WorkAbstract,
    Field::WorkVenue,
    Field::WorkCitedByCount,
    Field::CitesRole,
    Field::CitesEngagement,
];

fn assert_in(
    tx: &rusqlite::Transaction,
    field: Field,
    subject: i64,
    value: &Value,
    provenance: Provenance,
) -> Result<i64> {
    let (kind, table, column, _) = field.layout();
    let exists: Option<i64> = tx
        .query_row(&format!("SELECT 1 FROM {table} WHERE id = ?1"), [subject], |row| row.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(Error::NotFound(table));
    }
    tx.execute(
        "INSERT INTO assertion (subject_kind, subject_id, field, value, source, run_id, passage_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        params![kind, subject, column, value, provenance.source.as_str(), provenance.run_id, provenance.passage_id],
    )?;
    let id = tx.last_insert_rowid();
    recompute(tx, field, subject)?;
    Ok(id)
}

/// Sets the column to the best non-rejected assertion: lowest source rank, then newest.
fn recompute(tx: &rusqlite::Transaction, field: Field, subject: i64) -> Result<()> {
    let (kind, table, column, required) = field.layout();
    let best = format!(
        "(SELECT value FROM assertion WHERE subject_kind = '{kind}' AND subject_id = ?1 \
         AND field = '{column}' AND status <> 'rejected' ORDER BY {SOURCE_RANK}, id DESC LIMIT 1)"
    );
    let value = if required { format!("COALESCE({best}, {column})") } else { best };
    tx.execute(&format!("UPDATE {table} SET {column} = {value} WHERE id = ?1"), [subject])?;
    Ok(())
}
