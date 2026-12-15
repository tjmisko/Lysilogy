//! `lysilogy ingest`: scan the library, extract each new PDF, identify its work, and
//! pull the work, its references and its most-cited citing works from OpenAlex.
//!
//! Every step is incremental. Unchanged files are not hashed again, extracted copies
//! are not extracted again, and identified copies are not looked up again. OpenAlex
//! responses are cached, so retrying unidentified copies costs no requests.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::config::{ApiKey, ContactEmail};
use crate::extract::{EXTRACTOR_VERSION, ExtractError, extract};
use crate::identify::{Evidence, Found, Identifiers, Mismatch, front_matter, title_key};
use crate::library::{LibraryError, hash_file, scan};
use crate::model::{ArxivId, Doi, Identification, LibraryPath, PageNumber, Source, WorkId};
use crate::openalex::{CachedWork, OpenAlex, OpenAlexError, Usage, Work, cached_works};
use crate::store::{
    self, CopyChange, CopyFile, NewCopy, NewPerson, NewTopic, NewVenue, NewWork, PageText, Store, WorkIds,
};

/// The version of the mapping from OpenAlex records to graph values. Bump it whenever
/// that mapping changes (a vocabulary term, a field read, how a value is written): the
/// next ingest then replays the response cache so works already in the graph change too.
/// 2: OpenAlex's full work-type list.
pub const OPENALEX_MAPPING: u32 = 2;

