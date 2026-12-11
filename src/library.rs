//! The library catalog and paper identity.
//!
//! A paper's ID follows its bytes. It starts as the path-derived ID of the
//! first path it was seen at, and it is kept when the PDF is renamed or moved,
//! within the primary library or across extra library folders. Byte-identical
//! copies at several paths are one paper: the catalog lists it once, reads one
//! copy, and reports the other paths as duplicates. New content at a path that
//! used to hold another PDF gets a new ID, so it never inherits the earlier
//! paper's artifacts.
//!
//! `paper-identity.json` in the data root is the canonical record of which
//! content hash owns which ID. Identities are never removed: a PDF that comes
//! back after being deleted, or whose folder was unavailable, gets its ID back.
//! Artifact directories are never moved, merged or deleted by a scan.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use walkdir::{DirEntry, WalkDir};

use crate::{
    Result,
    domain::{PaperId, PaperMetadata, PaperOverview, ProcessingStage, ProcessingStatus},
    error::Error,
    store::ArtifactStore,
};

const IDENTITY_SCHEMA_VERSION: u16 = 1;
/// A scan that sees a PDF change underneath it starts over this many times.
const SCAN_ATTEMPTS: usize = 3;
const CONCURRENT_HASHES: usize = 4;

#[derive(Clone, Debug)]
pub struct CatalogEntry {
    pub overview: PaperOverview,
    /// The copy that is read, served and extracted.
    pub source_path: PathBuf,
    /// Canonical notes key: the path where this paper was first seen. It does
    /// not follow later moves, so notes keep opening after a rename.
    pub notes_relative_path: String,
    source_stamp: FileStamp,
}

impl CatalogEntry {
    /// Reject changed content before using this identity's source or extraction.
    pub(crate) async fn verify_source(&self) -> Result<VerifiedSource> {
        let stamp = FileStamp::read(&self.source_path).await?;
        if stamp != self.source_stamp {
            let hash = hash_pdf(&self.source_path, &stamp)
                .await?
                .ok_or_else(changed_source)?;
            if self.overview.content_hash.as_deref() != Some(hash.as_str()) {
                return Err(changed_source());
            }
        }
        Ok(VerifiedSource {
            path: self.source_path.clone(),
            stamp,
        })
    }
}

pub(crate) struct VerifiedSource {
    path: PathBuf,
    stamp: FileStamp,
}

impl VerifiedSource {
    /// Even restored bytes may have yielded extraction from intermediate content.
    pub(crate) async fn verify_unchanged(&self) -> Result<()> {
        if FileStamp::read(&self.path).await? != self.stamp {
            return Err(changed_source());
        }
        Ok(())
    }
}

fn changed_source() -> Error {
    Error::InvalidRequest(
        "PDF content changed; rescan the library before using this paper.".to_owned(),
    )
}

/// An additional directory the user added to the library. Papers first seen
/// inside it get IDs derived from `<id>/<relative path>`, so the primary root's
/// IDs never change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExtraLibrary {
    pub id: String,
    pub path: PathBuf,
}

impl ExtraLibrary {
    #[must_use]
    pub fn for_path(path: PathBuf) -> Self {
        let digest = PaperId::from_relative_path(&path);
        Self {
            id: format!("lib-{}", &digest.as_str()[..8]),
            path,
        }
    }
}

#[derive(Debug)]
pub struct LibraryCatalog {
    root: PathBuf,
    entries: BTreeMap<PaperId, CatalogEntry>,
    /// Every current path, duplicates included, to the paper it belongs to.
    paths: BTreeMap<String, PaperId>,
    hashes_computed: usize,
}

impl LibraryCatalog {
    pub async fn scan(root: impl Into<PathBuf>, store: &ArtifactStore) -> Result<Self> {
        Self::scan_all(root, &[], store).await
    }

    /// Scans the primary root, then each extra directory that is currently
    /// readable. An unavailable extra (unmounted drive, deleted folder) is
    /// skipped so the rest of the library still opens; its papers keep their
    /// identities for when it returns.
    pub async fn scan_all(
        root: impl Into<PathBuf>,
        extras: &[ExtraLibrary],
        store: &ArtifactStore,
    ) -> Result<Self> {
        let root = root.into();
        if !root.is_dir() {
            return Err(Error::InvalidRequest(format!(
                "library path is not a directory: {}",
                root.display()
            )));
        }
        let canonical = tokio::fs::canonicalize(&root)
            .await
            .map_err(|error| Error::io(&root, error))?;
        let identity_guard = store.lock_identities().await?;
        for _ in 0..SCAN_ATTEMPTS {
            if let Some(catalog) = Self::scan_once(&root, &canonical, extras, store).await? {
                drop(identity_guard);
                return Ok(catalog);
            }
        }
        Err(Error::InvalidRequest(
            "PDFs kept changing during the library scan; retry once copies finish.".to_owned(),
        ))
    }

