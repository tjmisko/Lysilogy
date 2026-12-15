//! The HTTP API end to end: each request goes through the router against an in-memory
//! store, a temporary library, notes directory and frontend.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use lysilogy::Store;
use lysilogy::api::{self, Config, Db};
use lysilogy::config::Models;
use lysilogy::fields::ModelAlias;
use lysilogy::model::{
    ContentHash, CopyFormat, CopyId, Identification, LibraryPath, ModelRunId, PageNumber, PersonId,
    ProviderKind, Rect, Source, Task, Usd, VenueId, WorkId, Year,
};
use lysilogy::store::{
    FileStamp, ModelField, NewCopy, NewOutline, NewPerson, NewRun, NewTopic, NewUnit, NewVenue, NewWork,
    PageSpan, PageText, PdfInfo, PromptVersion, RunEnd, RunWrites, WorkIds,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const PDF_BYTES: usize = 1000;

struct Fixture {
    app: Router,
    _library: TempDir,
    notes: TempDir,
    _web: TempDir,
    _outside: TempDir,
    attention: WorkId,
    older: WorkId,
    citing: WorkId,
    ada: PersonId,
    bob: PersonId,
    journal: VenueId,
    copy: CopyId,
    lone: CopyId,
    escaping: CopyId,
}

fn page(number: u32, text: &str) -> PageText {
    let mut boxes = Vec::new();
    for (line, words) in (0u16..).zip(text.lines()) {
        for (at, _) in (0u16..).zip(words.split_whitespace()) {
            let (x, y) = (10.0 + 40.0 * f32::from(at), 100.0 + 20.0 * f32::from(line));
            boxes.push(Rect { x_min: x, y_min: y, x_max: x + 30.0, y_max: y + 10.0 });
        }
    }
    PageText {
        number: PageNumber::new(number).unwrap(),
        width: 612.0,
        height: 792.0,
        text: text.into(),
        boxes,
    }
}

fn work(store: &mut Store, openalex: &str, title: &str, year: i32, venue: Option<VenueId>) -> WorkId {
    let new = NewWork {
        ids: WorkIds { openalex: Some(openalex.parse().unwrap()), ..WorkIds::default() },
        title: title.into(),
        year: Some(Year(year)),
        venue,
        abstract_text: Some(format!("About {title}.")),
        cited_by_count: Some(7),
        ..NewWork::default()
    };
    store.upsert_work(&new, Source::OpenAlex).unwrap()
}

fn person(store: &mut Store, openalex: &str, name: &str) -> PersonId {
    let new =
        NewPerson { openalex: Some(openalex.parse().unwrap()), name: name.into(), ..NewPerson::default() };
    store.upsert_person(&new).unwrap()
}

fn add_copy(store: &mut Store, byte: u8, path: &str) -> CopyId {
    let new = NewCopy {
        hash: ContentHash::from_digest([byte; 32]),
        path: path.parse().unwrap(),
        format: CopyFormat::Pdf,
        stamp: FileStamp { size: PDF_BYTES as u64, modified_ns: 1 },
    };
    store.record_copy(&new, |_| false).unwrap().0
}

fn fixture() -> Fixture {
    let mut store = Store::open_in_memory().unwrap();
    let journal = store
        .upsert_venue(&NewVenue {
            openalex: Some("S1".parse().unwrap()),
            name: "Journal of Tests".into(),
            ..NewVenue::default()
        })
        .unwrap();
    let ada = person(&mut store, "A1", "Ada Lovelace");
    let bob = person(&mut store, "A2", "Bob Babbage");
    let cy = person(&mut store, "A3", "Cy Clone");
    let attention = work(&mut store, "W1", "Attention Is All You Need", 2017, Some(journal));
    let older = work(&mut store, "W2", "An Older Work", 2010, Some(journal));
    let citing = work(&mut store, "W3", "A Citing Work", 2020, None);
    work(&mut store, "W4", "100% Pure_Title", 2001, None);
    store.set_authors(attention, &[ada, bob]).unwrap();
    store.set_authors(older, &[bob, cy]).unwrap();
    store.set_authors(citing, &[cy]).unwrap();
    store.add_citation(attention, older, Source::OpenAlex).unwrap();
    store.add_citation(citing, attention, Source::OpenAlex).unwrap();
    let topic = store
        .upsert_topic(&NewTopic {
            openalex: Some("T1".parse().unwrap()),
            name: "Machine learning".into(),
            ..NewTopic::default()
        })
        .unwrap();
    store.set_topics(attention, &[(topic, 0.9)]).unwrap();

    let copy = add_copy(&mut store, 1, "Ada - Attention.pdf");
    let pages = [page(1, "Hello world\nsecond line"), page(2, "Page two words here")];
    store.save_extraction(copy, 1, &PdfInfo { page_count: 2, ..PdfInfo::default() }, &pages).unwrap();
    store.set_identification(copy, Identification::Doi, Some(attention)).unwrap();
    let lone = add_copy(&mut store, 2, "Fetched/Unknown Report.pdf");
    store.set_identification(lone, Identification::Unidentified, None).unwrap();
    let escaping = add_copy(&mut store, 3, "Escaping.pdf");

    let library = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let bytes: Vec<u8> = (0..PDF_BYTES).map(|at| (at % 251) as u8).collect();
    std::fs::write(library.path().join("Ada - Attention.pdf"), bytes).unwrap();
    std::fs::write(outside.path().join("secret.pdf"), b"secret").unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.pdf"), library.path().join("Escaping.pdf"))
        .unwrap();
    let notes = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::create_dir(web.path().join("assets")).unwrap();
    std::fs::write(web.path().join("index.html"), "<!doctype html><title>Lysilogy</title>").unwrap();
    std::fs::write(web.path().join("assets/app-1.js"), "console.log(1)").unwrap();
    let config = Config {
        library: library.path().to_owned(),
        notes: notes.path().join("Notes"),
        vimrc: notes.path().join(".vimrc"),
        web: Some(web.path().to_owned()),
        models: Models::default(),
        field_runs: None,
    };
    let app = api::router(Db::single(store), config);
    Fixture {
        app,
        _library: library,
        notes,
        _web: web,
        _outside: outside,
        attention,
        older,
        citing,
        ada,
        bob,
        journal,
        copy,
        lone,
        escaping,
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| panic!("{error}: {:?}", self.body))
    }
}

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Reply { status, headers, body }
}

async fn get(app: &Router, uri: &str) -> Reply {
    send(app, Request::get(uri).body(Body::empty()).unwrap()).await
}

async fn with_json(app: &Router, method: Method, uri: &str, body: &Value) -> Reply {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    send(app, request).await
}

async fn delete(app: &Router, uri: &str) -> Reply {
    send(app, Request::delete(uri).body(Body::empty()).unwrap()).await
}

fn assert_error(reply: &Reply, status: StatusCode, code: &str) {
    assert_eq!(reply.status, status, "{:?}", reply.body);
    assert_eq!(reply.headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(reply.json()["error"], code, "{:?}", reply.body);
}

// Library and search

#[tokio::test]
async fn should_list_works_and_unidentified_files_when_reading_the_library() {
    let f = fixture();
    let library = get(&f.app, "/api/library").await.json();
    assert_eq!(library["total"], 3);
    let titles: Vec<&str> =
        library["items"].as_array().unwrap().iter().map(|e| e["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Attention Is All You Need", "Escaping", "Unknown Report"]);
    let first = &library["items"][0];
    assert_eq!(first["work"]["authors"][0]["name"], "Ada Lovelace");
    assert_eq!(first["work"]["venue"]["name"], "Journal of Tests");
    assert_eq!(first["work"]["in_library"], true);
    assert_eq!(first["copies"][0]["path"], "Ada - Attention.pdf");
    assert_eq!(first["copies"][0]["identified_by"], "doi");
    assert!(library["items"][2]["work"].is_null());
}

#[tokio::test]
async fn should_match_titles_authors_and_paths_when_searching_the_library() {
    let f = fixture();
    let search = |q: &'static str| {
        let app = f.app.clone();
        async move { get(&app, &format!("/api/library?q={q}")).await.json() }
    };
    assert_eq!(search("babbage").await["items"][0]["work"]["id"], f.attention.0);
    assert_eq!(search("attention%20ada").await["total"], 1, "every term must match");
    assert_eq!(search("fetched").await["items"][0]["copies"][0]["id"], f.lone.0);
    assert_eq!(search("nothing-like-this").await["total"], 0);
}

