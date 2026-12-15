-- Model fields: the spend ledger's extra columns, and sections kept per model run so
-- several models' outlines of one copy can stand side by side.

-- Cached input is billed apart from fresh input: reads at a tenth or less, writes at
-- 1.25 times. `estimate_usd` is the conservative cost reserved before the call; a run
-- with no recorded cost counts at its estimate. `failure` says why a failed run failed.
-- `admitted` and `dropped` count the quotes and headings checked against the page text.
-- `output` is the JSON the model returned, kept so admission can be audited.
ALTER TABLE model_run ADD COLUMN cache_read_tokens INTEGER;
ALTER TABLE model_run ADD COLUMN cache_write_tokens INTEGER;
ALTER TABLE model_run ADD COLUMN estimate_usd REAL;
ALTER TABLE model_run ADD COLUMN failure TEXT
    CHECK (failure IN ('request', 'refusal', 'truncated', 'schema'));
ALTER TABLE model_run ADD COLUMN admitted INTEGER;
ALTER TABLE model_run ADD COLUMN dropped INTEGER;
ALTER TABLE model_run ADD COLUMN output TEXT;
CREATE INDEX model_run_subject ON model_run(subject_kind, subject_id, task);

-- Every section comes from a model run; ordinals count within the run. An outline
-- entry's parent is the logical unit that contains it.
DROP TABLE section;
CREATE TABLE section (
    id INTEGER PRIMARY KEY,
    copy_id INTEGER NOT NULL REFERENCES copy(id) ON DELETE CASCADE,
    run_id INTEGER NOT NULL REFERENCES model_run(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('outline', 'unit')),
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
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
    UNIQUE (run_id, kind, ordinal)
) STRICT;
CREATE INDEX section_copy ON section(copy_id);