    /// `None` when a PDF changed while it was being identified; nothing is saved.
    async fn scan_once(
        root: &Path,
        canonical: &Path,
        extras: &[ExtraLibrary],
        store: &ArtifactStore,
    ) -> Result<Option<Self>> {
        let mut registry = match store.load_identities().await? {
            Some(registry) => {
                registry.validate()?;
                registry
            }
            None => IdentityRegistry::new(canonical.to_path_buf()),
        };
        if registry.library_root != canonical {
            // Cached hashes are keyed by paths under the old root; identities
            // follow content and stay valid.
            registry.files.clear();
            registry.library_root = canonical.to_path_buf();
        }

        let mut found = list_pdfs(root, None);
        let mut unavailable_prefixes = Vec::new();
        for extra in extras {
            if extra.path.is_dir() {
                found.extend(list_pdfs(&extra.path, Some(&extra.id)));
            } else {
                unavailable_prefixes.push(format!("{}/", extra.id));
            }
        }

        let Some((snapshots, hashes_computed)) = identify_files(found, &registry).await else {
            return Ok(None);
        };

        let assignments = registry.reconcile(&snapshots, store).await?;
        registry.remember_files(&snapshots, &unavailable_prefixes);

        let mut entries = BTreeMap::new();
        let mut paths = BTreeMap::new();
        for assignment in assignments {
            let primary = &snapshots[assignment.primary];
            let duplicate_paths = assignment
                .duplicates
                .iter()
                .map(|&index| snapshots[index].relative.clone())
                .collect::<Vec<_>>();
            paths.insert(primary.relative.clone(), assignment.id.clone());
            for path in &duplicate_paths {
                paths.insert(path.clone(), assignment.id.clone());
            }
            entries.insert(
                assignment.id.clone(),
                CatalogEntry {
                    overview: overview(primary, &assignment.id, duplicate_paths, store).await?,
                    source_path: primary.path.clone(),
                    notes_relative_path: registry.papers[&assignment.id]
                        .notes_relative_path
                        .clone(),
                    source_stamp: primary.stamp.clone(),
                },
            );
        }
        // A scan that raced a change never publishes identities from stale bytes.
        for snapshot in &snapshots {
            if FileStamp::read(&snapshot.path).await.ok().as_ref() != Some(&snapshot.stamp) {
                return Ok(None);
            }
        }
        store.save_identities(&registry).await?;
        Ok(Some(Self {
            root: root.to_path_buf(),
            entries,
            paths,
            hashes_computed,
        }))
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn overviews(&self) -> Vec<PaperOverview> {
        let mut papers = self
            .entries
            .values()
            .map(|entry| entry.overview.clone())
            .collect::<Vec<_>>();
        papers.sort_by(|left, right| {
            left.metadata
                .title
                .to_lowercase()
                .cmp(&right.metadata.title.to_lowercase())
        });
        papers
    }

    #[must_use]
    pub fn get(&self, id: &PaperId) -> Option<&CatalogEntry> {
        self.entries.get(id)
    }

    pub fn get_mut(&mut self, id: &PaperId) -> Option<&mut CatalogEntry> {
        self.entries.get_mut(id)
    }

    /// The paper at a library-relative path, whether it is the copy that is read
    /// or a duplicate of it.
    #[must_use]
    pub fn id_for_path(&self, relative_path: &str) -> Option<&PaperId> {
        self.paths.get(relative_path)
    }

    /// PDFs whose content had to be hashed in the last scan; the rest reused
    /// hashes cached by size, modification time, inode and change time.
    #[must_use]
    pub const fn hashes_computed(&self) -> usize {
        self.hashes_computed
    }

    pub fn replace_with(&mut self, mut replacement: Self) {
        for (id, entry) in &mut replacement.entries {
            if let Some(existing) = self.entries.get(id)
                && matches!(
                    existing.overview.status,
                    ProcessingStatus::Queued { .. }
                        | ProcessingStatus::Extracting
                        | ProcessingStatus::Analyzing { .. }
                )
            {
                entry.overview.status = existing.overview.status.clone();
            }
        }
        *self = replacement;
    }

    pub fn mark_failure(&mut self, id: &PaperId, stage: ProcessingStage, error: &Error) {
        if let Some(entry) = self.entries.get_mut(id) {
            entry.overview.status = ProcessingStatus::Failed {
                stage,
                message: error.to_string(),
                retryable: !matches!(error, Error::EmptyExtraction(_)),
            };
        }
    }
}

/// Stamps and content hashes for the found PDFs, reusing cached hashes whose
/// stamp is unchanged. `None` when a PDF changed while being hashed. Unreadable
/// PDFs are left out rather than failing the whole library.
async fn identify_files(
    found: Vec<(PathBuf, String)>,
    registry: &IdentityRegistry,
) -> Option<(Vec<HashedPdf>, usize)> {
    let mut snapshots = Vec::with_capacity(found.len());
    for (path, relative) in found {
        let stamp = match FileStamp::read(&path).await {
            Ok(stamp) => stamp,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "skipping unreadable PDF");
                continue;
            }
        };
        let content_hash = registry
            .files
            .get(&relative)
            .filter(|file| file.stamp == stamp)
            .map(|file| file.content_hash.clone());
        snapshots.push(PdfSnapshot {
            path,
            relative,
            stamp,
            content_hash,
        });
    }
    let pending = snapshots
        .iter()
        .enumerate()
        .filter(|(_, snapshot)| snapshot.content_hash.is_none())
        .map(|(index, snapshot)| (index, snapshot.path.clone(), snapshot.stamp.clone()))
        .collect::<Vec<_>>();
    let hashes_computed = pending.len();
    let hashed = stream::iter(pending)
        .map(|(index, path, stamp)| async move { (index, hash_pdf(&path, &stamp).await) })
        .buffer_unordered(CONCURRENT_HASHES)
        .collect::<Vec<_>>()
        .await;
    for (index, outcome) in hashed {
        match outcome {
            Ok(Some(hash)) => snapshots[index].content_hash = Some(hash),
            Ok(None) => return None,
            Err(error) => {
                tracing::warn!(path = %snapshots[index].path.display(), %error, "skipping unreadable PDF");
            }
        }
    }
    let snapshots = snapshots
        .into_iter()
        .filter_map(|snapshot| {
            Some(HashedPdf {
                content_hash: snapshot.content_hash?,
                path: snapshot.path,
                relative: snapshot.relative,
                stamp: snapshot.stamp,
            })
        })
        .collect::<Vec<_>>();
    Some((snapshots, hashes_computed))
}

