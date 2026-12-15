-- The user layer as the reader writes it through the HTTP API.

-- Highlights get a closed kind and an empty note by default. The table is rebuilt
-- because SQLite cannot add a CHECK constraint to a column.
ALTER TABLE highlight RENAME TO highlight_v1;
CREATE TABLE highlight (
    id INTEGER PRIMARY KEY,
    passage_id INTEGER NOT NULL REFERENCES passage(id) ON DELETE CASCADE,
    origin TEXT NOT NULL CHECK (origin IN ('user', 'model')),
    kind TEXT NOT NULL DEFAULT 'note'
        CHECK (kind IN ('thesis', 'definition', 'evidence', 'qualification', 'note')),
    note TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
) STRICT;
INSERT INTO highlight (id, passage_id, origin, kind, note, created_at)
    SELECT id, passage_id, origin,
        CASE WHEN kind IN ('thesis', 'definition', 'evidence', 'qualification') THEN kind ELSE 'note' END,
        COALESCE(note, ''), created_at
    FROM highlight_v1;
DROP TABLE highlight_v1;
CREATE INDEX highlight_passage ON highlight(passage_id);

-- Events carry the browser's sequence number within its session, so a batch the browser
-- sends twice is recorded once. Rows from before this migration keep their row ID as
-- their sequence number; a kind outside the vocabulary becomes `view_changed`.
ALTER TABLE event RENAME TO event_v1;
CREATE TABLE event (
    id INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    session TEXT NOT NULL,
    client_seq INTEGER NOT NULL CHECK (client_seq >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('paper_opened', 'paper_left', 'view_changed',
        'section_focused', 'figure_viewed', 'page_reached', 'search_run', 'question_asked',
        'link_followed', 'digest_opened', 'graph_opened', 'work_inspected', 'list_opened',
        'list_changed')),
    work_id INTEGER REFERENCES work(id) ON DELETE SET NULL,
    copy_id INTEGER REFERENCES copy(id) ON DELETE SET NULL,
    list_id INTEGER REFERENCES list(id) ON DELETE SET NULL,
    page INTEGER CHECK (page >= 1),
    dwell_ms INTEGER CHECK (dwell_ms >= 0),
    -- A JSON object the browser attaches, such as a search query or a view name.
    payload TEXT,
    UNIQUE (session, client_seq)
) STRICT;
INSERT INTO event (id, at, session, client_seq, kind, work_id, copy_id, page, payload)
    SELECT id, at, session, id,
        CASE WHEN kind IN ('paper_opened', 'paper_left', 'view_changed', 'section_focused',
            'figure_viewed', 'page_reached', 'search_run', 'question_asked', 'link_followed',
            'digest_opened', 'graph_opened', 'work_inspected', 'list_opened', 'list_changed')
            THEN kind ELSE 'view_changed' END,
        work_id, copy_id, CASE WHEN page >= 1 THEN page END, payload
    FROM event_v1;
DROP TABLE event_v1;
CREATE INDEX event_at ON event(at);
CREATE INDEX event_copy ON event(copy_id, at);
CREATE INDEX event_work ON event(work_id, at);

-- Lists can be archived, and record when they last changed. A node keeps the reader's
-- note and when it was added; a work appears in a list once.
ALTER TABLE list ADD COLUMN updated_at TEXT;
ALTER TABLE list ADD COLUMN archived_at TEXT;
UPDATE list SET updated_at = created_at;
ALTER TABLE list_node ADD COLUMN note TEXT;
ALTER TABLE list_node ADD COLUMN added_at TEXT;
CREATE UNIQUE INDEX list_node_work ON list_node(list_id, work_id) WHERE work_id IS NOT NULL;
CREATE INDEX list_node_list ON list_node(list_id, ordinal);
