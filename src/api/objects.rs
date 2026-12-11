//! Paper objects, their background graphics derivation, and object grading.
//!
//! See `eval/graded-objects-contract.md` for the grades format.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path as AxumPath, Query, State, rejection::JsonRejection},
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use super::{AppState, parse_id};
use crate::{
    Error, Result,
    domain::PaperId,
    objects::{
        ObjectsArtifact,
        grades::{self, GradingStatus, MAX_GRADES_BYTES, ObjectGrades, SaveOutcome},
        load_or_build_from_source, load_ready,
    },
    source_index::{BuildPriority, IndexDocument, graphics},
};

mod backfill;
mod jobs;
pub(super) use backfill::Backfill;
use backfill::BackfillProgress;
pub(super) use jobs::ObjectJobs;
use jobs::{ObjectsPhase, ObjectsPriority, ObjectsState};

const DEFAULT_QUEUE_LIMIT: usize = 200;
const MAX_QUEUE_LIMIT: usize = 5000;
const TOOL_UNAVAILABLE: &str =
    "mutool is not installed, so figure regions come from text layout only.";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/papers/{id}/objects", get(paper_objects))
        .route("/api/papers/{id}/objects/status", get(objects_status))
        .route("/api/papers/{id}/objects/derive", post(derive_objects))
        .route(
            "/api/papers/{id}/objects/grades",
            get(read_grades).put(save_grades),
        )
        .route("/api/objects/backfill", get(backfill_progress))
        .route("/api/grading/queue", get(grading_queue))
        .route("/api/grading/next", get(grading_next))
        .layer(DefaultBodyLimit::max(MAX_GRADES_BYTES + 4_096))
}

#[derive(Debug, Default, Deserialize)]
struct PriorityQuery {
    #[serde(default)]
    priority: ObjectsPriority,
}

/// The best objects available now, and where the graphics derivation stands.
#[derive(Debug, Serialize)]
pub struct ObjectsResponse {
    pub state: ObjectsState,
    pub artifact: ObjectsArtifact,
}

impl AppState {
    /// Graphics-aware objects when they are ready for the current index;
    /// otherwise text-only objects, with the graphics step queued.
    pub async fn paper_objects(
        &self,
        id: &PaperId,
        priority: ObjectsPriority,
    ) -> Result<ObjectsResponse> {
        let document = self
            .reading_index_document(id, false, BuildPriority::Interactive)
            .await?;
        let ready = load_ready(&self.store.paper_dir(id), id, &document).await;
        let state = self.request_objects(id, priority, &document).await;
        let artifact = ready.unwrap_or_else(|| ObjectsArtifact::from_reading_index(id, &document));
        Ok(ObjectsResponse { state, artifact })
    }

    /// Queue the graphics step for `id` against its current index, unless a
    /// final result is already on disk. A result cut short by a tool failure
    /// or the time budget is served meanwhile but retried once per server run.
    async fn request_objects(
        &self,
        id: &PaperId,
        priority: ObjectsPriority,
        document: &IndexDocument,
    ) -> ObjectsState {
        self.remember_final(id, document).await;
        let state = self
            .object_jobs
            .request(id, priority, Some(&document.etag))
            .await;
        self.ensure_object_worker().await;
        state
    }

    /// Record a final on-disk result so nothing reruns it.
    async fn remember_final(&self, id: &PaperId, document: &IndexDocument) {
        if let Some(artifact) = load_ready(&self.store.paper_dir(id), id, document).await
            && !artifact
                .graphics
                .as_ref()
                .is_some_and(graphics::GraphicsEvidence::retryable)
        {
            self.object_jobs.remember_ready(id, &document.etag).await;
        }
    }

    /// In-memory state, falling back once to what is on disk.
    async fn objects_state(&self, id: &PaperId) -> Result<ObjectsState> {
        if let Some(state) = self.object_jobs.state(id).await {
            return Ok(state);
        }
        let source = self.source_path(id).await?;
        let directory = self.store.paper_dir(id);
        if let Some(document) = crate::source_index::load_cached(&source, &directory).await? {
            self.remember_final(id, &document).await;
            if let Some(state) = self.object_jobs.state(id).await {
                return Ok(state);
            }
        }
        Ok(ObjectsState::idle())
    }

    async fn ensure_object_worker(&self) {
        if !self.object_jobs.claim_worker().await {
            return;
        }
        let state = self.clone();
        // Detached from requests. Dropping the runtime at shutdown drops the
        // worker, and every graphics child process is killed on drop.
        tokio::spawn(async move {
            loop {
                // Priority only orders the queue; the work itself always runs
                // at background CPU priority.
                let (id, _) = state.object_jobs.next().await;
                let worker = state.clone();
                let task_id = id.clone();
                let outcome = tokio::spawn(async move { worker.derive(&task_id).await })
                    .await
                    .unwrap_or_else(|error| {
                        (
                            ObjectsPhase::Failed,
                            Some(format!("Figure graphics worker failed: {error}")),
                            None,
                        )
                    });
                let (phase, message, generation) = outcome;
                state
                    .object_jobs
                    .finish(&id, phase, message, generation)
                    .await;
            }
        });
    }

