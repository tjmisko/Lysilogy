//! An OpenAlex client: works by DOI or ID, batches of works, citing works and title
//! autocomplete. Requests are throttled, retried with backoff on 429 and 5xx, and every
//! response is cached on disk so a rerun asks OpenAlex nothing it has asked before.
//!
//! Ported and trimmed from lysilogy-legacy `crates/lysilogy-ingest/src/openalex.rs`
//! (commit 05c0756), with typed records in place of JSON lookups.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::{StatusCode, Url};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::config::{ApiKey, ContactEmail};
use crate::model::{
    ArxivId, ContentHash, Doi, IssnL, OpenAlexAuthorId, OpenAlexSourceId, OpenAlexTopicId, OpenAlexWorkId,
    Orcid, VenueKind, WorkKind,
};

const BASE: &str = "https://api.openalex.org";
/// At most nine requests a second, under OpenAlex's limit of ten.
const MIN_INTERVAL: Duration = Duration::from_millis(111);
const MAX_ATTEMPTS: u32 = 6;
/// A `Retry-After` longer than this means the daily budget is spent: give up.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The most IDs one `filter=openalex:` request may name.
pub const BATCH: usize = 50;
/// The most citing works fetched per work, most cited first. OpenAlex pages hold 200.
pub const CITING_CAP: u32 = 200;

const WORK_FIELDS: &str = "id,doi,display_name,publication_year,type,abstract_inverted_index,primary_location,\
                           cited_by_count,topics,authorships,referenced_works,ids";
/// Fields for works that are only cited or citing: no abstract, topics or references.
const SUMMARY_FIELDS: &str =
    "id,doi,display_name,publication_year,type,primary_location,cited_by_count,authorships,ids";

#[derive(Debug, thiserror::Error)]
pub enum OpenAlexError {
    #[error("could not build the HTTP client: {0}")]
    Client(reqwest::Error),
    #[error("could not build a request URL: {0}")]
    Url(String),
    #[error("request for {path} failed: {source}")]
    Http { path: String, source: reqwest::Error },
    #[error("OpenAlex answered {status} for {path}")]
    Status { path: String, status: u16 },
    #[error("OpenAlex asks to wait {seconds} s before {path}; the daily budget may be spent")]
    RateLimited { path: String, seconds: u64 },
    #[error("OpenAlex sent JSON for {path} that does not parse: {source}")]
    Json { path: String, source: serde_json::Error },
    #[error("response cache {}: {source}", path.display())]
    Cache { path: PathBuf, source: std::io::Error },
}

type Result<T> = std::result::Result<T, OpenAlexError>;

