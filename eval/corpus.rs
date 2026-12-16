//! The eval corpus: which arXiv papers it holds and where each paper's files live.
//!
//! The repository holds only the list of paper IDs (`eval/corpus.txt`). Sources, PDFs
//! and truth are kept under a cache directory and rebuilt from that list: arXiv's
//! default licence does not allow passing its files on.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use sha2::{Digest, Sha256};

/// arXiv asks automated clients for at most one request every three seconds.
const ARXIV_PAUSE: Duration = Duration::from_secs(3);
const EPRINT_URL: &str = "https://export.arxiv.org/e-print/";
const QUERY_URL: &str = "https://export.arxiv.org/api/query";

/// One version of an arXiv paper, such as `2309.16588v2`. The version is required: a
/// later version is a different source and a different truth.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PaperId(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a versioned arXiv ID such as 2309.16588v2")]
pub struct InvalidPaperId(String);

impl FromStr for PaperId {
    type Err = InvalidPaperId;

    fn from_str(input: &str) -> Result<Self, InvalidPaperId> {
        let digits = |text: &str, lengths: std::ops::RangeInclusive<usize>| {
            lengths.contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
        };
        let parts = input.split_once('.').and_then(|(stamp, rest)| Some((stamp, rest.split_once('v')?)));
        match parts {
            Some((stamp, (serial, version)))
                if digits(stamp, 4..=4)
                    && digits(serial, 4..=5)
                    && digits(version, 1..=3)
                    && version != "0" =>
            {
                Ok(Self(input.to_owned()))
            }
            _ => Err(InvalidPaperId(input.to_owned())),
        }
    }
}

impl TryFrom<String> for PaperId {
    type Error = InvalidPaperId;

    fn try_from(input: String) -> Result<Self, InvalidPaperId> {
        input.parse()
    }
}

impl From<PaperId> for String {
    fn from(id: PaperId) -> Self {
        id.0
    }
}

impl fmt::Display for PaperId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which papers a prompt may be tuned on. The split is a function of the ID, so it
/// never moves when the corpus grows and needs no file of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    /// Four papers in five: read their outputs, tune prompts on them.
    Dev,
    /// One paper in five: score only, to check a tuned prompt has not been fitted to dev.
    Test,
}

impl PaperId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn split(&self) -> Split {
        // Hash the ID without its version so every version of a paper lands in one split.
        let bare = self.0.split_once('v').map_or(self.0.as_str(), |(bare, _)| bare);
        if Sha256::digest(bare)[0] % 5 == 0 { Split::Test } else { Split::Dev }
    }
}

/// Reads a list of paper IDs: one per line, `#` starts a comment.
pub fn read_list(text: &str) -> Result<Vec<PaperId>, InvalidPaperId> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .map(str::parse)
        .collect()
}

/// The cache directory and the files of each paper in it.
#[derive(Debug, Clone)]
pub struct Corpus {
    pub root: PathBuf,
}

/// One paper's files.
#[derive(Debug, Clone)]
pub struct PaperDir {
    pub id: PaperId,
    pub dir: PathBuf,
}

impl PaperDir {
    /// The source as arXiv served it.
    #[must_use]
    pub fn eprint(&self) -> PathBuf {
        self.dir.join("eprint")
    }

    /// The unpacked source, where the compile runs.
    #[must_use]
    pub fn source(&self) -> PathBuf {
        self.dir.join("src")
    }

    #[must_use]
    pub fn pdf(&self) -> PathBuf {
        self.dir.join("paper.pdf")
    }

    /// The compile's position records.
    #[must_use]
    pub fn records(&self) -> PathBuf {
        self.dir.join("records.lytruth")
    }

    /// How the build went (`build::Built`).
    #[must_use]
    pub fn built(&self) -> PathBuf {
        self.dir.join("build.json")
    }

    #[must_use]
    pub fn truth(&self) -> PathBuf {
        self.dir.join("truth.json")
    }

    /// Rendered page images, one directory per variant.
    #[must_use]
    pub fn pages(&self, variant: &str) -> PathBuf {
        self.dir.join("pages").join(variant)
    }
}

impl Corpus {
    #[must_use]
    pub fn paper(&self, id: &PaperId) -> PaperDir {
        PaperDir { id: id.clone(), dir: self.root.join("papers").join(id.as_str()) }
    }