    async fn derive(&self, id: &PaperId) -> (ObjectsPhase, Option<String>, Option<String>) {
        // The index build is shared with the reader, which promotes it to
        // interactive if someone starts searching; graphics never do.
        let document = match self
            .reading_index_document(id, false, BuildPriority::Background)
            .await
        {
            Ok(document) => document,
            Err(error) => {
                return (
                    ObjectsPhase::Failed,
                    Some(format!("Reading index unavailable: {error}")),
                    None,
                );
            }
        };
        let generation = Some(document.etag.clone());
        if !graphics::tool_available() {
            return (
                ObjectsPhase::Unavailable,
                Some(TOOL_UNAVAILABLE.into()),
                generation,
            );
        }
        let result = async {
            let source = self.source_path(id).await?;
            load_or_build_from_source(&source, &self.store.paper_dir(id), id, &document).await
        }
        .await;
        match result {
            Ok(artifact) if !artifact.has_graphics_tool() => (
                ObjectsPhase::Unavailable,
                Some(TOOL_UNAVAILABLE.into()),
                generation,
            ),
            Ok(artifact) => (ObjectsPhase::Ready, graphics_note(&artifact), generation),
            Err(error) => (
                ObjectsPhase::Failed,
                Some(format!("Figure graphics failed: {error}")),
                generation,
            ),
        }
    }

    async fn known_paper(&self, id: &str) -> Result<PaperId> {
        let id = parse_id(id)?;
        if self.catalog.read().await.get(&id).is_none() {
            return Err(Error::PaperNotFound(id.to_string()));
        }
        Ok(id)
    }

    /// Papers in grading order, before any status is read.
    ///
    /// The optional queue file fixes the order; papers it names that are not in
    /// the catalog are skipped. Without it, the library's own order applies.
    /// Papers without extracted metadata are named by their file path.
    async fn grading_entries(&self) -> Result<Vec<(PaperId, String, Option<String>)>> {
        let overviews = self.catalog.read().await.overviews();
        let name = |paper: &crate::domain::PaperOverview| {
            if paper.metadata.title.trim().is_empty() {
                paper.relative_path.clone()
            } else {
                paper.metadata.title.clone()
            }
        };
        let queue = grades::load_queue(self.store.root()).await?;
        Ok(match queue {
            Some(queue) => {
                let titles: std::collections::HashMap<&str, String> = overviews
                    .iter()
                    .map(|paper| (paper.id.as_str(), name(paper)))
                    .collect();
                queue
                    .papers
                    .into_iter()
                    .filter_map(|entry| {
                        let title = titles.get(entry.paper_id.as_str())?;
                        let id = parse_id(&entry.paper_id).ok()?;
                        Some((id, title.clone(), entry.stratum))
                    })
                    .collect()
            }
            None => overviews
                .iter()
                .map(|paper| (paper.id.clone(), name(paper), None))
                .collect(),
        })
    }

    /// Every paper with its status; reads one grades file per paper.
    async fn grading_order(&self) -> Result<Vec<QueueRow>> {
        let entries = self.grading_entries().await?;
        let mut rows = Vec::with_capacity(entries.len());
        for (position, (id, title, stratum)) in entries.into_iter().enumerate() {
            let status = grades::status(&self.store.paper_dir(&id)).await?;
            rows.push(QueueRow {
                paper_id: id.to_string(),
                title,
                stratum,
                status,
                position,
            });
        }
        Ok(rows)
    }

    /// First paper after `after` (wrapping) that is not complete, reading as
    /// few grades files as possible so `N` in the reader stays quick.
    async fn grading_next(&self, after: Option<&str>) -> Result<Option<(PaperId, String)>> {
        let entries = self.grading_entries().await?;
        let start = after
            .and_then(|id| {
                entries
                    .iter()
                    .position(|(entry, _, _)| entry.as_str() == id)
            })
            .map_or(0, |position| position + 1);
        for (id, title, _) in entries.iter().skip(start).chain(entries.iter().take(start)) {
            if grades::status(&self.store.paper_dir(id)).await? != GradingStatus::Complete {
                return Ok(Some((id.clone(), title.clone())));
            }
        }
        Ok(None)
    }
}

/// Why a ready result may still be incomplete.
fn graphics_note(artifact: &ObjectsArtifact) -> Option<String> {
    let evidence = artifact.graphics.as_ref()?;
    let limited = evidence
        .pages
        .iter()
        .filter(|page| page.status == "resource_limit")
        .count();
    let mut notes = Vec::new();
    if limited > 0 {
        notes.push(format!(
            "Graphics stopped at their time budget; {limited} figure page(s) use text-layout regions."
        ));
    }
    if evidence.mask_runtime.is_none() {
        notes.push(
            "prlimit is unavailable, so masked images and vector diagrams were skipped.".into(),
        );
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

#[derive(Clone, Debug, Serialize)]
struct QueueRow {
    paper_id: String,
    title: String,
    stratum: Option<String>,
    status: GradingStatus,
    position: usize,
}

#[derive(Debug, Serialize)]
struct QueueSummary {
    complete: usize,
    partial: usize,
    ungraded: usize,
}

#[derive(Debug, Serialize)]
struct QueueResponse {
    summary: QueueSummary,
    papers: Vec<QueueRow>,
}

#[derive(Debug, Serialize)]
struct NextResponse {
    paper_id: String,
    title: String,
}

fn reply(status: StatusCode, kind: &'static str, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({"error": kind, "message": message.into()})),
    )
        .into_response()
}

fn query_param<'a>(uri: &'a Uri, name: &str) -> Option<&'a str> {
    uri.query()?.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (key == name).then_some(value)
    })
}

