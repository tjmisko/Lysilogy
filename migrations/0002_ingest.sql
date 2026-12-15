-- Ingest state for copies, and each page's extracted text and word positions.
-- Everything here is derived from the library files and can be rebuilt.

-- The file's size and modification time when it was last hashed. A file whose stamp
-- has not changed is not hashed again.
ALTER TABLE copy ADD COLUMN file_size INTEGER;
ALTER TABLE copy ADD COLUMN file_modified_ns INTEGER;

-- The PDF's info dictionary, as pdfinfo prints it. Subject holds Subject and Keywords.
ALTER TABLE copy ADD COLUMN pdf_title TEXT;
ALTER TABLE copy ADD COLUMN pdf_author TEXT;
ALTER TABLE copy ADD COLUMN pdf_subject TEXT;

-- Set when Poppler has run on the copy, with the error if it failed. `extractor` is the
-- version of the extraction code; a copy extracted by an older version is extracted again.
ALTER TABLE copy ADD COLUMN extracted_at TEXT;
ALTER TABLE copy ADD COLUMN extractor INTEGER;
ALTER TABLE copy ADD COLUMN extract_error TEXT;

-- How the copy's work was found; NULL until ingest has tried.
ALTER TABLE copy ADD COLUMN identified_by TEXT
    CHECK (identified_by IN ('doi', 'arxiv', 'title_search', 'unidentified'));
ALTER TABLE copy ADD COLUMN identified_at TEXT;

-- One row per page of a copy. `text` is the page's words in Poppler's reading order:
-- words separated by a space, lines by a newline, blocks by a blank line. No word holds
-- whitespace, so the page's nth word is the nth whitespace-separated token of `text`.
-- `boxes` holds that word's rectangle at offset 8n: x_min, y_min, x_max, y_max as
-- little-endian u16 in sixteenths of a point. `first_word` is the copy-wide index of
-- the page's first word (see WordIndex).
CREATE TABLE page (
    copy_id INTEGER NOT NULL REFERENCES copy(id) ON DELETE CASCADE,
    number INTEGER NOT NULL CHECK (number >= 1),
    width REAL NOT NULL,
    height REAL NOT NULL,
    first_word INTEGER NOT NULL CHECK (first_word >= 0),
    text TEXT NOT NULL,
    boxes BLOB NOT NULL,
    PRIMARY KEY (copy_id, number)
) STRICT, WITHOUT ROWID;
