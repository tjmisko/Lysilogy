//! Reader notes as Markdown files in the notes directory, and the Vimrc the notes editor
//! loads. Ported from lysilogy-legacy `src/notes.rs`, `src/notes/template.rs` and
//! `src/api/vimrc.rs` (commit 05c0756): the template is fixed, and paths are `NotePath`s.
//!
//! Every file operation goes through an open directory handle with `O_NOFOLLOW`, so a
//! symlink placed in the notes directory cannot redirect a read or write outside it.
//! Saves name the revision they replace and fail with a conflict when the file changed.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use axum::http::StatusCode;
use chrono::{DateTime, FixedOffset};
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, linkat, mkdirat, open, openat, renameat, statat, unlinkat,
};
use rustix::io::Errno;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::model::{ContentHash, NotePath};

pub const MAX_NOTE_BYTES: usize = 2 * 1024 * 1024;
const MAX_VIMRC_BYTES: u64 = 64 * 1024;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum NotesError {
    #[error("the notes file changed outside this editor; reload it before saving again")]
    Conflict,
    #[error("notes must be at most 2 MiB")]
    TooLarge,
    #[error("the notes file is not UTF-8 text")]
    NotText,
    #[error("notes cannot follow symlinks or replace something that is not a file")]
    NotAFile,
    #[error("the Vimrc {0} must be a regular UTF-8 file of at most 64 KiB")]
    BadVimrc(PathBuf),
    #[error("could not access the notes: {0}")]
    Storage(#[from] std::io::Error),
}

impl From<Errno> for NotesError {
    fn from(error: Errno) -> Self {
        Self::Storage(error.into())
    }
}

impl NotesError {
    pub(super) fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Conflict => (StatusCode::CONFLICT, "notes_conflict"),
            Self::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "notes_too_large"),
            Self::NotText | Self::NotAFile => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_notes_file"),
            Self::BadVimrc(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_vimrc"),
            Self::Storage(_) => (StatusCode::INTERNAL_SERVER_ERROR, "notes_error"),
        }
    }
}

/// A note as the editor sees it. `revision` is the hash of the file's bytes, or `None`
/// when the file does not exist yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteDocument {
    pub filename: NotePath,
    pub text: String,
    pub revision: Option<ContentHash>,
}

/// The notes directory. It is created on the first save, never on a read.
#[derive(Debug, Clone)]
pub struct NotesDir {
    root: Arc<PathBuf>,
    write: Arc<Mutex<()>>,
}

fn revision(bytes: &[u8]) -> ContentHash {
    ContentHash::from_digest(Sha256::digest(bytes).into())
}

