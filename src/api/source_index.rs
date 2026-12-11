use axum::{
    Json, Router,
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use super::{AppState, parse_id};
use crate::{
    Error, Result,
    domain::PaperId,
    source_index::{BuildPriority, IndexDocument, ReadingIndex},
};

mod jobs;
pub(super) use jobs::IndexJobs;

const CACHE_CONTROL: &str = "private, max-age=2592000, must-revalidate";

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/papers/{id}/reading-index", get(reading_index))
}

impl AppState {
    /// Uses a separate local extraction index; no model or analysis is necessary.
    pub async fn reading_index(&self, id: &PaperId, refresh: bool) -> Result<ReadingIndex> {
        Ok(self
            .reading_index_document(id, refresh, BuildPriority::Interactive)
            .await?
            .index
            .clone())
    }

    pub(super) async fn reading_index_document(
        &self,
        id: &PaperId,
        refresh: bool,
        priority: BuildPriority,
    ) -> Result<std::sync::Arc<IndexDocument>> {
        let source = self.source_path(id).await?;
        self.reading_indexes
            .get_or_build(
                source,
                self.store.paper_dir(id),
                refresh,
                priority,
                self.tools_extract.clone(),
            )
            .await
    }
}

#[derive(Default, Deserialize)]
struct Options {
    #[serde(default)]
    refresh: bool,
    #[serde(default)]
    priority: BuildPriority,
}

async fn reading_index(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(options): Query<Options>,
    headers: HeaderMap,
) -> Result<Response> {
    let priority = match headers.get("x-reading-priority") {
        Some(value) => match value.to_str().unwrap_or("") {
            "background" => BuildPriority::Background,
            "interactive" => BuildPriority::Interactive,
            _ => {
                return Err(Error::InvalidRequest(
                    "X-Reading-Priority must be background or interactive.".into(),
                ));
            }
        },
        None => options.priority,
    };
    let id = parse_id(&id)?;
    let document = state
        .reading_index_document(&id, options.refresh, priority)
        .await?;
    // Once the background graphics step has finished for this exact index,
    // serve its figure regions; the etag changes so readers revalidate.
    let graphics = crate::objects::load_ready(&state.store.paper_dir(&id), &id, &document).await;
    let etag = graphics.as_ref().map_or_else(
        || document.etag.clone(),
        |artifact| graphics_etag(&document.etag, &artifact.figure_detector_generation),
    );
    let unchanged = !options.refresh
        && headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
            value.to_str().is_ok_and(|value| {
                value.split(',').any(|candidate| {
                    let candidate = candidate.trim();
                    candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
                })
            })
        });
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else if let Some(artifact) = &graphics {
        let mut index = document.index.clone();
        index.figures = crate::objects::figures_with_graphics(&document, artifact);
        Json(&index).into_response()
    } else {
        Json(&document.index).into_response()
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CACHE_CONTROL),
    );
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).map_err(|error| Error::Task(error.to_string()))?,
    );
    Ok(response)
}

/// `"<index>"` becomes `"<index>-g<graphics>"`: distinct per graphics result,
/// and still recognisably derived from the index generation.
fn graphics_etag(index_etag: &str, detector_generation: &str) -> String {
    let index = index_etag.trim_matches('"');
    let graphics = detector_generation.get(..16).unwrap_or(detector_generation);
    format!("\"{index}-g{graphics}\"")
}

#[cfg(test)]
mod tests;
