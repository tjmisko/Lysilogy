//! Every closed vocabulary in the model matches the CHECK constraint of each column that
//! stores it: each term is accepted, and text outside the vocabulary is refused.

use lysilogy::Store;
use lysilogy::model::{
    AssertionStatus, CitationRole, CopyFormat, CopyVersion, Engagement, EventKind, HighlightKind,
    HighlightOrigin, Identification, ListEdgeKind, ListNodeKind, ModelRunStatus, ReadingStatus, RunFailure,
    SectionKind, Source, SubjectKind, Term, VenueKind, WorkKind, WorkMark,
};

/// One row in every table that stores a vocabulary.
const ROWS: &str = "
    INSERT INTO venue (id, name) VALUES (1, 'Venue');
    INSERT INTO work (id, title) VALUES (1, 'A'), (2, 'B');
    INSERT INTO copy (id, work_id, sha256, path, format, added_at) VALUES (1, 1, 'h', 'a.pdf', 'pdf', 'now');
    INSERT INTO passage (id, copy_id, page, start_word, end_word, text) VALUES (1, 1, 1, 0, 0, 'x');
    INSERT INTO cites (id, citing_id, cited_id, source) VALUES (1, 1, 2, 'openalex');
    INSERT INTO model_run (id, provider, model, task, prompt_version, subject_kind, subject_id, started_at, status)
        VALUES (1, 'p', 'm', 't', '1', 'work', 1, 'now', 'running');
    INSERT INTO section (id, copy_id, run_id, kind, ordinal, title) VALUES (1, 1, 1, 'outline', 0, 'Intro');
    INSERT INTO assertion (id, subject_kind, subject_id, field, value, source, created_at)
        VALUES (1, 'work', 1, 'title', 'A', 'user', 'now');
    INSERT INTO highlight (id, passage_id, origin, created_at) VALUES (1, 1, 'user', 'now');
    INSERT INTO reading_state (work_id, status, updated_at) VALUES (1, 'unread', 'now');
    INSERT INTO list (id, name, created_at) VALUES (1, 'List', 'now');
    INSERT INTO list_node (id, list_id, kind, work_id, label, ordinal) VALUES (1, 1, 'work', 1, NULL, 0);
    INSERT INTO list_node (id, list_id, kind, work_id, label, ordinal) VALUES (2, 1, 'topic', NULL, 'T', 1);
    INSERT INTO list_edge (list_id, from_node, to_node, kind) VALUES (1, 1, 2, 'covers');
    INSERT INTO event (id, at, session, client_seq, kind) VALUES (1, 'now', 's', 0, 'paper_opened');
    INSERT INTO work_mark (work_id, mark, updated_at) VALUES (1, 'pinned', 'now');
";

