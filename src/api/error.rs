//! API errors: each maps to a status code and a JSON body `{error, message}`, where
//! `error` is a stable code the frontend can match on.

use std::path::PathBuf;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::ErrorCode;
use serde_json::json;

use super::notes::NotesError;
use crate::store::{self, Record};

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error(transparent)]
    Store(#[from] store::Error),
    #[error(transparent)]
    Notes(#[from] NotesError),
    #[error("{message}")]
    BadRequest { code: &'static str, message: String },
    #[error("no API route {0}")]
    NoRoute(String),
    #[error("the file {0} is missing from the library")]
    FileMissing(PathBuf),
    #[error("the file {0} resolves outside the library")]
    OutsideLibrary(PathBuf),
    #[error("the requested range is outside the file's {length} bytes")]
    RangeNotSatisfiable { length: u64 },
    #[error("could not read {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{message}")]
    Unprocessable { code: &'static str, message: &'static str },
    #[error("{0}")]
    Unavailable(&'static str),
    #[error("a background task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

impl ApiError {
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::BadRequest { code, message: message.into() }
    }

    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        let path = path.into();
        if source.kind() == std::io::ErrorKind::NotFound {
            return Self::FileMissing(path);
        }
        Self::Io { path, source }
    }

    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Store(error) => store_status(error),
            Self::Notes(error) => error.status_and_code(),
            Self::BadRequest { code, .. } => (StatusCode::BAD_REQUEST, code),
            Self::NoRoute(_) => (StatusCode::NOT_FOUND, "no_route"),
            Self::FileMissing(_) => (StatusCode::NOT_FOUND, "file_missing"),
            Self::OutsideLibrary(_) => (StatusCode::FORBIDDEN, "outside_library"),
            Self::Unprocessable { code, .. } => (StatusCode::UNPROCESSABLE_ENTITY, code),
            Self::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "fields_unavailable"),
            Self::RangeNotSatisfiable { .. } => (StatusCode::RANGE_NOT_SATISFIABLE, "range_not_satisfiable"),
            Self::Io { .. } | Self::Task(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }
}

fn store_status(error: &store::Error) -> (StatusCode, &'static str) {
    use store::Error;
    match error {
        Error::NotFound { record, .. } => (
            StatusCode::NOT_FOUND,
            match record {
                Record::Work => "work_not_found",
                Record::Citation => "citation_not_found",
                Record::Assertion => "assertion_not_found",
                Record::Copy => "copy_not_found",
                Record::Person => "person_not_found",
                Record::Venue => "venue_not_found",
                Record::Highlight => "highlight_not_found",
                Record::List => "list_not_found",
                Record::ListNode => "list_node_not_found",
                Record::Tag => "tag_not_found",
                Record::ModelRun => "model_run_not_found",
            },
        ),
        Error::IdConflict(..) | Error::PersonIdConflict(..) | Error::VenueIdConflict(..) => {
            (StatusCode::CONFLICT, "id_conflict")
        }
        Error::ListNameTaken(_) => (StatusCode::CONFLICT, "list_exists"),
        Error::TagNameTaken(_) => (StatusCode::CONFLICT, "tag_exists"),
        Error::WorkAlreadyInList { .. } => (StatusCode::CONFLICT, "item_exists"),
        Error::ListEdgeNotFound { .. } => (StatusCode::NOT_FOUND, "list_edge_not_found"),
        Error::EdgeCycle(_) => (StatusCode::CONFLICT, "edge_cycle"),
        Error::SelfCitation(_) => (StatusCode::UNPROCESSABLE_ENTITY, "self_citation"),
        Error::PassageOutsidePage { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "passage_outside_page"),
        Error::EmptyName => (StatusCode::UNPROCESSABLE_ENTITY, "empty_name"),
        Error::WorkNodeLabel(_) => (StatusCode::UNPROCESSABLE_ENTITY, "work_node_label"),
        Error::OrderMismatch(_) => (StatusCode::UNPROCESSABLE_ENTITY, "order_mismatch"),
        Error::Sql(rusqlite::Error::SqliteFailure(failure, _))
            if failure.code == ErrorCode::ConstraintViolation =>
        {
            // A foreign key names a row that does not exist, or a CHECK refused a value.
            (StatusCode::UNPROCESSABLE_ENTITY, "constraint_violation")
        }
        Error::Sql(_)
        | Error::UnknownField { .. }
        | Error::SchemaTooNew { .. }
        | Error::MigrationForeignKey { .. }
        | Error::OverBudget { .. } => (StatusCode::INTERNAL_SERVER_ERROR, "storage"),
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        let mut body = json!({ "error": code, "message": self.to_string() });
        if let Self::Store(store::Error::EdgeCycle(cycle)) = &self {
            body["cycle"] = json!(cycle);
        }
        let mut response = (status, Json(body)).into_response();
        if let Self::RangeNotSatisfiable { length } = self
            && let Ok(value) = HeaderValue::from_str(&format!("bytes */{length}"))
        {
            response.headers_mut().insert(header::CONTENT_RANGE, value);
        }
        response
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        Self::bad_request("invalid_body", rejection.body_text())
    }
}

impl From<QueryRejection> for ApiError {
    fn from(rejection: QueryRejection) -> Self {
        Self::bad_request("invalid_query", rejection.body_text())
    }
}

impl From<PathRejection> for ApiError {
    fn from(rejection: PathRejection) -> Self {
        Self::bad_request("invalid_path", rejection.body_text())
    }
}