/// PDFs under `root`, as (absolute path, library-relative path) in path order.
fn list_pdfs(root: &Path, prefix: Option<&str>) -> Vec<(PathBuf, String)> {
    let mut paths = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(visible_entry)
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_file() && is_pdf(entry.path()))
        .map(DirEntry::into_path)
        .collect::<Vec<_>>();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let relative = path.strip_prefix(root).ok()?;
            let relative = relative.to_string_lossy().replace('\\', "/");
            let relative = match prefix {
                Some(prefix) => format!("{prefix}/{relative}"),
                None => relative,
            };
            Some((path, relative))
        })
        .collect()
}

/// Detects replacement of a file even when size and modification time are kept.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct FileStamp {
    bytes: u64,
    modified_nanos: u128,
    device: u64,
    inode: u64,
    changed_seconds: i64,
    changed_nanos: i64,
}

impl FileStamp {
    async fn read(path: &Path) -> Result<Self> {
        let metadata = tokio::fs::symlink_metadata(path)
            .await
            .map_err(|error| Error::io(path, error))?;
        Self::from_metadata(path, &metadata)
    }

    fn from_metadata(path: &Path, metadata: &std::fs::Metadata) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        if !metadata.is_file() {
            return Err(Error::InvalidRequest(
                "PDF source must be a regular file, not a symbolic link.".into(),
            ));
        }
        let modified_nanos = metadata
            .modified()
            .map_err(|error| Error::io(path, error))?
            .duration_since(UNIX_EPOCH)
            .map_err(|error| Error::InvalidRequest(error.to_string()))?
            .as_nanos();
        Ok(Self {
            bytes: metadata.len(),
            modified_nanos,
            device: metadata.dev(),
            inode: metadata.ino(),
            changed_seconds: metadata.ctime(),
            changed_nanos: metadata.ctime_nsec(),
        })
    }
}

struct PdfSnapshot {
    path: PathBuf,
    relative: String,
    stamp: FileStamp,
    content_hash: Option<String>,
}

struct HashedPdf {
    path: PathBuf,
    relative: String,
    stamp: FileStamp,
    content_hash: String,
}

