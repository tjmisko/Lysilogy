#![allow(clippy::many_single_char_names)]

use std::str::FromStr;

use lysilogy::model::{
    AssertionId, CitationRole, Doi, Engagement, ModelRunId, PassageId, PersonId, Source, VenueId, VenueKind,
    WorkId, WorkKind, Year,
};
use lysilogy::store::{
    CitesField, MAX_HOPS, MAX_NEIGHBOURS, NewPerson, NewTopic, NewVenue, NewWork, Provenance, Record,
    WorkField, WorkIds, WorkTopic, YearCount,
};
use lysilogy::{Error, Store};

fn store() -> Store {
    Store::open_in_memory().unwrap()
}

/// Parses an identifier the test knows to be valid.
fn id<T: FromStr<Err: std::fmt::Debug>>(text: &str) -> T {
    text.parse().unwrap()
}

fn work(store: &mut Store, openalex: &str, title: &str, year: Option<i32>) -> WorkId {
    let new = NewWork {
        ids: WorkIds { openalex: Some(id(openalex)), ..WorkIds::default() },
        title: title.into(),
        year: year.map(Year),
        ..NewWork::default()
    };
    store.upsert_work(&new, Source::OpenAlex).unwrap()
}

fn person(store: &mut Store, openalex: &str, name: &str) -> PersonId {
    store
        .upsert_person(&NewPerson { openalex: Some(id(openalex)), name: name.into(), ..NewPerson::default() })
        .unwrap()
}

fn venue(store: &mut Store, openalex: &str, name: &str) -> VenueId {
    store
        .upsert_venue(&NewVenue { openalex: Some(id(openalex)), name: name.into(), ..NewVenue::default() })
        .unwrap()
}

// Store lifecycle

#[test]
fn should_apply_migrations_once_when_a_store_is_reopened() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    let first = Store::open(&path).unwrap();
    assert_eq!(first.schema_version().unwrap(), 9);
    drop(first);
    let mut second = Store::open(&path).unwrap();
    assert_eq!(second.schema_version().unwrap(), 9);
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
    assert!(matches!(Store::open(&path), Err(Error::SchemaTooNew { found: 99, supported: 9 })));
}

// Identifiers

#[test]
fn should_match_one_work_when_identifiers_are_spelled_differently() {
    let mut store = store();
    let spelled = |openalex: &str, doi: &str, arxiv: &str| NewWork {
        ids: WorkIds { openalex: Some(id(openalex)), doi: Some(id(doi)), arxiv: Some(id(arxiv)) },
        title: "Spelled".into(),
        ..NewWork::default()
    };
    let first =
        store.upsert_work(&spelled("W2741809807", "10.1145/abc.123", "2101.00001"), Source::Paper).unwrap();
    let second = store
        .upsert_work(
            &spelled(
                "https://openalex.org/w2741809807",
                "https://doi.org/10.1145/ABC.123",
                "arXiv:2101.00001v3",
            ),
            Source::OpenAlex,
        )
        .unwrap();
    assert_eq!(first, second);
}