/// The most DOIs and arXiv IDs from one paper that are looked up.
const MAX_IDENTIFIER_LOOKUPS: usize = 4;
/// arXiv's DOIs are this prefix and the arXiv ID.
const ARXIV_DOI_PREFIX: &str = "10.48550/arxiv.";
/// Words of a title sent when the whole title finds nothing.
const SHORT_QUERY_WORDS: usize = 6;
/// Pages read to identify a paper.
const IDENTIFY_PAGES: u32 = 2;
/// Papers identified and fetched at once. The client's throttle sets the request rate.
const FETCH_JOBS: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error(transparent)]
    Store(#[from] store::Error),
    #[error("library: {0}")]
    Library(#[from] LibraryError),
    #[error(transparent)]
    OpenAlex(#[from] OpenAlexError),
    #[error("a worker task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

pub struct Options {
    pub library: PathBuf,
    pub cache: PathBuf,
    /// The contact address for OpenAlex's polite pool.
    pub contact: Option<ContactEmail>,
    pub api_key: Option<ApiKey>,
}

/// What one ingest run did.
#[derive(Debug, Default)]
pub struct Report {
    /// The cache replay run first because the mapping version changed.
    pub replay: Option<Replay>,
    pub files: usize,
    pub added: usize,
    pub moved: usize,
    /// Files whose content is already in the library at another path.
    pub duplicates: Vec<(LibraryPath, LibraryPath)>,
    /// Files skipped because their path is not UTF-8.
    pub unreadable_names: Vec<PathBuf>,
    pub extracted: usize,
    pub extract_failures: Vec<(LibraryPath, String)>,
    /// Each copy identified, how, and its work's title.
    pub identified: Vec<(LibraryPath, Identification, String)>,
    pub unidentified: Vec<(LibraryPath, Option<Rejected>)>,
    pub fetch_failures: Vec<(LibraryPath, String)>,
    pub usage: Usage,
    pub phases: Vec<(&'static str, Duration)>,
}

/// The closest OpenAlex record that was still refused.
#[derive(Debug, Clone, PartialEq)]
pub struct Rejected {
    pub title: String,
    pub mismatch: Mismatch,
}

/// The outcome of identifying and fetching one copy.
enum Outcome {
    Identified { by: Identification, work: Box<Work>, references: Vec<Work>, citing: Vec<Work> },
    Unidentified(Option<Rejected>),
}

pub async fn run(store: &mut Store, options: &Options) -> Result<Report, IngestError> {
    let mut report = Report::default();
    // Only an older mapping is replayed: a build older than the store's mapping would
    // write its older reading over values a newer build derived.
    if store.openalex_mapping()?.is_none_or(|stored| stored < OPENALEX_MAPPING) {
        report.replay = Some(refresh(store, &options.cache)?);
    }
    let started = Instant::now();
    record_files(store, options, &mut report)?;
    report.phases.push(("scan and hash", started.elapsed()));

    let started = Instant::now();
    extract_new(store, options, &mut report).await?;
    report.phases.push(("extract", started.elapsed()));

    let started = Instant::now();
    let client = Arc::new(OpenAlex::new(&options.cache, options.contact.clone(), options.api_key.clone())?);
    identify_and_fetch(store, &client, &mut report).await?;
    report.usage = client.usage();
    report.phases.push(("identify and fetch", started.elapsed()));
    Ok(report)
}

fn record_files(store: &mut Store, options: &Options, report: &mut Report) -> Result<(), IngestError> {
    let (files, unreadable_names) = scan(&options.library)?;
    report.files = files.len();
    report.unreadable_names = unreadable_names;
    let listed: HashSet<LibraryPath> = files.iter().map(|file| file.relative.clone()).collect();
    for file in files {
        if let Some((_, Some(stamp))) = store.copy_at(&file.relative)?
            && stamp == file.stamp
        {
            continue;
        }
        let hash = hash_file(&file.path)?;
        let copy = NewCopy { hash, path: file.relative, format: file.format, stamp: file.stamp };
        match store.record_copy(&copy, |path| listed.contains(path))?.1 {
            CopyChange::Added => report.added += 1,
            CopyChange::Moved { .. } => report.moved += 1,
            CopyChange::Restamped => {}
            CopyChange::Duplicate { of } => report.duplicates.push((copy.path, of)),
        }
    }
    Ok(())
}

async fn extract_new(store: &mut Store, options: &Options, report: &mut Report) -> Result<(), IngestError> {
    let jobs = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let permits = Arc::new(Semaphore::new(jobs));
    let mut tasks: JoinSet<(CopyFile, Result<_, ExtractError>)> = JoinSet::new();
    for copy in store.copies_to_extract(EXTRACTOR_VERSION)? {
        let path = options.library.join(copy.path.as_str());
        let permits = Arc::clone(&permits);
        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await;
            (copy, extract(&path).await)
        });
    }
    while let Some(joined) = tasks.join_next().await {
        let (copy, extracted) = joined?;
        match extracted {
            Ok((info, pages)) => {
                store.save_extraction(copy.id, EXTRACTOR_VERSION, &info, &pages)?;
                report.extracted += 1;
            }
            Err(error) => {
                let error = error.to_string();
                store.save_extraction_failure(copy.id, EXTRACTOR_VERSION, &error)?;
                report.extract_failures.push((copy.path, error));
            }
        }
    }
    Ok(())
}

async fn identify_and_fetch(
    store: &mut Store,
    client: &Arc<OpenAlex>,
    report: &mut Report,
) -> Result<(), IngestError> {
    let permits = Arc::new(Semaphore::new(FETCH_JOBS));
    let mut tasks: JoinSet<(CopyFile, Result<Outcome, OpenAlexError>)> = JoinSet::new();
    let last = PageNumber::new(IDENTIFY_PAGES).unwrap_or(PageNumber::FIRST);
    let copies = store.copies_to_identify()?;
    let total = copies.len();
    for copy in copies {
        let pages = store.pages(copy.id, PageNumber::FIRST, last)?;
        let info = store.pdf_info(copy.id)?;
        let evidence = Evidence::new(&pages, info.title.as_deref());
        let identifiers = printed_identifiers(&pages, [info.title.as_deref(), info.subject.as_deref()]);
        let (client, permits) = (Arc::clone(client), Arc::clone(&permits));
        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await;
            let outcome = identify(&client, &evidence, &identifiers).await;
            (copy, outcome)
        });
    }
    let mut done = 0;
    while let Some(joined) = tasks.join_next().await {
        let (copy, outcome) = joined?;
        done += 1;
        match outcome {
            Ok(Outcome::Identified { by, work, references, citing }) => {
                let title = work.title.clone().unwrap_or_default();
                eprintln!("[{done}/{total}] {by}: {} -> {title}", copy.path);
                let Some(work_id) = write_paper(store, &work, &references, &citing)? else {
                    store.set_identification(copy.id, Identification::Unidentified, None)?;
                    report.unidentified.push((copy.path, None));
                    continue;
                };
                store.set_identification(copy.id, by, Some(work_id))?;
                report.identified.push((copy.path, by, title));
            }
            Ok(Outcome::Unidentified(rejected)) => {
                eprintln!("[{done}/{total}] unidentified: {}", copy.path);
                store.set_identification(copy.id, Identification::Unidentified, None)?;
                report.unidentified.push((copy.path, rejected));
            }
            Err(error) => {
                eprintln!("[{done}/{total}] failed: {}: {error}", copy.path);
                report.fetch_failures.push((copy.path, error.to_string()));
            }
        }
    }
    Ok(())
}

