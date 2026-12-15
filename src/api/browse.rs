//! The library, works, copies, people, venues and citation reads.

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use super::error::ApiError;
use super::{AppState, PathParam, QueryParams};
use crate::model::{CopyId, PersonId, VenueId, WorkId, Year};
use crate::store::{
    CopyDetail, LibraryEntry, Neighbourhood, Paged, Paging, PersonDetail, Search, VenueDetail, WorkCard,
    WorkDetail,
};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 500;
const MAX_HOPS: u32 = 3;
const DEFAULT_NEIGHBOURS: u32 = 200;
const MAX_NEIGHBOURS: u32 = 2000;

/// `?q=&offset=&limit=`
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    q: Option<String>,
    offset: Option<u32>,
    limit: Option<u32>,
}

impl ListQuery {
    fn paging(&self) -> Paging {
        paging(self.offset, self.limit)
    }

    fn search(&self) -> Search {
        Search::new(self.q.as_deref().unwrap_or_default())
    }
}

/// `?offset=&limit=`
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageQuery {
    offset: Option<u32>,
    limit: Option<u32>,
}

fn paging(offset: Option<u32>, limit: Option<u32>) -> Paging {
    Paging { offset: offset.unwrap_or(0), limit: limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) }
}

pub async fn library(
    State(state): State<AppState>,
    QueryParams(query): QueryParams<ListQuery>,
) -> Result<Json<Paged<LibraryEntry>>, ApiError> {
    let (search, paging) = (query.search(), query.paging());
    Ok(Json(state.db.read(move |store| store.library(&search, paging)).await?))
}

pub async fn search_works(
    State(state): State<AppState>,
    QueryParams(query): QueryParams<ListQuery>,
) -> Result<Json<Paged<WorkCard>>, ApiError> {
    let (search, paging) = (query.search(), query.paging());
    Ok(Json(state.db.read(move |store| store.search_works(&search, paging)).await?))
}

pub async fn work(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
) -> Result<Json<WorkDetail>, ApiError> {
    Ok(Json(state.db.read(move |store| store.work_detail(work)).await?))
}

pub async fn references(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
    QueryParams(query): QueryParams<PageQuery>,
) -> Result<Json<Paged<WorkCard>>, ApiError> {
    let paging = paging(query.offset, query.limit);
    Ok(Json(state.db.read(move |store| store.cited_works(work, paging)).await?))
}

pub async fn cited_by(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
    QueryParams(query): QueryParams<PageQuery>,
) -> Result<Json<Paged<WorkCard>>, ApiError> {
    let paging = paging(query.offset, query.limit);
    Ok(Json(state.db.read(move |store| store.citing_works(work, paging)).await?))
}

/// `?hops=1..3&limit=`
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NeighbourhoodQuery {
    hops: Option<u32>,
    limit: Option<u32>,
}

pub async fn neighbourhood(
    State(state): State<AppState>,
    PathParam(work): PathParam<WorkId>,
    QueryParams(query): QueryParams<NeighbourhoodQuery>,
) -> Result<Json<Neighbourhood>, ApiError> {
    let hops = query.hops.unwrap_or(1);
    if !(1..=MAX_HOPS).contains(&hops) {
        return Err(ApiError::bad_request("invalid_query", format!("hops must be 1 to {MAX_HOPS}")));
    }
    let limit = query.limit.unwrap_or(DEFAULT_NEIGHBOURS).clamp(1, MAX_NEIGHBOURS);
    Ok(Json(state.db.read(move |store| store.neighbourhood(work, hops, limit)).await?))
}

/// `?since=YEAR`: count co-authorship from that year on.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonQuery {
    since: Option<i32>,
}

pub async fn person(
    State(state): State<AppState>,
    PathParam(person): PathParam<PersonId>,
    QueryParams(query): QueryParams<PersonQuery>,
) -> Result<Json<PersonDetail>, ApiError> {
    let since = query.since.map(Year);
    Ok(Json(state.db.read(move |store| store.person_detail(person, since)).await?))
}

/// `?year=&offset=&limit=`
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueQuery {
    year: Option<i32>,
    offset: Option<u32>,
    limit: Option<u32>,
}

pub async fn venue(
    State(state): State<AppState>,
    PathParam(venue): PathParam<VenueId>,
    QueryParams(query): QueryParams<VenueQuery>,
) -> Result<Json<VenueDetail>, ApiError> {
    let (year, paging) = (query.year.map(Year), paging(query.offset, query.limit));
    Ok(Json(state.db.read(move |store| store.venue_detail(venue, year, paging)).await?))
}

pub async fn copy(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
) -> Result<Json<CopyDetail>, ApiError> {
    Ok(Json(state.db.read(move |store| store.copy_detail(copy)).await?))
}
