-- Work kinds follow OpenAlex's current work types. SQLite cannot alter a CHECK
-- constraint, so the work table is rebuilt (sqlite.org/lang_altertable.html, "other
-- kinds of table schema changes"): the store runs migrations with foreign keys off and
-- checks them before committing, so dropping the old table cascades nothing.
CREATE TABLE work_new (
    id INTEGER PRIMARY KEY,
    openalex_id TEXT UNIQUE,
    doi TEXT UNIQUE,
    arxiv_id TEXT UNIQUE,
    -- Descriptive columns hold the current value. Every write goes through an
    -- assertion, and the column is recomputed from the assertions.
    title TEXT NOT NULL,
    year INTEGER,
    -- OpenAlex work types.
    kind TEXT CHECK (kind IN ('article', 'book', 'book-chapter', 'book-review',
        'conference-abstract', 'conference-paper', 'data-paper', 'dataset', 'dissertation',
        'editorial', 'erratum', 'grant', 'letter', 'libguides', 'other', 'paratext',
        'peer-review', 'preprint', 'reference-entry', 'report', 'retraction', 'review',
        'software', 'software-paper', 'standard', 'study-registration',
        'supplementary-materials')),
    abstract TEXT,
    venue_id INTEGER REFERENCES venue(id),
    cited_by_count INTEGER
) STRICT;
INSERT INTO work_new (id, openalex_id, doi, arxiv_id, title, year, kind, abstract, venue_id, cited_by_count)
    SELECT id, openalex_id, doi, arxiv_id, title, year, kind, abstract, venue_id, cited_by_count FROM work;
DROP TABLE work;
ALTER TABLE work_new RENAME TO work;
CREATE INDEX work_venue_year ON work(venue_id, year);
