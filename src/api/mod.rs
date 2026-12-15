//! The HTTP API that `lysilogy serve` runs, and the built frontend it serves.
//!
//! Routes follow the ontology: works, copies, people and venues are nodes; references,
//! citing works and neighbourhoods are graph reads; highlights, notes, reading state,
//! history and lists are the reader's layer. Every error is JSON `{error, message}`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequest, FromRequestParts};
use axum::routing::{delete, get, post, put};

mod browse;
mod curation;
mod db;
mod error;
mod fields;
mod files;
mod lists;
mod notes;
mod reader;

pub use db::Db;
pub use error::ApiError;
pub use fields::FieldRuns;
pub use files::{ByteRange, RangeRequest, parse_range};
pub use notes::{NoteDocument, NotesDir, NotesError};

/// Where the server finds what it serves besides the store.
#[derive(Debug, Clone)]
pub struct Config {
    /// The library root that copies' paths are relative to.
    pub library: PathBuf,
    /// The directory of reader notes.
    pub notes: PathBuf,
    pub vimrc: PathBuf,
    /// The built frontend (`web/dist`); without it only the API is served.
    pub web: Option<PathBuf>,
    /// The model whose fields are shown for each task.
    pub models: crate::config::Models,
    /// Runs requested model tasks; without it, requests are refused.
    pub field_runs: Option<Arc<FieldRuns>>,
}

#[derive(Clone)]
pub struct AppState {
    db: Db,
    library: Arc<PathBuf>,
    notes: NotesDir,
    vimrc: Arc<PathBuf>,
    web: Option<Arc<PathBuf>>,
    models: crate::config::Models,
    field_runs: Option<Arc<FieldRuns>>,
}

/// A JSON request body; a body that does not parse is a 400 with a JSON error.
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub struct JsonBody<T>(pub T);

/// Query parameters; ones that do not parse are a 400 with a JSON error.
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(ApiError))]
pub struct QueryParams<T>(pub T);

/// Path parameters; ones that do not parse are a 400 with a JSON error.
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub struct PathParam<T>(pub T);

pub fn router(db: Db, config: Config) -> Router {
    let state = AppState {
        db,
        library: Arc::new(config.library),
        notes: NotesDir::new(config.notes),
        vimrc: Arc::new(config.vimrc),
        web: config.web.map(Arc::new),
        models: config.models,
        field_runs: config.field_runs,
    };
    let notes = Router::new()
        .route("/api/copies/{copy}/note", get(reader::read_note).put(reader::save_note))
        .route("/api/copies/{copy}/note/open", post(reader::open_note))
        // A 2 MiB note can grow up to sixfold as escaped JSON.
        .layer(DefaultBodyLimit::max(notes::MAX_NOTE_BYTES * 6 + 4096));
    Router::new()
        .route("/api/library", get(browse::library))
        .route("/api/works", get(browse::search_works))
        .route("/api/works/{work}", get(browse::work))
        .route("/api/works/{work}/references", get(browse::references))
        .route("/api/works/{work}/cited-by", get(browse::cited_by))
        .route("/api/works/{work}/neighbourhood", get(browse::neighbourhood))
        .route("/api/works/{work}/reading-state", put(reader::set_reading_state))
        .route("/api/works/{work}/history", get(reader::work_history))
        .route("/api/works/{work}/lists", get(lists::work_lists))
        .route("/api/works/{work}/tags", get(curation::work_tags))
        .route("/api/works/{work}/tags/{tag}", put(curation::tag_work).delete(curation::untag_work))
        .route(
            "/api/works/{work}/mark",
            get(curation::work_mark).put(curation::set_work_mark).delete(curation::clear_work_mark),
        )
        .route("/api/tags", get(curation::tags).post(curation::create_tag))
        .route("/api/tags/{tag}", axum::routing::patch(curation::update_tag).delete(curation::delete_tag))
        .route("/api/people/{person}", get(browse::person))
        .route("/api/venues/{venue}", get(browse::venue))
        .route("/api/copies/{copy}", get(browse::copy))
        .route("/api/copies/{copy}/file", get(files::copy_file))
        .route("/api/copies/{copy}/pages", get(reader::pages))
        .route("/api/copies/{copy}/text", get(reader::text))
        .route("/api/copies/{copy}/highlights", get(reader::highlights).post(reader::add_highlight))
        .route("/api/copies/{copy}/position", get(reader::position))
        .route("/api/copies/{copy}/fields", get(fields::fields).post(fields::request_fields))
        .route("/api/highlights/{highlight}", delete(reader::delete_highlight))
        .route("/api/notes/vimrc", get(reader::vimrc))
        .route("/api/history", get(reader::history))
        .route("/api/history/events", post(reader::record_events))
        .route("/api/history/inspected", get(reader::inspected))
        .route("/api/lists", get(lists::lists).post(lists::create))
        .route("/api/lists/{list}", get(lists::list).patch(lists::update).delete(lists::remove))
        .route("/api/lists/{list}/nodes", post(lists::add_node))
        .route(
            "/api/lists/{list}/nodes/{node}",
            axum::routing::patch(lists::update_node).delete(lists::remove_node),
        )
        .route("/api/lists/{list}/edges", post(lists::add_edge).delete(lists::remove_edge))
        .route("/api/lists/{list}/order", put(lists::order))
        .merge(notes)
        .fallback(files::frontend)
        .with_state(state)
}

/// Serves `router` on `bind` until Ctrl-C or SIGTERM, then finishes open requests.
pub async fn serve(bind: SocketAddr, router: Router) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind).await?;
    println!("serving on http://{}", listener.local_addr()?);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        })
        .await
}
