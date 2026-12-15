//! A copy's model fields, and requests to run the model tasks it lacks. A request runs
//! in the server process with the configured models, one task after another, and is
//! recorded in the ledger like any other run.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;

use super::error::ApiError;
use super::{AppState, PathParam};
use crate::config::Models;
use crate::fields::{Runner, TASKS};
use crate::model::{CopyId, Task};
use crate::store::CopyFields;

/// Where the last request for a copy's fields stands, while the server runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RequestState {
    Running,
    Done,
    /// A task could not run, for example over budget. A run that was recorded and
    /// failed shows in the copy's runs instead.
    Failed {
        error: String,
    },
}

/// Runs model tasks for the server.
pub struct FieldRuns {
    runner: Arc<Runner>,
    requests: Mutex<HashMap<CopyId, RequestState>>,
}

impl std::fmt::Debug for FieldRuns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FieldRuns").field("requests", &*self.requests()).finish_non_exhaustive()
    }
}

impl FieldRuns {
    #[must_use]
    pub fn new(runner: Arc<Runner>) -> Self {
        Self { runner, requests: Mutex::new(HashMap::new()) }
    }

    fn requests(&self) -> std::sync::MutexGuard<'_, HashMap<CopyId, RequestState>> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn state(&self, copy: CopyId) -> Option<RequestState> {
        self.requests().get(&copy).cloned()
    }
}

#[derive(Debug, Serialize)]
pub struct FieldsResponse {
    #[serde(flatten)]
    fields: CopyFields,
    request: Option<RequestState>,
}

fn preferred(models: Models) -> impl Fn(Task) -> &'static str {
    move |task| models.for_task(task).id()
}

pub async fn fields(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
) -> Result<Json<FieldsResponse>, ApiError> {
    let models = state.models;
    let fields = state.db.read(move |store| store.copy_fields(copy, preferred(models))).await?;
    let request = state.field_runs.as_ref().and_then(|runs| runs.state(copy));
    Ok(Json(FieldsResponse { fields, request }))
}

/// Queues the configured tasks for the copy; a task that already succeeded with its
/// model and prompt is skipped. A copy with no work gets structure alone.
pub async fn request_fields(
    State(state): State<AppState>,
    PathParam(copy): PathParam<CopyId>,
) -> Result<(StatusCode, Json<RequestState>), ApiError> {
    let Some(runs) = state.field_runs.clone() else {
        return Err(ApiError::Unavailable(
            "model calls are not configured: set [providers] key files and [budget] max_usd in the config file",
        ));
    };
    let card = state.db.read(move |store| store.copy_card(copy)).await?;
    if card.page_count.unwrap_or(0) == 0 {
        return Err(ApiError::Unprocessable {
            code: "not_extracted",
            message: "the copy has no extracted pages to run models on",
        });
    }
    let plan: Vec<_> = TASKS
        .into_iter()
        .filter(|&task| task == Task::Structure || card.work.is_some())
        .map(|task| (task, state.models.for_task(task)))
        .collect();
    if plan.iter().any(|(_, model)| !runs.runner.clients.has(model.provider())) {
        return Err(ApiError::Unavailable(
            "no key could be read for a configured model's provider: check [providers] api_key_file in the config file",
        ));
    }
    {
        let mut requests = runs.requests();
        if requests.get(&copy) == Some(&RequestState::Running) {
            return Ok((StatusCode::ACCEPTED, Json(RequestState::Running)));
        }
        requests.insert(copy, RequestState::Running);
    }
    tokio::spawn(async move {
        let errors = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&errors);
        let progress = move |outcome: crate::fields::Result<&crate::fields::Outcome>| {
            if let Err(error) = outcome {
                seen.lock().unwrap_or_else(PoisonError::into_inner).push(error.to_string());
            }
        };
        let result = Arc::clone(&runs.runner).run_jobs(vec![(copy, plan)], 1, progress).await;
        let mut errors = std::mem::take(&mut *errors.lock().unwrap_or_else(PoisonError::into_inner));
        if let Err(error) = result {
            errors.push(error.to_string());
        }
        let end = if errors.is_empty() {
            RequestState::Done
        } else {
            RequestState::Failed { error: errors.join("; ") }
        };
        runs.requests().insert(copy, end);
    });
    Ok((StatusCode::ACCEPTED, Json(RequestState::Running)))
}
