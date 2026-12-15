//! Tags and marks on works.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;

use super::error::ApiError;
use super::{AppState, JsonBody, PathParam};
use crate::model::{TagColor, TagId, WorkId, WorkMark};
use crate::store::{MarkState, Store, Tag};

pub async fn tags(State(state): State<AppState>) -> Result<Json<Vec<Tag>>, ApiError> {
    Ok(Json(state.db.read(Store::tags).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTagBody {
    name: String,
    color: TagColor,
}

pub async fn create_tag(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<CreateTagBody>,
) -> Result<(StatusCode, Json<Tag>), ApiError> {
    let tag = state.db.write(move |store| store.create_tag(&body.name, body.color)).await?;
    Ok((StatusCode::CREATED, Json(tag)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateTagBody {
    name: Option<String>,
    color: Option<TagColor>,
}

pub async fn update_tag(
    State(state): State<AppState>,
    PathParam(tag): PathParam<TagId>,
    JsonBody(body): JsonBody<UpdateTagBody>,
) -> Result<Json<Tag>, ApiError> {
    Ok(Json(state.db.write(move |store| store.update_tag(tag, body.name.as_deref(), body.color)).await?))
}

pub async fn delete_tag(
    State(state): State<AppState>,
    PathParam(tag): PathParam<TagId>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.delete_tag(tag)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn work_tags(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
) -> Result<Json<Vec<Tag>>, ApiError> {
    Ok(Json(state.db.read(move |store| store.work_tags(work)).await?))
}

pub async fn tag_work(
    State(state): State<AppState>,
    PathParam((work, tag)): PathParam<(WorkId, TagId)>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.tag_work(work, tag)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn untag_work(
    State(state): State<AppState>,
    PathParam((work, tag)): PathParam<(WorkId, TagId)>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.untag_work(work, tag)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn work_mark(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
) -> Result<Json<Option<MarkState>>, ApiError> {
    Ok(Json(state.db.read(move |store| store.work_mark(work)).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkBody {
    mark: WorkMark,
    note: Option<String>,
}

pub async fn set_work_mark(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
    JsonBody(body): JsonBody<MarkBody>,
) -> Result<Json<MarkState>, ApiError> {
    Ok(Json(state.db.write(move |store| store.set_work_mark(work, body.mark, body.note.as_deref())).await?))
}

pub async fn clear_work_mark(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.clear_work_mark(work)).await?;
    Ok(StatusCode::NO_CONTENT)
}