#[tokio::test]
async fn should_return_the_asked_window_and_whole_total_when_paging() {
    let f = fixture();
    let page = get(&f.app, "/api/library?offset=1&limit=1").await.json();
    assert_eq!((page["total"].as_u64(), page["offset"].as_u64()), (Some(3), Some(1)));
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["title"], "Escaping");
    let beyond = get(&f.app, "/api/library?offset=50").await.json();
    assert_eq!(beyond["total"], 3);
    assert!(beyond["items"].as_array().unwrap().is_empty());
    assert_error(&get(&f.app, "/api/library?limit=-1").await, StatusCode::BAD_REQUEST, "invalid_query");
    assert_error(&get(&f.app, "/api/library?colour=red").await, StatusCode::BAD_REQUEST, "invalid_query");
}

#[tokio::test]
async fn should_list_every_work_when_a_works_query_has_no_letter_or_digit() {
    let f = fixture();
    let hits = get(&f.app, "/api/works?q=pure_").await.json();
    assert_eq!(hits["total"], 1);
    assert_eq!(hits["items"][0]["title"], "100% Pure_Title");
    assert_eq!(
        get(&f.app, "/api/works?q=journ%20babb").await.json()["total"],
        2,
        "venue and author prefixes"
    );
    for q in ["_", "%25", "%22%20*%20-", "%28%29"] {
        assert_eq!(get(&f.app, &format!("/api/works?q={q}")).await.json()["total"], 4, "{q}");
    }
    let all = get(&f.app, "/api/works").await.json();
    assert_eq!(all["total"], 4);
    assert_eq!(all["items"][0]["id"], f.attention.0, "library works come first");
}

// Works, people, venues and the graph

#[tokio::test]
async fn should_describe_a_work_without_model_fields_when_reading_its_detail() {
    let f = fixture();
    let detail = get(&f.app, &format!("/api/works/{}", f.attention.0)).await.json();
    assert_eq!(detail["title"], "Attention Is All You Need");
    assert_eq!(detail["ids"]["openalex"], "W1");
    assert_eq!(detail["abstract"], "About Attention Is All You Need.");
    assert_eq!(detail["year"], 2017);
    let authors: Vec<&str> =
        detail["authors"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap()).collect();
    assert_eq!(authors, ["Ada Lovelace", "Bob Babbage"]);
    assert_eq!(detail["topics"][0]["name"], "Machine learning");
    assert_eq!(detail["copies"][0]["id"], f.copy.0);
    assert_eq!(
        (detail["references_in_graph"].as_u64(), detail["cited_by_in_graph"].as_u64()),
        (Some(1), Some(1))
    );
    for model_field in ["thesis", "outline", "glossary", "summary", "glance"] {
        assert!(detail.get(model_field).is_none(), "{model_field} is not faked");
    }
}

#[tokio::test]
async fn should_answer_json_errors_when_a_work_is_unknown_or_its_id_malformed() {
    let f = fixture();
    assert_error(&get(&f.app, "/api/works/999").await, StatusCode::NOT_FOUND, "work_not_found");
    assert_error(&get(&f.app, "/api/works/W1").await, StatusCode::BAD_REQUEST, "invalid_path");
    assert_error(&get(&f.app, "/api/copies/1.5").await, StatusCode::BAD_REQUEST, "invalid_path");
    assert_error(&get(&f.app, "/api/no-such-route").await, StatusCode::NOT_FOUND, "no_route");
}

#[tokio::test]
async fn should_follow_citations_both_ways_when_reading_references_and_citing_works() {
    let f = fixture();
    let references = get(&f.app, &format!("/api/works/{}/references", f.attention.0)).await.json();
    assert_eq!(references["items"][0]["id"], f.older.0);
    let cited_by = get(&f.app, &format!("/api/works/{}/cited-by", f.attention.0)).await.json();
    assert_eq!(cited_by["items"][0]["id"], f.citing.0);
    assert_eq!(cited_by["total"], 1);
    assert_error(&get(&f.app, "/api/works/999/references").await, StatusCode::NOT_FOUND, "work_not_found");
}

#[tokio::test]
async fn should_return_nearby_works_and_their_edges_when_reading_a_neighbourhood() {
    let f = fixture();
    let near = get(&f.app, &format!("/api/works/{}/neighbourhood?hops=2", f.older.0)).await.json();
    let works: Vec<(i64, i64)> = near["works"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| (w["id"].as_i64().unwrap(), w["hops"].as_i64().unwrap()))
        .collect();
    assert_eq!(works, [(f.attention.0, 1), (f.citing.0, 2)]);
    assert_eq!(near["edges"], json!([[f.attention.0, f.older.0], [f.citing.0, f.attention.0]]));
    assert_eq!(near["truncated"], false);
    let capped = get(&f.app, &format!("/api/works/{}/neighbourhood?hops=2&limit=1", f.older.0)).await.json();
    assert_eq!(capped["truncated"], true);
    assert_eq!(capped["works"].as_array().unwrap().len(), 1);
    for hops in ["0", "4"] {
        let reply = get(&f.app, &format!("/api/works/{}/neighbourhood?hops={hops}", f.older.0)).await;
        assert_error(&reply, StatusCode::BAD_REQUEST, "invalid_query");
    }
}

#[tokio::test]
async fn should_list_works_coauthors_and_venues_when_reading_a_person() {
    let f = fixture();
    let bob = get(&f.app, &format!("/api/people/{}", f.bob.0)).await.json();
    assert_eq!(bob["person"]["name"], "Bob Babbage");
    let works: Vec<i64> =
        bob["works"].as_array().unwrap().iter().map(|w| w["id"].as_i64().unwrap()).collect();
    assert_eq!(works, [f.older.0, f.attention.0], "oldest first");
    assert_eq!(bob["work_total"], 2);
    assert_eq!(
        bob["timeline"],
        json!([{"year": 2010, "work_count": 1, "library_count": 0}, {"year": 2017, "work_count": 1, "library_count": 1}])
    );
    assert_eq!(bob["coauthors"].as_array().unwrap().len(), 2);
    assert_eq!(bob["coauthor_total"], 2);
    assert_eq!(
        bob["venues"],
        json!([{
            "venue": {"id": f.journal.0, "name": "Journal of Tests", "kind": null},
            "work_count": 2, "first_year": 2010, "last_year": 2017,
        }])
    );
    let recent = get(&f.app, &format!("/api/people/{}?since=2015", f.bob.0)).await.json();
    assert_eq!(recent["coauthors"], json!([{"person": f.ada.0, "name": "Ada Lovelace", "work_count": 1}]));
    assert_eq!(recent["works"].as_array().unwrap().len(), 2, "since filters only co-authors");
    let future = get(&f.app, &format!("/api/people/{}?since=3000", f.bob.0)).await.json();
    assert_eq!(future["coauthors"], json!([]));
    assert_eq!(future["coauthor_total"], 0);
    assert_error(&get(&f.app, "/api/people/999").await, StatusCode::NOT_FOUND, "person_not_found");
    for uri in
        ["/api/people/1?since=soon", "/api/people/1?since=", "/api/people/1?year=2010", "/api/people/x"]
    {
        assert_error(
            &get(&f.app, uri).await,
            StatusCode::BAD_REQUEST,
            if uri.ends_with('x') { "invalid_path" } else { "invalid_query" },
        );
    }
}