    #[must_use]
    pub fn run(&self, name: &str) -> PathBuf {
        self.root.join("runs").join(name)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("arXiv request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("arXiv answered {status} for {what}; stopping so as not to press a server that said no")]
    Status { status: reqwest::StatusCode, what: String },
    #[error("could not write {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
}

/// A client for arXiv's export host that waits between requests.
pub struct Arxiv {
    http: reqwest::Client,
    last: Option<tokio::time::Instant>,
}

impl Arxiv {
    pub fn new() -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_mins(3))
            .user_agent(concat!("lysilogy-eval/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { http, last: None })
    }

    async fn get(&mut self, url: &str, what: &str) -> Result<Vec<u8>, FetchError> {
        if let Some(last) = self.last {
            tokio::time::sleep_until(last + ARXIV_PAUSE).await;
        }
        let response = self.http.get(url).send().await;
        self.last = Some(tokio::time::Instant::now());
        let response = response?;
        if !response.status().is_success() {
            return Err(FetchError::Status { status: response.status(), what: what.to_owned() });
        }
        Ok(response.bytes().await?.to_vec())
    }

    /// Downloads a paper's source unless it is already there. Returns whether it fetched.
    pub async fn fetch(&mut self, paper: &PaperDir) -> Result<bool, FetchError> {
        let path = paper.eprint();
        if path.exists() {
            return Ok(false);
        }
        let bytes = self.get(&format!("{EPRINT_URL}{}", paper.id), paper.id.as_str()).await?;
        let io = |source| FetchError::Io { path: path.clone(), source };
        std::fs::create_dir_all(&paper.dir).map_err(io)?;
        // Written under another name first, so a download cut short leaves no `eprint`.
        let partial = paper.dir.join("eprint.partial");
        std::fs::write(&partial, bytes).map_err(io)?;
        std::fs::rename(&partial, &path).map_err(io)?;
        Ok(true)
    }

    /// The newest `count` papers whose primary or cross-listed category is `category`,
    /// submitted in the month `year`-`month`, skipping the first `skip`.
    pub async fn listing(
        &mut self,
        category: &str,
        (year, month): (u32, u32),
        skip: u32,
        count: u32,
    ) -> Result<Vec<PaperId>, FetchError> {
        // arXiv answers 500 to a day the month does not have.
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        let window = format!("{year:04}{month:02}010000+TO+{year:04}{month:02}{days}2359");
        let url = format!(
            "{QUERY_URL}?search_query=cat:{category}+AND+submittedDate:[{window}]&start={skip}&max_results={count}\
             &sortBy=submittedDate&sortOrder=descending"
        );
        let feed = self.get(&url, "a listing").await?;
        Ok(listing_ids(&String::from_utf8_lossy(&feed)))
    }
}

/// The versioned IDs in an arXiv API feed: each entry has `<id>http://arxiv.org/abs/2309.16588v2</id>`.
fn listing_ids(feed: &str) -> Vec<PaperId> {
    feed.split("<id>")
        .skip(1)
        .filter_map(|rest| rest.split_once("</id>"))
        .filter_map(|(url, _)| url.trim().rsplit_once("/abs/"))
        .filter_map(|(_, id)| id.parse().ok())
        .collect()
}

/// The directory a relative `--root` or TeX tree is resolved against: the user's home.
pub fn expand_home(path: &Path) -> PathBuf {
    let Ok(rest) = path.strip_prefix("~") else { return path.to_owned() };
    std::env::home_dir().map_or_else(|| path.to_owned(), |home| home.join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_accept_a_versioned_id_and_refuse_everything_else() {
        for good in ["2309.16588v2", "0812.5080v5", "2401.0123v1", "1706.03762v12"] {
            assert_eq!(good.parse::<PaperId>().unwrap().as_str(), good);
        }
        for bad in [
            "2309.16588",
            "2309.16588v",
            "2309.16588v0",
            "hep-th/9901001v1",
            "2309.16588v2/..",
            "",
            " 2309.16588v2",
            "23091.6588v2",
            "2309.165888v1",
        ] {
            assert!(bad.parse::<PaperId>().is_err(), "{bad}");
        }
    }

    #[test]
    fn should_keep_every_version_of_a_paper_in_one_split() {
        let id = |text: &str| text.parse::<PaperId>().unwrap();
        assert_eq!(id("2309.16588v1").split(), id("2309.16588v4").split());
        let test = (0..500).filter(|n| id(&format!("2401.{n:05}v1")).split() == Split::Test).count();
        assert!((60..=140).contains(&test), "about a fifth should be test, got {test} of 500");
    }

    #[test]
    fn should_read_ids_and_skip_comments_and_blank_lines() {
        let list = read_list("# ML\n2309.16588v2  # registers\n\n1706.03762v7\n").unwrap();
        assert_eq!(list.iter().map(PaperId::as_str).collect::<Vec<_>>(), ["2309.16588v2", "1706.03762v7"]);
        assert!(read_list("2309.16588\n").is_err());
    }

    #[test]
    fn should_read_versioned_ids_from_a_feed_and_skip_the_feed_own_id() {
        let feed = "<feed><id>http://arxiv.org/api/abc123</id>\
            <entry><id>http://arxiv.org/abs/2309.16588v2</id></entry>\
            <entry><id> http://arxiv.org/abs/hep-th/9901001v1 </id></entry>\
            <entry><id>http://arxiv.org/abs/2401.00001v1</id></entry></feed>";
        let ids = listing_ids(feed);
        assert_eq!(ids.iter().map(PaperId::as_str).collect::<Vec<_>>(), ["2309.16588v2", "2401.00001v1"]);
    }
}