/// DOIs and arXiv IDs from the PDF's metadata, then from its front matter.
fn printed_identifiers<'a>(
    pages: &[PageText],
    metadata: impl IntoIterator<Item = Option<&'a str>>,
) -> Identifiers {
    let mut identifiers = Identifiers::default();
    for text in metadata.into_iter().flatten() {
        identifiers.scan(text);
    }
    identifiers.scan(&front_matter(pages));
    identifiers
}

async fn identify(
    client: &OpenAlex,
    evidence: &Evidence,
    identifiers: &Identifiers,
) -> Result<Outcome, OpenAlexError> {
    let mut closest: Option<Rejected> = None;
    // The arXiv stamp names this copy; other identifiers may name works it cites.
    let stamp = identifiers.arxiv_stamp.iter().filter_map(arxiv_doi).map(|doi| (Found::ByArxivStamp, doi));
    let dois = identifiers.dois.iter().cloned().map(|doi| (Found::ByIdentifier, doi));
    let arxiv = identifiers.arxiv.iter().filter(|id| identifiers.arxiv_stamp.as_ref() != Some(*id));
    let arxiv_dois = arxiv.filter_map(arxiv_doi).map(|doi| (Found::ByIdentifier, doi));
    for (found, doi) in stamp.chain(dois.chain(arxiv_dois).take(MAX_IDENTIFIER_LOOKUPS)) {
        let Some(work) = client.work_by_doi(&doi).await? else { continue };
        let title = work.title.clone().unwrap_or_default();
        let by = if doi.as_str().starts_with(ARXIV_DOI_PREFIX) {
            Identification::Arxiv
        } else {
            Identification::Doi
        };
        match evidence.judge(found, &title, &work.author_names()) {
            Ok(_) => return fetch_graph(client, by, work).await,
            Err(mismatch) => closest = closest.or(Some(Rejected { title, mismatch })),
        }
    }
    for title in &evidence.titles {
        let mut suggestions = client.autocomplete(title).await?;
        let key = title_key(title);
        if suggestions.is_empty() && key.split(' ').count() > SHORT_QUERY_WORDS {
            // Autocomplete can miss on a long title with stray marks; its start is enough
            // to retrieve the record, and the judgement below still needs the whole title.
            let start = key.split(' ').take(SHORT_QUERY_WORDS).collect::<Vec<_>>().join(" ");
            suggestions = client.autocomplete(&start).await?;
        }
        let mut accepted = Vec::new();
        for suggestion in &suggestions {
            match evidence.judge(Found::ByTitle, &suggestion.display_name, &suggestion.authors()) {
                Ok(score) => accepted.push((score, suggestion.cited_by_count.unwrap_or(0), suggestion.id)),
                Err(mismatch) if closest.is_none() => {
                    closest = Some(Rejected { title: suggestion.display_name.clone(), mismatch });
                }
                Err(_) => {}
            }
        }
        // The best title wins; among equal titles (OpenAlex keeps duplicate records),
        // the most cited.
        let best =
            accepted.into_iter().max_by(|left, right| left.0.total_cmp(&right.0).then(left.1.cmp(&right.1)));
        let Some((_, _, id)) = best else { continue };
        if let Some(work) = client.work_by_id(id).await? {
            return fetch_graph(client, Identification::TitleSearch, work).await;
        }
    }
    Ok(Outcome::Unidentified(closest))
}