#[tokio::test]
async fn should_cap_coauthors_and_report_the_total_when_a_person_has_too_many() {
    let mut store = Store::open_in_memory().unwrap();
    let ada = person(&mut store, "A1", "Ada");
    let mut authors = vec![ada];
    for at in 0..120 {
        authors.push(person(&mut store, &format!("A{}", at + 10), &format!("Author {at:03}")));
    }
    let paper = work(&mut store, "W1", "Big collaboration", 2020, None);
    store.set_authors(paper, &authors).unwrap();
    let app = api::router(
        Db::single(store),
        Config {
            library: std::env::temp_dir(),
            notes: std::env::temp_dir(),
            vimrc: std::env::temp_dir().join(".vimrc"),
            web: None,
            models: Models::default(),
            field_runs: None,
        },
    );
    let detail = get(&app, &format!("/api/people/{}", ada.0)).await.json();
    assert_eq!(detail["coauthor_total"], 120);
    assert_eq!(detail["coauthors"].as_array().unwrap().len(), 100);
    assert_eq!(detail["coauthors"][0]["name"], "Author 000", "ties go by name");
}

#[tokio::test]
async fn should_count_works_per_year_when_reading_a_venue_over_time() {
    let f = fixture();
    let venue = get(&f.app, &format!("/api/venues/{}", f.journal.0)).await.json();
    assert_eq!(
        venue["timeline"],
        json!([{"year": 2010, "work_count": 1, "library_count": 0}, {"year": 2017, "work_count": 1, "library_count": 1}])
    );
    assert_eq!(venue["works"]["items"][0]["id"], f.attention.0, "newest first");
    let library: Vec<i64> =
        venue["library_works"].as_array().unwrap().iter().map(|w| w["id"].as_i64().unwrap()).collect();
    assert_eq!(library, [f.attention.0]);
    let authors: Vec<(i64, i64)> = venue["authors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["person"].as_i64().unwrap(), a["work_count"].as_i64().unwrap()))
        .collect();
    assert_eq!(authors[0], (f.bob.0, 2), "the most works first");
    assert_eq!(authors.len(), 3);
    let year = get(&f.app, &format!("/api/venues/{}?year=2010", f.journal.0)).await.json();
    assert_eq!(year["works"]["total"], 1);
    assert_eq!(year["works"]["items"][0]["id"], f.older.0);
    assert_eq!(year["library_works"].as_array().unwrap().len(), 1, "the year filters only the window");
    let empty = get(&f.app, &format!("/api/venues/{}?year=1900", f.journal.0)).await.json();
    assert_eq!(empty["works"], json!({"total": 0, "offset": 0, "items": []}));
    assert_error(&get(&f.app, "/api/venues/999").await, StatusCode::NOT_FOUND, "venue_not_found");
    assert_error(&get(&f.app, "/api/venues/1?year=recent").await, StatusCode::BAD_REQUEST, "invalid_query");
    assert_error(&get(&f.app, "/api/venues/1?limit=-1").await, StatusCode::BAD_REQUEST, "invalid_query");
}

// Files

#[tokio::test]
async fn should_serve_the_whole_file_with_range_support_advertised() {
    let f = fixture();
    let reply = get(&f.app, &format!("/api/copies/{}/file", f.copy.0)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body.len(), PDF_BYTES);
    assert_eq!(reply.headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(reply.headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(reply.headers[header::CONTENT_LENGTH], PDF_BYTES.to_string());
    assert_eq!(reply.headers[header::ETAG], format!("\"{}\"", "01".repeat(32)));
}

#[tokio::test]
async fn should_serve_one_range_with_206_when_pdfjs_asks_for_bytes() {
    let f = fixture();
    let uri = format!("/api/copies/{}/file", f.copy.0);
    let request = Request::get(&uri).header(header::RANGE, "bytes=10-19").body(Body::empty()).unwrap();
    let reply = send(&f.app, request).await;
    assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(reply.headers[header::CONTENT_RANGE], "bytes 10-19/1000");
    assert_eq!(reply.headers[header::CONTENT_LENGTH], "10");
    assert_eq!(reply.body.as_ref(), (10..20).map(|at| at as u8).collect::<Vec<_>>());
    let request = Request::get(&uri).header(header::RANGE, "bytes=-5").body(Body::empty()).unwrap();
    let tail = send(&f.app, request).await;
    assert_eq!(tail.headers[header::CONTENT_RANGE], "bytes 995-999/1000");
    assert_eq!(tail.body.len(), 5);
}

#[tokio::test]
async fn should_answer_416_when_the_range_starts_past_the_end() {
    let f = fixture();
    let uri = format!("/api/copies/{}/file", f.copy.0);
    let request = Request::get(&uri).header(header::RANGE, "bytes=1000-").body(Body::empty()).unwrap();
    let reply = send(&f.app, request).await;
    assert_error(&reply, StatusCode::RANGE_NOT_SATISFIABLE, "range_not_satisfiable");
    assert_eq!(reply.headers[header::CONTENT_RANGE], "bytes */1000");
}

#[tokio::test]
async fn should_send_the_whole_file_when_if_range_names_another_version() {
    let f = fixture();
    let uri = format!("/api/copies/{}/file", f.copy.0);
    let stale = Request::get(&uri)
        .header(header::RANGE, "bytes=0-9")
        .header(header::IF_RANGE, "\"something-else\"")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, stale).await.status, StatusCode::OK);
    let current = Request::get(&uri)
        .header(header::RANGE, "bytes=0-9")
        .header(header::IF_RANGE, format!("\"{}\"", "01".repeat(32)))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&f.app, current).await.status, StatusCode::PARTIAL_CONTENT);
}

#[tokio::test]
async fn should_refuse_files_that_are_missing_or_resolve_outside_the_library() {
    let f = fixture();
    assert_error(
        &get(&f.app, &format!("/api/copies/{}/file", f.lone.0)).await,
        StatusCode::NOT_FOUND,
        "file_missing",
    );
    let escaping = get(&f.app, &format!("/api/copies/{}/file", f.escaping.0)).await;
    assert_error(&escaping, StatusCode::FORBIDDEN, "outside_library");
    assert!(!escaping.body.windows(6).any(|window| window == b"secret"));
    assert_error(&get(&f.app, "/api/copies/999/file").await, StatusCode::NOT_FOUND, "copy_not_found");
}

// Pages and highlights

#[tokio::test]
async fn should_give_each_page_its_words_and_boxes_when_reading_pages() {
    let f = fixture();
    let pages = get(&f.app, &format!("/api/copies/{}/pages?first=1&last=5", f.copy.0)).await.json();
    let pages = pages.as_array().unwrap();
    assert_eq!(pages.len(), 2, "pages past the end are left out");
    assert_eq!(pages[0]["first_word"], 0);
    assert_eq!(pages[1]["first_word"], 4);
    assert_eq!(pages[1]["text"], "Page two words here");
    assert_eq!(pages[0]["boxes"][1], json!([50.0, 100.0, 80.0, 110.0]));
    for query in ["first=2&last=1", "first=0", "first=1&last=101"] {
        let reply = get(&f.app, &format!("/api/copies/{}/pages?{query}", f.copy.0)).await;
        assert_error(&reply, StatusCode::BAD_REQUEST, "invalid_query");
    }
    let text = get(&f.app, &format!("/api/copies/{}/text", f.copy.0)).await;
    assert_eq!(text.body.as_ref(), b"[page 1]\nHello world\nsecond line\n\n[page 2]\nPage two words here");
}