/// SHA-256 of the file's bytes, or `None` if it changed while being read.
async fn hash_pdf(path: &Path, expected: &FileStamp) -> Result<Option<String>> {
    let descriptor = rustix::fs::open(
        path,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|error| Error::io(path, error.into()))?;
    let mut file = tokio::fs::File::from_std(descriptor.into());
    let before = FileStamp::from_metadata(
        path,
        &file
            .metadata()
            .await
            .map_err(|error| Error::io(path, error))?,
    )?;
    if before != *expected {
        return Ok(None);
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .await
            .map_err(|error| Error::io(path, error))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let after = FileStamp::from_metadata(
        path,
        &file
            .metadata()
            .await
            .map_err(|error| Error::io(path, error))?,
    )?;
    if before != after || FileStamp::read(path).await? != before {
        return Ok(None);
    }
    Ok(Some(format!("{:x}", hasher.finalize())))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct IdentityRegistry {
    schema_version: u16,
    library_root: PathBuf,
    /// Every identity ever assigned. Each content hash owns at most one ID.
    papers: BTreeMap<PaperId, PaperIdentity>,
    /// Hash cache for the paths seen in the last scan, plus paths inside extra
    /// folders that were unavailable, so they are not rehashed on return.
    #[serde(default)]
    files: BTreeMap<String, CachedHash>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PaperIdentity {
    content_hash: String,
    /// The path of the copy last read; preferred again while it exists.
    relative_path: String,
    notes_relative_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedHash {
    stamp: FileStamp,
    content_hash: String,
}

struct Assignment {
    id: PaperId,
    primary: usize,
    duplicates: Vec<usize>,
}

impl IdentityRegistry {
    const fn new(library_root: PathBuf) -> Self {
        Self {
            schema_version: IDENTITY_SCHEMA_VERSION,
            library_root,
            papers: BTreeMap::new(),
            files: BTreeMap::new(),
        }
    }

    fn validate(&self) -> Result<()> {
        if self.schema_version != IDENTITY_SCHEMA_VERSION {
            return Err(Error::InvalidRequest(
                "The paper identity registry has an unsupported schema; it was not changed.".into(),
            ));
        }
        let mut hashes = BTreeSet::new();
        let mut notes = BTreeSet::new();
        for (id, paper) in &self.papers {
            if !id
                .as_str()
                .parse::<PaperId>()
                .is_ok_and(|parsed| parsed == *id)
                || !valid_hash(&paper.content_hash)
                || !hashes.insert(&paper.content_hash)
                || !safe_relative_path(&paper.relative_path)
                || !safe_relative_path(&paper.notes_relative_path)
                || !notes.insert(notes_key(&paper.notes_relative_path))
            {
                return Err(Error::InvalidRequest(
                    "Paper identity registry is invalid; its canonical records were not changed."
                        .into(),
                ));
            }
        }
        if self
            .files
            .values()
            .any(|file| !valid_hash(&file.content_hash))
        {
            return Err(Error::InvalidRequest(
                "Paper identity registry has an invalid hash cache.".into(),
            ));
        }
        Ok(())
    }

    /// One assignment per distinct content, in scan order.
    async fn reconcile(
        &mut self,
        snapshots: &[HashedPdf],
        store: &ArtifactStore,
    ) -> Result<Vec<Assignment>> {
        let mut order = Vec::new();
        let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, snapshot) in snapshots.iter().enumerate() {
            let members = groups.entry(&snapshot.content_hash).or_default();
            if members.is_empty() {
                order.push(snapshot.content_hash.as_str());
            }
            members.push(index);
        }
        let by_hash = self
            .papers
            .iter()
            .map(|(id, paper)| (paper.content_hash.clone(), id.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut notes_keys = self
            .papers
            .values()
            .map(|paper| notes_key(&paper.notes_relative_path))
            .collect::<BTreeSet<_>>();
        let mut assignments = Vec::with_capacity(order.len());
        for hash in order {
            let members = &groups[hash];
            let (id, primary) = if let Some(id) = by_hash.get(hash) {
                let previous = &self.papers[id].relative_path;
                let primary = members
                    .iter()
                    .copied()
                    .find(|&index| snapshots[index].relative == *previous)
                    .unwrap_or(members[0]);
                (id.clone(), primary)
            } else {
                self.allocate(snapshots, members, store).await?
            };
            let notes_relative_path = self.papers.get(&id).map_or_else(
                || allocate_notes_path(&snapshots[primary].relative, &id, &mut notes_keys),
                |paper| paper.notes_relative_path.clone(),
            );
            self.papers.insert(
                id.clone(),
                PaperIdentity {
                    content_hash: hash.to_owned(),
                    relative_path: snapshots[primary].relative.clone(),
                    notes_relative_path,
                },
            );
            let duplicates = members
                .iter()
                .copied()
                .filter(|&index| index != primary)
                .collect();
            assignments.push(Assignment {
                id,
                primary,
                duplicates,
            });
        }
        Ok(assignments)
    }

    /// An ID for content no identity owns yet, and the copy that becomes its
    /// primary. Artifacts that a scan before this registry existed left under a
    /// path-derived ID are adopted; otherwise a taken path-derived ID (its PDF
    /// was replaced) yields a revision ID so old artifacts are never inherited.
    async fn allocate(
        &self,
        snapshots: &[HashedPdf],
        members: &[usize],
        store: &ArtifactStore,
    ) -> Result<(PaperId, usize)> {
        let mut adopted: Option<(u8, PaperId, usize)> = None;
        for &index in members {
            let id = PaperId::from_relative_path(Path::new(&snapshots[index].relative));
            if self.papers.contains_key(&id) {
                continue;
            }
            let artifact_score = legacy_artifact_score(store, &id).await?;
            if artifact_score > 0
                && adopted
                    .as_ref()
                    .is_none_or(|(best, ..)| artifact_score > *best)
            {
                adopted = Some((artifact_score, id, index));
            }
        }
        if let Some((_, id, index)) = adopted {
            return Ok((id, index));
        }
        let primary = members[0];
        let snapshot = &snapshots[primary];
        let mut id = PaperId::from_relative_path(Path::new(&snapshot.relative));
        let mut sequence = 0_u64;
        while self.papers.contains_key(&id) || path_exists(&store.paper_dir(&id)).await? {
            sequence = sequence
                .checked_add(1)
                .ok_or_else(|| Error::Task("Paper identity namespace exhausted.".into()))?;
            id = PaperId::for_revision(&snapshot.relative, &snapshot.content_hash, sequence);
        }
        Ok((id, primary))
    }

    fn remember_files(&mut self, snapshots: &[HashedPdf], unavailable_prefixes: &[String]) {
        self.files.retain(|path, _| {
            unavailable_prefixes
                .iter()
                .any(|prefix| path.starts_with(prefix))
        });
        for snapshot in snapshots {
            self.files.insert(
                snapshot.relative.clone(),
                CachedHash {
                    stamp: snapshot.stamp.clone(),
                    content_hash: snapshot.content_hash.clone(),
                },
            );
        }
    }
}

/// 0 when nothing was saved under `id`; higher for more valuable artifacts.
async fn legacy_artifact_score(store: &ArtifactStore, id: &PaperId) -> Result<u8> {
    let directory = store.paper_dir(id);
    if !path_exists(&directory).await? {
        return Ok(0);
    }
    if path_exists(&directory.join("analysis.json")).await? {
        return Ok(3);
    }
    if path_exists(&directory.join("extraction.json")).await? {
        return Ok(2);
    }
    Ok(1)
}

async fn path_exists(path: &Path) -> Result<bool> {
    tokio::fs::try_exists(path)
        .await
        .map_err(|error| Error::io(path, error))
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn notes_key(relative: &str) -> PathBuf {
    Path::new(relative).with_extension("md")
}

/// The first path's notes name, unless an earlier identity already owns it.
fn allocate_notes_path(relative: &str, id: &PaperId, used: &mut BTreeSet<PathBuf>) -> String {
    if used.insert(notes_key(relative)) {
        return relative.to_owned();
    }
    let mut path = PathBuf::from(relative);
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut sequence = 0_u64;
    loop {
        path.set_file_name(format!("{stem} [paper-{id}-{sequence}].pdf"));
        if used.insert(path.with_extension("md")) {
            return path.to_string_lossy().into_owned();
        }
        sequence += 1;
    }
}

fn safe_relative_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(['\\', '\0'])
        && is_pdf(Path::new(value))
        && Path::new(value)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

async fn overview(
    snapshot: &HashedPdf,
    id: &PaperId,
    duplicate_paths: Vec<String>,
    store: &ArtifactStore,
) -> Result<PaperOverview> {
    let analysis = store.load_analysis(id).await?;
    let extraction = store.load_extraction(id).await?;
    let mut metadata = metadata_from_filename(&snapshot.path);
    if let Some(extracted) = &extraction {
        merge_metadata(&mut metadata, &extracted.metadata);
    }
    let status = if analysis.is_some() {
        ProcessingStatus::Ready
    } else if extraction.is_some() {
        ProcessingStatus::Extracted
    } else {
        ProcessingStatus::Discovered
    };
    Ok(PaperOverview {
        id: id.clone(),
        metadata,
        relative_path: snapshot.relative.clone(),
        content_hash: Some(snapshot.content_hash.clone()),
        duplicate_paths,
        status,
        analyzed_at: analysis.as_ref().map(|value| value.generated_at),
        one_line_summary: analysis.as_ref().map(|value| value.thesis.clone()),
        author_abstract: analysis
            .as_ref()
            .and_then(|value| value.author_abstract.clone()),
    })
}

fn visible_entry(entry: &DirEntry) -> bool {
    entry.depth() == 0
        || entry
            .file_name()
            .to_str()
            .is_none_or(|name| !name.starts_with('.'))
}

fn is_pdf(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

fn metadata_from_filename(path: &Path) -> PaperMetadata {
    let mut stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Untitled paper")
        .trim()
        .to_owned();
    while stem.to_ascii_lowercase().ends_with(".pdf") {
        stem.truncate(stem.len().saturating_sub(4));
    }
    let pieces = stem
        .split(" - ")
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .collect::<Vec<_>>();

    let (authors, year, title) = match pieces.as_slice() {
        [author, year, title @ ..] if parse_year(year).is_some() => (
            vec![(*author).to_owned()],
            parse_year(year),
            title.join(" — "),
        ),
        [date, title @ ..] if year_from_date(date).is_some() => {
            (Vec::new(), year_from_date(date), title.join(" — "))
        }
        [author, title @ ..] if !title.is_empty() => {
            (vec![(*author).to_owned()], None, title.join(" — "))
        }
        _ => (Vec::new(), None, stem),
    };

    PaperMetadata {
        title,
        authors,
        year,
        page_count: None,
        subject: None,
    }
}

fn parse_year(value: &str) -> Option<u16> {
    (value.len() == 4)
        .then(|| value.parse::<u16>().ok())
        .flatten()
        .filter(|year| (1400..=2200).contains(year))
}

fn year_from_date(value: &str) -> Option<u16> {
    value.get(..4).and_then(parse_year)
}

fn merge_metadata(target: &mut PaperMetadata, extracted: &PaperMetadata) {
    if !extracted.title.trim().is_empty() {
        target.title.clone_from(&extracted.title);
    }
    if !extracted.authors.is_empty() {
        target.authors.clone_from(&extracted.authors);
    }
    target.year = extracted.year.or(target.year);
    target.page_count = extracted.page_count.or(target.page_count);
    target.subject.clone_from(&extracted.subject);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn exposes_saved_abstracts_in_library_overviews_without_extracting_pdfs() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let name = "Author - 2026 - Paper.pdf";
        std::fs::write(library.path().join(name), b"not parsed during discovery").unwrap();
        let store = ArtifactStore::new(data.path());
        store.initialize().await.unwrap();
        let id = PaperId::from_relative_path(Path::new(name));
        let analysis = serde_json::from_value(serde_json::json!({
            "schema_version": 4,
            "provider": "codex",
            "generated_at": "2026-10-26T00:00:00Z",
            "thesis": "A short generated summary.",
            "outsider_brief": "",
            "author_abstract": "The full authored abstract, preserved separately from the summary."
        }))
        .unwrap();
        store.save_analysis(&id, &analysis).await.unwrap();
        let catalog = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        let papers = catalog.overviews();
        assert_eq!(papers.len(), 1);
        let overview = serde_json::to_value(&papers[0]).unwrap();
        assert_eq!(overview["one_line_summary"], "A short generated summary.");
        assert_eq!(
            overview["author_abstract"],
            "The full authored abstract, preserved separately from the summary."
        );
    }

    async fn store_in(data: &Path) -> ArtifactStore {
        let store = ArtifactStore::new(data);
        store.initialize().await.unwrap();
        store
    }

    async fn write(path: &Path, bytes: &[u8]) {
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(path, bytes).await.unwrap();
    }

    async fn save_fixture_analysis(store: &ArtifactStore, id: &PaperId) {
        let analysis = serde_json::from_value(serde_json::json!({
            "schema_version": 4,
            "provider": "codex",
            "generated_at": "2026-12-10T00:00:00Z",
            "thesis": format!("Preserved analysis for {id}."),
            "outsider_brief": ""
        }))
        .unwrap();
        store.save_analysis(id, &analysis).await.unwrap();
    }

    fn only_paper(catalog: &LibraryCatalog) -> PaperOverview {
        let papers = catalog.overviews();
        assert_eq!(papers.len(), 1, "{papers:?}");
        papers.into_iter().next().unwrap()
    }

    fn extra(path: &Path) -> ExtraLibrary {
        ExtraLibrary::for_path(path.to_path_buf())
    }

    #[tokio::test]
    async fn should_keep_id_and_analysis_when_pdf_is_renamed_within_a_folder() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("old.pdf"), b"renamed fixture").await;
        let id = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap()).id;
        save_fixture_analysis(&store, &id).await;
        tokio::fs::rename(
            library.path().join("old.pdf"),
            library.path().join("new.pdf"),
        )
        .await
        .unwrap();
        let paper = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_eq!(paper.id, id);
        assert_eq!(paper.relative_path, "new.pdf");
        assert!(matches!(paper.status, ProcessingStatus::Ready));
    }

    #[tokio::test]
    async fn should_keep_id_when_pdf_moves_between_subdirectories() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("a/paper.pdf"), b"moved fixture").await;
        let id = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap()).id;
        write(&library.path().join("b/c/placeholder.txt"), b"").await;
        tokio::fs::rename(
            library.path().join("a/paper.pdf"),
            library.path().join("b/c/paper.pdf"),
        )
        .await
        .unwrap();
        let paper = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_eq!(paper.id, id);
        assert_eq!(paper.relative_path, "b/c/paper.pdf");
    }

    #[tokio::test]
    async fn should_keep_id_when_pdf_moves_to_an_extra_folder_and_back() {
        let primary = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        let extras = [extra(other.path())];
        write(&primary.path().join("paper.pdf"), b"travelling fixture").await;
        let id = only_paper(
            &LibraryCatalog::scan_all(primary.path(), &extras, &store)
                .await
                .unwrap(),
        )
        .id;
        save_fixture_analysis(&store, &id).await;
        tokio::fs::copy(
            primary.path().join("paper.pdf"),
            other.path().join("kept.pdf"),
        )
        .await
        .unwrap();
        tokio::fs::remove_file(primary.path().join("paper.pdf"))
            .await
            .unwrap();
        let moved = only_paper(
            &LibraryCatalog::scan_all(primary.path(), &extras, &store)
                .await
                .unwrap(),
        );
        assert_eq!(moved.id, id);
        assert_eq!(moved.relative_path, format!("{}/kept.pdf", extras[0].id));
        assert!(matches!(moved.status, ProcessingStatus::Ready));
        tokio::fs::rename(
            other.path().join("kept.pdf"),
            primary.path().join("back.pdf"),
        )
        .await
        .unwrap();
        let back = only_paper(
            &LibraryCatalog::scan_all(primary.path(), &extras, &store)
                .await
                .unwrap(),
        );
        assert_eq!(back.id, id);
        assert_eq!(back.relative_path, "back.pdf");
    }

    #[tokio::test]
    async fn should_list_one_paper_with_both_paths_when_identical_pdfs_are_in_two_folders() {
        let primary = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        let extras = [extra(other.path())];
        write(&primary.path().join("paper.pdf"), b"duplicated fixture").await;
        write(&other.path().join("copy.pdf"), b"duplicated fixture").await;
        write(&primary.path().join("other.pdf"), b"unrelated fixture").await;
        let catalog = LibraryCatalog::scan_all(primary.path(), &extras, &store)
            .await
            .unwrap();
        let papers = catalog.overviews();
        assert_eq!(papers.len(), 2);
        let paper = papers
            .iter()
            .find(|paper| paper.relative_path == "paper.pdf")
            .unwrap();
        let copy = format!("{}/copy.pdf", extras[0].id);
        assert_eq!(paper.duplicate_paths, std::slice::from_ref(&copy));
        assert_eq!(catalog.id_for_path(&copy), Some(&paper.id));
        assert_eq!(catalog.id_for_path("paper.pdf"), Some(&paper.id));
        assert_eq!(
            catalog.get(&paper.id).unwrap().source_path,
            primary.path().join("paper.pdf")
        );
    }

    #[tokio::test]
    async fn should_keep_reading_the_same_copy_when_a_duplicate_is_added_later() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("z-original.pdf"), b"first copy").await;
        let id = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap()).id;
        write(&library.path().join("a-copy.pdf"), b"first copy").await;
        let paper = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_eq!(paper.id, id);
        assert_eq!(paper.relative_path, "z-original.pdf");
        assert_eq!(paper.duplicate_paths, ["a-copy.pdf"]);
    }

    #[tokio::test]
    async fn should_keep_id_when_the_read_copy_is_deleted_and_a_duplicate_remains() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("a.pdf"), b"two copies").await;
        write(&library.path().join("b.pdf"), b"two copies").await;
        let id = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap()).id;
        tokio::fs::remove_file(library.path().join("a.pdf"))
            .await
            .unwrap();
        let paper = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_eq!(paper.id, id);
        assert_eq!(paper.relative_path, "b.pdf");
        assert!(paper.duplicate_paths.is_empty());
    }

    #[tokio::test]
    async fn should_give_new_identity_without_old_artifacts_when_a_path_gets_different_content() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("paper.pdf"), b"original content").await;
        let first = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        let old = only_paper(&first).id;
        save_fixture_analysis(&store, &old).await;
        let before = tokio::fs::read(store.paper_dir(&old).join("analysis.json"))
            .await
            .unwrap();
        tokio::fs::rename(
            library.path().join("paper.pdf"),
            library.path().join("moved.pdf"),
        )
        .await
        .unwrap();
        write(&library.path().join("paper.pdf"), b"unrelated new content").await;
        let catalog = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        let moved = catalog.id_for_path("moved.pdf").unwrap();
        let replacement = catalog.id_for_path("paper.pdf").unwrap();
        assert_eq!(*moved, old);
        assert_ne!(*replacement, old);
        let entry = catalog.get(replacement).unwrap();
        assert!(matches!(
            entry.overview.status,
            ProcessingStatus::Discovered
        ));
        assert_ne!(entry.notes_relative_path, "paper.pdf");
        assert_eq!(catalog.get(moved).unwrap().notes_relative_path, "paper.pdf");
        assert_eq!(
            tokio::fs::read(store.paper_dir(&old).join("analysis.json"))
                .await
                .unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn should_give_new_identity_when_a_pdf_is_rewritten_in_place() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("paper.pdf"), b"before edit").await;
        let old = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap()).id;
        save_fixture_analysis(&store, &old).await;
        write(&library.path().join("paper.pdf"), b"after edit").await;
        let paper = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_ne!(paper.id, old);
        assert!(matches!(paper.status, ProcessingStatus::Discovered));
        // Restoring the original bytes restores the original paper.
        write(&library.path().join("paper.pdf"), b"before edit").await;
        let restored = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_eq!(restored.id, old);
        assert!(matches!(restored.status, ProcessingStatus::Ready));
    }

    #[tokio::test]
    async fn should_keep_path_derived_ids_when_an_existing_library_is_scanned_first() {
        let primary = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        let extras = [extra(other.path())];
        write(&primary.path().join("sub/a.pdf"), b"primary paper").await;
        write(&other.path().join("b.pdf"), b"extra paper").await;
        let primary_id = PaperId::from_relative_path(Path::new("sub/a.pdf"));
        let extra_relative = format!("{}/b.pdf", extras[0].id);
        let extra_id = PaperId::from_relative_path(Path::new(&extra_relative));
        save_fixture_analysis(&store, &primary_id).await;
        let catalog = LibraryCatalog::scan_all(primary.path(), &extras, &store)
            .await
            .unwrap();
        assert_eq!(catalog.id_for_path("sub/a.pdf"), Some(&primary_id));
        assert_eq!(catalog.id_for_path(&extra_relative), Some(&extra_id));
        assert!(matches!(
            catalog.get(&primary_id).unwrap().overview.status,
            ProcessingStatus::Ready
        ));
        assert_eq!(
            catalog.get(&primary_id).unwrap().notes_relative_path,
            "sub/a.pdf"
        );
    }

    #[tokio::test]
    async fn should_keep_the_analyzed_copy_id_when_duplicates_predate_the_registry() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("a.pdf"), b"same bytes").await;
        write(&library.path().join("b.pdf"), b"same bytes").await;
        let analyzed = PaperId::from_relative_path(Path::new("b.pdf"));
        save_fixture_analysis(&store, &analyzed).await;
        let paper = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_eq!(paper.id, analyzed);
        assert_eq!(paper.relative_path, "b.pdf");
        assert_eq!(paper.duplicate_paths, ["a.pdf"]);
        assert!(matches!(paper.status, ProcessingStatus::Ready));
    }

    #[tokio::test]
    async fn should_adopt_earlier_artifacts_when_a_folder_removed_before_the_registry_returns() {
        let primary = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&primary.path().join("a.pdf"), b"always present").await;
        LibraryCatalog::scan(primary.path(), &store).await.unwrap();
        let extras = [extra(other.path())];
        let relative = format!("{}/b.pdf", extras[0].id);
        let legacy = PaperId::from_relative_path(Path::new(&relative));
        save_fixture_analysis(&store, &legacy).await;
        write(&other.path().join("b.pdf"), b"analysed before the registry").await;
        let catalog = LibraryCatalog::scan_all(primary.path(), &extras, &store)
            .await
            .unwrap();
        assert_eq!(catalog.id_for_path(&relative), Some(&legacy));
        assert!(matches!(
            catalog.get(&legacy).unwrap().overview.status,
            ProcessingStatus::Ready
        ));
    }

    #[tokio::test]
    async fn should_keep_identities_and_cached_hashes_when_an_extra_folder_is_unavailable() {
        let primary = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let other = parent.path().join("drive");
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&other.join("b.pdf"), b"on a removable drive").await;
        let extras = [extra(&other)];
        let first = LibraryCatalog::scan_all(primary.path(), &extras, &store)
            .await
            .unwrap();
        let id = only_paper(&first).id;
        tokio::fs::rename(&other, parent.path().join("unmounted"))
            .await
            .unwrap();
        let away = LibraryCatalog::scan_all(primary.path(), &extras, &store)
            .await
            .unwrap();
        assert!(away.overviews().is_empty());
        tokio::fs::rename(parent.path().join("unmounted"), &other)
            .await
            .unwrap();
        let back = LibraryCatalog::scan_all(primary.path(), &extras, &store)
            .await
            .unwrap();
        assert_eq!(only_paper(&back).id, id);
        assert_eq!(back.hashes_computed(), 0);
    }

    #[tokio::test]
    async fn should_restore_identity_when_a_deleted_pdf_reappears() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("paper.pdf"), b"comes back").await;
        let id = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap()).id;
        tokio::fs::remove_file(library.path().join("paper.pdf"))
            .await
            .unwrap();
        assert!(
            LibraryCatalog::scan(library.path(), &store)
                .await
                .unwrap()
                .overviews()
                .is_empty()
        );
        write(&library.path().join("elsewhere/renamed.pdf"), b"comes back").await;
        let paper = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap());
        assert_eq!(paper.id, id);
    }

    #[tokio::test]
    async fn should_follow_content_when_two_pdf_paths_are_swapped() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("a.pdf"), b"first content").await;
        write(&library.path().join("b.pdf"), b"second content").await;
        LibraryCatalog::scan(library.path(), &store).await.unwrap();
        let a = PaperId::from_relative_path(Path::new("a.pdf"));
        let b = PaperId::from_relative_path(Path::new("b.pdf"));
        let root = library.path();
        tokio::fs::rename(root.join("a.pdf"), root.join("swap.tmp"))
            .await
            .unwrap();
        tokio::fs::rename(root.join("b.pdf"), root.join("a.pdf"))
            .await
            .unwrap();
        tokio::fs::rename(root.join("swap.tmp"), root.join("b.pdf"))
            .await
            .unwrap();
        let catalog = LibraryCatalog::scan(root, &store).await.unwrap();
        assert_eq!(catalog.get(&a).unwrap().overview.relative_path, "b.pdf");
        assert_eq!(catalog.get(&b).unwrap().overview.relative_path, "a.pdf");
        assert_eq!(catalog.get(&a).unwrap().notes_relative_path, "a.pdf");
        assert_eq!(catalog.get(&b).unwrap().notes_relative_path, "b.pdf");
    }

    #[tokio::test]
    async fn should_not_rehash_when_size_and_mtime_are_unchanged() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("a.pdf"), b"cached one").await;
        write(&library.path().join("b.pdf"), b"cached two").await;
        let first = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        assert_eq!(first.hashes_computed(), 2);
        let second = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        assert_eq!(second.hashes_computed(), 0);
        assert_eq!(first.overviews().len(), second.overviews().len());
    }

    #[tokio::test]
    async fn should_rehash_when_atomic_replacement_preserves_size_and_mtime() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        let path = library.path().join("paper.pdf");
        write(&path, b"AAAA").await;
        let old = only_paper(&LibraryCatalog::scan(library.path(), &store).await.unwrap()).id;
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let temporary = library.path().join(".replacement");
        write(&temporary, b"BBBB").await;
        std::fs::File::options()
            .write(true)
            .open(&temporary)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        tokio::fs::rename(&temporary, &path).await.unwrap();
        let catalog = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        assert_eq!(catalog.hashes_computed(), 1);
        assert_ne!(only_paper(&catalog).id, old);
    }

    #[tokio::test]
    async fn should_skip_an_unreadable_pdf_without_failing_the_scan() {
        use std::os::unix::fs::PermissionsExt;
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("readable.pdf"), b"readable").await;
        let locked = library.path().join("locked.pdf");
        write(&locked, b"locked").await;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&locked).is_ok() {
            return; // Running with privileges that ignore file modes.
        }
        let catalog = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        assert_eq!(only_paper(&catalog).relative_path, "readable.pdf");
    }

    #[tokio::test]
    async fn should_serialize_identity_updates_when_scans_run_concurrently() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        for index in 0..12 {
            write(
                &library.path().join(format!("paper-{index}.pdf")),
                format!("concurrent fixture {index}").as_bytes(),
            )
            .await;
        }
        let scans = (0..8).map(|_| {
            let root = library.path().to_path_buf();
            // Separate handles exercise the cross-handle file lock.
            let store = ArtifactStore::new(data.path());
            tokio::spawn(async move { LibraryCatalog::scan(root, &store).await })
        });
        let mut results = Vec::new();
        for scan in scans {
            results.push(scan.await.unwrap().unwrap().overviews());
        }
        let ids = |papers: &[PaperOverview]| {
            papers
                .iter()
                .map(|paper| (paper.relative_path.clone(), paper.id.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        let expected = ids(&results[0]);
        assert_eq!(expected.len(), 12);
        for papers in &results {
            assert_eq!(ids(papers), expected);
        }
        let registry = ArtifactStore::new(data.path())
            .load_identities()
            .await
            .unwrap()
            .unwrap();
        registry.validate().unwrap();
        assert_eq!(registry.papers.len(), 12);
    }

    #[tokio::test]
    async fn should_reject_and_keep_the_registry_when_its_records_are_invalid() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        write(&library.path().join("a.pdf"), b"one").await;
        write(&library.path().join("b.pdf"), b"two").await;
        LibraryCatalog::scan(library.path(), &store).await.unwrap();
        let path = data.path().join("paper-identity.json");
        let mut registry: serde_json::Value =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        let papers = registry["papers"].as_object_mut().unwrap();
        let hashes = papers
            .values()
            .map(|paper| paper["content_hash"].clone())
            .collect::<Vec<_>>();
        for paper in papers.values_mut() {
            paper["content_hash"] = hashes[0].clone();
        }
        let corrupted = serde_json::to_vec_pretty(&registry).unwrap();
        tokio::fs::write(&path, &corrupted).await.unwrap();
        assert!(LibraryCatalog::scan(library.path(), &store).await.is_err());
        assert_eq!(tokio::fs::read(&path).await.unwrap(), corrupted);
    }

    #[tokio::test]
    async fn should_reject_a_stale_source_when_content_changes_before_use() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let store = store_in(data.path()).await;
        let path = library.path().join("paper.pdf");
        write(&path, b"verified").await;
        let catalog = LibraryCatalog::scan(library.path(), &store).await.unwrap();
        let entry = catalog.get(&only_paper(&catalog).id).unwrap().clone();
        assert!(entry.verify_source().await.is_ok());
        write(&path, b"replaced").await;
        assert!(entry.verify_source().await.is_err());
        write(&path, b"verified").await;
        // Same bytes with a new stamp are still the verified content.
        assert!(entry.verify_source().await.is_ok());
    }

    #[test]
    fn parses_conventional_vault_filename() {
        let metadata = metadata_from_filename(Path::new(
            "Autor, Dorn, and Hanson - 2013 - The China Syndrome.pdf",
        ));
        assert_eq!(metadata.year, Some(2013));
        assert_eq!(metadata.authors, ["Autor, Dorn, and Hanson"]);
        assert_eq!(metadata.title, "The China Syndrome");
    }

    #[test]
    fn parses_date_first_filename() {
        let metadata =
            metadata_from_filename(Path::new("2026-01-14 - Anthropic Economic Index.pdf"));
        assert_eq!(metadata.year, Some(2026));
        assert!(metadata.authors.is_empty());
        assert_eq!(metadata.title, "Anthropic Economic Index");
    }
}
