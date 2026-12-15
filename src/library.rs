//! The library: PDF and EPUB files under one folder, each hashed into a copy.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::model::{ContentHash, CopyFormat, LibraryPath};
use crate::store::FileStamp;

/// A PDF or EPUB found in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryFile {
    pub path: PathBuf,
    /// The path below the library root, as the store records it.
    pub relative: LibraryPath,
    pub format: CopyFormat,
    pub stamp: FileStamp,
}

#[derive(Debug, thiserror::Error)]
#[error("{}: {source}", path.display())]
pub struct LibraryError {
    pub path: PathBuf,
    pub source: io::Error,
}

/// Every PDF and EPUB below `root`, sorted by path. Hidden entries and symbolic links
/// to folders are not followed, and a file that vanishes during the scan or a broken
/// symbolic link is skipped. Files whose path is not UTF-8 are returned separately.
pub fn scan(root: &Path) -> Result<(Vec<LibraryFile>, Vec<PathBuf>), LibraryError> {
    let mut files = Vec::new();
    let mut unreadable_names = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let fail = |source| LibraryError { path: folder.clone(), source };
        for entry in std::fs::read_dir(&folder).map_err(fail)? {
            let entry = entry.map_err(fail)?;
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let file_type =
                entry.file_type().map_err(|source| LibraryError { path: path.clone(), source })?;
            if file_type.is_dir() {
                folders.push(path);
                continue;
            }
            let Some(format) = format_of(&path) else { continue };
            let relative =
                path.strip_prefix(root).ok().and_then(Path::to_str).and_then(|name| name.parse().ok());
            let Some(relative) = relative else {
                unreadable_names.push(path);
                continue;
            };
            let metadata = match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(source) => return Err(LibraryError { path, source }),
            };
            let modified_ns = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_nanos() as i64);
            files.push(LibraryFile {
                path,
                relative,
                format,
                stamp: FileStamp { size: metadata.len(), modified_ns },
            });
        }
    }
    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok((files, unreadable_names))
}

fn format_of(path: &Path) -> Option<CopyFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "pdf" => Some(CopyFormat::Pdf),
        "epub" => Some(CopyFormat::Epub),
        _ => None,
    }
}

/// The SHA-256 of a file, read in chunks.
pub fn hash_file(path: &Path) -> Result<ContentHash, LibraryError> {
    let fail = |source| LibraryError { path: path.to_owned(), source };
    let mut file = File::open(path).map_err(fail)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = file.read(&mut buffer).map_err(fail)?;
        if read == 0 {
            return Ok(ContentHash::from_digest(hasher.finalize().into()));
        }
        hasher.update(&buffer[..read]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_find_pdfs_and_epubs_in_subfolders_and_skip_dangling_links_when_scanning() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Fetched/deeper")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        for name in
            ["a.pdf", "B.PDF", "Fetched/deeper/c.pdf", "book.epub", "notes.md", ".hidden/d.pdf", ".e.pdf"]
        {
            std::fs::write(root.join(name), name).unwrap();
        }
        std::fs::create_dir(root.join("folder.pdf")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("missing.pdf"), root.join("dangling.pdf")).unwrap();
        let (files, unreadable) = scan(root).unwrap();
        let found: Vec<_> = files.iter().map(|file| (file.relative.as_str(), file.format)).collect();
        assert_eq!(
            found,
            [
                ("B.PDF", CopyFormat::Pdf),
                ("Fetched/deeper/c.pdf", CopyFormat::Pdf),
                ("a.pdf", CopyFormat::Pdf),
                ("book.epub", CopyFormat::Epub),
            ]
        );
        assert!(unreadable.is_empty());
        assert_eq!(files[2].stamp.size, 5);
    }

    #[test]
    fn should_fail_with_the_path_when_the_library_is_missing() {
        let error = scan(Path::new("/nonexistent/library")).unwrap_err();
        assert_eq!(error.path, Path::new("/nonexistent/library"));
    }

    #[test]
    fn should_match_the_known_digest_when_hashing_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("abc.pdf");
        std::fs::write(&path, "abc").unwrap();
        assert_eq!(
            hash_file(&path).unwrap().to_string(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::write(&path, vec![7u8; (1 << 16) + 3]).unwrap();
        let chunked = hash_file(&path).unwrap();
        let whole = ContentHash::from_digest(Sha256::digest(vec![7u8; (1 << 16) + 3]).into());
        assert_eq!(chunked, whole);
    }
}