#[tokio::test]
async fn should_anchor_a_highlight_to_a_passage_when_its_words_share_a_page() {
    let f = fixture();
    let uri = format!("/api/copies/{}/highlights", f.copy.0);
    let created = with_json(
        &f.app,
        Method::POST,
        &uri,
        &json!({"start_word": 1, "end_word": 2, "kind": "thesis", "note": "key"}),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let highlight = created.json();
    assert_eq!(highlight["passage"]["text"], "world\nsecond");
    assert_eq!(highlight["passage"]["page"], 1);
    assert_eq!(
        highlight["passage"]["rects"],
        json!([[50.0, 100.0, 80.0, 110.0], [10.0, 120.0, 40.0, 130.0]])
    );
    assert_eq!((highlight["kind"].as_str(), highlight["origin"].as_str()), (Some("thesis"), Some("user")));
    let listed = get(&f.app, &uri).await.json();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let id = highlight["id"].as_i64().unwrap();
    assert_eq!(delete(&f.app, &format!("/api/highlights/{id}")).await.status, StatusCode::NO_CONTENT);
    assert_error(
        &delete(&f.app, &format!("/api/highlights/{id}")).await,
        StatusCode::NOT_FOUND,
        "highlight_not_found",
    );
    assert!(get(&f.app, &uri).await.json().as_array().unwrap().is_empty());
}

#[tokio::test]
async fn should_refuse_a_highlight_when_its_words_cross_pages_or_run_backwards() {
    let f = fixture();
    let uri = format!("/api/copies/{}/highlights", f.copy.0);
    for (start, end) in [(3, 4), (2, 1), (7, 99), (500, 500)] {
        let reply =
            with_json(&f.app, Method::POST, &uri, &json!({"start_word": start, "end_word": end})).await;
        assert_error(&reply, StatusCode::UNPROCESSABLE_ENTITY, "passage_outside_page");
    }
    for body in [
        json!({"start_word": 0, "end_word": 0, "kind": "shout"}),
        json!({"start_word": -1, "end_word": 0}),
        json!({}),
    ] {
        assert_error(
            &with_json(&f.app, Method::POST, &uri, &body).await,
            StatusCode::BAD_REQUEST,
            "invalid_body",
        );
    }
    let unknown = with_json(
        &f.app,
        Method::POST,
        "/api/copies/999/highlights",
        &json!({"start_word": 0, "end_word": 0}),
    )
    .await;
    assert_error(&unknown, StatusCode::NOT_FOUND, "copy_not_found");
}

// Notes

#[tokio::test]
async fn should_create_the_note_once_from_the_template_when_opened() {
    let f = fixture();
    let uri = format!("/api/copies/{}/note", f.copy.0);
    let empty = get(&f.app, &uri).await.json();
    assert_eq!((empty["text"].as_str(), empty["revision"].is_null()), (Some(""), true));
    assert_eq!(empty["filename"], "Ada - Attention.md");
    assert!(!f.notes.path().join("Notes").exists(), "reading creates nothing");
    let opened = with_json(
        &f.app,
        Method::POST,
        &format!("{uri}/open"),
        &json!({"created_at": "2026-09-09T23:34:00-07:00"}),
    )
    .await;
    let opened = opened.json();
    let text = opened["text"].as_str().unwrap();
    assert!(text.starts_with("---\ndate: 2026-09-09\ntime: 23:34\ntags:\n  - paper\n---"), "{text}");
    assert!(text.contains("[Ada - Attention](<file:///"), "{text}");
    assert!(text.contains("Ada%20-%20Attention.pdf>)"), "{text}");
    let again = with_json(&f.app, Method::POST, &format!("{uri}/open"), &json!({})).await.json();
    assert_eq!(again, opened);
    let invalid =
        with_json(&f.app, Method::POST, &format!("{uri}/open"), &json!({"created_at": "noon"})).await;
    assert_error(&invalid, StatusCode::BAD_REQUEST, "invalid_body");
}

#[tokio::test]
async fn should_conflict_when_the_note_changed_outside_the_editor() {
    let f = fixture();
    let uri = format!("/api/copies/{}/note", f.copy.0);
    let saved =
        with_json(&f.app, Method::PUT, &uri, &json!({"text": "# Mine\n", "revision": null})).await.json();
    let file = f.notes.path().join("Notes/Ada - Attention.md");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "# Mine\n");
    std::fs::write(&file, "An outside edit").unwrap();
    let stale =
        with_json(&f.app, Method::PUT, &uri, &json!({"text": "Stale", "revision": saved["revision"]})).await;
    assert_error(&stale, StatusCode::CONFLICT, "notes_conflict");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "An outside edit");
    let bad_revision = with_json(&f.app, Method::PUT, &uri, &json!({"text": "x", "revision": "abc"})).await;
    assert_error(&bad_revision, StatusCode::BAD_REQUEST, "invalid_body");
}

/// A router over `store` with its own library and notes directories.
fn notes_app(store: Store) -> (Router, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        library: dir.path().join("library"),
        notes: dir.path().join("Notes"),
        vimrc: dir.path().join(".vimrc"),
        web: None,
        models: Models::default(),
        field_runs: None,
    };
    (api::router(Db::single(store), config), dir)
}

fn titled_work(store: &mut Store, title: &str) -> WorkId {
    store.upsert_work(&NewWork { title: title.into(), ..NewWork::default() }, Source::User).unwrap()
}

#[tokio::test]
async fn should_keep_a_works_note_when_its_file_moves() {
    let mut store = Store::open_in_memory().unwrap();
    let work = titled_work(&mut store, "T");
    let copy = add_copy(&mut store, 1, "Old Name.pdf");
    store.set_identification(copy, Identification::Doi, Some(work)).unwrap();
    // The first save records the note for the work; then ingest sees the file renamed.
    store.claim_copy_note(copy).unwrap();
    let moved = NewCopy {
        hash: ContentHash::from_digest([1; 32]),
        path: "New Name.pdf".parse::<LibraryPath>().unwrap(),
        format: CopyFormat::Pdf,
        stamp: FileStamp { size: PDF_BYTES as u64, modified_ns: 2 },
    };
    assert_eq!(store.record_copy(&moved, |_| false).unwrap().0, copy);
    let (app, _dir) = notes_app(store);
    let note = get(&app, &format!("/api/copies/{}/note", copy.0)).await.json();
    assert_eq!(note["filename"], "Old Name.md");
}

#[tokio::test]
async fn should_share_one_note_when_a_work_has_two_copies() {
    let mut store = Store::open_in_memory().unwrap();
    let work = titled_work(&mut store, "T");
    let preprint = add_copy(&mut store, 1, "Preprint.pdf");
    let published = add_copy(&mut store, 2, "Published.pdf");
    for copy in [preprint, published] {
        store.set_identification(copy, Identification::Doi, Some(work)).unwrap();
    }
    let (app, _dir) = notes_app(store);
    let uri = format!("/api/copies/{}/note", preprint.0);
    with_json(&app, Method::PUT, &uri, &json!({"text": "Shared", "revision": null})).await;
    let other = get(&app, &format!("/api/copies/{}/note", published.0)).await.json();
    assert_eq!((other["filename"].as_str(), other["text"].as_str()), (Some("Preprint.md"), Some("Shared")));
}