/// A work as OpenAlex describes it. Fields that are missing or do not parse are `None`
/// or empty, so one odd value does not cost the whole record.
#[derive(Debug, Clone, Deserialize)]
pub struct Work {
    pub id: OpenAlexWorkId,
    #[serde(default, deserialize_with = "lenient")]
    pub doi: Option<Doi>,
    #[serde(default, rename = "display_name")]
    pub title: Option<String>,
    #[serde(default, rename = "publication_year")]
    pub year: Option<i32>,
    #[serde(default, rename = "type", deserialize_with = "work_kind")]
    pub kind: Option<WorkKind>,
    #[serde(default)]
    abstract_inverted_index: Option<HashMap<String, Vec<u32>>>,
    #[serde(default)]
    primary_location: Option<Location>,
    #[serde(default)]
    pub cited_by_count: Option<u32>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub topics: Vec<Topic>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub authorships: Vec<Authorship>,
    #[serde(default, deserialize_with = "lenient_list")]
    pub referenced_works: Vec<OpenAlexWorkId>,
    #[serde(default)]
    ids: Option<WorkIds>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct WorkIds {
    #[serde(default)]
    arxiv: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Location {
    #[serde(default)]
    source: Option<Source>,
}

/// A venue: OpenAlex calls journals, conferences and repositories sources.
#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    #[serde(default, deserialize_with = "lenient")]
    pub id: Option<OpenAlexSourceId>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub issn_l: Option<IssnL>,
    #[serde(default, rename = "type", deserialize_with = "lenient")]
    pub kind: Option<VenueKind>,
    #[serde(default)]
    pub host_organization_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Topic {
    #[serde(default, deserialize_with = "lenient")]
    pub id: Option<OpenAlexTopicId>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default)]
    pub field: Option<Named>,
    #[serde(default)]
    pub domain: Option<Named>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Named {
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Authorship {
    #[serde(default)]
    pub author: Option<Author>,
    #[serde(default)]
    pub raw_author_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Author {
    #[serde(default, deserialize_with = "lenient")]
    pub id: Option<OpenAlexAuthorId>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub orcid: Option<Orcid>,
}

impl Authorship {
    /// The author's name: OpenAlex's display name, else the name as printed.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        let display = self.author.as_ref().and_then(|author| author.display_name.as_deref());
        display.or(self.raw_author_name.as_deref()).map(str::trim).filter(|name| !name.is_empty())
    }
}

impl Work {
    /// The abstract, rebuilt from OpenAlex's inverted index of word positions.
    #[must_use]
    pub fn abstract_text(&self) -> Option<String> {
        let index = self.abstract_inverted_index.as_ref()?;
        let mut words: Vec<(u32, &str)> = index
            .iter()
            .flat_map(|(word, positions)| positions.iter().map(move |position| (*position, word.as_str())))
            .collect();
        words.sort_unstable();
        let text = words.into_iter().map(|(_, word)| word).collect::<Vec<_>>().join(" ");
        Some(text).filter(|text| !text.trim().is_empty())
    }

    /// The arXiv ID, from OpenAlex's IDs or an arXiv DOI (`10.48550/arxiv.…`).
    #[must_use]
    pub fn arxiv(&self) -> Option<ArxivId> {
        let listed = self.ids.as_ref().and_then(|ids| ids.arxiv.as_deref()).and_then(|id| id.parse().ok());
        listed.or_else(|| self.doi.as_ref()?.as_str().strip_prefix("10.48550/arxiv.")?.parse().ok())
    }

    #[must_use]
    pub fn venue(&self) -> Option<&Source> {
        self.primary_location.as_ref()?.source.as_ref()
    }

    /// Author names in order.
    #[must_use]
    pub fn author_names(&self) -> Vec<&str> {
        self.authorships.iter().filter_map(Authorship::name).collect()
    }
}

/// One title-autocomplete result.
#[derive(Debug, Clone, Deserialize)]
pub struct Suggestion {
    pub id: OpenAlexWorkId,
    pub display_name: String,
    /// The first authors, comma-separated, ending in `et al.` when there are more.
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub cited_by_count: Option<u32>,
}

impl Suggestion {
    #[must_use]
    pub fn authors(&self) -> Vec<&str> {
        let hint = self.hint.as_deref().unwrap_or_default();
        hint.split(", ")
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != "et al." && *name != "authors unknown")
            .collect()
    }
}

/// Text that parses as `T`, or `None` for anything else, including other JSON types.
fn lenient<'de, D: Deserializer<'de>, T: FromStr>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    Ok(Value::deserialize(deserializer)?.as_str().and_then(|text| text.parse().ok()))
}

/// A work type, with a type the vocabulary lacks (one OpenAlex adds later) read as
/// `Other`; `None` only when there is no type text.
fn work_kind<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Option<WorkKind>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let Some(text) = value.as_str().map(str::trim).filter(|text| !text.is_empty()) else { return Ok(None) };
    Ok(Some(text.parse().unwrap_or(WorkKind::Other)))
}

/// The items of a list that parse as `T`.
fn lenient_list<'de, D: Deserializer<'de>, T: FromStr>(
    deserializer: D,
) -> std::result::Result<Vec<T>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let items = value.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(items.iter().filter_map(|item| item.as_str()?.parse().ok()).collect())
}