impl NotesDir {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root: Arc::new(root), write: Arc::new(Mutex::new(())) }
    }

    pub fn read(&self, path: &NotePath) -> Result<NoteDocument, NotesError> {
        let Some((parent, leaf)) = self.parent(path, false)? else {
            return Ok(NoteDocument { filename: path.clone(), text: String::new(), revision: None });
        };
        let (text, revision) = read_file(&parent, &leaf)?;
        Ok(NoteDocument { filename: path.clone(), text, revision })
    }

    /// Returns the note, first writing a new one from the template if there is none. A
    /// note that already exists, even an empty one, is returned unchanged.
    pub fn open(&self, path: &NotePath, template: &NoteTemplate) -> Result<NoteDocument, NotesError> {
        let current = self.read(path)?;
        if current.revision.is_some() {
            return Ok(current);
        }
        match self.save(path, &template.render(), None) {
            Err(NotesError::Conflict) => {
                // Someone else created it first; theirs wins.
                let winner = self.read(path)?;
                if winner.revision.is_none() {
                    return Err(NotesError::Conflict);
                }
                Ok(winner)
            }
            other => other,
        }
    }

    /// Replaces the note whose current revision is `expected` (`None`: there is no
    /// note yet) with `text`.
    pub fn save(
        &self,
        path: &NotePath,
        text: &str,
        expected: Option<ContentHash>,
    ) -> Result<NoteDocument, NotesError> {
        if text.len() > MAX_NOTE_BYTES {
            return Err(NotesError::TooLarge);
        }
        let _guard = self.write.lock().unwrap_or_else(PoisonError::into_inner);
        // Check before creating directories, so a stale editor changes nothing.
        if self.read(path)?.revision != expected {
            return Err(NotesError::Conflict);
        }
        let Some((parent, leaf)) = self.parent(path, true)? else { return Err(NotesError::NotAFile) };
        let temporary = format!(
            ".lysilogy-note-{}-{}.tmp",
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let mut file = File::from(openat(
            &parent,
            &temporary,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = (|| {
            if let Ok(existing) = openat(
                &parent,
                &leaf,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                let metadata = File::from(existing).metadata()?;
                if !metadata.is_file() {
                    return Err(NotesError::NotAFile);
                }
                file.set_permissions(metadata.permissions())?;
            }
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            // An outside editor may have written the file meanwhile.
            if read_file(&parent, &leaf)?.1 != expected {
                return Err(NotesError::Conflict);
            }
            if expected.is_none() {
                // Unlike a rename, a hard link cannot replace a file created since the check.
                linkat(&parent, &temporary, &parent, &leaf, AtFlags::empty()).map_err(
                    |error| match error {
                        Errno::EXIST => NotesError::Conflict,
                        error => error.into(),
                    },
                )?;
            } else {
                renameat(&parent, &temporary, &parent, &leaf)?;
            }
            Ok(NoteDocument {
                filename: path.clone(),
                text: text.to_owned(),
                revision: Some(revision(text.as_bytes())),
            })
        })();
        drop(file);
        // After a rename the temporary name is gone; a failed cleanup never hides the result.
        let _ = unlinkat(&parent, &temporary, AtFlags::empty());
        result
    }

    /// The directory holding `path`'s file, opened component by component without
    /// following symlinks, and the file's name. `None` when a directory is missing and
    /// `create` is false.
    fn parent(&self, path: &NotePath, create: bool) -> Result<Option<(File, String)>, NotesError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut directory = match open(self.root.as_path(), flags, Mode::empty()) {
            Ok(directory) => File::from(directory),
            Err(Errno::NOENT) if !create => return Ok(None),
            Err(Errno::NOENT) => {
                std::fs::create_dir_all(self.root.as_path())?;
                File::from(open(self.root.as_path(), flags, Mode::empty())?)
            }
            Err(error) => return Err(error.into()),
        };
        let mut parts: Vec<&str> = path.as_str().split('/').collect();
        let leaf = parts.pop().unwrap_or_default().to_owned();
        for name in parts {
            match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) if FileType::from_raw_mode(stat.st_mode) != FileType::Directory => {
                    return Err(NotesError::NotAFile);
                }
                Ok(_) => {}
                Err(Errno::NOENT) if !create => return Ok(None),
                Err(Errno::NOENT) => match mkdirat(&directory, name, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                },
                Err(error) => return Err(error.into()),
            }
            directory = File::from(openat(&directory, name, flags, Mode::empty())?);
        }
        Ok(Some((directory, leaf)))
    }
}

/// The file's text and revision, or empty text and no revision when it is missing.
fn read_file(directory: &File, name: &str) -> Result<(String, Option<ContentHash>), NotesError> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile => {
            return Err(NotesError::NotAFile);
        }
        Ok(stat) if stat.st_size > MAX_NOTE_BYTES as i64 => return Err(NotesError::TooLarge),
        Ok(_) => {}
        Err(Errno::NOENT) => return Ok((String::new(), None)),
        Err(error) => return Err(error.into()),
    }
    let file = File::from(openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(NotesError::NotAFile);
    }
    let mut bytes = Vec::new();
    file.take(MAX_NOTE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_NOTE_BYTES {
        return Err(NotesError::TooLarge);
    }
    let hash = revision(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| NotesError::NotText)?;
    Ok((text, Some(hash)))
}

/// What a new note starts with: the reader's local date and time, a `paper` tag, and a
/// link to the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteTemplate {
    pub created_at: DateTime<FixedOffset>,
    /// The file's name without its extension.
    pub source_title: String,
    pub source_url: String,
}

impl NoteTemplate {
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "---\ndate: {}\ntime: {}\ntags:\n  - paper\n---\n\n## Sources\n- [{}](<{}>)\n",
            self.created_at.format("%Y-%m-%d"),
            self.created_at.format("%H:%M"),
            markdown_label(&self.source_title),
            self.source_url
        )
    }
}