#[tokio::test]
async fn should_give_a_copy_its_own_note_when_another_work_holds_the_files_note_name() {
    let mut store = Store::open_in_memory().unwrap();
    let first = titled_work(&mut store, "First");
    let second = titled_work(&mut store, "Second");
    // The first work's file was once `Paper.pdf` and kept its note; a new `Paper.pdf`
    // now belongs to the second work.
    let old = add_copy(&mut store, 1, "Paper.pdf");
    store.set_identification(old, Identification::Doi, Some(first)).unwrap();
    store.claim_copy_note(old).unwrap();
    let moved = NewCopy {
        hash: ContentHash::from_digest([1; 32]),
        path: "Elsewhere.pdf".parse::<LibraryPath>().unwrap(),
        format: CopyFormat::Pdf,
        stamp: FileStamp { size: PDF_BYTES as u64, modified_ns: 2 },
    };
    store.record_copy(&moved, |_| false).unwrap();
    let new = add_copy(&mut store, 2, "Paper.pdf");
    store.set_identification(new, Identification::Doi, Some(second)).unwrap();
    let lone = add_copy(&mut store, 3, "Fetched/Paper.pdf");
    let (app, dir) = notes_app(store);
    let first_uri = format!("/api/copies/{}/note", old.0);
    with_json(&app, Method::PUT, &first_uri, &json!({"text": "First's notes", "revision": null})).await;
    let uri = format!("/api/copies/{}/note", new.0);
    let read = get(&app, &uri).await.json();
    assert_eq!(
        (read["filename"].as_str(), read["text"].as_str()),
        (Some(&*format!("Paper (copy {}).md", new.0)), Some(""))
    );
    let saved =
        with_json(&app, Method::PUT, &uri, &json!({"text": "Second's notes", "revision": null})).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(std::fs::read_to_string(dir.path().join("Notes/Paper.md")).unwrap(), "First's notes");
    let lone_note = get(&app, &format!("/api/copies/{}/note", lone.0)).await.json();
    assert_eq!(lone_note["filename"], "Fetched/Paper.md", "another directory is another name");
}

#[tokio::test]
async fn should_name_a_lone_files_note_after_its_path() {
    let f = fixture();
    let uri = format!("/api/copies/{}/note", f.lone.0);
    let saved =
        with_json(&f.app, Method::PUT, &uri, &json!({"text": "Report notes", "revision": null})).await;
    assert_eq!(saved.json()["filename"], "Fetched/Unknown Report.md");
    assert!(f.notes.path().join("Notes/Fetched/Unknown Report.md").is_file());
}