#[test]
fn should_merge_into_one_work_when_a_later_source_adds_another_identifier() {
    let mut store = store();
    let first = store
        .upsert_work(
            &NewWork {
                ids: WorkIds { doi: Some(id("10.1/abc")), ..WorkIds::default() },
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
                    openalex: Some(id("https://openalex.org/W9")),
                    doi: Some(id("https://doi.org/10.1/ABC")),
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
                ids: WorkIds { doi: Some(id("10.1/b")), ..WorkIds::default() },
                title: "B".into(),
                ..NewWork::default()
            },
            Source::Paper,
        )
        .unwrap();
    let both = NewWork {
        ids: WorkIds { openalex: Some(id("W1")), doi: Some(id::<Doi>("10.1/b")), arxiv: None },
        title: "Confused".into(),
        ..NewWork::default()
    };
    match store.upsert_work(&both, Source::OpenAlex) {
        Err(Error::IdConflict(x, y)) => assert_eq!((x, y), (a, b)),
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
    store.assert_work_field(id, &WorkField::Title("My title".into()), Source::User.into()).unwrap();
    work(&mut store, "W1", "OpenAlex title, again", Some(2020));
    store.assert_work_field(id, &WorkField::Title("Model title".into()), Source::Model.into()).unwrap();
    let summary = store.work(id).unwrap();
    assert_eq!(summary.title, "My title");
    assert_eq!(summary.year, Some(Year(2020)), "newest value wins within one source");
}

#[test]
fn should_fall_back_to_the_next_source_when_the_winning_value_is_rejected() {
    let mut store = store();
    let id = work(&mut store, "W1", "OpenAlex title", Some(2019));
    let publisher_year = store
        .assert_work_field(
            id,
            &WorkField::Year(Year(1999)),
            Provenance { source: Source::Publisher, run_id: None, passage_id: None },
        )
        .unwrap();
    assert_eq!(store.work(id).unwrap().year, Some(Year(1999)));
    store.reject_assertion(publisher_year).unwrap();
    assert_eq!(store.work(id).unwrap().year, Some(Year(2019)));
}

#[test]
fn should_keep_the_title_when_every_title_assertion_is_rejected() {
    let mut store = store();
    let id = work(&mut store, "W1", "Only title", None);
    let assertion =
        store.assert_work_field(id, &WorkField::Title("Only title".into()), Source::User.into()).unwrap();
    store.reject_assertion(assertion).unwrap();
    store.reject_assertion(AssertionId(1)).unwrap();
    assert_eq!(store.work(id).unwrap().title, "Only title");
}

#[test]
fn should_clear_an_optional_field_when_its_only_value_is_rejected() {
    let mut store = store();
    let id = work(&mut store, "W1", "Title", None);
    let year = store.assert_work_field(id, &WorkField::Year(Year(2001)), Source::Model.into()).unwrap();
    store.reject_assertion(year).unwrap();
    assert_eq!(store.work(id).unwrap().year, None);
}

#[test]
fn should_report_not_found_when_asserting_on_a_missing_work_or_assertion() {
    let mut store = store();
    let result = store.assert_work_field(WorkId(42), &WorkField::Year(Year(1)), Source::User.into());
    assert!(matches!(result, Err(Error::NotFound { record: Record::Work, id: 42 })));
    let label = store.assert_cites_field(
        lysilogy::model::CitesId(7),
        CitesField::Role(CitationRole::Extends),
        Source::User.into(),
    );
    assert!(matches!(label, Err(Error::NotFound { record: Record::Citation, id: 7 })));
    assert!(matches!(
        store.reject_assertion(AssertionId(42)),
        Err(Error::NotFound { record: Record::Assertion, id: 42 })
    ));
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
    assert!(matches!(store.add_citation(a, a, Source::OpenAlex), Err(Error::SelfCitation(w)) if w == a));
}

#[test]
fn should_record_a_role_label_on_a_citation_edge() {
    let mut store = store();
    let a = work(&mut store, "W1", "A", None);
    let b = work(&mut store, "W2", "B", None);
    let edge = store.add_citation(a, b, Source::OpenAlex).unwrap();
    store.assert_cites_field(edge, CitesField::Role(CitationRole::UsesMethod), Source::Model.into()).unwrap();
    store.assert_cites_field(edge, CitesField::Role(CitationRole::Extends), Source::User.into()).unwrap();
    let citation = store.citation(edge).unwrap();
    assert_eq!((citation.citing, citation.cited), (a, b));
    assert_eq!(citation.role, Some(CitationRole::Extends));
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
    let near: Vec<_> =
        store.citation_neighbourhood(b, 1, 100).unwrap().works.iter().map(|n| (n.work, n.hops)).collect();
    assert_eq!(near, vec![(a, 1), (c, 1), (e, 1)]);
    let wider: Vec<_> =
        store.citation_neighbourhood(b, 2, 100).unwrap().works.iter().map(|n| (n.work, n.hops)).collect();
    assert_eq!(wider, vec![(a, 1), (c, 1), (e, 1), (d, 2)]);
}

#[test]
fn should_terminate_and_exclude_the_start_when_citations_form_a_cycle() {
    let mut store = store();
    let [a, ..] = citation_chain(&mut store);
    let all = store.citation_neighbourhood(a, 10, 100).unwrap().works;
    assert_eq!(all.len(), 4);
    assert!(all.iter().all(|n| n.work != a));
}

#[test]
fn should_return_nothing_when_the_work_is_isolated_or_unknown() {
    let mut store = store();
    let lonely = work(&mut store, "W1", "Lonely", None);
    assert!(store.citation_neighbourhood(lonely, 3, 100).unwrap().works.is_empty());
    assert!(store.citation_neighbourhood(WorkId(999), 3, 100).unwrap().works.is_empty());
    assert!(store.citation_neighbourhood(lonely, 0, 100).unwrap().works.is_empty());
}

#[test]
fn should_stop_at_three_hops_when_more_are_asked() {
    let mut store = store();
    let chain: Vec<WorkId> = (1..=6).map(|n| work(&mut store, &format!("W{n}"), "Link", None)).collect();
    for pair in chain.windows(2) {
        store.add_citation(pair[0], pair[1], Source::OpenAlex).unwrap();
    }
    let near = store.citation_neighbourhood(chain[0], u32::MAX, u32::MAX).unwrap();
    let reached: Vec<_> = near.works.iter().map(|n| (n.work, n.hops)).collect();
    assert_eq!(reached, vec![(chain[1], 1), (chain[2], 2), (chain[3], 3)]);
    assert_eq!(MAX_HOPS, 3);
    assert!(!near.truncated);
}

#[test]
fn should_keep_the_lowest_ids_of_the_cut_hop_when_the_limit_truncates() {
    let mut store = store();
    let [a, b, c, d, e] = citation_chain(&mut store);
    let near = store.citation_neighbourhood(b, 3, 2).unwrap();
    let reached: Vec<_> = near.works.iter().map(|n| (n.work, n.hops)).collect();
    assert_eq!(reached, vec![(a, 1), (c, 1)]);
    assert!(near.truncated);
    let exact = store.citation_neighbourhood(b, 1, 3).unwrap();
    assert_eq!(exact.works.iter().map(|n| n.work).collect::<Vec<_>>(), vec![a, c, e]);
    assert!(!exact.truncated);
    let past_d = store.citation_neighbourhood(b, 3, 4).unwrap();
    assert_eq!(past_d.works.last().map(|n| (n.work, n.hops)), Some((d, 2)));
    assert!(!past_d.truncated);
}

#[test]
fn should_return_nothing_truncated_when_the_limit_is_zero() {
    let mut store = store();
    let [_, b, ..] = citation_chain(&mut store);
    let near = store.citation_neighbourhood(b, 3, 0).unwrap();
    assert!(near.works.is_empty());
    assert!(near.truncated);
}

#[test]
fn should_cap_works_at_the_store_maximum_when_the_limit_is_larger() {
    let mut store = store();
    let hub = work(&mut store, "W1", "Hub", None);
    for n in 0..=MAX_NEIGHBOURS {
        let spoke = work(&mut store, &format!("W{}", n + 2), "Spoke", None);
        store.add_citation(spoke, hub, Source::OpenAlex).unwrap();
    }
    let near = store.citation_neighbourhood(hub, 1, u32::MAX).unwrap();
    assert_eq!(near.works.len(), MAX_NEIGHBOURS as usize);
    assert!(near.truncated);
    let detail = store.neighbourhood(hub, 9, u32::MAX).unwrap();
    assert_eq!(detail.works.len(), MAX_NEIGHBOURS as usize);
    assert!(detail.truncated);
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

    let titles: Vec<_> = store.person_detail(ada, None).unwrap().works.into_iter().map(|w| w.title).collect();
    assert_eq!(titles, ["Old", "New", "Undated"]);

    let all: Vec<_> =
        store.coauthors(ada, None).unwrap().into_iter().map(|c| (c.name, c.work_count)).collect();
    assert_eq!(all, [("Bo".to_owned(), 2), ("Cy".to_owned(), 2)]);

    let recent: Vec<_> =
        store.coauthors(ada, Some(Year(2015))).unwrap().into_iter().map(|c| (c.name, c.work_count)).collect();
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
    assert_eq!(coauthors[0].work_count, 1);
    store.set_authors(paper, &[]).unwrap();
    assert!(store.person_detail(ada, None).unwrap().works.is_empty());
}

#[test]
fn should_keep_library_works_then_the_most_cited_when_a_person_has_too_many_works() {
    let (_dir, mut store, raw) = store_on_disk();
    let ada = person(&mut store, "A1", "Ada");
    let mut works = Vec::new();
    for at in 0..502_u32 {
        let new = NewWork {
            ids: WorkIds { openalex: Some(id(&format!("W{}", at + 1))), ..WorkIds::default() },
            title: format!("Cited {at}"),
            year: Some(Year(2000 + (at % 20) as i32)),
            cited_by_count: Some(at),
            ..NewWork::default()
        };
        let work = store.upsert_work(&new, Source::OpenAlex).unwrap();
        store.set_authors(work, &[ada]).unwrap();
        works.push(work);
    }
    raw.execute(
        "INSERT INTO copy (work_id, sha256, path, format, added_at) VALUES (?1, 'h', 'a.pdf', 'pdf', 'now')",
        [works[0]],
    )
    .unwrap();

    let detail = store.person_detail(ada, None).unwrap();
    assert_eq!(detail.work_total, 502);
    assert_eq!(detail.works.len(), 500);
    let kept: Vec<_> = detail.works.iter().map(|card| card.id).collect();
    assert!(kept.contains(&works[0]), "the uncited library work is kept");
    assert!(!kept.contains(&works[1]) && !kept.contains(&works[2]), "the two least cited others are cut");
    let years: Vec<_> = detail.works.iter().map(|card| card.year).collect();
    assert!(years.is_sorted(), "oldest first");
}

/// Ada wrote W1 (2010, journal), W2 and W3 (2020, journal and other) and W4 (undated, no
/// venue); Bo co-wrote W2 and W3; Cy wrote only W2.
fn people_and_venues(store: &mut Store) -> (PersonId, PersonId, PersonId, VenueId, VenueId) {
    let ada = person(store, "A1", "Ada");
    let bo = person(store, "A2", "Bo");
    let cy = person(store, "A3", "Cy");
    let journal = venue(store, "S1", "Journal");
    let other = venue(store, "S2", "Other");
    for (openalex, year, place, authors) in [
        ("W1", Some(2010), Some(journal), vec![ada]),
        ("W2", Some(2020), Some(journal), vec![ada, bo, cy]),
        ("W3", Some(2020), Some(other), vec![bo, ada]),
        ("W4", None, None, vec![ada]),
    ] {
        let new = NewWork {
            ids: WorkIds { openalex: Some(id(openalex)), ..WorkIds::default() },
            title: openalex.into(),
            year: year.map(Year),
            venue: place,
            ..NewWork::default()
        };
        let work = store.upsert_work(&new, Source::OpenAlex).unwrap();
        store.set_authors(work, &authors).unwrap();
    }
    (ada, bo, cy, journal, other)
}

#[test]
fn should_count_a_persons_works_per_year_when_some_lack_a_year() {
    let mut store = store();
    let (ada, bo, ..) = people_and_venues(&mut store);
    let years = |person| -> Vec<_> {
        store
            .author_timeline(person)
            .unwrap()
            .into_iter()
            .map(|c| (c.year.0, c.work_count, c.library_count))
            .collect()
    };
    assert_eq!(years(ada), [(2010, 1, 0), (2020, 2, 0)]);
    assert_eq!(years(bo), [(2020, 2, 0)]);
    assert!(store.author_timeline(PersonId(999)).unwrap().is_empty());
}

#[test]
fn should_rank_a_persons_venues_by_works_when_listing_where_they_publish() {
    let mut store = store();
    let (ada, bo, cy, journal, other) = people_and_venues(&mut store);
    let venues = store.author_venues(ada, 10).unwrap();
    let summary: Vec<_> = venues
        .iter()
        .map(|v| (v.venue.id, v.work_count, v.first_year.map(|y| y.0), v.last_year.map(|y| y.0)))
        .collect();
    assert_eq!(summary, [(journal, 2, Some(2010), Some(2020)), (other, 1, Some(2020), Some(2020))]);
    assert_eq!(store.author_venues(ada, 1).unwrap().len(), 1, "the limit holds");
    assert_eq!(store.author_venues(bo, 10).unwrap().len(), 2);
    assert_eq!(store.author_venues(cy, 0).unwrap().len(), 0);
}

#[test]
fn should_rank_a_venues_authors_by_works_and_name_when_listing_frequent_authors() {
    let mut store = store();
    let (ada, bo, cy, journal, other) = people_and_venues(&mut store);
    let authors: Vec<_> =
        store.venue_authors(journal, 10).unwrap().into_iter().map(|a| (a.person, a.work_count)).collect();
    assert_eq!(authors, [(ada, 2), (bo, 1), (cy, 1)], "ties go by name");
    let top: Vec<_> = store.venue_authors(other, 1).unwrap().into_iter().map(|a| a.name).collect();
    assert_eq!(top, ["Ada"], "the limit holds after ordering");
    assert!(store.venue_authors(VenueId(999), 10).unwrap().is_empty());
}

#[test]
fn should_reuse_a_person_when_found_by_orcid_or_openalex_id() {
    let mut store = store();
    let first = store
        .upsert_person(&NewPerson {
            orcid: Some(id("https://orcid.org/0000-0002-1825-0097")),
            name: "A. Lovelace".into(),
            ..NewPerson::default()
        })
        .unwrap();
    let second = store
        .upsert_person(&NewPerson {
            openalex: Some(id("A7")),
            orcid: Some(id("0000000218250097")),
            name: "Ada Lovelace".into(),
        })
        .unwrap();
    assert_eq!(first, second);
    let third = person(&mut store, "A7", "Ada");
    assert_eq!(first, third);
}

#[test]
fn should_refuse_when_a_persons_identifiers_point_at_two_different_people() {
    let mut store = store();
    let ada = person(&mut store, "A1", "Ada");
    let orcid = || Some(id("0000-0002-1825-0097"));
    let bo = store
        .upsert_person(&NewPerson { orcid: orcid(), name: "Bo".into(), ..NewPerson::default() })
        .unwrap();
    let confused = NewPerson { openalex: Some(id("A1")), orcid: orcid(), name: "Ada or Bo".into() };
    match store.upsert_person(&confused) {
        Err(Error::PersonIdConflict(x, y)) => assert_eq!((x, y), (ada, bo)),
        other => panic!("expected PersonIdConflict, got {other:?}"),
    }
    assert_eq!(person(&mut store, "A1", "Ada"), ada, "both people are left as they were");
    let bo_again = NewPerson { orcid: orcid(), name: "Bo".into(), ..NewPerson::default() };
    assert_eq!(store.upsert_person(&bo_again).unwrap(), bo);
}

// Query 3: a venue over time

#[test]
fn should_fill_in_a_venues_missing_identifier_when_found_by_the_other() {
    let mut store = store();
    let journal = venue(&mut store, "S1", "Nature");
    let by_both = NewVenue {
        openalex: Some(id("S1")),
        issn_l: Some(id("0028-0836")),
        name: "Nature".into(),
        ..NewVenue::default()
    };
    assert_eq!(store.upsert_venue(&by_both).unwrap(), journal);
    let by_issn = NewVenue { issn_l: Some(id("00280836")), name: "Nature".into(), ..NewVenue::default() };
    assert_eq!(store.upsert_venue(&by_issn).unwrap(), journal);
}

#[test]
fn should_refuse_when_a_venues_identifiers_point_at_two_different_venues() {
    let mut store = store();
    let first = venue(&mut store, "S1", "First");
    let issn = || Some(id("0028-0836"));
    let second = store
        .upsert_venue(&NewVenue { issn_l: issn(), name: "Second".into(), ..NewVenue::default() })
        .unwrap();
    let confused =
        NewVenue { openalex: Some(id("S1")), issn_l: issn(), name: "?".into(), ..NewVenue::default() };
    match store.upsert_venue(&confused) {
        Err(Error::VenueIdConflict(x, y)) => assert_eq!((x, y), (first, second)),
        other => panic!("expected VenueIdConflict, got {other:?}"),
    }
}

#[test]
fn should_count_works_per_year_when_some_works_lack_a_year() {
    let mut store = store();
    let journal = venue(&mut store, "S1", "Journal");
    let other = venue(&mut store, "S2", "Other");
    for (openalex, year, place) in [
        ("W1", Some(2019), journal),
        ("W2", Some(2019), journal),
        ("W3", Some(2021), journal),
        ("W4", None, journal),
        ("W5", Some(2019), other),
    ] {
        let new = NewWork {
            ids: WorkIds { openalex: Some(id(openalex)), ..WorkIds::default() },
            title: openalex.into(),
            year: year.map(Year),
            venue: Some(place),
            ..NewWork::default()
        };
        store.upsert_work(&new, Source::OpenAlex).unwrap();
    }
    let timeline = |venue| -> Vec<_> {
        store
            .venue_timeline(venue)
            .unwrap()
            .into_iter()
            .map(|YearCount { year, work_count, .. }| (year.0, work_count))
            .collect()
    };
    assert_eq!(timeline(journal), [(2019, 2), (2021, 1)]);
    assert_eq!(timeline(other), [(2019, 1)]);
    assert_eq!(venue(&mut store, "https://openalex.org/S1", "Renamed"), journal);
}

#[test]
fn should_replace_topics_when_set_again() {
    let mut store = store();
    let paper = work(&mut store, "W1", "Paper", None);
    let t1 = store
        .upsert_topic(&NewTopic { openalex: Some(id("T1")), name: "One".into(), ..NewTopic::default() })
        .unwrap();
    let t2 = store
        .upsert_topic(&NewTopic { openalex: Some(id("T2")), name: "Two".into(), ..NewTopic::default() })
        .unwrap();
    store.set_topics(paper, &[(t1, 0.9), (t2, 0.4)]).unwrap();
    let names: Vec<_> = store.work_topics(paper).unwrap().into_iter().map(|topic| topic.name).collect();
    assert_eq!(names, ["One", "Two"]);
    store.set_topics(paper, &[(t2, 0.5)]).unwrap();
    assert_eq!(
        store.work_topics(paper).unwrap(),
        [WorkTopic { topic: t2, name: "Two".to_owned(), score: 0.5 }]
    );
    assert_eq!(
        store
            .upsert_topic(&NewTopic { openalex: Some(id("T1")), name: "x".into(), ..NewTopic::default() })
            .unwrap(),
        t1
    );
}

// Typed fields

/// A store in a temporary file, and a raw connection to the same file for checking
/// what the store wrote and for writing rows the store has no API for yet.
fn store_on_disk() -> (tempfile::TempDir, Store, rusqlite::Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("graph.db");
    let store = Store::open(&path).unwrap();
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.pragma_update(None, "foreign_keys", true).unwrap();
    (dir, store, raw)
}

#[test]
fn should_store_each_field_with_its_sql_type_when_a_work_is_upserted() {
    let (_dir, mut store, raw) = store_on_disk();
    let journal = venue(&mut store, "S1", "Journal");
    let new = NewWork {
        ids: WorkIds { openalex: Some(id("W1")), doi: Some(id("10.1/A")), arxiv: Some(id("2101.00001v2")) },
        title: "Typed".into(),
        year: Some(Year(2020)),
        kind: Some(WorkKind::BookChapter),
        abstract_text: Some("An abstract.".into()),
        venue: Some(journal),
        cited_by_count: Some(12),
    };
    let work = store.upsert_work(&new, Source::OpenAlex).unwrap();
    let row: (String, String, String, String, String, i64, i64) = raw
        .query_row(
            "SELECT openalex_id, doi, arxiv_id, kind, typeof(year), venue_id, cited_by_count FROM work WHERE id = ?1",
            [work.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (
            "W1".into(),
            "10.1/a".into(),
            "2101.00001".into(),
            "book-chapter".into(),
            "integer".into(),
            journal.0,
            12
        )
    );
    let value_types: Vec<(String, String)> = raw
        .prepare("SELECT field, typeof(value) FROM assertion ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let expected = [
        ("title", "text"),
        ("year", "integer"),
        ("kind", "text"),
        ("abstract", "text"),
        ("venue_id", "integer"),
        ("cited_by_count", "integer"),
    ];
    assert_eq!(value_types, expected.map(|(f, t)| (f.to_owned(), t.to_owned())));
}

#[test]
fn should_record_the_run_and_passage_when_provenance_names_them() {
    let (_dir, mut store, raw) = store_on_disk();
    let a = work(&mut store, "W1", "A", None);
    let b = work(&mut store, "W2", "B", None);
    let edge = store.add_citation(a, b, Source::OpenAlex).unwrap();
    raw.execute_batch(
        "INSERT INTO copy (id, work_id, sha256, path, format, added_at) VALUES (1, 1, 'h', 'a.pdf', 'pdf', 'now');
         INSERT INTO passage (id, copy_id, page, start_word, end_word, text) VALUES (5, 1, 3, 10, 14, 'as in B');
         INSERT INTO model_run (id, provider, model, task, prompt_version, subject_kind, subject_id, started_at, status)
             VALUES (9, 'anthropic', 'opus', 'labels', '1', 'work', 1, 'now', 'succeeded');",
    )
    .unwrap();
    let provenance =
        Provenance { source: Source::Model, run_id: Some(ModelRunId(9)), passage_id: Some(PassageId(5)) };
    let assertion =
        store.assert_cites_field(edge, CitesField::Engagement(Engagement::Substantive), provenance).unwrap();
    let stored: (String, i64, i64, String) = raw
        .query_row(
            "SELECT source, run_id, passage_id, status FROM assertion WHERE id = ?1",
            [assertion.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(stored, ("model".into(), 9, 5, "proposed".into()));
    assert_eq!(store.citation(edge).unwrap().engagement, Some(Engagement::Substantive));

    store.reject_assertion(assertion).unwrap();
    assert_eq!(store.citation(edge).unwrap().engagement, None);

    let missing_run = Provenance { run_id: Some(ModelRunId(404)), ..provenance };
    let result = store.assert_cites_field(edge, CitesField::Role(CitationRole::Background), missing_run);
    assert!(matches!(result, Err(Error::Sql(_))), "a run that does not exist is refused");
    assert_eq!(store.citation(edge).unwrap().role, None, "nothing is written when refused");
}

#[test]
fn should_report_the_field_when_a_rejected_assertion_names_an_unknown_one() {
    let (_dir, mut store, raw) = store_on_disk();
    work(&mut store, "W1", "A", None);
    raw.execute(
        "INSERT INTO assertion (id, subject_kind, subject_id, field, value, source, created_at) \
         VALUES (77, 'work', 1, 'colour', 'blue', 'user', 'now')",
        [],
    )
    .unwrap();
    match store.reject_assertion(AssertionId(77)) {
        Err(Error::UnknownField { assertion: AssertionId(77), field, .. }) => assert_eq!(field, "colour"),
        other => panic!("expected UnknownField, got {other:?}"),
    }
    let status: String =
        raw.query_row("SELECT status FROM assertion WHERE id = 77", [], |row| row.get(0)).unwrap();
    assert_eq!(status, "proposed", "the rejection is rolled back");
}

#[test]
fn should_refuse_a_label_when_raw_sql_writes_text_outside_the_vocabulary() {
    let (_dir, mut store, raw) = store_on_disk();
    let a = work(&mut store, "W1", "A", None);
    let b = work(&mut store, "W2", "B", None);
    let edge = store.add_citation(a, b, Source::OpenAlex).unwrap();
    let refused = raw.execute("UPDATE cites SET role = 'cites_warmly' WHERE id = ?1", [edge.0]);
    assert!(refused.is_err(), "the schema refuses a role outside the vocabulary");
    assert_eq!(store.citation(edge).unwrap().role, None);
}

fn assertion_count(raw: &rusqlite::Connection) -> i64 {
    raw.query_row("SELECT COUNT(*) FROM assertion", [], |row| row.get(0)).unwrap()
}

#[test]
fn should_record_nothing_new_when_the_same_source_repeats_a_value() {
    let (_dir, mut store, raw) = store_on_disk();
    let id = work(&mut store, "W1", "Title", Some(2019));
    let recorded = assertion_count(&raw);
    assert_eq!(work(&mut store, "W1", "Title", Some(2019)), id);
    assert_eq!(assertion_count(&raw), recorded, "re-ingesting the same values adds no assertions");

    let first = store.assert_work_field(id, &WorkField::Year(Year(2020)), Source::User.into()).unwrap();
    let again = store.assert_work_field(id, &WorkField::Year(Year(2020)), Source::User.into()).unwrap();
    assert_eq!(first, again);
    let other_passage = Provenance { passage_id: Some(PassageId(1)), ..Source::User.into() };
    raw.execute_batch(
        "INSERT INTO copy (id, work_id, sha256, path, format, added_at) VALUES (1, 1, 'h', 'a.pdf', 'pdf', 'now');
         INSERT INTO passage (id, copy_id, page, start_word, end_word, text) VALUES (1, 1, 1, 0, 0, 'x');",
    )
    .unwrap();
    let supported = store.assert_work_field(id, &WorkField::Year(Year(2020)), other_passage).unwrap();
    assert_ne!(supported, first, "new support is a new assertion");
}

#[test]
fn should_keep_a_value_rejected_when_its_source_asserts_it_again() {
    let mut store = store();
    let id = work(&mut store, "W1", "Title", Some(1899));
    let year = store.assert_work_field(id, &WorkField::Year(Year(1899)), Source::OpenAlex.into()).unwrap();
    store.reject_assertion(year).unwrap();
    assert_eq!(store.work(id).unwrap().year, None);
    work(&mut store, "W1", "Title", Some(1899));
    assert_eq!(store.work(id).unwrap().year, None, "re-ingest does not revive a rejected value");
    work(&mut store, "W1", "Title", Some(1999));
    assert_eq!(store.work(id).unwrap().year, Some(Year(1999)), "a different value is a new assertion");
}

#[test]
fn should_add_an_assertion_when_a_source_returns_to_an_earlier_value() {
    let (_dir, mut store, raw) = store_on_disk();
    let id = work(&mut store, "W1", "Title", Some(2019));
    work(&mut store, "W1", "Title", Some(2020));
    work(&mut store, "W1", "Title", Some(2019));
    assert_eq!(store.work(id).unwrap().year, Some(Year(2019)), "the newest value wins");
    let years: i64 =
        raw.query_row("SELECT COUNT(*) FROM assertion WHERE field = 'year'", [], |row| row.get(0)).unwrap();
    assert_eq!(years, 3);
}

#[test]
fn should_fill_a_venues_missing_kind_and_publisher_but_keep_stored_ones_when_seen_again() {
    let mut store = store();
    let bare = NewVenue { openalex: Some(id("S1")), name: "NeurIPS".into(), ..NewVenue::default() };
    let venue = store.upsert_venue(&bare).unwrap();
    let rows = store.rows_written().unwrap();
    assert_eq!(store.upsert_venue(&bare).unwrap(), venue);
    assert_eq!(store.rows_written().unwrap(), rows, "nothing new writes nothing");
    let described = NewVenue {
        kind: Some(VenueKind::Conference),
        publisher: Some("NeurIPS Foundation".into()),
        ..bare.clone()
    };
    store.upsert_venue(&described).unwrap();
    let other = NewVenue { kind: Some(VenueKind::Journal), publisher: Some("Other".into()), ..bare };
    store.upsert_venue(&other).unwrap();
    let stored = store.venue(venue).unwrap();
    assert_eq!(stored.kind, Some(VenueKind::Conference));
    assert_eq!(stored.publisher.as_deref(), Some("NeurIPS Foundation"));
}
