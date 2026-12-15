//! The reader's routes: page words and text, highlights, notes, reading state, position
//! and history.

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;

use super::error::ApiError;
use super::notes::{NoteDocument, NoteTemplate, NotesError, VimrcDocument, read_vimrc};
use super::{AppState, JsonBody, PathParam, QueryParams};
use crate::model::{
    ContentHash, CopyId, EventKind, HighlightId, HighlightKind, ListId, NotePath, PageNumber, ReadingStatus,
    SessionId, Timestamp, WordIndex, WorkId,
};
use crate::store::{
    EventsRecorded, Highlight, HistoryQuery, InspectedWork, NewEvent, NewHighlight, PageWords, Position,
    ReadingState, Search, Timeline, WorkHistory,
};

const DEFAULT_PAGE_SPAN: u32 = 20;
const MAX_PAGE_SPAN: u32 = 100;
const MAX_HIGHLIGHT_NOTE_BYTES: usize = 64 * 1024;
const MAX_EVENTS: usize = 500;
const DEFAULT_HISTORY: u32 = 200;
const MAX_HISTORY: u32 = 1000;

/// `?first=&last=`: pages counted from 1, at most 100 at a time.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PagesQuery {
    first: Option<PageNumber>,
    last: Option<PageNumber>,
}

pub async fn pages(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
    QueryParams(query): QueryParams<PagesQuery>,
) -> Result<Json<Vec<PageWords>>, ApiError> {
    let first = query.first.unwrap_or(PageNumber::FIRST);
    let last =
        query.last.unwrap_or(PageNumber::from_index(first.index().saturating_add(DEFAULT_PAGE_SPAN - 1)));
    if last < first || last.get() - first.get() >= MAX_PAGE_SPAN {
        return Err(ApiError::bad_request(
            "invalid_query",
            format!("ask for 1 to {MAX_PAGE_SPAN} pages, first to last"),
        ));
    }
    Ok(Json(state.db.read(move |store| store.page_words(copy, first, last)).await?))
}

/// The copy's whole text, with a `[page N]` line before each page.
pub async fn text(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
) -> Result<Response, ApiError> {
    let text = state
        .db
        .read(move |store| {
            store.copy_card(copy)?;
            store.page_marked_text(copy)
        })
        .await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response())
}

pub async fn highlights(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
) -> Result<Json<Vec<Highlight>>, ApiError> {
    Ok(Json(state.db.read(move |store| store.highlights(copy)).await?))
}

/// A highlight over the copy's words `start_word` through `end_word`, on one page.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HighlightBody {
    start_word: WordIndex,
    end_word: WordIndex,
    #[serde(default = "note_kind")]
    kind: HighlightKind,
    #[serde(default)]
    note: String,
}

const fn note_kind() -> HighlightKind {
    HighlightKind::Note
}

pub async fn add_highlight(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
    JsonBody(body): JsonBody<HighlightBody>,
) -> Result<(StatusCode, Json<Highlight>), ApiError> {
    if body.note.len() > MAX_HIGHLIGHT_NOTE_BYTES {
        return Err(ApiError::bad_request("note_too_large", "a highlight's note must be at most 64 KiB"));
    }
    let new = NewHighlight {
        start_word: body.start_word,
        end_word: body.end_word,
        kind: body.kind,
        note: body.note,
    };
    let highlight = state.db.write(move |store| store.add_highlight(copy, &new)).await?;
    Ok((StatusCode::CREATED, Json(highlight)))
}

