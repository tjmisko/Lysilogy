//! Copies: library files, their extracted pages, and how each was identified.

use std::fmt::Write;

use rusqlite::{OptionalExtension, params};

use super::{Result, Store};
use crate::model::{
    ContentHash, CopyFormat, CopyId, Identification, LibraryPath, PageNumber, Rect, Term, WorkId,
};

/// Bytes per word in a page's `boxes`: four u16 coordinates.
const BOX_BYTES: usize = 8;
/// Coordinates are stored in sixteenths of a point.
const BOX_SCALE: f32 = 16.0;

/// A file's size and modification time, which decide whether it must be hashed again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    pub size: u64,
    pub modified_ns: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCopy {
    pub hash: ContentHash,
    pub path: LibraryPath,
    pub format: CopyFormat,
    pub stamp: FileStamp,
}

/// What recording a hashed file did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyChange {
    /// No copy had this content.
    Added,
    /// A copy had this content at another path, which is gone from the library.
    Moved { from: LibraryPath },
    /// The copy was already at this path; only its stamp changed.
    Restamped,
    /// The same content is also at another path that is still in the library. The copy
    /// stays where it was.
    Duplicate { of: LibraryPath },
}

/// A copy and where it is in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyFile {
    pub id: CopyId,
    pub path: LibraryPath,
}

/// The PDF's page count and info dictionary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfInfo {
    pub page_count: u32,
    pub title: Option<String>,
    pub author: Option<String>,
    /// Subject and keywords.
    pub subject: Option<String>,
}

/// One page's words in reading order, each with its rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct PageText {
    pub number: PageNumber,
    pub width: f32,
    pub height: f32,
    /// Words separated by a space, lines by a newline, blocks by a blank line. No word
    /// holds whitespace.
    pub text: String,
    /// One rectangle per word of `text`.
    pub boxes: Vec<Rect>,
}

impl PageText {
    /// Each word with its rectangle.
    pub fn words(&self) -> impl Iterator<Item = (&str, Rect)> {
        self.text.split_whitespace().zip(self.boxes.iter().copied())
    }
}

/// Counts over the whole store, for `lysilogy stats`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub pdf_copies: u32,
    pub epub_copies: u32,
    pub extracted: u32,
    /// Each copy Poppler could not read, with the error.
    pub extract_failures: Vec<(LibraryPath, String)>,
    pub pages: u32,
    pub words: u64,
    pub identified_by: Vec<(Identification, u32)>,
    pub unidentified: Vec<LibraryPath>,
    pub library_works: u32,
    pub works: u32,
    pub people: u32,
    pub venues: u32,
    pub topics: u32,
    pub citations: u32,
    /// Library works that OpenAlex says have more citing works than the cap.
    pub library_works_over_citing_cap: u32,
}

fn encode_boxes(boxes: &[Rect]) -> Vec<u8> {
    let point =
        |value: f32| ((value * BOX_SCALE).round().clamp(0.0, f32::from(u16::MAX)) as u16).to_le_bytes();
    boxes.iter().flat_map(|rect| [rect.x_min, rect.y_min, rect.x_max, rect.y_max]).flat_map(point).collect()
}

pub(super) fn decode_boxes(bytes: &[u8]) -> Vec<Rect> {
    bytes
        .as_chunks::<BOX_BYTES>()
        .0
        .iter()
        .map(|chunk| {
            let point = |at: usize| f32::from(u16::from_le_bytes([chunk[at], chunk[at + 1]])) / BOX_SCALE;
            Rect { x_min: point(0), y_min: point(2), x_max: point(4), y_max: point(6) }
        })
        .collect()
}

pub(super) fn page_text(row: &rusqlite::Row) -> rusqlite::Result<PageText> {
    let boxes: Vec<u8> = row.get(4)?;
    Ok(PageText {
        number: row.get(0)?,
        width: row.get::<_, f64>(1)? as f32,
        height: row.get::<_, f64>(2)? as f32,
        text: row.get(3)?,
        boxes: decode_boxes(&boxes),
    })
}

impl Store {
    /// The newest copy recorded at `path`, with the stamp it had when hashed.
    pub fn copy_at(&self, path: &LibraryPath) -> Result<Option<(CopyId, Option<FileStamp>)>> {
        let found = self
            .db
            .query_row(
                "SELECT id, file_size, file_modified_ns FROM copy WHERE path = ?1 ORDER BY id DESC LIMIT 1",
                [path],
                |row| {
                    let stamp = match (row.get::<_, Option<i64>>(1)?, row.get(2)?) {
                        (Some(size), Some(modified_ns)) => Some(FileStamp { size: size as u64, modified_ns }),
                        _ => None,
                    };
                    Ok((row.get(0)?, stamp))
                },
            )
            .optional()?;
        Ok(found)
    }