fn null_as_empty<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<T>, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

/// Records in a list response; one that does not parse is skipped.
fn results<T: for<'de> Deserialize<'de>>(page: Option<Value>) -> Vec<T> {
    let Some(Value::Object(mut page)) = page else { return Vec::new() };
    let Some(Value::Array(items)) = page.remove("results") else { return Vec::new() };
    items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).collect()
}

/// Counts of what the client did, for the ingest report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub requests: u64,
    pub cache_hits: u64,
    pub retries: u64,
    /// OpenAlex's own count of budget credits the requests used.
    pub credits: u64,
}

pub struct OpenAlex {
    http: reqwest::Client,
    contact: Option<ContactEmail>,
    api_key: Option<ApiKey>,
    cache: PathBuf,
    next_turn: Mutex<Instant>,
    requests: AtomicU64,
    cache_hits: AtomicU64,
    retries: AtomicU64,
    credits: AtomicU64,
    /// Numbers the files responses are staged in before they replace a cache entry.
    staged: AtomicU64,
}

impl OpenAlex {
    /// A client that caches responses under `cache`. With `contact` it joins the polite
    /// pool; with `api_key` it spends the key's daily budget.
    pub fn new(cache: &Path, contact: Option<ContactEmail>, api_key: Option<ApiKey>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("lysilogy/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(OpenAlexError::Client)?;
        std::fs::create_dir_all(cache)
            .map_err(|source| OpenAlexError::Cache { path: cache.to_owned(), source })?;
        Ok(Self {
            http,
            contact,
            api_key,
            cache: cache.to_owned(),
            next_turn: Mutex::new(Instant::now()),
            requests: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            retries: AtomicU64::new(0),
            credits: AtomicU64::new(0),
            staged: AtomicU64::new(0),
        })
    }

    #[must_use]
    pub fn usage(&self) -> Usage {
        Usage {
            requests: self.requests.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            retries: self.retries.load(Ordering::Relaxed),
            credits: self.credits.load(Ordering::Relaxed),
        }
    }

    /// The work with this DOI, or `None` if OpenAlex has none.
    pub async fn work_by_doi(&self, doi: &Doi) -> Result<Option<Work>> {
        self.work(&format!("https://doi.org/{doi}")).await
    }

    pub async fn work_by_id(&self, id: OpenAlexWorkId) -> Result<Option<Work>> {
        self.work(&id.to_string()).await
    }

    /// The work with this ID asked of OpenAlex again, replacing any cached response.
    pub async fn refetch_work(&self, id: OpenAlexWorkId) -> Result<Option<Work>> {
        let mut url = endpoint(&["works", &id.to_string()])?;
        url.query_pairs_mut().append_pair("select", WORK_FIELDS);
        let Some(value) = self.fetch_to_cache(url).await? else { return Ok(None) };
        Ok(serde_json::from_value(value).ok())
    }

    async fn work(&self, key: &str) -> Result<Option<Work>> {
        let mut url = endpoint(&["works", key])?;
        url.query_pairs_mut().append_pair("select", WORK_FIELDS);
        let Some(value) = self.get(url).await? else { return Ok(None) };
        Ok(serde_json::from_value(value).ok())
    }

    /// Summaries of many works, `BATCH` IDs per request. IDs OpenAlex lacks are left out.
    pub async fn works(&self, ids: &[OpenAlexWorkId]) -> Result<Vec<Work>> {
        let mut found = Vec::with_capacity(ids.len());
        for batch in ids.chunks(BATCH) {
            let filter = batch.iter().map(ToString::to_string).collect::<Vec<_>>().join("|");
            let mut url = endpoint(&["works"])?;
            url.query_pairs_mut()
                .append_pair("filter", &format!("openalex:{filter}"))
                .append_pair("per_page", &BATCH.to_string())
                .append_pair("select", SUMMARY_FIELDS);
            found.extend(results(self.get(url).await?));
        }
        Ok(found)
    }

    /// The `CITING_CAP` most-cited works that cite `id`.
    pub async fn citing(&self, id: OpenAlexWorkId) -> Result<Vec<Work>> {
        let mut url = endpoint(&["works"])?;
        url.query_pairs_mut()
            .append_pair("filter", &format!("cites:{id}"))
            .append_pair("sort", "cited_by_count:desc")
            .append_pair("per_page", &CITING_CAP.to_string())
            .append_pair("select", SUMMARY_FIELDS);
        Ok(results(self.get(url).await?))
    }

    /// Works whose titles match `title`, through OpenAlex's autocomplete, which costs
    /// no budget where a search costs ten credits.
    pub async fn autocomplete(&self, title: &str) -> Result<Vec<Suggestion>> {
        let mut url = endpoint(&["autocomplete", "works"])?;
        url.query_pairs_mut().append_pair("q", title);
        Ok(results(self.get(url).await?))
    }

    /// The JSON at `url`, or `None` for a 404, from the cache when it has been fetched before.
    async fn get(&self, url: Url) -> Result<Option<Value>> {
        let cached = self.cache.join(cache_name(&url));
        if let Ok(bytes) = tokio::fs::read(&cached).await
            && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
        {
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(Some(value).filter(|value| !value.is_null()));
        }
        self.fetch_to_cache(url).await
    }

    /// The JSON at `url` from OpenAlex, or `None` for a 404, stored in the cache.
    async fn fetch_to_cache(&self, url: Url) -> Result<Option<Value>> {
        let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
        let cached = self.cache.join(cache_name(&url));
        let mut request = url;
        if let Some(contact) = &self.contact {
            request.query_pairs_mut().append_pair("mailto", contact.as_str());
        }
        if let Some(key) = &self.api_key {
            request.query_pairs_mut().append_pair("api_key", key.expose());
        }
        let body = self.fetch(&request, &path).await?;
        let value = match &body {
            Some(bytes) => {
                serde_json::from_slice(bytes).map_err(|source| OpenAlexError::Json { path, source })?
            }
            None => Value::Null,
        };
        // Two copies of one work can fetch the same URL at once; each stages its own file.
        let staged = cached.with_extension(format!("{}.part", self.staged.fetch_add(1, Ordering::Relaxed)));
        let write = async {
            tokio::fs::write(&staged, body.as_deref().unwrap_or(b"null")).await?;
            tokio::fs::rename(&staged, &cached).await
        };
        write.await.map_err(|source| OpenAlexError::Cache { path: cached, source })?;
        Ok(Some(value).filter(|value| !value.is_null()))
    }

    /// The body at `request`, or `None` for a 404. `path` names the request in errors,
    /// which must never show the contact address or the API key.
    async fn fetch(&self, request: &Url, path: &str) -> Result<Option<Vec<u8>>> {
        let mut backoff = Duration::from_secs(1);
        for attempt in 1..=MAX_ATTEMPTS {
            self.wait_turn().await;
            self.requests.fetch_add(1, Ordering::Relaxed);
            let last = attempt == MAX_ATTEMPTS;
            let response = match self.http.get(request.clone()).send().await {
                Ok(response) => response,
                Err(error) if !last && (error.is_timeout() || error.is_connect() || error.is_request()) => {
                    self.retry_after(backoff).await;
                    backoff *= 2;
                    continue;
                }
                Err(error) => {
                    return Err(OpenAlexError::Http { path: path.to_owned(), source: error.without_url() });
                }
            };
            let status = response.status();
            let header = |name: &str| {
                response.headers().get(name).and_then(|value| value.to_str().ok()?.trim().parse::<u64>().ok())
            };
            self.credits.fetch_add(header("x-ratelimit-credits-used").unwrap_or(0), Ordering::Relaxed);
            if status == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                let wait = header("retry-after").map_or(backoff, Duration::from_secs);
                if wait > MAX_RETRY_AFTER {
                    return Err(OpenAlexError::RateLimited {
                        path: path.to_owned(),
                        seconds: wait.as_secs(),
                    });
                }
                if !last {
                    self.retry_after(wait).await;
                    backoff *= 2;
                    continue;
                }
            }
            if !status.is_success() {
                return Err(OpenAlexError::Status { path: path.to_owned(), status: status.as_u16() });
            }
            let body = response.bytes().await.map_err(|error| OpenAlexError::Http {
                path: path.to_owned(),
                source: error.without_url(),
            })?;
            return Ok(Some(body.to_vec()));
        }
        Err(OpenAlexError::Status { path: path.to_owned(), status: StatusCode::TOO_MANY_REQUESTS.as_u16() })
    }