pub async fn delete_highlight(
    State(state): State<AppState>,
    PathParam(highlight): PathParam<HighlightId>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.delete_highlight(highlight)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn position(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
) -> Result<Json<Option<Position>>, ApiError> {
    let position = state
        .db
        .read(move |store| {
            store.copy_card(copy)?;
            store.position(copy)
        })
        .await?;
    Ok(Json(position))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingStateBody {
    status: ReadingStatus,
}

pub async fn set_reading_state(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
    JsonBody(body): JsonBody<ReadingStateBody>,
) -> Result<Json<ReadingState>, ApiError> {
    Ok(Json(state.db.write(move |store| store.set_reading_status(work, body.status)).await?))
}

pub async fn work_history(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
) -> Result<Json<WorkHistory>, ApiError> {
    Ok(Json(state.db.read(move |store| store.work_history(work)).await?))
}

/// The copy's note file: the one recorded for its work, or one named after the file.
/// With `claim`, a work without a recorded note records this one, so the note stays
/// with the work when its file moves.
async fn note_for(state: &AppState, copy: CopyId, claim: bool) -> Result<(NotePath, NoteTemplate), ApiError> {
    let card = state.db.read(move |store| store.copy_card(copy)).await?;
    let named = NotePath::for_file(&card.path);
    let path = match card.work {
        Some(work) if claim => {
            let named = named.clone();
            state.db.write(move |store| store.claim_note_path(work, &named)).await?
        }
        Some(work) => state.db.read(move |store| store.note_path(work)).await?.unwrap_or(named),
        None => named,
    };
    let file = std::path::absolute(state.library.join(card.path.as_str()))
        .map_err(|error| ApiError::io(state.library.as_path(), error))?;
    let source_url =
        reqwest::Url::from_file_path(&file).map_or_else(|()| file.display().to_string(), String::from);
    let source_title = card.path.as_str().rsplit('/').next().unwrap_or_default();
    let source_title = source_title.rsplit_once('.').map_or(source_title, |(stem, _)| stem).to_owned();
    let template = NoteTemplate { created_at: chrono::Local::now().fixed_offset(), source_title, source_url };
    Ok((path, template))
}

async fn on_notes<T: Send + 'static>(
    state: &AppState,
    operation: impl FnOnce(&super::NotesDir) -> Result<T, NotesError> + Send + 'static,
) -> Result<T, ApiError> {
    let notes = state.notes.clone();
    Ok(tokio::task::spawn_blocking(move || operation(&notes)).await??)
}

pub async fn read_note(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
) -> Result<Json<NoteDocument>, ApiError> {
    let (path, _) = note_for(&state, copy, false).await?;
    Ok(Json(on_notes(&state, move |notes| notes.read(&path)).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveNoteBody {
    text: String,
    /// The revision being replaced; `null` when creating the note.
    revision: Option<ContentHash>,
}

pub async fn save_note(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
    JsonBody(body): JsonBody<SaveNoteBody>,
) -> Result<Json<NoteDocument>, ApiError> {
    let (path, _) = note_for(&state, copy, true).await?;
    Ok(Json(on_notes(&state, move |notes| notes.save(&path, &body.text, body.revision)).await?))
}

/// The reader's local time, so a new note's date is the reader's date.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenNoteBody {
    created_at: Option<String>,
}

pub async fn open_note(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
    JsonBody(body): JsonBody<OpenNoteBody>,
) -> Result<Json<NoteDocument>, ApiError> {
    let created_at = match body.created_at.as_deref() {
        Some(text) => Some(DateTime::<FixedOffset>::parse_from_rfc3339(text).map_err(|_| {
            ApiError::bad_request("invalid_body", "created_at must be an RFC 3339 time with an offset")
        })?),
        None => None,
    };
    let (path, mut template) = note_for(&state, copy, true).await?;
    if let Some(created_at) = created_at {
        template.created_at = created_at;
    }
    Ok(Json(on_notes(&state, move |notes| notes.open(&path, &template)).await?))
}

pub async fn vimrc(State(state): State<AppState>) -> Result<Response, ApiError> {
    let path = state.vimrc.clone();
    let document: VimrcDocument = tokio::task::spawn_blocking(move || read_vimrc(&path)).await??;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(document)).into_response())
}

/// `?before=&kinds=a,b&q=&limit=`
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryParams {
    before: Option<Timestamp>,
    kinds: Option<String>,
    q: Option<String>,
    limit: Option<u32>,
}

pub async fn history(
    State(state): State<AppState>,
    QueryParams(params): QueryParams<HistoryParams>,
) -> Result<Json<Timeline>, ApiError> {
    let kinds = params
        .kinds
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .filter(|kind| !kind.is_empty())
        .map(|kind| {
            kind.parse::<EventKind>()
                .map_err(|error| ApiError::bad_request("invalid_query", error.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let query = HistoryQuery {
        before: params.before,
        kinds,
        search: Search::new(params.q.as_deref().unwrap_or_default()),
        limit: params.limit.unwrap_or(DEFAULT_HISTORY).clamp(1, MAX_HISTORY),
    };
    Ok(Json(state.db.read(move |store| store.history(&query)).await?))
}

/// `?limit=`
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectedParams {
    limit: Option<u32>,
}

pub async fn inspected(
    State(state): State<AppState>,
    QueryParams(params): QueryParams<InspectedParams>,
) -> Result<Json<Vec<InspectedWork>>, ApiError> {
    let limit = params.limit.unwrap_or(DEFAULT_HISTORY).clamp(1, MAX_HISTORY);
    Ok(Json(state.db.read(move |store| store.inspected_works(limit)).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventBody {
    at: Timestamp,
    session: SessionId,
    client_seq: u32,
    kind: EventKind,
    work: Option<WorkId>,
    copy: Option<CopyId>,
    list: Option<ListId>,
    page: Option<PageNumber>,
    dwell_ms: Option<u32>,
    payload: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsBody {
    events: Vec<EventBody>,
}

/// `POST /api/history/events`. The body is JSON whatever its content type, because
/// `navigator.sendBeacon` sends `text/plain`.
pub async fn record_events(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<EventsRecorded>, ApiError> {
    let body: EventsBody = serde_json::from_slice(&body)
        .map_err(|error| ApiError::bad_request("invalid_body", error.to_string()))?;
    if body.events.len() > MAX_EVENTS {
        return Err(ApiError::bad_request(
            "too_many_events",
            format!("send at most {MAX_EVENTS} events at once"),
        ));
    }
    let events: Vec<NewEvent> = body
        .events
        .into_iter()
        .map(|event| NewEvent {
            at: event.at,
            session: event.session,
            client_seq: event.client_seq,
            kind: event.kind,
            work: event.work,
            copy: event.copy,
            list: event.list,
            page: event.page,
            dwell_ms: event.dwell_ms,
            payload: event.payload,
        })
        .collect();
    Ok(Json(state.db.write(move |store| store.record_events(&events)).await?))
}