    /// Records a hashed file. A copy with the same content keeps its row, so a moved
    /// file keeps its extraction and identification. `listed` says whether a path is
    /// still in the library: content found at two listed paths is a duplicate, and the
    /// copy keeps its first path.
    pub fn record_copy(
        &mut self,
        copy: &NewCopy,
        listed: impl Fn(&LibraryPath) -> bool,
    ) -> Result<(CopyId, CopyChange)> {
        let NewCopy { hash, path, format, stamp } = copy;
        let size = stamp.size as i64;
        let existing: Option<(CopyId, LibraryPath)> = self
            .db
            .query_row("SELECT id, path FROM copy WHERE sha256 = ?1", [hash], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        if let Some((id, from)) = existing {
            if from != *path && listed(&from) {
                return Ok((id, CopyChange::Duplicate { of: from }));
            }
            self.db.execute(
                "UPDATE copy SET path = ?2, file_size = ?3, file_modified_ns = ?4 WHERE id = ?1",
                params![id, path, size, stamp.modified_ns],
            )?;
            let change = if from == *path { CopyChange::Restamped } else { CopyChange::Moved { from } };
            return Ok((id, change));
        }
        self.db.execute(
            "INSERT INTO copy (sha256, path, format, file_size, file_modified_ns, added_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
            params![hash, path, format, size, stamp.modified_ns],
        )?;
        Ok((CopyId(self.db.last_insert_rowid()), CopyChange::Added))
    }

    /// PDF copies not yet extracted by this version of the extractor.
    pub fn copies_to_extract(&self, extractor: u32) -> Result<Vec<CopyFile>> {
        self.copy_files("format = 'pdf' AND (extracted_at IS NULL OR extractor IS NOT ?1)", [extractor])
    }

    /// Extracted PDF copies whose work has not been found yet.
    pub fn copies_to_identify(&self) -> Result<Vec<CopyFile>> {
        self.copy_files(
            "format = 'pdf' AND extracted_at IS NOT NULL AND extract_error IS NULL \
             AND (identified_by IS NULL OR identified_by = 'unidentified')",
            [],
        )
    }

    fn copy_files(&self, condition: &str, params: impl rusqlite::Params) -> Result<Vec<CopyFile>> {
        let mut statement =
            self.db.prepare(&format!("SELECT id, path FROM copy WHERE {condition} ORDER BY path"))?;
        let rows = statement.query_map(params, |row| Ok(CopyFile { id: row.get(0)?, path: row.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replaces a copy's pages and info with a fresh extraction by version `extractor`.
    pub fn save_extraction(
        &mut self,
        copy: CopyId,
        extractor: u32,
        info: &PdfInfo,
        pages: &[PageText],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM page WHERE copy_id = ?1", [copy])?;
        let mut first_word = 0u64;
        for page in pages {
            tx.execute(
                "INSERT INTO page (copy_id, number, width, height, first_word, text, boxes) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    copy,
                    page.number,
                    f64::from(page.width),
                    f64::from(page.height),
                    first_word as i64,
                    page.text,
                    encode_boxes(&page.boxes)
                ],
            )?;
            first_word += page.boxes.len() as u64;
        }
        tx.execute(
            "UPDATE copy SET pages = ?2, pdf_title = ?3, pdf_author = ?4, pdf_subject = ?5, extractor = ?6, \
             extracted_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), extract_error = NULL WHERE id = ?1",
            params![copy, info.page_count, info.title, info.author, info.subject, extractor],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Records that Poppler could not read a copy, so ingest does not retry it each run.
    pub fn save_extraction_failure(&mut self, copy: CopyId, extractor: u32, error: &str) -> Result<()> {
        self.db.execute(
            "UPDATE copy SET extracted_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), extract_error = ?2, \
             extractor = ?3 WHERE id = ?1",
            params![copy, error, extractor],
        )?;
        Ok(())
    }

    pub fn pdf_info(&self, copy: CopyId) -> Result<PdfInfo> {
        let info = self.db.query_row(
            "SELECT pages, pdf_title, pdf_author, pdf_subject FROM copy WHERE id = ?1",
            [copy],
            |row| {
                Ok(PdfInfo {
                    page_count: row.get::<_, Option<u32>>(0)?.unwrap_or(0),
                    title: row.get(1)?,
                    author: row.get(2)?,
                    subject: row.get(3)?,
                })
            },
        )?;
        Ok(info)
    }

    /// The copy's pages from `first` through `last`, in order.
    pub fn pages(&self, copy: CopyId, first: PageNumber, last: PageNumber) -> Result<Vec<PageText>> {
        let mut statement = self.db.prepare(
            "SELECT number, width, height, text, boxes FROM page \
             WHERE copy_id = ?1 AND number BETWEEN ?2 AND ?3 ORDER BY number",
        )?;
        let rows = statement.query_map(params![copy, first, last], page_text)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The copy's whole text with a `[page N]` line before each page, for readers that
    /// get text instead of the PDF.
    pub fn page_marked_text(&self, copy: CopyId) -> Result<String> {
        let mut statement =
            self.db.prepare("SELECT number, text FROM page WHERE copy_id = ?1 ORDER BY number")?;
        let mut rows = statement.query([copy])?;
        let mut marked = String::new();
        while let Some(row) = rows.next()? {
            let number: PageNumber = row.get(0)?;
            let text: String = row.get(1)?;
            if !marked.is_empty() {
                marked.push_str("\n\n");
            }
            // Writing to a String cannot fail.
            let _ = write!(marked, "[page {number}]\n{text}");
        }
        Ok(marked)
    }

    /// Records how a copy was identified and which work it is a version of.
    pub fn set_identification(
        &mut self,
        copy: CopyId,
        by: Identification,
        work: Option<WorkId>,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE copy SET identified_by = ?2, work_id = COALESCE(?3, work_id), \
             identified_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1",
            params![copy, by, work],
        )?;
        Ok(())
    }

    /// The work a copy belongs to, once identified.
    pub fn copy_work(&self, copy: CopyId) -> Result<Option<WorkId>> {
        Ok(self.db.query_row("SELECT work_id FROM copy WHERE id = ?1", [copy], |row| row.get(0))?)
    }

    pub fn stats(&self, citing_cap: u32) -> Result<Stats> {
        let count = |sql: &str| -> Result<u32> { Ok(self.db.query_row(sql, [], |row| row.get(0))?) };
        let paths = |sql: &str| -> Result<Vec<LibraryPath>> {
            let mut statement = self.db.prepare(sql)?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let mut statement = self
            .db
            .prepare("SELECT path, extract_error FROM copy WHERE extract_error IS NOT NULL ORDER BY path")?;
        let extract_failures = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut identified_by = Vec::new();
        for by in Identification::ALL {
            let found: u32 =
                self.db.query_row("SELECT COUNT(*) FROM copy WHERE identified_by = ?1", [by], |row| {
                    row.get(0)
                })?;
            identified_by.push((*by, found));
        }
        Ok(Stats {
            pdf_copies: count("SELECT COUNT(*) FROM copy WHERE format = 'pdf'")?,
            epub_copies: count("SELECT COUNT(*) FROM copy WHERE format = 'epub'")?,
            extracted: count(
                "SELECT COUNT(*) FROM copy WHERE extracted_at IS NOT NULL AND extract_error IS NULL",
            )?,
            extract_failures,
            pages: count("SELECT COUNT(*) FROM page")?,
            words: self.db.query_row("SELECT COALESCE(SUM(length(boxes)), 0) FROM page", [], |row| {
                row.get::<_, i64>(0)
            })? as u64
                / BOX_BYTES as u64,
            identified_by,
            unidentified: paths("SELECT path FROM copy WHERE identified_by = 'unidentified' ORDER BY path")?,
            library_works: count("SELECT COUNT(DISTINCT work_id) FROM copy")?,
            works: count("SELECT COUNT(*) FROM work")?,
            people: count("SELECT COUNT(*) FROM person")?,
            venues: count("SELECT COUNT(*) FROM venue")?,
            topics: count("SELECT COUNT(*) FROM topic")?,
            citations: count("SELECT COUNT(*) FROM cites")?,
            library_works_over_citing_cap: self.db.query_row(
                "SELECT COUNT(*) FROM work WHERE cited_by_count > ?1 AND id IN (SELECT work_id FROM copy)",
                [citing_cap],
                |row| row.get(0),
            )?,
        })
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    #[test]
    fn should_round_trip_boxes_to_a_sixteenth_of_a_point_when_encoded() {
        let boxes = [
            Rect { x_min: 72.0, y_min: 101.168, x_max: 203.173, y_max: 116.645 },
            Rect { x_min: 0.0, y_min: 0.0, x_max: 612.0, y_max: 792.0 },
        ];
        let decoded = decode_boxes(&encode_boxes(&boxes));
        assert_eq!(decoded.len(), 2);
        for (before, after) in boxes.iter().zip(&decoded) {
            for (a, b) in [
                (before.x_min, after.x_min),
                (before.y_min, after.y_min),
                (before.x_max, after.x_max),
                (before.y_max, after.y_max),
            ] {
                assert!((a - b).abs() <= 1.0 / 32.0, "{a} became {b}");
            }
        }
    }

    #[test]
    fn should_clamp_coordinates_when_they_fall_outside_the_encodable_range() {
        let boxes = [Rect { x_min: -5.0, y_min: f32::NAN, x_max: 1.0e6, y_max: 10.0 }];
        let decoded = decode_boxes(&encode_boxes(&boxes));
        assert_eq!(decoded[0].x_min, 0.0);
        assert_eq!(decoded[0].y_min, 0.0);
        assert_eq!(decoded[0].x_max, f32::from(u16::MAX) / BOX_SCALE);
        assert_eq!(decoded[0].y_max, 10.0);
    }

    #[test]
    fn should_ignore_a_trailing_partial_box_when_decoding_truncated_bytes() {
        let mut bytes = encode_boxes(&[Rect::default()]);
        bytes.extend([1, 2, 3]);
        assert_eq!(decode_boxes(&bytes).len(), 1);
    }
}
