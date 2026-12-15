-- The reader's curation of works in graph views.

-- Tags group works the reader chooses; a name is unique ignoring case. A mark pins,
-- downplays or hides a work in graph views.
CREATE TABLE tag (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    -- `#rrggbb`, lowercase.
    color TEXT NOT NULL CHECK (length(color) = 7 AND color GLOB '#[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE work_tag (
    work_id INTEGER NOT NULL REFERENCES work(id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tag(id) ON DELETE CASCADE,
    PRIMARY KEY (work_id, tag_id)
) STRICT;
CREATE INDEX work_tag_tag ON work_tag(tag_id);

CREATE TABLE work_mark (
    work_id INTEGER PRIMARY KEY REFERENCES work(id) ON DELETE CASCADE,
    mark TEXT NOT NULL CHECK (mark IN ('pinned', 'downplayed', 'hidden')),
    note TEXT,
    updated_at TEXT NOT NULL
) STRICT;
