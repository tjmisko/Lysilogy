#![allow(clippy::many_single_char_names)]

use lysilogy::graph::{
    Field, NewPerson, NewTopic, NewVenue, NewWork, PersonId, Provenance, Source, VenueId, WorkId, WorkIds,
    normalize_arxiv, normalize_doi, normalize_openalex,
};
use lysilogy::{Error, Store};
use rusqlite::types::Value;

fn store() -> Store {
    Store::open_in_memory().unwrap()
}

fn work(store: &mut Store, openalex: &str, title: &str, year: Option<i64>) -> WorkId {
    let new = NewWork {
        ids: WorkIds { openalex: Some(openalex.into()), ..WorkIds::default() },
        title: title.into(),
        year,
        ..NewWork::default()
    };
    store.upsert_work(&new, Source::OpenAlex).unwrap()
}

fn person(store: &mut Store, openalex: &str, name: &str) -> PersonId {
    store
        .upsert_person(&NewPerson {
            openalex: Some(openalex.into()),
            name: name.into(),
            ..NewPerson::default()
        })
        .unwrap()
}

fn venue(store: &mut Store, openalex: &str, name: &str) -> VenueId {
    store
        .upsert_venue(&NewVenue { openalex: Some(openalex.into()), name: name.into(), ..NewVenue::default() })
        .unwrap()
}

// Store lifecycle

#[test]
fn should_apply_migrations_once_when_a_store_is_reopened() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    let first = Store::open(&path).unwrap();
    assert_eq!(first.schema_version().unwrap(), 1);
    drop(first);
    let mut second = Store::open(&path).unwrap();
    assert_eq!(second.schema_version().unwrap(), 1);
    work(&mut second, "W1", "Still writable", None);
}

#[test]
fn should_refuse_to_open_when_the_store_comes_from_a_newer_build() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    drop(Store::open(&path).unwrap());
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.pragma_update(None, "user_version", 99).unwrap();
    drop(raw);
    assert!(matches!(Store::open(&path), Err(Error::SchemaTooNew { found: 99, supported: 1 })));
}

// Identifiers

#[test]
fn should_normalize_identifiers_when_given_urls_prefixes_and_versions() {
    assert_eq!(normalize_openalex("https://openalex.org/W2741809807").as_deref(), Some("W2741809807"));
    assert_eq!(normalize_openalex("w123").as_deref(), Some("W123"));
    assert_eq!(normalize_openalex("not an id"), None);
    assert_eq!(normalize_openalex(""), None);
    assert_eq!(normalize_doi("https://doi.org/10.1145/ABC.123").as_deref(), Some("10.1145/abc.123"));
    assert_eq!(normalize_doi("doi:10.1/x").as_deref(), Some("10.1/x"));
    assert_eq!(normalize_doi("arXiv:2101.00001"), None);
    assert_eq!(normalize_arxiv("arXiv:2101.00001v3").as_deref(), Some("2101.00001"));
    assert_eq!(normalize_arxiv("hep-th/9901001v2").as_deref(), Some("hep-th/9901001"));
    assert_eq!(normalize_arxiv("2101.00001").as_deref(), Some("2101.00001"));
    assert_eq!(normalize_arxiv("   "), None);
}

#[test]
fn should_merge_into_one_work_when_a_later_source_adds_another_identifier() {
    let mut store = store();
    let first = store
        .upsert_work(
            &NewWork {
                ids: WorkIds { doi: Some("10.1/abc".into()), ..WorkIds::default() },
                title: "From the paper".into(),
                ..NewWork::default()
            },
            Source::Paper,
        )
        .unwrap();
    let second = store
        .upsert_work(
            &NewWork {
                ids: WorkIds {
                    openalex: Some("https://openalex.org/W9".into()),
                    doi: Some("https://doi.org/10.1/ABC".into()),
                    arxiv: None,
                },
                title: "From OpenAlex".into(),
                ..NewWork::default()
            },
            Source::OpenAlex,
        )
        .unwrap();
    assert_eq!(first, second);
    let third = work(&mut store, "W9", "Found by OpenAlex ID alone", None);
    assert_eq!(first, third);
}