    async fn retry_after(&self, wait: Duration) {
        self.retries.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(wait).await;
    }

    /// Waits until this client may send its next request.
    async fn wait_turn(&self) {
        let mut next_turn = self.next_turn.lock().await;
        tokio::time::sleep_until(*next_turn).await;
        *next_turn = Instant::now() + MIN_INTERVAL;
    }
}

/// A work record read back from the response cache.
#[derive(Debug, Clone)]
pub struct CachedWork {
    pub work: Work,
    /// From a single-work response, which carries the topics and the abstract; list
    /// responses hold summaries without them.
    pub full: bool,
}

/// What reading the whole response cache found.
#[derive(Debug, Default)]
pub struct CachedWorks {
    pub files: usize,
    /// Files with no work record: a cached 404, an autocomplete or empty list, or a file
    /// that is not JSON.
    pub without_works: usize,
    pub records: usize,
    /// One record per work, in ID order.
    pub works: Vec<CachedWork>,
}

/// Every work in the response cache under `cache`, with no request. A work in several
/// responses gets the newest one's record (by file modification time), with the abstract
/// and topics of the newest single-work response when that record lacks them, so reading
/// an unchanged cache twice gives the same records.
pub fn cached_works(cache: &Path) -> Result<CachedWorks> {
    let error = |source| OpenAlexError::Cache { path: cache.to_owned(), source };
    let mut files = Vec::new();
    for entry in std::fs::read_dir(cache).map_err(error)? {
        let entry = entry.map_err(error)?;
        let path = entry.path();
        // Staged responses end in `.part` and are not yet entries.
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let modified = entry.metadata().and_then(|metadata| metadata.modified());
        files.push((modified.map_err(|source| OpenAlexError::Cache { path: path.clone(), source })?, path));
    }
    files.sort();
    let mut found = CachedWorks { files: files.len(), ..CachedWorks::default() };
    let mut newest: HashMap<OpenAlexWorkId, CachedWork> = HashMap::new();
    for (_, path) in files {
        let bytes = std::fs::read(&path).map_err(|source| OpenAlexError::Cache { path, source })?;
        let records = serde_json::from_slice(&bytes).map(work_records).unwrap_or_default();
        if records.is_empty() {
            found.without_works += 1;
        }
        found.records += records.len();
        for record in records {
            let merged = match newest.remove(&record.work.id) {
                Some(older) => record.fill_from(older),
                None => record,
            };
            newest.insert(merged.work.id, merged);
        }
    }
    found.works = newest.into_values().collect();
    found.works.sort_by_key(|record| record.work.id);
    Ok(found)
}

