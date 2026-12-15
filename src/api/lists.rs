//! Reading lists: create, rename, archive and delete them; add, edit and remove their
//! nodes and edges; and reorder them.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer};

use super::error::ApiError;
use super::{AppState, JsonBody, PathParam, QueryParams};
use crate::model::{ListId, ListNodeId, WorkId};
use crate::store::{
    ListDetail, ListEdge, ListNode, ListNodePatch, ListOrder, ListPatch, ListSummary, NewListNode,
    OrderStrategy,
};

/// A present field, even `null`, is `Some`; an absent one stays `None` by default.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// `?work=`: only lists holding that work.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListsQuery {
    work: Option<WorkId>,
}

pub async fn lists(
    State(state): State<AppState>,
    QueryParams(query): QueryParams<ListsQuery>,
) -> Result<Json<Vec<ListSummary>>, ApiError> {
    Ok(Json(state.db.read(move |store| store.lists(query.work)).await?))
}

pub async fn work_lists(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
) -> Result<Json<Vec<ListSummary>>, ApiError> {
    let lists = state
        .db
        .read(move |store| {
            store.work_card(work)?;
            store.lists(Some(work))
        })
        .await?;
    Ok(Json(lists))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    name: String,
    description: Option<String>,
}

pub async fn create(
    State(state): State<AppState>,
    JsonBody(body): JsonBody<CreateBody>,
) -> Result<(StatusCode, Json<ListDetail>), ApiError> {
    let list =
        state.db.write(move |store| store.create_list(&body.name, body.description.as_deref())).await?;
    Ok((StatusCode::CREATED, Json(list)))
}

pub async fn list(
    State(state): State<AppState>,
    PathParam(list): PathParam<ListId>,
) -> Result<Json<ListDetail>, ApiError> {
    Ok(Json(state.db.read(move |store| store.list(list)).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    name: Option<String>,
    #[expect(clippy::option_option, reason = "an absent description is kept, a null one cleared")]
    #[serde(default, deserialize_with = "present")]
    description: Option<Option<String>>,
    archived: Option<bool>,
}

pub async fn update(
    State(state): State<AppState>,
    PathParam(list): PathParam<ListId>,
    JsonBody(body): JsonBody<UpdateBody>,
) -> Result<Json<ListSummary>, ApiError> {
    let patch = ListPatch { name: body.name, description: body.description, archived: body.archived };
    Ok(Json(state.db.write(move |store| store.update_list(list, &patch)).await?))
}

pub async fn remove(
    State(state): State<AppState>,
    PathParam(list): PathParam<ListId>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.delete_list(list)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn add_node(
    State(state): State<AppState>,
    PathParam(list): PathParam<ListId>,
    JsonBody(node): JsonBody<NewListNode>,
) -> Result<(StatusCode, Json<ListNode>), ApiError> {
    let node = state.db.write(move |store| store.add_list_node(list, &node)).await?;
    Ok((StatusCode::CREATED, Json(node)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeBody {
    label: Option<String>,
    #[expect(clippy::option_option, reason = "an absent note is kept, a null one cleared")]
    #[serde(default, deserialize_with = "present")]
    note: Option<Option<String>>,
}

pub async fn update_node(
    State(state): State<AppState>,
    PathParam((list, node)): PathParam<(ListId, ListNodeId)>,
    JsonBody(body): JsonBody<NodeBody>,
) -> Result<Json<ListNode>, ApiError> {
    let patch = ListNodePatch { label: body.label, note: body.note };
    Ok(Json(state.db.write(move |store| store.update_list_node(list, node, &patch)).await?))
}

pub async fn remove_node(
    State(state): State<AppState>,
    PathParam((list, node)): PathParam<(ListId, ListNodeId)>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.remove_list_node(list, node)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn add_edge(
    State(state): State<AppState>,
    PathParam(list): PathParam<ListId>,
    JsonBody(edge): JsonBody<ListEdge>,
) -> Result<(StatusCode, Json<ListEdge>), ApiError> {
    let edge = state.db.write(move |store| store.add_list_edge(list, edge)).await?;
    Ok((StatusCode::CREATED, Json(edge)))
}

pub async fn remove_edge(
    State(state): State<AppState>,
    PathParam(list): PathParam<ListId>,
    JsonBody(edge): JsonBody<ListEdge>,
) -> Result<StatusCode, ApiError> {
    state.db.write(move |store| store.remove_list_edge(list, edge)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `{"nodes": [...]}` with every node once, or `{"strategy": "year" | "topological"}`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum OrderBody {
    Nodes { nodes: Vec<ListNodeId> },
    Strategy { strategy: OrderStrategy },
}

pub async fn order(
    State(state): State<AppState>,
    PathParam(list): PathParam<ListId>,
    JsonBody(body): JsonBody<OrderBody>,
) -> Result<Json<ListDetail>, ApiError> {
    let order = match body {
        OrderBody::Nodes { nodes } => ListOrder::Nodes(nodes),
        OrderBody::Strategy { strategy } => ListOrder::Strategy(strategy),
    };
    Ok(Json(state.db.write(move |store| store.order_list(list, &order)).await?))
}