#[test]
fn should_refuse_when_identifiers_point_at_two_different_works() {
    let mut store = store();
    let a = work(&mut store, "W1", "A", None);
    let b = store
        .upsert_work(
            &NewWork {
                ids: WorkIds { doi: Some("10.1/b".into()), ..WorkIds::default() },
                title: "B".into(),
                ..NewWork::default()
            },
            Source::Paper,
        )
        .unwrap();
    let both = NewWork {
        ids: WorkIds { openalex: Some("W1".into()), doi: Some("10.1/b".into()), arxiv: None },
        title: "Confused".into(),
        ..NewWork::default()
    };
    match store.upsert_work(&both, Source::OpenAlex) {
        Err(Error::IdConflict(x, y)) => assert_eq!((x, y), (a.0, b.0)),
        other => panic!("expected IdConflict, got {other:?}"),
    }
    assert_eq!(store.work(a).unwrap().title, "A");
}

#[test]
fn should_create_separate_works_when_no_identifiers_are_given() {
    let mut store = store();
    let untitled = NewWork { title: "Same title".into(), ..NewWork::default() };
    let a = store.upsert_work(&untitled, Source::Paper).unwrap();
    let b = store.upsert_work(&untitled, Source::Paper).unwrap();
    assert_ne!(a, b);
}

// Field precedence

#[test]
fn should_keep_the_user_value_when_lower_ranked_sources_write_later() {
    let mut store = store();
    let id = work(&mut store, "W1", "OpenAlex title", Some(2019));
    store
        .assert_work_field(id, Field::WorkTitle, &Value::Text("My title".into()), Source::User.into())
        .unwrap();
    work(&mut store, "W1", "OpenAlex title, again", Some(2020));
    store
        .assert_work_field(id, Field::WorkTitle, &Value::Text("Model title".into()), Source::Model.into())
        .unwrap();
    let summary = store.work(id).unwrap();
    assert_eq!(summary.title, "My title");
    assert_eq!(summary.year, Some(2020), "newest value wins within one source");
}

#[test]
fn should_fall_back_to_the_next_source_when_the_winning_value_is_rejected() {
    let mut store = store();
    let id = work(&mut store, "W1", "OpenAlex title", Some(2019));
    let model_year = store
        .assert_work_field(
            id,
            Field::WorkYear,
            &Value::Integer(1999),
            Provenance { source: Source::Publisher, run_id: None, passage_id: None },
        )
        .unwrap();
    assert_eq!(store.work(id).unwrap().year, Some(1999));
    store.reject_assertion(model_year).unwrap();
    assert_eq!(store.work(id).unwrap().year, Some(2019));
}

#[test]
fn should_keep_the_title_when_every_title_assertion_is_rejected() {
    let mut store = store();
    let id = work(&mut store, "W1", "Only title", None);
    let assertion = store
        .assert_work_field(id, Field::WorkTitle, &Value::Text("Only title".into()), Source::User.into())
        .unwrap();
    store.reject_assertion(assertion).unwrap();
    store.reject_assertion(1).unwrap();
    assert_eq!(store.work(id).unwrap().title, "Only title");
}

#[test]
fn should_clear_an_optional_field_when_its_only_value_is_rejected() {
    let mut store = store();
    let id = work(&mut store, "W1", "Title", None);
    let year =
        store.assert_work_field(id, Field::WorkYear, &Value::Integer(2001), Source::Model.into()).unwrap();
    store.reject_assertion(year).unwrap();
    assert_eq!(store.work(id).unwrap().year, None);
}

#[test]
fn should_report_not_found_when_asserting_on_a_missing_work_or_assertion() {
    let mut store = store();
    let result =
        store.assert_work_field(WorkId(42), Field::WorkYear, &Value::Integer(1), Source::User.into());
    assert!(matches!(result, Err(Error::NotFound("work"))));
    assert!(matches!(store.reject_assertion(42), Err(Error::NotFound("assertion"))));
}

// Citations