/// The DOI arXiv registers for a paper, under which OpenAlex files the preprint.
fn arxiv_doi(arxiv: &ArxivId) -> Option<Doi> {
    format!("{ARXIV_DOI_PREFIX}{arxiv}").parse().ok()
}

async fn fetch_graph(client: &OpenAlex, by: Identification, work: Work) -> Result<Outcome, OpenAlexError> {
    let references = client.works(&work.referenced_works).await?;
    let citing = client.citing(work.id).await?;
    Ok(Outcome::Identified { by, work: Box::new(work), references, citing })
}

/// Writes a library work with its references and citing works. `None` when OpenAlex
/// gave the work no title.
fn write_paper(
    store: &mut Store,
    work: &Work,
    references: &[Work],
    citing: &[Work],
) -> store::Result<Option<WorkId>> {
    let Some(id) = write_work(store, work)? else { return Ok(None) };
    write_topics(store, id, work)?;
    for reference in references {
        if let Some(cited) = write_work(store, reference)?
            && cited != id
        {
            store.add_citation(id, cited, Source::OpenAlex)?;
        }
    }
    for citer in citing {
        if let Some(citing) = write_work(store, citer)?
            && citing != id
        {
            store.add_citation(citing, id, Source::OpenAlex)?;
        }
    }
    Ok(Some(id))
}

/// Replaces a work's topics with those of its full OpenAlex record.
fn write_topics(store: &mut Store, id: WorkId, work: &Work) -> store::Result<()> {
    let topics = work
        .topics
        .iter()
        .filter_map(|topic| {
            // A topic without an ID could not be matched again, so it would be added twice.
            topic.id?;
            let name = topic.display_name.clone()?;
            let field = topic.field.as_ref().and_then(|field| field.display_name.clone());
            let domain = topic.domain.as_ref().and_then(|domain| domain.display_name.clone());
            Some((NewTopic { openalex: topic.id, name, field, domain }, topic.score.unwrap_or(0.0)))
        })
        .map(|(topic, score)| Ok((store.upsert_topic(&topic)?, score)))
        .collect::<store::Result<Vec<_>>>()?;
    store.set_topics(id, &topics)
}

/// What re-deriving the graph from the cached OpenAlex responses did.
#[derive(Debug, Default, Clone, Copy)]
pub struct Replay {
    pub files: usize,
    /// Cached 404s, autocomplete and empty lists, and files that are not JSON.
    pub files_without_works: usize,
    pub records: usize,
    /// Works the graph holds, each written once from its newest record.
    pub works: usize,
    /// Works only in the cache, such as candidates identification refused; left out.
    pub not_in_graph: usize,
    pub rows_written: u64,
    pub took: Duration,
}

/// Re-derives the OpenAlex values of every work the graph holds from the response cache
/// under `cache`, with no request: each work with its venue and authors, and its topics
/// when a single-work response holds it, through the code ingest writes with. Only works
/// already in the graph are written, since which works belong there is ingest's decision.
///
/// Each work is written once from one record, and an assertion that repeats its source's
/// newest value records nothing, so replaying an unchanged cache again writes no rows. A
/// user's value still outranks OpenAlex's, and a rejected value is not revived.
pub fn replay(store: &mut Store, cache: &Path) -> Result<Replay, IngestError> {
    let started = Instant::now();
    if !cache.is_dir() {
        return Ok(Replay::default());
    }
    let cached = cached_works(cache)?;
    let in_graph = store.openalex_works()?;
    let rows_before = store.rows_written()?;
    let mut replay = Replay {
        files: cached.files,
        files_without_works: cached.without_works,
        records: cached.records,
        ..Replay::default()
    };
    for CachedWork { work, full } in &cached.works {
        if !in_graph.contains(&work.id) {
            replay.not_in_graph += 1;
            continue;
        }
        let Some(id) = write_work(store, work)? else { continue };
        if *full {
            write_topics(store, id, work)?;
        }
        replay.works += 1;
    }
    replay.rows_written = store.rows_written()? - rows_before;
    replay.took = started.elapsed();
    Ok(replay)
}

