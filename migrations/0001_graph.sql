-- The v1 graph. See docs/ontology.md for what each table means.

CREATE TABLE venue (
    id INTEGER PRIMARY KEY,
    openalex_id TEXT UNIQUE,
    issn_l TEXT UNIQUE,
    name TEXT NOT NULL,
    -- OpenAlex source types.
    kind TEXT CHECK (kind IN ('journal', 'repository', 'conference', 'ebook platform',
        'book series', 'metadata', 'other')),
    publisher TEXT
) STRICT;

CREATE TABLE work (
    id INTEGER PRIMARY KEY,
    openalex_id TEXT UNIQUE,
    doi TEXT UNIQUE,
    arxiv_id TEXT UNIQUE,
    -- Descriptive columns hold the current value. Every write goes through an
    -- assertion, and the column is recomputed from the assertions.
    title TEXT NOT NULL,
    year INTEGER,
    -- OpenAlex work types.
    kind TEXT CHECK (kind IN ('article', 'book', 'book-chapter', 'dataset', 'dissertation',
        'editorial', 'erratum', 'grant', 'letter', 'libguides', 'other', 'paratext',
        'peer-review', 'preprint', 'reference-entry', 'report', 'retraction', 'review',
        'standard', 'supplementary-materials')),
    abstract TEXT,
    venue_id INTEGER REFERENCES venue(id),
    cited_by_count INTEGER
) STRICT;
CREATE INDEX work_venue_year ON work(venue_id, year);

CREATE TABLE person (
    id INTEGER PRIMARY KEY,
    openalex_id TEXT UNIQUE,
    orcid TEXT UNIQUE,
    name TEXT NOT NULL
) STRICT;

CREATE TABLE person_alias (
    person_id INTEGER NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    PRIMARY KEY (person_id, name)
) STRICT;

CREATE TABLE topic (
    id INTEGER PRIMARY KEY,
    openalex_id TEXT UNIQUE,
    name TEXT NOT NULL,
    field TEXT,
    domain TEXT
) STRICT;

CREATE TABLE copy (
    id INTEGER PRIMARY KEY,
    work_id INTEGER REFERENCES work(id) ON DELETE SET NULL,
    sha256 TEXT NOT NULL UNIQUE,
    path TEXT NOT NULL,
    format TEXT NOT NULL CHECK (format IN ('pdf', 'epub')),
    version TEXT NOT NULL DEFAULT 'unknown'
        CHECK (version IN ('preprint', 'published', 'unknown')),
    pages INTEGER,
    added_at TEXT NOT NULL
) STRICT;
CREATE INDEX copy_work ON copy(work_id);