/// The work records of one cached response: a single work, or the results of a work list.
/// Autocomplete results name works but are not work records.
fn work_records(response: Value) -> Vec<CachedWork> {
    let Value::Object(mut response) = response else { return Vec::new() };
    let Some(results) = response.remove("results") else {
        let work = serde_json::from_value(Value::Object(response)).ok();
        return work.map(|work| CachedWork { work, full: true }).into_iter().collect();
    };
    let Value::Array(items) = results else { return Vec::new() };
    items
        .into_iter()
        .filter(|item| item.get("entity_type").is_none())
        .filter_map(|item| serde_json::from_value(item).ok())
        .map(|work| CachedWork { work, full: false })
        .collect()
}

impl CachedWork {
    /// This newer record, with what only a single-work response carries taken from `older`
    /// when this record lacks it.
    fn fill_from(mut self, older: Self) -> Self {
        if self.work.abstract_inverted_index.is_none() {
            self.work.abstract_inverted_index = older.work.abstract_inverted_index;
        }
        if !self.full && older.full {
            self.work.topics = older.work.topics;
        }
        Self { work: self.work, full: self.full || older.full }
    }
}

/// The API URL with these path segments, each percent-encoded.
fn endpoint(segments: &[&str]) -> Result<Url> {
    let mut url = Url::parse(BASE).map_err(|error| OpenAlexError::Url(error.to_string()))?;
    url.path_segments_mut().map_err(|()| OpenAlexError::Url(BASE.to_owned()))?.extend(segments);
    Ok(url)
}