/// Replays the response cache and records that the store's OpenAlex values now follow
/// `OPENALEX_MAPPING`.
pub fn refresh(store: &mut Store, cache: &Path) -> Result<Replay, IngestError> {
    let replayed = replay(store, cache)?;
    store.set_openalex_mapping(OPENALEX_MAPPING)?;
    Ok(replayed)
}

/// Asks OpenAlex again for the record of every work with a copy in the library, replacing
/// its cached response, so a replay after it carries fresh citation counts. Returns how
/// many records OpenAlex returned.
pub async fn refetch_library(store: &Store, client: &OpenAlex) -> Result<usize, IngestError> {
    let ids = store.library_openalex_works()?;
    let mut fetched = 0;
    for (done, id) in ids.iter().enumerate() {
        eprintln!("[{}/{}] {id}", done + 1, ids.len());
        if client.refetch_work(*id).await?.is_some() {
            fetched += 1;
        }
    }
    Ok(fetched)
}

/// Writes a work with its venue and authors. Identifiers that point at different rows
/// (OpenAlex has duplicate records) are dropped down to the OpenAlex ID.
fn write_work(store: &mut Store, work: &Work) -> store::Result<Option<WorkId>> {
    let Some(title) = work.title.clone().filter(|title| !title.trim().is_empty()) else { return Ok(None) };
    let venue = work.venue().and_then(|source| {
        let name = source.display_name.clone()?;
        let venue = NewVenue {
            openalex: source.id,
            issn_l: source.issn_l,
            name,
            kind: source.kind,
            publisher: source.host_organization_name.clone(),
        };
        Some(venue)
    });
    let venue = match venue {
        Some(venue) => Some(match store.upsert_venue(&venue) {
            Err(store::Error::VenueIdConflict(..)) => {
                store.upsert_venue(&NewVenue { issn_l: None, ..venue })?
            }
            other => other?,
        }),
        None => None,
    };
    let mut new = NewWork {
        ids: WorkIds { openalex: Some(work.id), doi: work.doi.clone(), arxiv: work.arxiv() },
        title,
        year: work.year.map(crate::model::Year),
        kind: work.kind,
        abstract_text: work.abstract_text(),
        venue,
        cited_by_count: work.cited_by_count,
    };
    let id = match store.upsert_work(&new, Source::OpenAlex) {
        Err(store::Error::IdConflict(..)) => {
            new.ids = WorkIds { openalex: Some(work.id), ..WorkIds::default() };
            store.upsert_work(&new, Source::OpenAlex)?
        }
        other => other?,
    };
    let mut authors = Vec::with_capacity(work.authorships.len());
    for authorship in &work.authorships {
        let Some(name) = authorship.name() else { continue };
        let author = authorship.author.as_ref();
        let person = NewPerson {
            openalex: author.and_then(|author| author.id),
            orcid: author.and_then(|author| author.orcid),
            name: name.to_owned(),
        };
        if person.openalex.is_none() && person.orcid.is_none() {
            continue;
        }
        authors.push(match store.upsert_person(&person) {
            Err(store::Error::PersonIdConflict(..)) => {
                store.upsert_person(&NewPerson { orcid: None, ..person })?
            }
            other => other?,
        });
    }
    store.set_authors(id, &authors)?;
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{WorkKind, Year};
    use crate::openalex::CITING_CAP;
    use crate::store::WorkField;

    fn work(json: serde_json::Value) -> Work {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn should_keep_the_openalex_id_when_a_duplicate_record_claims_another_works_doi() {
        let mut store = Store::open_in_memory().unwrap();
        let first = write_work(
            &mut store,
            &work(serde_json::json!({"id": "W1", "display_name": "One", "doi": "10.1/a"})),
        );
        let second = write_work(
            &mut store,
            &work(serde_json::json!({"id": "W2", "display_name": "Two", "doi": "10.1/b"})),
        );
        let duplicate = write_work(
            &mut store,
            &work(serde_json::json!({"id": "W1", "display_name": "One", "doi": "10.1/b"})),
        );
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(duplicate.unwrap(), first);
        assert_ne!(first, second);
    }

    #[test]
    fn should_drop_the_orcid_when_it_belongs_to_another_person() {
        let mut store = Store::open_in_memory().unwrap();
        let orcid = "https://orcid.org/0000-0002-1825-0097";
        let authors = serde_json::json!([
            {"author": {"id": "A1", "display_name": "Ann One", "orcid": orcid}},
            {"author": {"id": "A2", "display_name": "Bo Two"}}
        ]);
        write_work(
            &mut store,
            &work(serde_json::json!({"id": "W1", "display_name": "One", "authorships": authors})),
        )
        .unwrap();
        let clash = serde_json::json!([{"author": {"id": "A2", "display_name": "Bo Two", "orcid": orcid}}]);
        let id = write_work(
            &mut store,
            &work(serde_json::json!({"id": "W2", "display_name": "Two", "authorships": clash})),
        )
        .unwrap()
        .unwrap();
        assert_eq!(store.work(id).unwrap().title, "Two");
        let bo = NewPerson { openalex: Some("A2".parse().unwrap()), ..NewPerson::default() };
        let bo = store.upsert_person(&bo).unwrap();
        let works: Vec<_> =
            store.person_detail(bo, None).unwrap().works.into_iter().map(|work| work.title).collect();
        assert_eq!(works, ["One", "Two"], "the author is kept without the ORCID");
    }

    #[test]
    fn should_link_references_and_citing_works_but_skip_untitled_and_self_citations_when_writing_a_paper() {
        let mut store = Store::open_in_memory().unwrap();
        let paper = work(serde_json::json!({"id": "W1", "display_name": "Paper", "publication_year": 2020,
            "topics": [{"id": "T1", "display_name": "Topic", "score": 0.9}]}));
        let references = [
            work(serde_json::json!({"id": "W2", "display_name": "Older"})),
            work(serde_json::json!({"id": "W3", "display_name": null})),
            work(serde_json::json!({"id": "W1", "display_name": "Paper"})),
        ];
        let citing = [work(serde_json::json!({"id": "W4", "display_name": "Newer"}))];
        let id = write_paper(&mut store, &paper, &references, &citing).unwrap().unwrap();
        let titles =
            |works: Vec<store::WorkSummary>| works.into_iter().map(|work| work.title).collect::<Vec<_>>();
        assert_eq!(titles(store.references(id).unwrap()), ["Older"]);
        assert_eq!(titles(store.cited_by(id).unwrap()), ["Newer"]);
        assert_eq!(store.work_topics(id).unwrap().len(), 1);
        let untitled = work(serde_json::json!({"id": "W9", "display_name": "  "}));
        assert_eq!(write_paper(&mut store, &untitled, &[], &[]).unwrap(), None);
    }

    #[test]
    fn should_write_the_kind_with_unknown_types_as_other_when_writing_works() {
        let mut store = Store::open_in_memory().unwrap();
        let mut kind = |json: serde_json::Value| {
            let id = write_work(&mut store, &work(json)).unwrap().unwrap();
            store.work_card(id).unwrap().kind
        };
        assert_eq!(
            kind(serde_json::json!({"id": "W1", "display_name": "A", "type": "article"})),
            Some(WorkKind::Article)
        );
        assert_eq!(
            kind(serde_json::json!({"id": "W2", "display_name": "B", "type": "conference-paper"})),
            Some(WorkKind::ConferencePaper)
        );
        assert_eq!(
            kind(serde_json::json!({"id": "W4", "display_name": "D", "type": "not-yet-a-type"})),
            Some(WorkKind::Other)
        );
        assert_eq!(kind(serde_json::json!({"id": "W3", "display_name": "C"})), None);
    }

    #[test]
    fn should_skip_topics_without_an_id_when_writing_a_paper_twice() {
        let mut store = Store::open_in_memory().unwrap();
        let paper = work(serde_json::json!({"id": "W1", "display_name": "Paper", "topics": [
            {"id": null, "display_name": "Nameless"}, {"id": "T1", "display_name": "Named"}]}));
        write_paper(&mut store, &paper, &[], &[]).unwrap();
        let id = write_paper(&mut store, &paper, &[], &[]).unwrap().unwrap();
        assert_eq!(store.work_topics(id).unwrap().len(), 1);
        assert_eq!(store.stats(CITING_CAP).unwrap().topics, 1);
    }

    #[test]
    fn should_find_identifiers_in_metadata_before_the_front_matter() {
        let page = PageText {
            number: PageNumber::FIRST,
            width: 612.0,
            height: 792.0,
            text: "Title doi:10.5555/page.one".into(),
            boxes: Vec::new(),
        };
        let found = printed_identifiers(&[page], [Some("doi:10.5555/meta"), None]);
        let dois: Vec<&str> = found.dois.iter().map(Doi::as_str).collect();
        assert_eq!(dois, ["10.5555/meta", "10.5555/page.one"]);
    }

    /// A response cache holding each `(file, json, age)`.
    fn cache(files: &[(&str, serde_json::Value, u64)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, json, age) in files {
            let path = dir.path().join(name);
            std::fs::write(&path, json.to_string()).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(*age)).unwrap();
        }
        dir
    }

    fn graph_work(store: &mut Store, openalex: &str, title: &str) -> WorkId {
        let ids = WorkIds { openalex: Some(openalex.parse().unwrap()), ..WorkIds::default() };
        store
            .upsert_work(&NewWork { ids, title: title.into(), ..NewWork::default() }, Source::OpenAlex)
            .unwrap()
    }

    fn full_record() -> serde_json::Value {
        serde_json::json!({"id": "W1", "display_name": "Paper", "type": "conference-paper",
            "publication_year": 2021, "cited_by_count": 4,
            "primary_location": {"source": {"id": "S1", "display_name": "NeurIPS", "type": "conference"}},
            "authorships": [{"author": {"id": "A1", "display_name": "Ann"}}],
            "topics": [{"id": "T1", "display_name": "Topic", "score": 0.5}]})
    }

    #[test]
    fn should_write_kinds_venue_authors_and_topics_of_works_in_the_graph_when_replaying() {
        let mut store = Store::open_in_memory().unwrap();
        let id = graph_work(&mut store, "W1", "Paper");
        let summaries = serde_json::json!({"results": [
            {"id": "W2", "display_name": "Elsewhere", "type": "software"},
            {"id": "W1", "display_name": "Paper", "type": "conference-paper", "publication_year": 2021,
             "primary_location": {"source": {"id": "S1", "display_name": "NeurIPS"}}, "cited_by_count": 6,
             "authorships": [{"author": {"id": "A1", "display_name": "Ann"}}]}]});
        let dir = cache(&[("full.json", full_record(), 10), ("list.json", summaries, 20)]);
        let replay = replay(&mut store, dir.path()).unwrap();
        assert_eq!((replay.files, replay.records, replay.works, replay.not_in_graph), (2, 3, 1, 1));
        assert!(replay.rows_written > 0);
        let detail = store.work_detail(id).unwrap();
        assert_eq!(detail.kind, Some(WorkKind::ConferencePaper));
        assert_eq!(detail.cited_by_count, Some(6), "the newest record's count");
        assert_eq!(detail.year.map(|year| year.0), Some(2021));
        assert_eq!(detail.venue.map(|venue| venue.name).as_deref(), Some("NeurIPS"));
        assert_eq!(detail.authors.len(), 1);
        assert_eq!(detail.topics.len(), 1, "topics come from the older single-work response");
        assert!(store.openalex_works().unwrap().len() == 1, "a work only in the cache is not added");
    }

    #[test]
    fn should_write_no_rows_when_replaying_an_unchanged_cache_a_second_time() {
        let mut store = Store::open_in_memory().unwrap();
        graph_work(&mut store, "W1", "Paper");
        graph_work(&mut store, "W3", "Cited");
        let older = serde_json::json!({"results": [{"id": "W1", "display_name": "Paper", "cited_by_count": 1},
            {"id": "W3", "display_name": "Cited", "type": "brand-new-type", "doi": "10.1/x",
             "authorships": [{"author": {"id": "A1", "display_name": "Ann", "orcid": "0000-0002-1825-0097"}},
                             {"author": {"id": "A1", "display_name": "Ann"}}]}]});
        let dir = cache(&[("a.json", older, 5), ("b.json", full_record(), 10)]);
        assert!(replay(&mut store, dir.path()).unwrap().rows_written > 0);
        let second = replay(&mut store, dir.path()).unwrap();
        assert_eq!((second.works, second.rows_written), (2, 0));
    }

    #[test]
    fn should_keep_a_user_value_and_a_rejection_when_replaying() {
        let mut store = Store::open_in_memory().unwrap();
        let id = graph_work(&mut store, "W1", "Paper");
        store.assert_work_field(id, &WorkField::Kind(WorkKind::Article), Source::User.into()).unwrap();
        let dir = cache(&[("full.json", full_record(), 10)]);
        replay(&mut store, dir.path()).unwrap();
        let year =
            store.assert_work_field(id, &WorkField::Year(Year(2021)), Source::OpenAlex.into()).unwrap();
        store.reject_assertion(year).unwrap();
        replay(&mut store, dir.path()).unwrap();
        let detail = store.work_detail(id).unwrap();
        assert_eq!(detail.kind, Some(WorkKind::Article), "the user's kind outranks OpenAlex's");
        assert_eq!(detail.year, None, "the rejected year is not revived");
        assert_eq!(replay(&mut store, dir.path()).unwrap().rows_written, 0);
    }

    #[test]
    fn should_write_nothing_when_the_cache_directory_is_missing() {
        let mut store = Store::open_in_memory().unwrap();
        graph_work(&mut store, "W1", "Paper");
        let dir = tempfile::tempdir().unwrap();
        let replay = replay(&mut store, &dir.path().join("cache")).unwrap();
        assert_eq!((replay.files, replay.works, replay.rows_written), (0, 0, 0));
    }

    #[tokio::test]
    async fn should_replay_the_cache_once_when_the_stored_mapping_version_differs() {
        let mut store = Store::open_in_memory().unwrap();
        let id = graph_work(&mut store, "W1", "Paper");
        let dir = cache(&[("full.json", full_record(), 10)]);
        let library = tempfile::tempdir().unwrap();
        let options = Options {
            library: library.path().to_owned(),
            cache: dir.path().to_owned(),
            contact: None,
            api_key: None,
        };
        assert_eq!(store.openalex_mapping().unwrap(), None);
        let first = run(&mut store, &options).await.unwrap();
        assert_eq!(first.replay.map(|replay| replay.works), Some(1));
        assert_eq!(store.work_card(id).unwrap().kind, Some(WorkKind::ConferencePaper));
        assert_eq!(store.openalex_mapping().unwrap(), Some(OPENALEX_MAPPING));
        assert!(run(&mut store, &options).await.unwrap().replay.is_none(), "the same version skips it");
        store.set_openalex_mapping(OPENALEX_MAPPING - 1).unwrap();
        let older = run(&mut store, &options).await.unwrap();
        assert_eq!(older.replay.map(|replay| replay.rows_written), Some(0));
        assert_eq!(older.usage.requests, 0);
    }

    #[tokio::test]
    async fn should_not_replay_when_the_stored_mapping_version_is_newer_than_this_build() {
        let mut store = Store::open_in_memory().unwrap();
        graph_work(&mut store, "W1", "Paper");
        let dir = cache(&[("full.json", full_record(), 10)]);
        let library = tempfile::tempdir().unwrap();
        let options = Options {
            library: library.path().to_owned(),
            cache: dir.path().to_owned(),
            contact: None,
            api_key: None,
        };
        store.set_openalex_mapping(OPENALEX_MAPPING + 1).unwrap();
        assert!(run(&mut store, &options).await.unwrap().replay.is_none());
        assert_eq!(store.openalex_mapping().unwrap(), Some(OPENALEX_MAPPING + 1), "left as it was");
    }
}