async fn paper_objects(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<PriorityQuery>,
) -> Result<(
    [(header::HeaderName, &'static str); 1],
    Json<ObjectsResponse>,
)> {
    let id = state.known_paper(&id).await?;
    let response = state.paper_objects(&id, query.priority).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-cache")],
        Json(response),
    ))
}

/// Where the library-wide idle backfill stands; `phase` is `disabled` unless
/// `objects.idle_backfill` is on.
async fn backfill_progress(
    State(state): State<AppState>,
) -> (
    [(header::HeaderName, &'static str); 1],
    Json<BackfillProgress>,
) {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.object_backfill.progress().await),
    )
}

async fn objects_status(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<([(header::HeaderName, &'static str); 1], Json<ObjectsState>)> {
    let id = state.known_paper(&id).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.objects_state(&id).await?),
    ))
}

/// The reader calls this when a paper opens. It never waits for graphics and
/// never forces a reading-index build: without a cached index the worker
/// builds one at background priority before deriving.
async fn derive_objects(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<PriorityQuery>,
) -> Result<Json<ObjectsState>> {
    let id = state.known_paper(&id).await?;
    let source = state.source_path(&id).await?;
    let cached = crate::source_index::load_cached(&source, &state.store.paper_dir(&id)).await?;
    if let Some(document) = cached {
        return Ok(Json(
            state.request_objects(&id, query.priority, &document).await,
        ));
    }
    let response = state.object_jobs.request(&id, query.priority, None).await;
    state.ensure_object_worker().await;
    Ok(Json(response))
}

async fn read_grades(State(state): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    let id = match state.known_paper(&id).await {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    match grades::load(&state.store.paper_dir(&id)).await {
        Ok(Some(grades)) => {
            ([(header::CACHE_CONTROL, "private, no-cache")], Json(grades)).into_response()
        }
        Ok(None) => reply(
            StatusCode::NOT_FOUND,
            "grades_not_found",
            "This paper has not been graded yet.",
        ),
        Err(error) => error.into_response(),
    }
}

async fn save_grades(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    request: std::result::Result<Json<ObjectGrades>, JsonRejection>,
) -> Response {
    let Json(grades) = match request {
        Ok(request) => request,
        Err(error) => return reply(StatusCode::BAD_REQUEST, "invalid_grades", error.body_text()),
    };
    let id = match state.known_paper(&id).await {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = grades.validate(id.as_str()) {
        return error.into_response();
    }
    // Spans and object ids only mean something against the exact index the
    // grader looked at; a rebuilt index invalidates them rather than drifting.
    let document = match state
        .reading_index_document(&id, false, BuildPriority::Interactive)
        .await
    {
        Ok(document) => document,
        Err(error) => return error.into_response(),
    };
    if document.etag != format!("\"{}\"", grades.index_sha256) {
        return reply(
            StatusCode::CONFLICT,
            "grades_stale_index",
            "The reading index changed since these grades were made. Reload the paper and grade again.",
        );
    }
    let expected = grades.revision.clone();
    match grades::save(&state.store.paper_dir(&id), grades, expected.as_deref()).await {
        Ok(SaveOutcome::Saved(saved)) => Json(saved).into_response(),
        Ok(SaveOutcome::Conflict(current)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "grades_conflict",
                "message": "These grades were saved elsewhere since you loaded them.",
                "current": current,
            })),
        )
            .into_response(),
        Err(error) => error.into_response(),
    }
}