#[test]
fn should_keep_one_edge_when_a_citation_is_added_twice() {
    let mut store = store();
    let a = work(&mut store, "W1", "A", None);
    let b = work(&mut store, "W2", "B", None);
    let first = store.add_citation(a, b, Source::OpenAlex).unwrap();
    let second = store.add_citation(a, b, Source::Paper).unwrap();
    assert_eq!(first, second);
    assert_eq!(store.references(a).unwrap().len(), 1);
    assert_eq!(store.cited_by(b).unwrap()[0].id, a);
}

#[test]
fn should_refuse_when_a_work_cites_itself() {
    let mut store = store();
    let a = work(&mut store, "W1", "A", None);
    assert!(matches!(store.add_citation(a, a, Source::OpenAlex), Err(Error::SelfCitation)));
}

#[test]
fn should_record_a_role_label_on_a_citation_edge() {
    let mut store = store();
    let a = work(&mut store, "W1", "A", None);
    let b = work(&mut store, "W2", "B", None);
    let edge = store.add_citation(a, b, Source::OpenAlex).unwrap();
    store
        .assert_cites_field(edge, Field::CitesRole, &Value::Text("uses_method".into()), Source::Model.into())
        .unwrap();
    store
        .assert_cites_field(edge, Field::CitesRole, &Value::Text("extends".into()), Source::User.into())
        .unwrap();
    let citation = store.citation(edge).unwrap();
    assert_eq!((citation.citing, citation.cited), (a, b));
    assert_eq!(citation.role.as_deref(), Some("extends"));
    assert_eq!(citation.engagement, None);
}

// Query 1: citation neighbourhood

/// A → B → C → D, with E → B and a cycle C → A.
fn citation_chain(store: &mut Store) -> [WorkId; 5] {
    let ids =
        ["A", "B", "C", "D", "E"].map(|name| work(store, &format!("W{}", name.as_bytes()[0]), name, None));
    let [a, b, c, d, e] = ids;
    for (from, to) in [(a, b), (b, c), (c, d), (e, b), (c, a)] {
        store.add_citation(from, to, Source::OpenAlex).unwrap();
    }
    ids
}

#[test]
fn should_return_neighbours_by_fewest_hops_when_walking_citations_both_ways() {
    let mut store = store();
    let [a, b, c, d, e] = citation_chain(&mut store);
    let near: Vec<_> = store.citation_neighbourhood(b, 1).unwrap().iter().map(|n| (n.work, n.hops)).collect();
    assert_eq!(near, vec![(a, 1), (c, 1), (e, 1)]);
    let wider: Vec<_> =
        store.citation_neighbourhood(b, 2).unwrap().iter().map(|n| (n.work, n.hops)).collect();
    assert_eq!(wider, vec![(a, 1), (c, 1), (e, 1), (d, 2)]);
}

#[test]
fn should_terminate_and_exclude_the_start_when_citations_form_a_cycle() {
    let mut store = store();
    let [a, ..] = citation_chain(&mut store);
    let all = store.citation_neighbourhood(a, 10).unwrap();
    assert_eq!(all.len(), 4);
    assert!(all.iter().all(|n| n.work != a));
}

#[test]
fn should_return_nothing_when_the_work_is_isolated_or_unknown() {
    let mut store = store();
    let lonely = work(&mut store, "W1", "Lonely", None);
    assert!(store.citation_neighbourhood(lonely, 3).unwrap().is_empty());
    assert!(store.citation_neighbourhood(WorkId(999), 3).unwrap().is_empty());
    assert!(store.citation_neighbourhood(lonely, 0).unwrap().is_empty());
}

// Query 2: an author's works and co-authors

#[test]
fn should_list_coauthors_by_shared_works_when_filtered_by_year() {
    let mut store = store();
    let ada = person(&mut store, "A1", "Ada");
    let bo = person(&mut store, "A2", "Bo");
    let cy = person(&mut store, "A3", "Cy");
    let old = work(&mut store, "W1", "Old", Some(2010));
    let new = work(&mut store, "W2", "New", Some(2020));
    let undated = work(&mut store, "W3", "Undated", None);
    store.set_authors(old, &[ada, bo]).unwrap();
    store.set_authors(new, &[bo, ada, cy]).unwrap();
    store.set_authors(undated, &[ada, cy]).unwrap();

    let titles: Vec<_> = store.author_works(ada).unwrap().into_iter().map(|w| w.title).collect();
    assert_eq!(titles, ["Old", "New", "Undated"]);

    let all: Vec<_> =
        store.coauthors(ada, None).unwrap().into_iter().map(|c| (c.name, c.shared_works)).collect();
    assert_eq!(all, [("Bo".to_owned(), 2), ("Cy".to_owned(), 2)]);

    let recent: Vec<_> =
        store.coauthors(ada, Some(2015)).unwrap().into_iter().map(|c| (c.name, c.shared_works)).collect();
    assert_eq!(recent, [("Bo".to_owned(), 1), ("Cy".to_owned(), 1)]);
}