fn database() -> (tempfile::TempDir, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    drop(Store::open(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(ROWS).unwrap();
    (dir, db)
}

/// Sets `table.column` to every term of `T`, then to text outside it.
fn check<T: Term>(db: &rusqlite::Connection, table: &str, column: &str) {
    let sql = format!("UPDATE {table} SET {column} = ?1");
    for term in T::ALL {
        let written = db.execute(&sql, [term.as_str()]);
        assert!(written.is_ok(), "{table}.{column} refused {term}: {written:?}");
    }
    for junk in ["", "Other", "not a term", "unknown_term"] {
        if T::ALL.iter().any(|term| term.as_str() == junk) {
            continue;
        }
        assert!(db.execute(&sql, [junk]).is_err(), "{table}.{column} accepted {junk:?}");
    }
}

#[test]
fn should_accept_every_term_and_refuse_others_when_written_to_its_column() {
    let (_dir, db) = database();
    check::<VenueKind>(&db, "venue", "kind");
    check::<WorkKind>(&db, "work", "kind");
    check::<CopyFormat>(&db, "copy", "format");
    check::<CopyVersion>(&db, "copy", "version");
    check::<Identification>(&db, "copy", "identified_by");
    check::<Source>(&db, "cites", "source");
    check::<CitationRole>(&db, "cites", "role");
    check::<Engagement>(&db, "cites", "engagement");
    check::<ModelRunStatus>(&db, "model_run", "status");
    check::<RunFailure>(&db, "model_run", "failure");
    check::<SectionKind>(&db, "section", "kind");
    check::<SubjectKind>(&db, "assertion", "subject_kind");
    check::<Source>(&db, "assertion", "source");
    check::<AssertionStatus>(&db, "assertion", "status");
    check::<HighlightOrigin>(&db, "highlight", "origin");
    check::<HighlightKind>(&db, "highlight", "kind");
    check::<EventKind>(&db, "event", "kind");
    check::<WorkMark>(&db, "work_mark", "mark");
    check::<ReadingStatus>(&db, "reading_state", "status");
    check::<ListEdgeKind>(&db, "list_edge", "kind");
}

#[test]
fn should_accept_every_list_node_kind_when_its_work_or_label_matches() {
    let (_dir, db) = database();
    for kind in ListNodeKind::ALL {
        let work_id = (*kind == ListNodeKind::Work).then_some(1);
        let written = db.execute(
            "UPDATE list_node SET kind = ?1, work_id = ?2, label = 'L' WHERE id = 1",
            (kind.as_str(), work_id),
        );
        assert!(written.is_ok(), "list_node.kind refused {kind}: {written:?}");
    }
    let refused =
        db.execute("UPDATE list_node SET kind = 'paper', work_id = NULL, label = 'L' WHERE id = 1", []);
    assert!(refused.is_err());
}

#[test]
fn should_keep_highlights_and_events_when_migrating_a_version_2_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("../migrations/0001_graph.sql")).unwrap();
    db.execute_batch(include_str!("../migrations/0002_ingest.sql")).unwrap();
    db.execute_batch(
        "PRAGMA user_version = 2;
         INSERT INTO work (id, title) VALUES (1, 'A');
         INSERT INTO copy (id, work_id, sha256, path, format, added_at) VALUES (1, 1, 'h', 'a.pdf', 'pdf', 'now');
         INSERT INTO passage (id, copy_id, page, start_word, end_word, text) VALUES (1, 1, 1, 0, 0, 'x');
         INSERT INTO highlight (id, passage_id, origin, kind, note, created_at) VALUES (1, 1, 'user', 'odd', NULL, 't');
         INSERT INTO event (id, at, session, kind, page) VALUES (7, 't', 's', 'paper_opened', 0);
         INSERT INTO list (id, name, created_at) VALUES (1, 'L', 't');",
    )
    .unwrap();
    drop(db);
    drop(Store::open(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let highlight: (String, String) = db
        .query_row("SELECT kind, note FROM highlight WHERE id = 1", [], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();
    assert_eq!(highlight, ("note".to_owned(), String::new()));
    let event: (i64, Option<i64>) = db
        .query_row("SELECT client_seq, page FROM event WHERE id = 7", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(event, (7, None));
    let updated: String =
        db.query_row("SELECT updated_at FROM list WHERE id = 1", [], |row| row.get(0)).unwrap();
    assert_eq!(updated, "t");
}

/// A store at schema version 6, before work kinds were widened, holding `rows`.
fn version_6_store(rows: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for sql in [
        include_str!("../migrations/0001_graph.sql"),
        include_str!("../migrations/0002_ingest.sql"),
        include_str!("../migrations/0003_reader.sql"),
        include_str!("../migrations/0004_curation.sql"),
        include_str!("../migrations/0005_model_fields.sql"),
        include_str!("../migrations/0006_batches.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    // Off, so a test can store a row that points nowhere, as an old store might hold.
    db.pragma_update(None, "foreign_keys", false).unwrap();
    db.execute_batch(&format!("PRAGMA user_version = 6; {rows}")).unwrap();
    drop(db);
    (dir, path)
}

#[test]
fn should_keep_every_row_pointing_at_works_when_the_work_table_is_rebuilt() {
    let (_dir, path) = version_6_store(
        "INSERT INTO venue (id, name) VALUES (1, 'Venue');
         INSERT INTO person (id, name) VALUES (1, 'Ann');
         INSERT INTO work (id, openalex_id, title, kind, venue_id, year) VALUES
             (1, 'W1', 'A', 'article', 1, 2020), (2, 'W2', 'B', NULL, NULL, NULL);
         INSERT INTO copy (id, work_id, sha256, path, format, added_at) VALUES (1, 1, 'h', 'a.pdf', 'pdf', 'now');
         INSERT INTO authorship (work_id, position, person_id) VALUES (1, 0, 1);
         INSERT INTO cites (id, citing_id, cited_id, source) VALUES (1, 2, 1, 'openalex');
         INSERT INTO note (work_id, path) VALUES (1, 'a.md');
         INSERT INTO work_mark (work_id, mark, updated_at) VALUES (1, 'pinned', 'now');",
    );
    drop(Store::open(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count("PRAGMA user_version"), 9);
    assert_eq!(count("SELECT count(*) FROM work_search"), 2, "the migration indexes existing works");
    assert_eq!(count("SELECT rowid FROM work_search WHERE work_search MATCH 'a ann venue'"), 1);
    assert_eq!(count("SELECT count(*) FROM work WHERE kind = 'article' AND venue_id = 1 AND year = 2020"), 1);
    assert_eq!(count("SELECT count(*) FROM copy WHERE work_id = 1"), 1);
    assert_eq!(count("SELECT count(*) FROM authorship"), 1);
    assert_eq!(count("SELECT count(*) FROM cites"), 1);
    let index = "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'work_venue_year' \
                 AND tbl_name = 'work'";
    assert_eq!(count(index), 1, "the index is rebuilt on the new table");
    db.execute("UPDATE work SET kind = 'conference-paper' WHERE id = 2", []).unwrap();
    db.execute("DELETE FROM work WHERE id = 1", []).unwrap();
    assert_eq!(count("SELECT count(*) FROM copy WHERE work_id IS NULL"), 1, "SET NULL still applies");
    assert_eq!(count("SELECT count(*) FROM authorship") + count("SELECT count(*) FROM cites"), 0);
    assert_eq!(count("SELECT count(*) FROM note") + count("SELECT count(*) FROM work_mark"), 0);
    assert!(
        db.execute("INSERT INTO cites (citing_id, cited_id, source) VALUES (2, 99, 'openalex')", []).is_err()
    );
}

#[test]
fn should_refuse_the_migration_and_keep_version_6_when_a_row_points_at_a_missing_work() {
    let (_dir, path) = version_6_store(
        "INSERT INTO work (id, title) VALUES (1, 'A');
         INSERT INTO cites (id, citing_id, cited_id, source) VALUES (1, 1, 42, 'openalex');",
    );
    let error = Store::open(&path).err().unwrap();
    assert!(
        matches!(error, lysilogy::Error::MigrationForeignKey { version: 7, ref table } if table == "cites")
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
    assert_eq!(version, 6);
    let kind_check: String =
        db.query_row("SELECT sql FROM sqlite_master WHERE name = 'work'", [], |row| row.get(0)).unwrap();
    assert!(!kind_check.contains("conference-paper"), "the old table is kept");
}