async fn grading_queue(State(state): State<AppState>, uri: Uri) -> Response {
    let limit = query_param(&uri, "limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(DEFAULT_QUEUE_LIMIT)
        .clamp(1, MAX_QUEUE_LIMIT);
    let rows = match state.grading_order().await {
        Ok(rows) => rows,
        Err(error) => return error.into_response(),
    };
    let count = |status: GradingStatus| rows.iter().filter(|row| row.status == status).count();
    let summary = QueueSummary {
        complete: count(GradingStatus::Complete),
        partial: count(GradingStatus::Partial),
        ungraded: count(GradingStatus::Ungraded),
    };
    Json(QueueResponse {
        summary,
        papers: rows.into_iter().take(limit).collect(),
    })
    .into_response()
}

async fn grading_next(State(state): State<AppState>, uri: Uri) -> Response {
    // An unknown `after` starts from the top instead of failing; the grader
    // may have opened a paper outside the queue.
    let after = query_param(&uri, "after").filter(|value| !value.is_empty());
    match state.grading_next(after).await {
        Ok(Some((id, title))) => {
            // Start the next paper's graphics in the background so they are
            // usually ready by the time the grader reaches it.
            state
                .object_jobs
                .request(&id, ObjectsPriority::Background, None)
                .await;
            state.ensure_object_worker().await;
            Json(NextResponse {
                paper_id: id.to_string(),
                title,
            })
            .into_response()
        }
        Ok(None) => reply(
            StatusCode::NOT_FOUND,
            "grading_queue_exhausted",
            "Every paper in the grading queue is complete.",
        ),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::backfill::BackfillPhase;
    use super::*;
    use crate::{
        domain::TextRect,
        objects::{OBJECTS_FILE, figures_with_graphics, graphics_fixture},
        source_index::{load_cached, test_support::cache_fixture},
    };

    async fn json_body(response: axum::response::Response) -> Value {
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    #[tokio::test]
    async fn should_serve_objects_when_reading_index_is_cached_without_analysis() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let filename = "Author - Paper.pdf";
        let source = library.path().join(filename);
        tokio::fs::write(&source, b"cached source fixture")
            .await
            .unwrap();
        let id = PaperId::from_relative_path(std::path::Path::new(filename));
        let state = AppState::new(library.path(), data.path()).await.unwrap();
        let directory = state.store.paper_dir(&id);
        cache_fixture(&source, &directory).await;
        let path = directory.join("reading-index.json");
        let mut cache: Value =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        cache["index"]["figures"] = json!([{
            "id": "figure-3", "kind": "figure", "label": "Figure 3", "page": 1,
            "caption": "A cached caption.", "start": 0, "end": 17, "spans": [],
            "rect": null, "confidence": "candidate", "references": []
        }]);
        cache["index"]["text"] = json!("Figure 3. A cached caption.");
        cache["index"]["pages"] = json!([{"number":1,"width":600.0,"height":800.0,"start":0,"end":27,"provenance":"native","confidence":null}]);
        cache["index"]["tokens"] = json!([
            {"start":0,"end":6,"page":1,"text":"Figure","rects":[{"x_min":50.0,"x_max":85.0,"y_min":200.0,"y_max":210.0}],"provenance":"native"},
            {"start":7,"end":9,"page":1,"text":"3.","rects":[{"x_min":90.0,"x_max":100.0,"y_min":200.0,"y_max":210.0}],"provenance":"native"},
            {"start":10,"end":27,"page":1,"text":"A cached caption.","rects":[{"x_min":105.0,"x_max":190.0,"y_min":200.0,"y_max":210.0}],"provenance":"native"}
        ]);
        cache["index"]["objects"]["paragraph"] = json!([{"start":0,"end":27,"kind":"caption"}]);
        tokio::fs::write(&path, serde_json::to_vec(&cache).unwrap())
            .await
            .unwrap();
        let extraction_guard = state.tools_extract.lock().await;
        let app = crate::build_router(state.clone(), None);
        let uri = format!("/api/papers/{id}/objects");
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            app.clone()
                .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-cache"
        );
        let body = json_body(response).await;
        assert!(body["state"]["phase"].is_string());
        let first: ObjectsArtifact = serde_json::from_value(body["artifact"].clone()).unwrap();
        assert_eq!(first.objects[0].id, "fig-3");
        assert_eq!(first.objects[0].text, "Figure 3. A cached caption.");
        assert!(first.graphics.is_none(), "text-only until graphics finish");
        assert!(!directory.join("analysis.json").exists());
        cache["generation"] = json!("new-generation");
        cache["index"]["text"] = json!("Figure 3. A newer! caption.");
        cache["index"]["tokens"][2]["text"] = json!("A newer! caption.");
        tokio::fs::write(&path, serde_json::to_vec(&cache).unwrap())
            .await
            .unwrap();
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            app.oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let second: ObjectsArtifact =
            serde_json::from_value(json_body(response).await["artifact"].clone()).unwrap();
        assert_ne!(
            first.reading_index_generation,
            second.reading_index_generation
        );
        assert_eq!(second.objects[0].id, first.objects[0].id);
        assert_eq!(second.objects[0].text, "Figure 3. A newer! caption.");
        drop(extraction_guard);
    }

    #[tokio::test]
    async fn should_reject_objects_request_when_paper_id_is_invalid_or_unknown() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let state = AppState::new(library.path(), data.path()).await.unwrap();
        let app = crate::build_router(state, None);
        for (id, status) in [
            ("invalid", StatusCode::BAD_REQUEST),
            ("0000000000000000", StatusCode::NOT_FOUND),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/papers/{id}/objects"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
        }
    }

    /// Two cached papers, no analysis, ready for grading requests.
    async fn grading_fixture() -> (tempfile::TempDir, tempfile::TempDir, AppState, Vec<PaperId>) {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let mut ids = Vec::new();
        for filename in ["Alpha - First.pdf", "Beta - Second.pdf"] {
            let source = library.path().join(filename);
            tokio::fs::write(&source, format!("cached source {filename}"))
                .await
                .unwrap();
            ids.push(PaperId::from_relative_path(std::path::Path::new(filename)));
        }
        let state = AppState::new(library.path(), data.path()).await.unwrap();
        for (id, filename) in ids.iter().zip(["Alpha - First.pdf", "Beta - Second.pdf"]) {
            cache_fixture(&library.path().join(filename), &state.store.paper_dir(id)).await;
        }
        (library, data, state, ids)
    }

    async fn index_sha256(app: &Router, id: &PaperId) -> String {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/papers/{id}/objects"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let artifact = json_body(response).await;
        artifact["artifact"]["reading_index_generation"]
            .as_str()
            .unwrap()
            .trim_matches('"')
            .to_owned()
    }

    fn grades_json(
        id: &PaperId,
        index_sha256: &str,
        revision: Option<&str>,
        complete: bool,
    ) -> Value {
        json!({
            "schema_version": 1,
            "paper_id": id.as_str(),
            "index_sha256": index_sha256,
            "objects_generation": "detector-generation",
            "grader": "",
            "revision": revision,
            "complete": complete,
            "verdicts": {"fig-1": {"verdict": "correct", "region": null, "note": ""}},
            "additions": [{"id": "add-1", "kind": "table", "printed_label": "II", "page": 1,
                "region": {"x_min": 10.0, "y_min": 10.0, "x_max": 200.0, "y_max": 120.0},
                "caption": {"start": 0, "end": 12}, "note": ""}]
        })
    }

    fn put(id: &PaperId, body: &Value) -> Request<Body> {
        Request::builder()
            .method("PUT")
            .uri(format!("/api/papers/{id}/objects/grades"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(body).unwrap()))
            .unwrap()
    }

    fn get_request(uri: &str) -> Request<Body> {
        Request::builder().uri(uri).body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn should_store_grades_with_revision_when_index_matches_and_reject_stale_saves() {
        let (_library, _data, state, ids) = grading_fixture().await;
        let guard = state.tools_extract.lock().await;
        let app = crate::build_router(state.clone(), None);
        let id = &ids[0];
        let missing = app
            .clone()
            .oneshot(get_request(&format!("/api/papers/{id}/objects/grades")))
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(json_body(missing).await["error"], "grades_not_found");

        let sha = index_sha256(&app, id).await;
        let stale_index = app
            .clone()
            .oneshot(put(id, &grades_json(id, &"0".repeat(64), None, false)))
            .await
            .unwrap();
        assert_eq!(stale_index.status(), StatusCode::CONFLICT);
        assert_eq!(json_body(stale_index).await["error"], "grades_stale_index");

        let saved = app
            .clone()
            .oneshot(put(id, &grades_json(id, &sha, None, false)))
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let saved = json_body(saved).await;
        let revision = saved["revision"].as_str().unwrap().to_owned();
        assert_eq!(revision.len(), 64);
        assert!(saved["updated_at"].is_string());
        assert!(!saved["grader"].as_str().unwrap().is_empty());
        assert_eq!(saved["additions"][0]["printed_label"], "II");

        let read = app
            .clone()
            .oneshot(get_request(&format!("/api/papers/{id}/objects/grades")))
            .await
            .unwrap();
        assert_eq!(read.status(), StatusCode::OK);
        assert_eq!(json_body(read).await["revision"], revision);

        let conflict = app
            .clone()
            .oneshot(put(id, &grades_json(id, &sha, None, true)))
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        let conflict = json_body(conflict).await;
        assert_eq!(conflict["error"], "grades_conflict");
        assert_eq!(conflict["current"]["revision"], revision);

        let malformed = app
            .clone()
            .oneshot(put(
                id,
                &json!({"schema_version": 1, "paper_id": id.as_str(), "index_sha256": sha,
                "verdicts": {"fig-1": {"verdict": "region", "region": null}}, "additions": []}),
            ))
            .await
            .unwrap();
        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);

        let updated = app
            .clone()
            .oneshot(put(id, &grades_json(id, &sha, Some(&revision), true)))
            .await
            .unwrap();
        assert_eq!(updated.status(), StatusCode::OK);
        assert_eq!(json_body(updated).await["complete"], true);
        drop(guard);
    }

    #[tokio::test]
    async fn should_walk_the_grading_queue_when_papers_are_graded_in_turn() {
        let (_library, _data, state, ids) = grading_fixture().await;
        let guard = state.tools_extract.lock().await;
        let app = crate::build_router(state.clone(), None);
        let queue = json_body(
            app.clone()
                .oneshot(get_request("/api/grading/queue?limit=1"))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(queue["summary"]["ungraded"], 2);
        assert_eq!(queue["papers"].as_array().unwrap().len(), 1);
        assert_eq!(queue["papers"][0]["status"], "ungraded");
        assert!(queue["papers"][0]["stratum"].is_null());

        // A queue file fixes the order and carries strata.
        let order = json!({"schema_version": 1, "papers": [
            {"paper_id": ids[1].as_str(), "arxiv_id": "2001.00002", "stratum": "cs"},
            {"paper_id": "ffffffffffffffff", "stratum": "math"},
            {"paper_id": ids[0].as_str(), "arxiv_id": "2001.00001", "stratum": "math"}]});
        tokio::fs::write(
            state.store.root().join(grades::QUEUE_FILE),
            serde_json::to_vec(&order).unwrap(),
        )
        .await
        .unwrap();
        let queue = json_body(
            app.clone()
                .oneshot(get_request("/api/grading/queue"))
                .await
                .unwrap(),
        )
        .await;
        let papers = queue["papers"].as_array().unwrap();
        assert_eq!(papers.len(), 2, "unknown queue papers are skipped");
        assert_eq!(papers[0]["paper_id"], ids[1].as_str());
        assert_eq!(papers[0]["stratum"], "cs");
        assert_eq!(papers[1]["position"], 1);

        let next = json_body(
            app.clone()
                .oneshot(get_request("/api/grading/next"))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(next["paper_id"], ids[1].as_str());

        let sha = index_sha256(&app, &ids[1]).await;
        let saved = app
            .clone()
            .oneshot(put(&ids[1], &grades_json(&ids[1], &sha, None, true)))
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let next = json_body(
            app.clone()
                .oneshot(get_request(&format!("/api/grading/next?after={}", ids[1])))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(next["paper_id"], ids[0].as_str());
        let queue = json_body(
            app.clone()
                .oneshot(get_request("/api/grading/queue"))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(queue["summary"]["complete"], 1);
        assert_eq!(queue["summary"]["ungraded"], 1);

        let sha = index_sha256(&app, &ids[0]).await;
        let saved = app
            .clone()
            .oneshot(put(&ids[0], &grades_json(&ids[0], &sha, None, true)))
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let exhausted = app
            .clone()
            .oneshot(get_request("/api/grading/next"))
            .await
            .unwrap();
        assert_eq!(exhausted.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            json_body(exhausted).await["error"],
            "grading_queue_exhausted"
        );
        drop(guard);
    }

    /// One cached paper whose index has a "Figure 3" caption on page 1.
    async fn figure_fixture() -> (tempfile::TempDir, tempfile::TempDir, AppState, PaperId) {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let filename = "Author - Figures.pdf";
        let source = library.path().join(filename);
        tokio::fs::write(&source, b"figure source fixture")
            .await
            .unwrap();
        let id = PaperId::from_relative_path(std::path::Path::new(filename));
        let state = AppState::new(library.path(), data.path()).await.unwrap();
        let directory = state.store.paper_dir(&id);
        cache_fixture(&source, &directory).await;
        let path = directory.join("reading-index.json");
        let mut cache: Value =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        cache["index"]["text"] = json!("Figure 3. A cached caption.");
        cache["index"]["pages"] = json!([{"number":1,"width":600.0,"height":800.0,"start":0,"end":27,"provenance":"native","confidence":null}]);
        cache["index"]["tokens"] = json!([
            {"start":0,"end":6,"page":1,"text":"Figure","rects":[{"x_min":50.0,"x_max":85.0,"y_min":400.0,"y_max":410.0}],"provenance":"native"},
            {"start":7,"end":9,"page":1,"text":"3.","rects":[{"x_min":90.0,"x_max":100.0,"y_min":400.0,"y_max":410.0}],"provenance":"native"},
            {"start":10,"end":27,"page":1,"text":"A cached caption.","rects":[{"x_min":105.0,"x_max":190.0,"y_min":400.0,"y_max":410.0}],"provenance":"native"}
        ]);
        cache["index"]["objects"]["paragraph"] = json!([{"start":0,"end":27,"kind":"caption"}]);
        tokio::fs::write(&path, serde_json::to_vec(&cache).unwrap())
            .await
            .unwrap();
        (library, data, state, id)
    }

    async fn reading_index(app: &Router, id: &PaperId, etag: Option<&str>) -> Response {
        let mut request = Request::builder().uri(format!("/api/papers/{id}/reading-index"));
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        app.clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn should_serve_graphics_regions_in_the_reading_index_when_the_background_result_is_ready()
     {
        let (_library, _data, state, id) = figure_fixture().await;
        let app = crate::build_router(state.clone(), None);
        let plain = reading_index(&app, &id, None).await;
        let plain_etag = plain.headers()[header::ETAG].to_str().unwrap().to_owned();
        let directory = state.store.paper_dir(&id);
        let source = state.source_path(&id).await.unwrap();
        let document = load_cached(&source, &directory).await.unwrap().unwrap();
        assert_eq!(plain_etag, document.etag);
        let image = TextRect {
            x_min: 50.0,
            x_max: 300.0,
            y_min: 150.0,
            y_max: 380.0,
        };
        let artifact = graphics_fixture(&id, &document, vec![image]);
        tokio::fs::write(
            directory.join(OBJECTS_FILE),
            serde_json::to_vec(&artifact).unwrap(),
        )
        .await
        .unwrap();

        // The old etag no longer matches, so a revalidating reader gets new figures.
        let upgraded = reading_index(&app, &id, Some(&plain_etag)).await;
        assert_eq!(upgraded.status(), StatusCode::OK);
        let etag = upgraded.headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_owned();
        assert_ne!(etag, plain_etag);
        assert!(etag.starts_with(plain_etag.trim_end_matches('"')));
        let served = json_body(upgraded).await;
        assert_eq!(
            served["figures"],
            serde_json::to_value(figures_with_graphics(&document, &artifact)).unwrap()
        );
        assert_eq!(served["text"], document.index.text);
        let unchanged = reading_index(&app, &id, Some(&etag)).await;
        assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);

        // Objects now come from the graphics result as well.
        let objects = json_body(
            app.clone()
                .oneshot(get_request(&format!("/api/papers/{id}/objects")))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(objects["state"]["phase"], "ready");
        assert!(objects["artifact"]["graphics"].is_object());
    }

    #[tokio::test]
    async fn should_serve_the_unchanged_reading_index_when_graphics_were_unavailable() {
        let (_library, _data, state, id) = figure_fixture().await;
        let app = crate::build_router(state.clone(), None);
        let directory = state.store.paper_dir(&id);
        let source = state.source_path(&id).await.unwrap();
        let document = load_cached(&source, &directory).await.unwrap().unwrap();
        let mut artifact = graphics_fixture(&id, &document, vec![]);
        if let Some(evidence) = artifact.graphics.as_mut() {
            evidence.tool_sha256 = None;
            evidence.tool_path = None;
        }
        tokio::fs::write(
            directory.join(OBJECTS_FILE),
            serde_json::to_vec(&artifact).unwrap(),
        )
        .await
        .unwrap();
        let response = reading_index(&app, &id, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::ETAG], document.etag.as_str());
        let served = json_body(response).await;
        assert_eq!(
            served["figures"],
            serde_json::to_value(&document.index.figures).unwrap()
        );
    }

    #[tokio::test]
    async fn should_report_idle_then_queue_graphics_when_the_reader_opens_a_paper() {
        let (_library, _data, state, id) = figure_fixture().await;
        let app = crate::build_router(state.clone(), None);
        let idle = json_body(
            app.clone()
                .oneshot(get_request(&format!("/api/papers/{id}/objects/status")))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(idle["phase"], "idle");
        let requested = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/api/papers/{id}/objects/derive?priority=interactive"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(requested.status(), StatusCode::OK);
        let phase = json_body(requested).await["phase"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(["pending", "running"].contains(&phase.as_str()), "{phase}");
        // The worker finishes without blocking any request. The fixture is not
        // a real PDF, so with mutool installed its pages report tool failure
        // and the result is still a completed, ready derivation.
        let finished = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                let state = json_body(
                    app.clone()
                        .oneshot(get_request(&format!("/api/papers/{id}/objects/status")))
                        .await
                        .unwrap(),
                )
                .await;
                if !["pending", "running"].contains(&state["phase"].as_str().unwrap()) {
                    return state;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let expected = if graphics::tool_available() {
            "ready"
        } else {
            "unavailable"
        };
        assert_eq!(finished["phase"], expected, "{finished}");
        // Reading keeps working the whole time.
        assert_eq!(
            reading_index(&app, &id, None).await.status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn should_reject_status_when_the_paper_is_unknown() {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let state = AppState::new(library.path(), data.path()).await.unwrap();
        let app = crate::build_router(state, None);
        let response = app
            .oneshot(get_request("/api/papers/0000000000000000/objects/status"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn should_retry_a_result_cut_short_by_the_time_budget_when_the_paper_is_reopened() {
        let (_library, _data, state, id) = figure_fixture().await;
        let app = crate::build_router(state.clone(), None);
        let directory = state.store.paper_dir(&id);
        let source = state.source_path(&id).await.unwrap();
        let document = load_cached(&source, &directory).await.unwrap().unwrap();
        let mut artifact = graphics_fixture(&id, &document, vec![]);
        if let Some(evidence) = artifact.graphics.as_mut() {
            evidence.pages[0].status = "resource_limit".into();
            // Keep the persisted evidence self-consistent after the edit.
            evidence.generation = format!(
                "{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(evidence.basis_json().unwrap())
            );
            artifact.figure_detector_generation =
                crate::objects::source_detector_generation(&document.etag, &evidence.generation);
        }
        tokio::fs::write(
            directory.join(OBJECTS_FILE),
            serde_json::to_vec(&artifact).unwrap(),
        )
        .await
        .unwrap();
        // The partial result is still served...
        let served = reading_index(&app, &id, None).await;
        assert_ne!(served.headers()[header::ETAG], document.etag.as_str());
        // ...but opening the paper queues another run instead of reporting ready.
        let requested = json_body(
            app.clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/papers/{id}/objects/derive"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert!(
            ["pending", "running"].contains(&requested["phase"].as_str().unwrap()),
            "{requested}"
        );
    }

    /// Several cached papers with distinct bytes, created before the catalog
    /// scan so every one is in the library.
    async fn library_fixture(
        names: &[&str],
        config: crate::config::ObjectsConfig,
    ) -> (tempfile::TempDir, tempfile::TempDir, AppState, Vec<PaperId>) {
        let library = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        for name in names {
            tokio::fs::write(library.path().join(name), format!("fixture {name}"))
                .await
                .unwrap();
        }
        let state = AppState::new(library.path(), data.path())
            .await
            .unwrap()
            .with_objects_config(config);
        let mut ids = Vec::new();
        for name in names {
            let id = PaperId::from_relative_path(std::path::Path::new(name));
            assert!(state.catalog.read().await.get(&id).is_some(), "{name}");
            cache_fixture(&library.path().join(name), &state.store.paper_dir(&id)).await;
            ids.push(id);
        }
        (library, data, state, ids)
    }

    async fn write_ready(state: &AppState, id: &PaperId) -> Vec<u8> {
        let directory = state.store.paper_dir(id);
        let source = state.source_path(id).await.unwrap();
        let document = load_cached(&source, &directory).await.unwrap().unwrap();
        let bytes = serde_json::to_vec(&graphics_fixture(id, &document, vec![])).unwrap();
        tokio::fs::write(directory.join(OBJECTS_FILE), &bytes)
            .await
            .unwrap();
        bytes
    }

    fn enabled() -> crate::config::ObjectsConfig {
        crate::config::ObjectsConfig {
            idle_backfill: true,
        }
    }

    #[tokio::test]
    async fn should_not_start_the_backfill_when_the_config_leaves_it_off() {
        let (_library, _data, state, ids) =
            library_fixture(&["a.pdf"], crate::config::ObjectsConfig::default()).await;
        assert!(!state.start_idle_backfill_with(backfill::test_timing()));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!state.object_jobs.busy().await);
        assert!(state.object_jobs.state(&ids[0]).await.is_none());
        let app = crate::build_router(state, None);
        let progress = json_body(
            app.oneshot(get_request("/api/objects/backfill"))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(progress["enabled"], false);
        assert_eq!(progress["phase"], "disabled");
    }

    #[tokio::test]
    async fn should_derive_only_papers_without_a_current_result_when_backfill_runs() {
        let (_library, _data, state, ids) = library_fixture(&["a.pdf", "b.pdf"], enabled()).await;
        let (current, missing) = (&ids[0], &ids[1]);
        let before = write_ready(&state, current).await;
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            state.backfill_pass(backfill::test_timing()),
        )
        .await
        .unwrap();
        let progress = state.object_backfill.progress().await;
        if !graphics::tool_available() {
            assert_eq!(progress.phase, BackfillPhase::Unavailable);
            return;
        }
        assert_eq!(progress.phase, BackfillPhase::Done, "{progress:?}");
        assert_eq!(progress.total, 2);
        assert_eq!(progress.current_already, 1);
        assert_eq!(progress.derived + progress.failed, 1);
        let directory = state.store.paper_dir(current);
        assert_eq!(
            tokio::fs::read(directory.join(OBJECTS_FILE)).await.unwrap(),
            before,
            "the current result was not rederived"
        );
        let finished = state.object_jobs.state(missing).await.unwrap();
        assert!(
            !matches!(
                finished.phase,
                ObjectsPhase::Pending | ObjectsPhase::Running
            ),
            "{finished:?}"
        );
        // A second pass finds nothing left to do, and does not reread the
        // settled papers' indexes: without one, an unsettled paper would be
        // queued for a fresh build.
        for id in &ids {
            tokio::fs::remove_file(state.store.paper_dir(id).join("reading-index.json"))
                .await
                .unwrap();
        }
        state.backfill_pass(backfill::test_timing()).await;
        let again = state.object_backfill.progress().await;
        assert_eq!(again.derived, 0, "{again:?}");
        assert_eq!(again.current_already + again.failed, 2);
        assert!(!state.object_jobs.busy().await);
    }

    #[tokio::test]
    async fn should_wait_for_an_open_paper_when_backfill_would_compete_with_it() {
        let (_library, _data, state, ids) = library_fixture(&["a.pdf", "b.pdf"], enabled()).await;
        // Queued without a worker, so it stays pending like a paper the
        // reader just opened.
        state
            .object_jobs
            .request(&ids[0], ObjectsPriority::Interactive, None)
            .await;
        assert!(!state.backfill_idle().await);
        let pass = {
            let state = state.clone();
            tokio::spawn(async move { state.backfill_pass(backfill::test_timing()).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(
            state.object_jobs.state(&ids[1]).await.is_none(),
            "nothing is queued behind the open paper"
        );
        if graphics::tool_available() {
            assert_eq!(
                state.object_backfill.progress().await.phase,
                BackfillPhase::Waiting
            );
        }
        pass.abort();
    }

    #[tokio::test]
    async fn should_pause_backfill_while_an_analysis_run_is_active() {
        let (_library, _data, state, ids) = library_fixture(&["a.pdf"], enabled()).await;
        state
            .jobs
            .begin(
                ids[0].clone(),
                "A".into(),
                crate::domain::AnalysisProvider::OpenRouter,
                crate::domain::AnalysisJobKind::Initial,
                None,
            )
            .await
            .unwrap();
        assert!(!state.backfill_idle().await);
        let pass = {
            let state = state.clone();
            tokio::spawn(async move { state.backfill_pass(backfill::test_timing()).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(state.object_jobs.state(&ids[0]).await.is_none());
        assert!(!state.object_jobs.busy().await);
        pass.abort();
    }

    #[tokio::test]
    async fn should_skip_a_failed_paper_until_its_reading_index_changes() {
        let (_library, _data, state, ids) = library_fixture(&["a.pdf"], enabled()).await;
        let id = &ids[0];
        let directory = state.store.paper_dir(id);
        let source = state.source_path(id).await.unwrap();
        let document = load_cached(&source, &directory).await.unwrap().unwrap();
        state
            .object_jobs
            .record_finished(id, ObjectsPhase::Failed, Some(&document.etag))
            .await;
        assert_eq!(
            state.backfill_need(id).await.unwrap(),
            backfill::Need::Failed
        );
        // Rebuilding the reading index gives it a new generation.
        let path = directory.join("reading-index.json");
        let mut cache: Value =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        cache["index"]["text"] = json!("A rebuilt source index.");
        tokio::fs::write(&path, serde_json::to_vec(&cache).unwrap())
            .await
            .unwrap();
        let rebuilt = load_cached(&source, &directory).await.unwrap().unwrap();
        assert_ne!(rebuilt.etag, document.etag);
        assert_eq!(
            state.backfill_need(id).await.unwrap(),
            backfill::Need::Derive(Some(rebuilt.etag))
        );
    }

    #[tokio::test]
    async fn should_queue_a_paper_without_an_index_when_backfill_meets_it() {
        let (_library, _data, state, ids) = library_fixture(&["a.pdf"], enabled()).await;
        let id = &ids[0];
        tokio::fs::remove_file(state.store.paper_dir(id).join("reading-index.json"))
            .await
            .unwrap();
        assert_eq!(
            state.backfill_need(id).await.unwrap(),
            backfill::Need::Derive(None)
        );
        state
            .object_jobs
            .record_finished(id, ObjectsPhase::Failed, None)
            .await;
        assert_eq!(
            state.backfill_need(id).await.unwrap(),
            backfill::Need::Failed,
            "an index build that failed is not retried in the same run"
        );
    }
}