/// The cache file for a request URL, which never includes the contact address.
fn cache_name(url: &Url) -> String {
    format!("{}.json", ContentHash::from_digest(Sha256::digest(url.as_str()).into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: &str = r#"{
        "id": "https://openalex.org/W3001279689",
        "doi": "https://doi.org/10.48550/arxiv.2001.08361",
        "display_name": "Scaling Laws for Neural Language Models",
        "publication_year": 2020,
        "type": "preprint",
        "abstract_inverted_index": {"We": [0], "study": [1], "laws.": [3], "scaling": [2]},
        "primary_location": {"source": {"id": "https://openalex.org/S4306400194", "display_name": "arXiv",
            "issn_l": "2331-8422", "type": "repository", "host_organization_name": "arXiv"}},
        "cited_by_count": 13193,
        "topics": [{"id": "https://openalex.org/T10181", "display_name": "NLP", "score": 0.99,
            "field": {"display_name": "Computer Science"}, "domain": {"display_name": "Physical Sciences"}}],
        "authorships": [
            {"author": {"id": "https://openalex.org/A1", "display_name": "Jared Kaplan",
                "orcid": "https://orcid.org/0000-0002-1825-0097"}},
            {"author": {"id": null, "display_name": null}, "raw_author_name": " Sam McCandlish "},
            {"author": {"id": "https://openalex.org/A3", "display_name": "", "orcid": "not-an-orcid"}}
        ],
        "referenced_works": ["https://openalex.org/W1", "junk", "https://openalex.org/W2"],
        "ids": {"openalex": "https://openalex.org/W3001279689"}
    }"#;

    #[test]
    fn should_read_every_field_when_parsing_a_full_work() {
        let work: Work = serde_json::from_str(WORK).unwrap();
        assert_eq!(work.id, OpenAlexWorkId::new(3_001_279_689));
        assert_eq!(work.doi.as_ref().map(Doi::as_str), Some("10.48550/arxiv.2001.08361"));
        assert_eq!(work.arxiv().map(|id| id.to_string()).as_deref(), Some("2001.08361"));
        assert_eq!(work.kind, Some(WorkKind::Preprint));
        assert_eq!(work.abstract_text().as_deref(), Some("We study scaling laws."));
        let venue = work.venue().unwrap();
        assert_eq!(venue.kind, Some(VenueKind::Repository));
        assert_eq!(venue.issn_l.map(|issn| issn.to_string()).as_deref(), Some("2331-8422"));
        assert_eq!(
            work.topics[0].field.as_ref().and_then(|f| f.display_name.as_deref()),
            Some("Computer Science")
        );
        assert_eq!(work.author_names(), ["Jared Kaplan", "Sam McCandlish"]);
        assert!(work.authorships[0].author.as_ref().unwrap().orcid.is_some());
        assert!(work.authorships[2].author.as_ref().unwrap().orcid.is_none());
        assert_eq!(work.referenced_works, [OpenAlexWorkId::new(1), OpenAlexWorkId::new(2)]);
    }

    #[test]
    fn should_leave_fields_empty_when_they_are_null_missing_or_unknown() {
        let work: Work = serde_json::from_str(
            r#"{"id": "W5", "doi": null, "type": "brand-new-type", "topics": null, "authorships": null,
                "referenced_works": null, "abstract_inverted_index": null, "primary_location": null,
                "publication_year": null}"#,
        )
        .unwrap();
        assert_eq!(work.kind, Some(WorkKind::Other));
        assert!(work.topics.is_empty() && work.authorships.is_empty() && work.referenced_works.is_empty());
        assert_eq!(work.abstract_text(), None);
        assert!(work.venue().is_none());
        assert_eq!(work.arxiv(), None);
        assert!(serde_json::from_str::<Work>(r#"{"id": "A5"}"#).is_err(), "an author ID is not a work");
    }

    #[test]
    fn should_read_other_when_the_work_type_is_unknown_and_none_when_it_is_absent() {
        let kind = |json: &str| serde_json::from_str::<Work>(json).unwrap().kind;
        assert_eq!(kind(r#"{"id": "W1", "type": "conference-paper"}"#), Some(WorkKind::ConferencePaper));
        assert_eq!(kind(r#"{"id": "W1", "type": "study-registration"}"#), Some(WorkKind::StudyRegistration));
        assert_eq!(kind(r#"{"id": "W1", "type": "type-added-in-2030"}"#), Some(WorkKind::Other));
        assert_eq!(kind(r#"{"id": "W1", "type": "Article"}"#), Some(WorkKind::Other));
        assert_eq!(kind(r#"{"id": "W1", "type": "book-chapter"}"#), Some(WorkKind::BookChapter));
        assert_eq!(kind(r#"{"id": "W1", "type": "other"}"#), Some(WorkKind::Other));
        assert_eq!(kind(r#"{"id": "W1"}"#), None);
        assert_eq!(kind(r#"{"id": "W1", "type": null}"#), None);
        assert_eq!(kind(r#"{"id": "W1", "type": "  "}"#), None);
        assert_eq!(kind(r#"{"id": "W1", "type": 7}"#), None);
    }

    #[test]
    fn should_skip_records_that_do_not_parse_when_reading_a_list() {
        let page =
            serde_json::json!({"results": [{"id": "W1"}, {"id": 7}, {"title": "no id"}, {"id": "W2"}]});
        let works: Vec<Work> = results(Some(page));
        assert_eq!(
            works.iter().map(|work| work.id).collect::<Vec<_>>(),
            [OpenAlexWorkId::new(1), OpenAlexWorkId::new(2)]
        );
        assert!(results::<Work>(None).is_empty());
        assert!(results::<Work>(Some(serde_json::json!({"results": "nope"}))).is_empty());
    }

    #[test]
    fn should_split_hint_authors_and_drop_et_al_when_reading_a_suggestion() {
        let suggestion: Suggestion = serde_json::from_str(
            r#"{"id": "https://openalex.org/W1", "display_name": "T", "hint": "Jared Kaplan, Sam McCandlish, et al."}"#,
        )
        .unwrap();
        assert_eq!(suggestion.authors(), ["Jared Kaplan", "Sam McCandlish"]);
        let bare: Suggestion =
            serde_json::from_str(r#"{"id": "W1", "display_name": "T", "hint": null}"#).unwrap();
        assert!(bare.authors().is_empty());
        let unknown: Suggestion =
            serde_json::from_str(r#"{"id": "W1", "display_name": "T", "hint": "authors unknown"}"#).unwrap();
        assert!(unknown.authors().is_empty(), "OpenAlex's placeholder names nobody");
    }

    #[test]
    fn should_escape_reserved_characters_when_building_a_doi_path() {
        let mut url = endpoint(&["works", "https://doi.org/10.1002/(sici)x;2-o?a#b"]).unwrap();
        url.query_pairs_mut().append_pair("select", "id");
        assert!(url.as_str().starts_with(
            "https://api.openalex.org/works/https:%2F%2Fdoi.org%2F10.1002%2F(sici)x;2-o%3Fa%23b"
        ));
    }

    #[tokio::test]
    async fn should_answer_from_the_cache_without_a_request_when_a_response_was_stored() {
        let dir = tempfile::tempdir().unwrap();
        let client = OpenAlex::new(dir.path(), None, None).unwrap();
        let url = endpoint(&["works", "W1"]).unwrap();
        std::fs::write(dir.path().join(cache_name(&url)), r#"{"id": "W1"}"#).unwrap();
        let value = client.get(url).await.unwrap();
        assert_eq!(value, Some(serde_json::json!({"id": "W1"})));
        let missing = endpoint(&["works", "W2"]).unwrap();
        std::fs::write(dir.path().join(cache_name(&missing)), "null").unwrap();
        assert_eq!(client.get(missing).await.unwrap(), None);
        assert_eq!(client.usage(), Usage { cache_hits: 2, ..Usage::default() });
    }

    /// Writes `json` as the cache file `name`, modified `age` seconds after the epoch.
    fn cache_file(dir: &Path, name: &str, json: &str, age: u64) {
        let path = dir.join(name);
        std::fs::write(&path, json).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(age)).unwrap();
    }

    #[test]
    fn should_read_singles_and_work_lists_but_skip_autocomplete_and_junk_when_reading_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        cache_file(dir.path(), "a.json", r#"{"id": "W1", "display_name": "One", "type": "article"}"#, 10);
        cache_file(dir.path(), "b.json", r#"{"results": [{"id": "W2", "type": "book"}, {"id": 7}]}"#, 10);
        let autocomplete = r#"{"results": [{"id": "W3", "display_name": "T", "entity_type": "work"}]}"#;
        cache_file(dir.path(), "c.json", autocomplete, 10);
        cache_file(dir.path(), "d.json", "null", 10);
        cache_file(dir.path(), "e.json", "{not json", 10);
        cache_file(dir.path(), "f.json", r#"{"results": "nope"}"#, 10);
        cache_file(dir.path(), "g.json", r#"[{"id": "W4"}]"#, 10);
        cache_file(dir.path(), "h.json.3.part", r#"{"id": "W5"}"#, 10);
        let found = cached_works(dir.path()).unwrap();
        assert_eq!((found.files, found.without_works, found.records), (7, 5, 2));
        let works: Vec<_> = found.works.iter().map(|record| (record.work.id, record.full)).collect();
        assert_eq!(works, [(OpenAlexWorkId::new(1), true), (OpenAlexWorkId::new(2), false)]);
        assert!(cached_works(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn should_take_the_newest_record_with_older_topics_and_abstract_when_a_work_is_cached_twice() {
        let dir = tempfile::tempdir().unwrap();
        let full = r#"{"id": "W1", "display_name": "Old", "cited_by_count": 5,
            "abstract_inverted_index": {"Hi.": [0]}, "topics": [{"id": "T1", "display_name": "T"}]}"#;
        cache_file(dir.path(), "z.json", full, 100);
        cache_file(
            dir.path(),
            "a.json",
            r#"{"results": [{"id": "W1", "display_name": "New", "cited_by_count": 9}]}"#,
            200,
        );
        cache_file(
            dir.path(),
            "m.json",
            r#"{"results": [{"id": "W1", "display_name": "Oldest", "cited_by_count": 1}]}"#,
            50,
        );
        let found = cached_works(dir.path()).unwrap();
        let [record] = found.works.as_slice() else { panic!("one work: {:?}", found.works) };
        assert_eq!(record.work.title.as_deref(), Some("New"));
        assert_eq!(record.work.cited_by_count, Some(9));
        assert_eq!(record.work.abstract_text().as_deref(), Some("Hi."));
        assert_eq!(record.work.topics.len(), 1);
        assert!(record.full);
        let again = cached_works(dir.path()).unwrap();
        assert_eq!(again.works[0].work.cited_by_count, Some(9), "the same cache reads the same");
    }
}
