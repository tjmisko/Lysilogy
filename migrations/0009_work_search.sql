-- Full-text search over works: each work's title, its authors' names and its venue's
-- name, keyed by work ID. unicode61 folds case and diacritics; the 2- and 3-character
-- prefix indexes keep type-ahead queries fast.
CREATE VIRTUAL TABLE work_search USING fts5(
    title, authors, venue,
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 3'
);

-- What `work_search` holds for each work.
CREATE VIEW work_search_text (id, title, authors, venue) AS
    SELECT w.id, w.title,
        (SELECT group_concat(p.name, ' ') FROM authorship a JOIN person p ON p.id = a.person_id
            WHERE a.work_id = w.id),
        (SELECT v.name FROM venue v WHERE v.id = w.venue_id)
    FROM work w;

INSERT INTO work_search (rowid, title, authors, venue)
    SELECT id, title, authors, venue FROM work_search_text;

-- `work_search` stays equal to `work_search_text`: these triggers rewrite the rows of
-- the works a change touches, and `Store::set_authors`, the only writer of `authorship`,
-- rewrites the work's row once after replacing its authors (a trigger per authorship row
-- made a full ingest's 88,000 author rows take 7.6 s instead of 0.1 s). A migration that
-- rebuilds `work` drops its triggers and must create them again.
CREATE TRIGGER work_search_work_insert AFTER INSERT ON work BEGIN
    INSERT INTO work_search (rowid, title, authors, venue)
        SELECT id, title, authors, venue FROM work_search_text WHERE id = new.id;
END;

CREATE TRIGGER work_search_work_update AFTER UPDATE OF id, title, venue_id ON work
WHEN old.id <> new.id OR old.title IS NOT new.title OR old.venue_id IS NOT new.venue_id BEGIN
    DELETE FROM work_search WHERE rowid IN (old.id, new.id);
    INSERT INTO work_search (rowid, title, authors, venue)
        SELECT id, title, authors, venue FROM work_search_text WHERE id = new.id;
END;

CREATE TRIGGER work_search_work_delete AFTER DELETE ON work BEGIN
    DELETE FROM work_search WHERE rowid = old.id;
END;

CREATE TRIGGER work_search_person_update AFTER UPDATE OF name ON person BEGIN
    DELETE FROM work_search WHERE rowid IN (SELECT work_id FROM authorship WHERE person_id = new.id);
    INSERT INTO work_search (rowid, title, authors, venue)
        SELECT id, title, authors, venue FROM work_search_text
        WHERE id IN (SELECT work_id FROM authorship WHERE person_id = new.id);
END;

CREATE TRIGGER work_search_venue_update AFTER UPDATE OF name ON venue BEGIN
    DELETE FROM work_search WHERE rowid IN (SELECT id FROM work WHERE venue_id = new.id);
    INSERT INTO work_search (rowid, title, authors, venue)
        SELECT id, title, authors, venue FROM work_search_text
        WHERE id IN (SELECT id FROM work WHERE venue_id = new.id);
END;