CREATE TABLE authorship (
    work_id INTEGER NOT NULL REFERENCES work(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    person_id INTEGER NOT NULL REFERENCES person(id),
    PRIMARY KEY (work_id, position)
) STRICT;
CREATE INDEX authorship_person ON authorship(person_id);

CREATE TABLE cites (
    id INTEGER PRIMARY KEY,
    citing_id INTEGER NOT NULL REFERENCES work(id) ON DELETE CASCADE,
    cited_id INTEGER NOT NULL REFERENCES work(id) ON DELETE CASCADE,
    source TEXT NOT NULL CHECK (source IN
        ('user', 'publisher', 'openalex', 'semantic_scholar', 'paper', 'model')),
    role TEXT CHECK (role IN ('background', 'uses_method', 'uses_data', 'extends', 'supports',
        'contrasts', 'critiques', 'compares', 'other')),
    engagement TEXT CHECK (engagement IN ('substantive', 'perfunctory', 'not_shown')),
    UNIQUE (citing_id, cited_id),
    CHECK (citing_id <> cited_id)
) STRICT;
CREATE INDEX cites_cited ON cites(cited_id);

CREATE TABLE work_topic (
    work_id INTEGER NOT NULL REFERENCES work(id) ON DELETE CASCADE,
    topic_id INTEGER NOT NULL REFERENCES topic(id),
    score REAL NOT NULL,
    PRIMARY KEY (work_id, topic_id)
) STRICT;

CREATE TABLE passage (
    id INTEGER PRIMARY KEY,
    copy_id INTEGER NOT NULL REFERENCES copy(id) ON DELETE CASCADE,
    page INTEGER NOT NULL CHECK (page >= 1),
    start_word INTEGER NOT NULL CHECK (start_word >= 0),
    end_word INTEGER NOT NULL,
    text TEXT NOT NULL,
    -- JSON array of [x0, y0, x1, y1] rectangles in PDF points.
    rects TEXT,
    CHECK (end_word >= start_word)
) STRICT;
CREATE INDEX passage_copy_page ON passage(copy_id, page);

CREATE TABLE citation_mention (
    cites_id INTEGER NOT NULL REFERENCES cites(id) ON DELETE CASCADE,
    passage_id INTEGER NOT NULL REFERENCES passage(id) ON DELETE CASCADE,
    PRIMARY KEY (cites_id, passage_id)
) STRICT;

CREATE TABLE model_run (
    id INTEGER PRIMARY KEY,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    task TEXT NOT NULL,
    prompt_version TEXT NOT NULL,
    subject_kind TEXT NOT NULL,
    subject_id INTEGER NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cost_usd REAL,
    status TEXT NOT NULL CHECK (status IN ('running', 'succeeded', 'failed')),
    error TEXT
) STRICT;

CREATE TABLE section (
    id INTEGER PRIMARY KEY,
    copy_id INTEGER NOT NULL REFERENCES copy(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('outline', 'unit')),
    ordinal INTEGER NOT NULL,
    parent_id INTEGER REFERENCES section(id) ON DELETE CASCADE,
    level INTEGER,
    number TEXT,
    title TEXT NOT NULL,
    summary TEXT,
    question TEXT,
    page_start INTEGER,
    page_end INTEGER,
    start_passage_id INTEGER REFERENCES passage(id),
    end_passage_id INTEGER REFERENCES passage(id),
    run_id INTEGER REFERENCES model_run(id),
    UNIQUE (copy_id, kind, ordinal)
) STRICT;

CREATE TABLE assertion (
    id INTEGER PRIMARY KEY,
    subject_kind TEXT NOT NULL CHECK (subject_kind IN ('work', 'cites', 'person', 'venue')),
    subject_id INTEGER NOT NULL,
    field TEXT NOT NULL,
    value ANY,
    source TEXT NOT NULL CHECK (source IN
        ('user', 'publisher', 'openalex', 'semantic_scholar', 'paper', 'model')),
    run_id INTEGER REFERENCES model_run(id),
    passage_id INTEGER REFERENCES passage(id),
    status TEXT NOT NULL DEFAULT 'proposed'
        CHECK (status IN ('proposed', 'accepted', 'rejected')),
    created_at TEXT NOT NULL
) STRICT;
CREATE INDEX assertion_subject ON assertion(subject_kind, subject_id, field);

-- User layer.

CREATE TABLE highlight (
    id INTEGER PRIMARY KEY,
    passage_id INTEGER NOT NULL REFERENCES passage(id) ON DELETE CASCADE,
    origin TEXT NOT NULL CHECK (origin IN ('user', 'model')),
    kind TEXT,
    note TEXT,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE note (
    work_id INTEGER PRIMARY KEY REFERENCES work(id) ON DELETE CASCADE,
    path TEXT NOT NULL UNIQUE
) STRICT;

CREATE TABLE reading_state (
    work_id INTEGER PRIMARY KEY REFERENCES work(id) ON DELETE CASCADE,
    status TEXT NOT NULL CHECK (status IN ('unread', 'reading', 'read')),
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE list (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    description TEXT,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE list_node (
    id INTEGER PRIMARY KEY,
    list_id INTEGER NOT NULL REFERENCES list(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('work', 'topic', 'claim')),
    work_id INTEGER REFERENCES work(id) ON DELETE CASCADE,
    label TEXT,
    ordinal INTEGER NOT NULL,
    CHECK ((kind = 'work') = (work_id IS NOT NULL)),
    CHECK (kind = 'work' OR label IS NOT NULL)
) STRICT;

CREATE TABLE list_edge (
    list_id INTEGER NOT NULL REFERENCES list(id) ON DELETE CASCADE,
    from_node INTEGER NOT NULL REFERENCES list_node(id) ON DELETE CASCADE,
    to_node INTEGER NOT NULL REFERENCES list_node(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('prerequisite', 'covers', 'subtopic')),
    PRIMARY KEY (list_id, from_node, to_node, kind),
    CHECK (from_node <> to_node)
) STRICT;

CREATE TABLE event (
    id INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    session TEXT NOT NULL,
    kind TEXT NOT NULL,
    work_id INTEGER REFERENCES work(id) ON DELETE SET NULL,
    copy_id INTEGER REFERENCES copy(id) ON DELETE SET NULL,
    page INTEGER,
    payload TEXT
) STRICT;
CREATE INDEX event_at ON event(at);