/// `text` with Markdown's link-label syntax escaped and line breaks flattened.
fn markdown_label(text: &str) -> String {
    let mut label = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | '[' | ']' | '*' | '_' | '`' | '<' | '>' => {
                label.push('\\');
                label.push(c);
            }
            '\r' | '\n' | '\t' => label.push(' '),
            _ => label.push(c),
        }
    }
    label
}

/// The Vimrc as the notes editor gets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VimrcDocument {
    pub path: String,
    pub text: String,
    pub exists: bool,
}

/// Reads the configured Vimrc. A missing file is not an error; a FIFO, directory,
/// oversized or non-UTF-8 file is. A symlink is followed, but must end at a file.
pub fn read_vimrc(path: &Path) -> Result<VimrcDocument, NotesError> {
    let display = path.to_string_lossy().into_owned();
    // NONBLOCK keeps a FIFO from blocking the open.
    let file = match open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::NOENT) => return Ok(VimrcDocument { path: display, text: String::new(), exists: false }),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_VIMRC_BYTES {
        return Err(NotesError::BadVimrc(path.to_owned()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_VIMRC_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_VIMRC_BYTES {
        return Err(NotesError::BadVimrc(path.to_owned()));
    }
    let text = String::from_utf8(bytes).map_err(|_| NotesError::BadVimrc(path.to_owned()))?;
    Ok(VimrcDocument { path: display, text, exists: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(path: &str) -> NotePath {
        path.parse().unwrap()
    }

    fn template() -> NoteTemplate {
        NoteTemplate {
            created_at: DateTime::parse_from_rfc3339("2026-09-09T15:34:00-07:00").unwrap(),
            source_title: "Author - Paper".into(),
            source_url: "file:///library/Author%20-%20Paper.pdf".into(),
        }
    }

    #[test]
    fn should_create_storage_only_when_saving_when_the_note_is_missing() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("notes");
        let notes = NotesDir::new(root.clone());
        let path = note("group/Author - Paper.md");
        let empty = notes.read(&path).unwrap();
        assert_eq!((empty.text.as_str(), empty.revision), ("", None));
        assert!(!root.exists());
        let saved = notes.save(&path, "# Notes\n", None).unwrap();
        assert!(saved.revision.is_some());
        assert_eq!(notes.read(&path).unwrap(), saved);
        assert_eq!(std::fs::read_to_string(root.join("group/Author - Paper.md")).unwrap(), "# Notes\n");
        assert_eq!(std::fs::read_dir(root.join("group")).unwrap().count(), 1, "no temporary file is left");
    }

    #[test]
    fn should_refuse_to_overwrite_when_the_file_changed_or_vanished_outside_the_editor() {
        let root = tempfile::tempdir().unwrap();
        let notes = NotesDir::new(root.path().to_owned());
        let path = note("Paper.md");
        let first = notes.save(&path, "Original", None).unwrap();
        std::fs::write(root.path().join("Paper.md"), "External edit").unwrap();
        assert!(matches!(notes.save(&path, "Stale", first.revision), Err(NotesError::Conflict)));
        let external = notes.read(&path).unwrap();
        assert_eq!(external.text, "External edit");
        std::fs::remove_file(root.path().join("Paper.md")).unwrap();
        assert!(matches!(notes.save(&path, "Stale", external.revision), Err(NotesError::Conflict)));
        assert!(!root.path().join("Paper.md").exists());
        assert!(matches!(notes.save(&path, "Again", first.revision), Err(NotesError::Conflict)));
    }

    #[test]
    fn should_let_one_of_two_creators_win_when_both_create_at_once() {
        let root = tempfile::tempdir().unwrap();
        let notes = NotesDir::new(root.path().to_owned());
        let other = NotesDir::new(root.path().to_owned());
        let path = note("Paper.md");
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| notes.save(&path, "A", None));
            let b = scope.spawn(|| other.save(&path, "B", None));
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_ne!(a.is_ok(), b.is_ok());
        assert!(matches!(if a.is_err() { a } else { b }, Err(NotesError::Conflict)));
    }

    #[test]
    fn should_write_the_template_once_and_keep_existing_notes_when_opening() {
        let root = tempfile::tempdir().unwrap();
        let notes = NotesDir::new(root.path().join("notes"));
        let path = note("folder/Author - Paper.md");
        let opened = notes.open(&path, &template()).unwrap();
        assert_eq!(
            opened.text,
            "---\ndate: 2026-09-09\ntime: 15:34\ntags:\n  - paper\n---\n\n## Sources\n- [Author - Paper](<file:///library/Author%20-%20Paper.pdf>)\n"
        );
        let later = NoteTemplate { source_title: "Changed".into(), ..template() };
        assert_eq!(notes.open(&path, &later).unwrap(), opened);
        for content in ["", "# My own notes\n"] {
            std::fs::write(root.path().join("notes/folder/Author - Paper.md"), content).unwrap();
            let existing = notes.open(&path, &later).unwrap();
            assert_eq!(existing.text, content);
            assert!(existing.revision.is_some());
        }
    }

    #[test]
    fn should_allow_saving_an_empty_note_when_the_revision_matches() {
        let root = tempfile::tempdir().unwrap();
        let notes = NotesDir::new(root.path().to_owned());
        let path = note("Paper.md");
        let first = notes.save(&path, "Original", None).unwrap();
        let second = notes.save(&path, "", first.revision).unwrap();
        assert!(second.revision.is_some());
        assert_ne!(second.revision, first.revision);
        assert_eq!(std::fs::read(root.path().join("Paper.md")).unwrap(), b"");
    }

    #[test]
    fn should_leave_storage_alone_when_a_note_is_oversized_or_not_text() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("notes");
        let notes = NotesDir::new(root.clone());
        let path = note("Paper.md");
        assert!(matches!(
            notes.save(&path, &"x".repeat(MAX_NOTE_BYTES + 1), None),
            Err(NotesError::TooLarge)
        ));
        assert!(!root.exists());
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("Paper.md"), [0xff, 0xfe]).unwrap();
        assert!(matches!(notes.read(&path), Err(NotesError::NotText)));
        assert!(notes.save(&path, "Overwrite", None).is_err());
        assert_eq!(std::fs::read(root.join("Paper.md")).unwrap(), [0xff, 0xfe]);
    }

    #[test]
    fn should_refuse_symlinked_files_and_directories_when_reading_or_saving() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("Paper.md"), "Untouched").unwrap();
        std::os::unix::fs::symlink(outside.path().join("Paper.md"), root.path().join("Paper.md")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("linked")).unwrap();
        let notes = NotesDir::new(root.path().to_owned());
        for path in ["Paper.md", "linked/Paper.md"] {
            assert!(notes.read(&note(path)).is_err(), "{path}");
            assert!(notes.save(&note(path), "Overwrite", None).is_err(), "{path}");
        }
        assert_eq!(std::fs::read_to_string(outside.path().join("Paper.md")).unwrap(), "Untouched");
    }

    #[test]
    fn should_escape_link_syntax_when_a_title_holds_markdown() {
        assert_eq!(markdown_label("Research [v2]_日本語\n*x*"), "Research \\[v2\\]\\_日本語 \\*x\\*");
    }

    #[test]
    fn should_treat_a_missing_vimrc_as_empty_and_reread_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".vimrc");
        let missing = read_vimrc(&path).unwrap();
        assert!(!missing.exists && missing.text.is_empty());
        std::fs::write(&path, "nnoremap U <C-r>\n").unwrap();
        assert_eq!(read_vimrc(&path).unwrap().text, "nnoremap U <C-r>\n");
        std::fs::write(&path, "").unwrap();
        assert!(read_vimrc(&path).unwrap().exists);
    }

    #[test]
    fn should_refuse_a_vimrc_when_oversized_binary_a_directory_or_a_fifo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".vimrc");
        std::fs::write(&path, vec![b' '; 65_536]).unwrap();
        assert_eq!(read_vimrc(&path).unwrap().text.len(), 65_536);
        std::fs::write(&path, vec![b' '; 65_537]).unwrap();
        assert!(matches!(read_vimrc(&path), Err(NotesError::BadVimrc(_))));
        std::fs::write(&path, [0xff]).unwrap();
        assert!(matches!(read_vimrc(&path), Err(NotesError::BadVimrc(_))));
        assert!(matches!(read_vimrc(dir.path()), Err(NotesError::BadVimrc(_))));
        let fifo = dir.path().join("fifo");
        rustix::fs::mknodat(rustix::fs::CWD, &fifo, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        assert!(matches!(read_vimrc(&fifo), Err(NotesError::BadVimrc(_))));
    }
}