#[test]
fn should_keep_the_first_position_when_an_author_is_listed_twice() {
    let mut store = store();
    let ada = person(&mut store, "A1", "Ada");
    let bo = person(&mut store, "A2", "Bo");
    let paper = work(&mut store, "W1", "Paper", None);
    store.set_authors(paper, &[ada, bo, ada]).unwrap();
    let coauthors = store.coauthors(ada, None).unwrap();
    assert_eq!(coauthors.len(), 1);
    assert_eq!(coauthors[0].shared_works, 1);
    store.set_authors(paper, &[]).unwrap();
    assert!(store.author_works(ada).unwrap().is_empty());
}

#[test]
fn should_reuse_a_person_when_found_by_orcid_or_openalex_id() {
    let mut store = store();
    let first = store
        .upsert_person(&NewPerson {
            orcid: Some("https://orcid.org/0000-0001".into()),
            name: "A. Lovelace".into(),
            ..NewPerson::default()
        })
        .unwrap();
    let second = store
        .upsert_person(&NewPerson {
            openalex: Some("A7".into()),
            orcid: Some("0000-0001".into()),
            name: "Ada Lovelace".into(),
        })
        .unwrap();
    assert_eq!(first, second);
    let third = person(&mut store, "A7", "Ada");
    assert_eq!(first, third);
}

// Query 3: a venue over time

#[test]
fn should_count_works_per_year_when_some_works_lack_a_year() {
    let mut store = store();
    let journal = venue(&mut store, "S1", "Journal");
    let other = venue(&mut store, "S2", "Other");
    for (id, year, place) in [
        ("W1", Some(2019), journal),
        ("W2", Some(2019), journal),
        ("W3", Some(2021), journal),
        ("W4", None, journal),
        ("W5", Some(2019), other),
    ] {
        let new = NewWork {
            ids: WorkIds { openalex: Some(id.into()), ..WorkIds::default() },
            title: id.into(),
            year,
            venue: Some(place),
            ..NewWork::default()
        };
        store.upsert_work(&new, Source::OpenAlex).unwrap();
    }
    assert_eq!(store.venue_timeline(journal).unwrap(), [(2019, 2), (2021, 1)]);
    assert_eq!(store.venue_timeline(other).unwrap(), [(2019, 1)]);
    assert_eq!(venue(&mut store, "https://openalex.org/S1", "Renamed"), journal);
}

#[test]
fn should_replace_topics_when_set_again() {
    let mut store = store();
    let paper = work(&mut store, "W1", "Paper", None);
    let t1 = store
        .upsert_topic(&NewTopic { openalex: Some("T1".into()), name: "One".into(), ..NewTopic::default() })
        .unwrap();
    let t2 = store
        .upsert_topic(&NewTopic { openalex: Some("T2".into()), name: "Two".into(), ..NewTopic::default() })
        .unwrap();
    store.set_topics(paper, &[(t1, 0.9), (t2, 0.4)]).unwrap();
    let names: Vec<_> = store.work_topics(paper).unwrap().into_iter().map(|(_, name, _)| name).collect();
    assert_eq!(names, ["One", "Two"]);
    store.set_topics(paper, &[(t2, 0.5)]).unwrap();
    assert_eq!(store.work_topics(paper).unwrap(), [(t2, "Two".to_owned(), 0.5)]);
    assert_eq!(
        store
            .upsert_topic(&NewTopic { openalex: Some("T1".into()), name: "x".into(), ..NewTopic::default() })
            .unwrap(),
        t1
    );
}