#[tokio::test]
async fn should_serve_the_vimrc_uncached_and_report_when_it_is_missing() {
    let f = fixture();
    let missing = get(&f.app, "/api/notes/vimrc").await;
    assert_eq!(missing.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(missing.json()["exists"], false);
    std::fs::write(f.notes.path().join(".vimrc"), "nnoremap U <C-r>\n").unwrap();
    // Only the configured file is served, whatever the request names.
    let present = get(&f.app, "/api/notes/vimrc?path=/etc/passwd").await.json();
    assert_eq!(
        (present["exists"].as_bool(), present["text"].as_str()),
        (Some(true), Some("nnoremap U <C-r>\n"))
    );
}

// Reading state and history

#[tokio::test]
async fn should_record_reading_status_when_set_on_a_work() {
    let f = fixture();
    let uri = format!("/api/works/{}/reading-state", f.attention.0);
    let state = with_json(&f.app, Method::PUT, &uri, &json!({"status": "reading"})).await.json();
    assert_eq!(state["status"], "reading");
    let detail = get(&f.app, &format!("/api/works/{}", f.attention.0)).await.json();
    assert_eq!(detail["reading_state"]["status"], "reading");
    let library = get(&f.app, "/api/library?q=attention").await.json();
    assert_eq!(library["items"][0]["reading_state"]["status"], "reading");
    let invalid = with_json(&f.app, Method::PUT, &uri, &json!({"status": "skimmed"})).await;
    assert_error(&invalid, StatusCode::BAD_REQUEST, "invalid_body");
    let unknown =
        with_json(&f.app, Method::PUT, "/api/works/999/reading-state", &json!({"status": "read"})).await;
    assert_error(&unknown, StatusCode::NOT_FOUND, "work_not_found");
}

fn event(session: &str, seq: u32, at: &str, kind: &str, copy: Option<CopyId>, page: Option<u32>) -> Value {
    json!({"at": at, "session": session, "client_seq": seq, "kind": kind, "copy": copy.map(|c| c.0), "page": page})
}

#[tokio::test]
async fn should_record_beacon_events_once_and_group_history_by_session() {
    let f = fixture();
    let events = json!({"events": [
        event("tab-a", 0, "2026-12-15T10:00:00Z", "paper_opened", Some(f.copy), None),
        event("tab-a", 1, "2026-12-15T10:05:00Z", "page_reached", Some(f.copy), Some(2)),
        event("tab-b", 0, "2026-12-15T11:00:00+01:00", "search_run", None, None),
    ]});
    // sendBeacon posts JSON as text/plain.
    let beacon = Request::post("/api/history/events")
        .header(header::CONTENT_TYPE, "text/plain;charset=UTF-8")
        .body(Body::from(events.to_string()))
        .unwrap();
    assert_eq!(send(&f.app, beacon).await.json(), json!({"accepted": 3, "duplicates": 0}));
    let repeat = with_json(&f.app, Method::POST, "/api/history/events", &events).await.json();
    assert_eq!(repeat, json!({"accepted": 0, "duplicates": 3}));
    let timeline = get(&f.app, "/api/history").await.json();
    let sessions = timeline["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["session"], "tab-a", "10:05Z is newer than 11:00+01:00");
    assert_eq!(sessions[0]["started_at"], "2026-12-15T10:00:00.000Z");
    assert_eq!(sessions[0]["events"][0]["kind"], "page_reached");
    assert_eq!(
        (sessions[0]["events"][1]["work"].as_i64(), sessions[0]["events"][1]["work_title"].as_str()),
        (Some(f.attention.0), Some("Attention Is All You Need")),
        "an event naming only a copy is recorded under the copy's work"
    );
    let by_title = get(&f.app, "/api/history?q=attention").await.json();
    assert_eq!(by_title["sessions"][0]["events"].as_array().map(Vec::len), Some(2));
    let only_search = get(&f.app, "/api/history?kinds=search_run").await.json();
    assert_eq!(only_search["sessions"][0]["session"], "tab-b");
    let limited = get(&f.app, "/api/history?limit=1").await.json();
    assert_eq!(limited["next_before"], "2026-12-15T10:05:00.000Z");
    let next = format!(
        "before={}&before_event={}",
        limited["next_before"].as_str().unwrap(),
        limited["next_before_event"]
    );
    let older = get(&f.app, &format!("/api/history?{next}")).await.json();
    assert_eq!(older["sessions"][0]["events"][0]["kind"], "search_run");
    let position = get(&f.app, &format!("/api/copies/{}/position", f.copy.0)).await.json();
    assert_eq!(position["page"], 2);
    let history = get(&f.app, &format!("/api/works/{}/history", f.attention.0)).await.json();
    assert_eq!((history["opens"].as_u64(), history["position"]["page"].as_u64()), (Some(1), Some(2)));
}

#[tokio::test]
async fn should_page_through_every_event_when_several_share_a_millisecond() {
    let f = fixture();
    let at = "2026-12-15T10:00:00.000Z";
    let events: Vec<Value> = (0..5).map(|seq| event("tab", seq, at, "view_changed", None, None)).collect();
    with_json(&f.app, Method::POST, "/api/history/events", &json!({ "events": events })).await;
    let mut seen = Vec::new();
    let mut uri = "/api/history?limit=2".to_owned();
    loop {
        let page = get(&f.app, &uri).await.json();
        for session in page["sessions"].as_array().unwrap() {
            seen.extend(
                session["events"].as_array().unwrap().iter().map(|e| e["client_seq"].as_u64().unwrap()),
            );
        }
        let Some(before) = page["next_before"].as_str() else { break };
        uri = format!("/api/history?limit=2&before={before}&before_event={}", page["next_before_event"]);
    }
    assert_eq!(seen, [4, 3, 2, 1, 0]);
}

#[tokio::test]
async fn should_refuse_events_when_malformed_or_too_many() {
    let f = fixture();
    let post = |body: Value| {
        let app = f.app.clone();
        async move { with_json(&app, Method::POST, "/api/history/events", &body).await }
    };
    let bad_kind =
        post(json!({"events": [event("s", 0, "2026-12-15T10:00:00Z", "fetch_requested", None, None)]})).await;
    assert_error(&bad_kind, StatusCode::BAD_REQUEST, "invalid_body");
    let bad_session =
        post(json!({"events": [event("../x", 0, "2026-12-15T10:00:00Z", "paper_left", None, None)]})).await;
    assert_error(&bad_session, StatusCode::BAD_REQUEST, "invalid_body");
    let bad_time = post(json!({"events": [event("s", 0, "yesterday", "paper_left", None, None)]})).await;
    assert_error(&bad_time, StatusCode::BAD_REQUEST, "invalid_body");
    let page_zero =
        post(json!({"events": [event("s", 0, "2026-12-15T10:00:00Z", "page_reached", None, Some(0))]})).await;
    assert_error(&page_zero, StatusCode::BAD_REQUEST, "invalid_body");
    let many: Vec<Value> =
        (0..501).map(|seq| event("s", seq, "2026-12-15T10:00:00Z", "paper_left", None, None)).collect();
    assert_error(&post(json!({"events": many})).await, StatusCode::BAD_REQUEST, "too_many_events");
    let dangling = post(
        json!({"events": [event("s", 0, "2026-12-15T10:00:00Z", "paper_left", Some(CopyId(999)), None)]}),
    )
    .await;
    assert_eq!(
        dangling.json(),
        json!({"accepted": 1, "duplicates": 0}),
        "a stale ID does not lose the batch"
    );
    let recorded = get(&f.app, "/api/history").await.json();
    assert!(recorded["sessions"][0]["events"][0]["copy"].is_null());
    assert_error(&get(&f.app, "/api/history?kinds=nope").await, StatusCode::BAD_REQUEST, "invalid_query");
}

// Lists

#[tokio::test]
async fn should_build_and_reorder_a_list_when_nodes_and_edges_are_added() {
    let f = fixture();
    let created =
        with_json(&f.app, Method::POST, "/api/lists", &json!({"name": "Transformers", "description": "d"}))
            .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let list = created.json()["list"]["id"].as_i64().unwrap();
    let nodes = format!("/api/lists/{list}/nodes");
    let paper =
        with_json(&f.app, Method::POST, &nodes, &json!({"kind": "work", "work": f.attention.0})).await.json();
    let older =
        with_json(&f.app, Method::POST, &nodes, &json!({"kind": "work", "work": f.older.0, "note": "first"}))
            .await;
    let older = older.json();
    let topic =
        with_json(&f.app, Method::POST, &nodes, &json!({"kind": "topic", "label": "Attention"})).await.json();
    assert_eq!((paper["ordinal"].as_u64(), topic["ordinal"].as_u64()), (Some(0), Some(2)));
    let again =
        with_json(&f.app, Method::POST, &nodes, &json!({"kind": "work", "work": f.attention.0})).await;
    assert_error(&again, StatusCode::CONFLICT, "item_exists");
    let edges = format!("/api/lists/{list}/edges");
    let edge = json!({"from": older["id"], "to": paper["id"], "kind": "prerequisite"});
    assert_eq!(with_json(&f.app, Method::POST, &edges, &edge).await.status, StatusCode::CREATED);
    let back = with_json(
        &f.app,
        Method::POST,
        &edges,
        &json!({"from": paper["id"], "to": older["id"], "kind": "prerequisite"}),
    )
    .await;
    assert_error(&back, StatusCode::CONFLICT, "edge_cycle");
    assert_eq!(back.json()["cycle"], json!([paper["id"], older["id"], paper["id"]]));
    let ordered = with_json(
        &f.app,
        Method::PUT,
        &format!("/api/lists/{list}/order"),
        &json!({"strategy": "topological"}),
    )
    .await;
    let ids: Vec<Value> =
        ordered.json()["nodes"].as_array().unwrap().iter().map(|n| n["id"].clone()).collect();
    assert_eq!(ids, [older["id"].clone(), paper["id"].clone(), topic["id"].clone()]);
    let detail = get(&f.app, &format!("/api/lists/{list}")).await.json();
    assert_eq!(detail["citations"], json!([[f.attention.0, f.older.0]]));
    assert_eq!(detail["list"]["status_counts"], json!({"unread": 2, "reading": 0, "read": 0}));
    assert_eq!(detail["nodes"][0]["work"]["title"], "An Older Work");
    let memberships = get(&f.app, &format!("/api/works/{}/lists", f.attention.0)).await.json();
    assert_eq!(memberships[0]["name"], "Transformers");
}

#[tokio::test]
async fn should_refuse_list_changes_that_break_its_rules() {
    let f = fixture();
    let first = with_json(&f.app, Method::POST, "/api/lists", &json!({"name": "Reading"})).await.json();
    let list = first["list"]["id"].as_i64().unwrap();
    assert_error(
        &with_json(&f.app, Method::POST, "/api/lists", &json!({"name": " Reading "})).await,
        StatusCode::CONFLICT,
        "list_exists",
    );
    assert_error(
        &with_json(&f.app, Method::POST, "/api/lists", &json!({"name": "  "})).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "empty_name",
    );
    let nodes = format!("/api/lists/{list}/nodes");
    let unknown_work = with_json(&f.app, Method::POST, &nodes, &json!({"kind": "work", "work": 999})).await;
    assert_error(&unknown_work, StatusCode::NOT_FOUND, "work_not_found");
    let both =
        with_json(&f.app, Method::POST, &nodes, &json!({"kind": "topic", "label": "x", "work": 1})).await;
    assert_error(&both, StatusCode::BAD_REQUEST, "invalid_body");
    let node =
        with_json(&f.app, Method::POST, &nodes, &json!({"kind": "work", "work": f.attention.0})).await.json();
    let node_uri = format!("{nodes}/{}", node["id"]);
    let relabel = with_json(&f.app, Method::PATCH, &node_uri, &json!({"label": "x"})).await;
    assert_error(&relabel, StatusCode::UNPROCESSABLE_ENTITY, "work_node_label");
    let noted = with_json(&f.app, Method::PATCH, &node_uri, &json!({"note": "why"})).await.json();
    assert_eq!(noted["note"], "why");
    let order = format!("/api/lists/{list}/order");
    let wrong = with_json(&f.app, Method::PUT, &order, &json!({"nodes": [node["id"], node["id"]]})).await;
    assert_error(&wrong, StatusCode::UNPROCESSABLE_ENTITY, "order_mismatch");
    let self_edge = json!({"from": node["id"], "to": node["id"], "kind": "covers"});
    assert_error(
        &with_json(&f.app, Method::POST, &format!("/api/lists/{list}/edges"), &self_edge).await,
        StatusCode::CONFLICT,
        "edge_cycle",
    );
    let other = with_json(&f.app, Method::POST, "/api/lists", &json!({"name": "Other"})).await.json();
    let foreign = format!("/api/lists/{}/nodes/{}", other["list"]["id"], node["id"]);
    assert_error(&delete(&f.app, &foreign).await, StatusCode::NOT_FOUND, "list_node_not_found");
    let edge = json!({"from": node["id"], "to": node["id"], "kind": "covers"});
    let absent = with_json(&f.app, Method::DELETE, &format!("/api/lists/{list}/edges"), &edge).await;
    assert_error(&absent, StatusCode::NOT_FOUND, "list_edge_not_found");
    for method in [Method::POST, Method::DELETE] {
        let missing = with_json(&f.app, method, "/api/lists/999/edges", &edge).await;
        assert_error(&missing, StatusCode::NOT_FOUND, "list_not_found");
    }
}

#[tokio::test]
async fn should_patch_archive_and_delete_a_list() {
    let f = fixture();
    let list =
        with_json(&f.app, Method::POST, "/api/lists", &json!({"name": "A", "description": "d"})).await.json();
    let uri = format!("/api/lists/{}", list["list"]["id"]);
    let kept = with_json(&f.app, Method::PATCH, &uri, &json!({"name": "B"})).await.json();
    assert_eq!((kept["name"].as_str(), kept["description"].as_str()), (Some("B"), Some("d")));
    let cleared =
        with_json(&f.app, Method::PATCH, &uri, &json!({"description": null, "archived": true})).await.json();
    assert!(cleared["description"].is_null());
    assert!(cleared["archived_at"].is_string());
    let restored = with_json(&f.app, Method::PATCH, &uri, &json!({"archived": false})).await.json();
    assert!(restored["archived_at"].is_null());
    assert_eq!(delete(&f.app, &uri).await.status, StatusCode::NO_CONTENT);
    assert_error(&get(&f.app, &uri).await, StatusCode::NOT_FOUND, "list_not_found");
    assert_error(&delete(&f.app, &uri).await, StatusCode::NOT_FOUND, "list_not_found");
}

// Tags and marks

#[tokio::test]
async fn should_tag_works_and_show_tags_on_their_cards() {
    let f = fixture();
    let created =
        with_json(&f.app, Method::POST, "/api/tags", &json!({"name": " Core ", "color": "#AA00ff"})).await;
    assert_eq!(created.status, StatusCode::CREATED);
    let tag = created.json();
    assert_eq!((tag["name"].as_str(), tag["color"].as_str()), (Some("Core"), Some("#aa00ff")));
    let duplicate =
        with_json(&f.app, Method::POST, "/api/tags", &json!({"name": "core", "color": "#000000"})).await;
    assert_error(&duplicate, StatusCode::CONFLICT, "tag_exists");
    let bad_colour =
        with_json(&f.app, Method::POST, "/api/tags", &json!({"name": "x", "color": "red"})).await;
    assert_error(&bad_colour, StatusCode::BAD_REQUEST, "invalid_body");
    let assign = format!("/api/works/{}/tags/{}", f.attention.0, tag["id"]);
    for _ in 0..2 {
        let reply = send(&f.app, Request::put(&assign).body(Body::empty()).unwrap()).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "tagging twice changes nothing");
    }
    let tags = get(&f.app, "/api/tags").await.json();
    assert_eq!(tags[0]["work_count"], 1);
    let card = get(&f.app, "/api/library?q=attention").await.json();
    assert_eq!(card["items"][0]["work"]["tags"], json!([tag["id"]]));
    let renamed =
        with_json(&f.app, Method::PATCH, &format!("/api/tags/{}", tag["id"]), &json!({"name": "Central"}))
            .await;
    assert_eq!(renamed.json()["name"], "Central");
    assert_eq!(delete(&f.app, &assign).await.status, StatusCode::NO_CONTENT);
    assert!(
        get(&f.app, &format!("/api/works/{}/tags", f.attention.0))
            .await
            .json()
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(delete(&f.app, &format!("/api/tags/{}", tag["id"])).await.status, StatusCode::NO_CONTENT);
    let gone = send(&f.app, Request::put(&assign).body(Body::empty()).unwrap()).await;
    assert_error(&gone, StatusCode::NOT_FOUND, "tag_not_found");
}

#[tokio::test]
async fn should_set_replace_and_clear_a_works_mark() {
    let f = fixture();
    let uri = format!("/api/works/{}/mark", f.older.0);
    assert!(get(&f.app, &uri).await.json().is_null());
    let pinned = with_json(&f.app, Method::PUT, &uri, &json!({"mark": "pinned", "note": "  "})).await.json();
    assert_eq!((pinned["mark"].as_str(), pinned["note"].is_null()), (Some("pinned"), true));
    with_json(&f.app, Method::PUT, &uri, &json!({"mark": "hidden", "note": "off topic"})).await;
    assert_eq!(get(&f.app, &uri).await.json()["note"], "off topic");
    let card = get(&f.app, &format!("/api/works/{}/references", f.attention.0)).await.json();
    assert_eq!(card["items"][0]["mark"], "hidden");
    assert_error(
        &with_json(&f.app, Method::PUT, &uri, &json!({"mark": "starred"})).await,
        StatusCode::BAD_REQUEST,
        "invalid_body",
    );
    assert_eq!(delete(&f.app, &uri).await.status, StatusCode::NO_CONTENT);
    assert!(get(&f.app, &uri).await.json().is_null());
    assert_error(&get(&f.app, "/api/works/999/mark").await, StatusCode::NOT_FOUND, "work_not_found");
}

#[tokio::test]
async fn should_count_inspections_per_work_when_reading_inspected_works() {
    let f = fixture();
    let inspect = |seq: u32, work: WorkId, at: &str| json!({"at": at, "session": "s", "client_seq": seq, "kind": "work_inspected", "work": work.0});
    let events = json!({"events": [
        inspect(0, f.older, "2026-12-15T10:00:00Z"),
        inspect(1, f.citing, "2026-12-15T10:01:00Z"),
        inspect(2, f.older, "2026-12-15T10:02:00Z"),
    ]});
    with_json(&f.app, Method::POST, "/api/history/events", &events).await;
    let inspected = get(&f.app, "/api/history/inspected").await.json();
    assert_eq!(inspected[0]["work"], f.older.0);
    assert_eq!(inspected[0]["inspections"], 2);
    assert_eq!(inspected[1]["work"], f.citing.0);
}

// Frontend

#[tokio::test]
async fn should_serve_assets_and_fall_back_to_the_app_shell_for_client_routes() {
    let f = fixture();
    let index = get(&f.app, "/").await;
    assert_eq!(index.headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(index.headers[header::CACHE_CONTROL], "no-cache");
    for route in ["/papers/12", "/lists/3/edit", "/../../etc/passwd", "/assets/missing.js", "/%2e%2e/secret"]
    {
        let reply = get(&f.app, route).await;
        assert_eq!(reply.status, StatusCode::OK, "{route}");
        assert_eq!(reply.body, index.body, "{route}");
    }
    let script = get(&f.app, "/assets/app-1.js").await;
    assert_eq!(script.headers[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
    assert_eq!(script.headers[header::CACHE_CONTROL], "public, max-age=31536000, immutable");
    assert_eq!(script.body.as_ref(), b"console.log(1)");
    assert_error(&get(&f.app, "/api").await, StatusCode::NOT_FOUND, "no_route");
}

// Model fields

fn finish(store: &mut Store, copy: CopyId, task: Task, model: &str, writes: &RunWrites) -> ModelRunId {
    let version = PromptVersion::of(&["test"]);
    let new = NewRun {
        provider: ProviderKind::Anthropic,
        model,
        task,
        prompt_version: &version,
        copy,
        estimate: Usd::try_from(0.1).unwrap(),
    };
    let run = store.begin_run(&new, Usd::try_from(10.0).unwrap()).unwrap();
    let end =
        RunEnd { usage: None, cost: Some(Usd::ZERO), failure: None, output: None, admitted: 1, dropped: 0 };
    store.finish_run(run, &end, Some(writes)).unwrap();
    run
}

fn structure(title: &str) -> RunWrites {
    let span = PageSpan { page: PageNumber::new(2).unwrap(), first_word: 1, last_word: 2 };
    RunWrites::Structure {
        outline: vec![NewOutline {
            number: Some("1".into()),
            title: "Two".into(),
            level: 1,
            anchor: span,
            unit: Some(0),
        }],
        units: vec![NewUnit {
            title: title.into(),
            summary: "One. Two.".into(),
            question: "Why?".into(),
            page_start: PageNumber::new(1).unwrap(),
            page_end: PageNumber::new(2).unwrap(),
        }],
    }
}

/// A store with one identified two-page copy, and a router that prefers DeepSeek for
/// structure and runs no models.
fn fields_fixture() -> (Store, CopyId, WorkId) {
    let mut store = Store::open_in_memory().unwrap();
    let work = work(&mut store, "W1", "Attention Is All You Need", 2017, None);
    let copy = add_copy(&mut store, 1, "Ada - Attention.pdf");
    let pages = [page(1, "Hello world\nsecond line"), page(2, "Page two words here")];
    let info = PdfInfo { page_count: 2, ..PdfInfo::default() };
    store.save_extraction(copy, 1, &info, &pages).unwrap();
    store.set_identification(copy, Identification::Doi, Some(work)).unwrap();
    (store, copy, work)
}

fn fields_app(store: Store) -> Router {
    let models = Models { structure: Some(ModelAlias::Deepseek), ..Models::default() };
    let config = Config {
        library: std::path::PathBuf::from("/nonexistent"),
        notes: std::path::PathBuf::from("/nonexistent"),
        vimrc: std::path::PathBuf::from("/nonexistent"),
        web: None,
        models,
        field_runs: None,
    };
    api::router(Db::single(store), config)
}

#[tokio::test]
async fn should_report_no_fields_and_no_runs_when_no_model_has_run_on_the_copy() {
    let (store, copy, work) = fields_fixture();
    let app = fields_app(store);
    let fields = get(&app, &format!("/api/copies/{copy}/fields")).await.json();
    assert_eq!((fields["copy"].clone(), fields["work"].clone()), (json!(copy.0), json!(work.0)));
    for absent in ["sections", "glance", "glossary", "request"] {
        assert!(fields[absent].is_null(), "{absent}");
    }
    let tasks: Vec<_> = fields["tasks"].as_array().unwrap().iter().map(|task| task["task"].clone()).collect();
    assert_eq!(tasks, [json!("structure"), json!("glance"), json!("glossary")]);
    assert!(fields["tasks"][0]["latest"].is_null());
    assert_error(&get(&app, "/api/copies/999/fields").await, StatusCode::NOT_FOUND, "copy_not_found");
    assert_error(&get(&app, "/api/copies/x/fields").await, StatusCode::BAD_REQUEST, "invalid_path");
}

#[tokio::test]
async fn should_show_the_configured_models_run_with_anchors_when_several_models_ran() {
    let (mut store, copy, work) = fields_fixture();
    let preferred =
        finish(&mut store, copy, Task::Structure, "deepseek/deepseek-v4.1-flash-1214", &structure("Kept"));
    finish(&mut store, copy, Task::Structure, "claude-opus-5-5", &structure("Newer but not preferred"));
    let span = PageSpan { page: PageNumber::new(1).unwrap(), first_word: 0, last_word: 1 };
    let glance = RunWrites::Fields {
        work,
        fields: vec![
            (ModelField::Thesis("Attention suffices.".into()), None),
            (ModelField::HeadlineResult("It wins.".into()), Some(span)),
        ],
    };
    let glance_run = finish(&mut store, copy, Task::Glance, "claude-sonnet-5-5", &glance);
    let app = fields_app(store);
    let fields = get(&app, &format!("/api/copies/{copy}/fields")).await.json();
    let sections = &fields["sections"];
    assert_eq!(sections["run"], preferred.0);
    assert_eq!(sections["items"][0]["kind"], "unit");
    assert_eq!(sections["items"][0]["title"], "Kept");
    let heading = &sections["items"][1];
    assert_eq!(
        (heading["kind"].clone(), heading["parent"].clone()),
        (json!("outline"), sections["items"][0]["id"].clone())
    );
    assert_eq!(heading["anchor"], json!({"page": 2, "start_word": 5, "end_word": 6, "text": "two words"}));
    assert_eq!(sections["items"][0]["anchor"], heading["anchor"], "a unit starts at its first heading");
    assert_eq!(fields["tasks"][0]["latest"]["model"], "claude-opus-5-5", "the newest run is reported");
    assert_eq!(fields["tasks"][0]["shown"], preferred.0);
    assert_eq!(fields["glance"]["run"], glance_run.0, "no preferred run, so the newest success");
    let items = &fields["glance"]["items"];
    assert_eq!(
        (items[0]["field"].clone(), items[0]["value"].clone()),
        (json!("thesis"), json!("Attention suffices."))
    );
    assert!(items[0]["anchor"].is_null());
    assert_eq!(items[1]["anchor"]["text"], "Hello world");
}

#[tokio::test]
async fn should_refuse_a_fields_request_when_no_model_is_configured() {
    let (store, copy, _) = fields_fixture();
    let app = fields_app(store);
    let reply =
        send(&app, Request::post(format!("/api/copies/{copy}/fields")).body(Body::empty()).unwrap()).await;
    assert_error(&reply, StatusCode::SERVICE_UNAVAILABLE, "fields_unavailable");
}

#[tokio::test]
async fn should_refuse_a_fields_request_when_the_copy_is_missing_unextracted_or_its_provider_has_no_key() {
    let (mut store, copy, _) = fields_fixture();
    let bare = add_copy(&mut store, 2, "Unread.pdf");
    let runner = lysilogy::fields::Runner {
        store: std::sync::Arc::new(std::sync::Mutex::new(Store::open_in_memory().unwrap())),
        clients: std::sync::Arc::new(lysilogy::fields::Clients::new(None, None).unwrap()),
        library: std::path::PathBuf::from("/nonexistent"),
        budget: Usd::try_from(1.0).unwrap(),
    };
    let config = Config {
        library: std::path::PathBuf::from("/nonexistent"),
        notes: std::path::PathBuf::from("/nonexistent"),
        vimrc: std::path::PathBuf::from("/nonexistent"),
        web: None,
        models: Models::default(),
        field_runs: Some(std::sync::Arc::new(api::FieldRuns::new(std::sync::Arc::new(runner)))),
    };
    let app = api::router(Db::single(store), config);
    let post = |copy: &str| Request::post(format!("/api/copies/{copy}/fields")).body(Body::empty()).unwrap();
    assert_error(&send(&app, post("999")).await, StatusCode::NOT_FOUND, "copy_not_found");
    assert_error(
        &send(&app, post(&bare.to_string())).await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "not_extracted",
    );
    assert_error(
        &send(&app, post(&copy.to_string())).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "fields_unavailable",
    );
    let fields = get(&app, &format!("/api/copies/{copy}/fields")).await.json();
    assert!(fields["request"].is_null(), "a refused request is not queued");
}
