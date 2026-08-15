//! Tokito Companion sync HTTP surface (`/v1/companion/*`).
//!
//! Enabled when `TOKITO_AI_JWT_SECRET` is set and the companion store can open
//! under `TOKITO_AI_DATA_DIR`. Otherwise routes answer
//! `503 {"status":"companion_unavailable"}`.

mod store;

pub use store::{
    ArtifactMeta, BomLine, CompanionStore, DesignSummary, ProjectDetail, ProjectListItem,
    ProjectSnapshot, Proposal, StoreError, SyncBootstrap, SyncCommand, SyncConflict, SyncDevice,
    SyncEvent, SyncResource, MAX_ARTIFACT_BYTES, MAX_REPLAY_EVENTS,
};

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse,
    },
    Json,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::{convert::Infallible, time::Duration};
use tokito_ai_auth::validate_token;

pub struct CompanionState {
    pub jwt_secret: String,
    pub store: Arc<CompanionStore>,
}

impl CompanionState {
    pub fn new(jwt_secret: String, store: Arc<CompanionStore>) -> Self {
        Self { jwt_secret, store }
    }
}

/// Build companion state from the environment, or `None` if disabled.
pub fn companion_from_env() -> Option<Arc<CompanionState>> {
    let jwt_secret = std::env::var("TOKITO_AI_JWT_SECRET")
        .ok()
        .filter(|v| !v.trim().is_empty())?;
    let data_dir = std::env::var("TOKITO_AI_DATA_DIR").unwrap_or_else(|_| "data".into());
    let store = match CompanionStore::open(PathBuf::from(data_dir).as_path()) {
        Ok(store) => Arc::new(store),
        Err(err) => {
            tracing::warn!(%err, "companion disabled: cannot open store");
            return None;
        }
    };
    Some(Arc::new(CompanionState::new(jwt_secret, store)))
}

fn status_json(code: StatusCode, status: &'static str) -> (StatusCode, Json<serde_json::Value>) {
    (code, Json(serde_json::json!({ "status": status })))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?
        .trim();
    (!token.is_empty()).then_some(token)
}

fn authenticate(state: &CompanionState, headers: &HeaderMap) -> Result<String, StatusCode> {
    let token = bearer(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let claims = validate_token(&state.jwt_secret, token).map_err(|_| StatusCode::UNAUTHORIZED)?;
    Ok(claims.sub)
}

fn map_store(err: StoreError) -> (StatusCode, Json<serde_json::Value>) {
    match err {
        StoreError::NotFound => status_json(StatusCode::NOT_FOUND, "not_found"),
        StoreError::Forbidden => status_json(StatusCode::FORBIDDEN, "forbidden"),
        StoreError::ArtifactTooLarge => status_json(StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        StoreError::ShaMismatch => status_json(StatusCode::BAD_REQUEST, "sha256_mismatch"),
        StoreError::BadName => status_json(StatusCode::BAD_REQUEST, "bad_request"),
        StoreError::PayloadTooLarge => status_json(StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        StoreError::Conflict(conflict) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "status": "conflict",
                "current_version": conflict.current_version,
                "current_payload": conflict.current_payload,
            })),
        ),
        StoreError::Json(_) => status_json(StatusCode::BAD_REQUEST, "bad_request"),
        StoreError::Sqlite(_) | StoreError::Io(_) => {
            tracing::error!(%err, "companion store error");
            status_json(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
    }
}

#[derive(Deserialize)]
pub struct RegisterDeviceBody {
    pub device_id: String,
    pub label: String,
    pub platform: String,
}

pub async fn register_device(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Json(body): Json<RegisterDeviceBody>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.register_device(&email, &body.device_id, &body.label, &body.platform)
    })
    .await;
    match flatten(result) {
        Ok(device) => (
            StatusCode::OK,
            Json(serde_json::to_value(device).expect("serialize device")),
        ),
        Err(error) => map_store(error),
    }
}

#[derive(Deserialize, Clone)]
pub struct BootstrapQuery {
    pub project_id: Option<String>,
}

pub async fn bootstrap(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Query(query): Query<BootstrapQuery>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let result =
        tokio::task::spawn_blocking(move || store.bootstrap(&email, query.project_id.as_deref()))
            .await;
    match flatten(result) {
        Ok(value) => (
            StatusCode::OK,
            Json(serde_json::to_value(value).expect("serialize bootstrap")),
        ),
        Err(error) => map_store(error),
    }
}

pub async fn submit_command(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Json(command): Json<SyncCommand>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || store.submit_command(&email, &command)).await;
    match flatten(result) {
        Ok(event) => (
            StatusCode::OK,
            Json(serde_json::to_value(event).expect("serialize event")),
        ),
        Err(error) => map_store(error),
    }
}

#[derive(Deserialize, Clone)]
pub struct EventsQuery {
    #[serde(default)]
    pub cursor: u64,
    pub project_id: Option<String>,
}

pub async fn events(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> axum::response::Response {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable")
            .into_response();
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized").into_response(),
    };
    let header_cursor = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let cursor = query.cursor.max(header_cursor);
    let project_id = query.project_id.clone();
    let store = state.store.clone();
    let mut receiver = store.subscribe();
    let replay_store = store.clone();
    let replay_email = email.clone();
    let replay_project = project_id.clone();
    let replay = match replay_page(replay_store, replay_email, cursor, replay_project).await {
        Ok(events) => events,
        Err(error) => return map_store(error).into_response(),
    };
    let stream = async_stream::stream! {
        let mut last = cursor;
        let mut replay = replay;
        loop {
            let page_was_full = replay.len() == MAX_REPLAY_EVENTS;
            for event in replay {
                if event.seq <= last { continue; }
                last = event.seq;
                yield Ok::<Event, Infallible>(Event::default()
                    .id(event.seq.to_string()).event("sync")
                    .json_data(&event).expect("serialize sync event"));
            }
            if !page_was_full {
                break;
            }
            replay = match replay_page(
                store.clone(), email.clone(), last, project_id.clone()
            ).await {
                Ok(events) => events,
                Err(error) => {
                    tracing::error!(%error, cursor = last, "companion SSE replay failed");
                    return;
                }
            };
        }
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    let project_matches = project_id.as_ref().is_none_or(|id| id == &event.project_id);
                    if event.owner_email == email && project_matches && event.seq > last {
                        last = event.seq;
                        yield Ok(Event::default().id(event.seq.to_string()).event("sync")
                            .json_data(&event).expect("serialize sync event"));
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    loop {
                        let events = match replay_page(
                            store.clone(), email.clone(), last, project_id.clone()
                        ).await {
                            Ok(events) => events,
                            Err(error) => {
                                tracing::error!(%error, cursor = last, "companion SSE lag recovery failed");
                                return;
                            }
                        };
                        let page_was_full = events.len() == MAX_REPLAY_EVENTS;
                        for event in events {
                            if event.seq > last {
                                last = event.seq;
                                yield Ok(Event::default().id(event.seq.to_string()).event("sync")
                                    .json_data(&event).expect("serialize sync event"));
                            }
                        }
                        if !page_was_full {
                            break;
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keepalive"),
        )
        .into_response()
}

async fn replay_page(
    store: Arc<CompanionStore>,
    owner_email: String,
    cursor: u64,
    project_id: Option<String>,
) -> Result<Vec<SyncEvent>, StoreError> {
    flatten(
        tokio::task::spawn_blocking(move || {
            store.events_since(&owner_email, cursor, project_id.as_deref())
        })
        .await,
    )
}

/// `PUT /v1/companion/projects/{project_id}`
pub async fn put_project(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Json(body): Json<ProjectSnapshot>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let result =
        tokio::task::spawn_blocking(move || store.upsert_project(&email, &project_id, &body)).await;
    match flatten(result) {
        Ok(()) => status_json(StatusCode::OK, "ok"),
        Err(err) => map_store(err),
    }
}

#[derive(Serialize)]
struct ListResponse {
    projects: Vec<ProjectListItem>,
}

/// `GET /v1/companion/projects`
pub async fn list_projects(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || store.list_projects(&email)).await;
    match flatten(result) {
        Ok(projects) => (
            StatusCode::OK,
            Json(serde_json::to_value(ListResponse { projects }).expect("serialize project list")),
        ),
        Err(err) => map_store(err),
    }
}

/// `GET /v1/companion/projects/{project_id}`
pub async fn get_project(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || store.get_project(&email, &project_id)).await;
    match flatten(result) {
        Ok(detail) => (
            StatusCode::OK,
            Json(serde_json::to_value(detail).expect("serialize project")),
        ),
        Err(err) => map_store(err),
    }
}

/// `PUT /v1/companion/projects/{project_id}/artifacts/{name}`
pub async fn put_artifact(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Path((project_id, name)): Path<(String, String)>,
    body: Bytes,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let expected_sha = headers
        .get("x-content-sha256")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let store = state.store.clone();
    let bytes = body.to_vec();
    let result = tokio::task::spawn_blocking(move || {
        store.put_artifact(
            &email,
            &project_id,
            &name,
            &content_type,
            &bytes,
            expected_sha.as_deref(),
        )
    })
    .await;
    match flatten(result) {
        Ok(meta) => (
            StatusCode::OK,
            Json(serde_json::to_value(meta).expect("serialize artifact meta")),
        ),
        Err(err) => map_store(err),
    }
}

/// `GET /v1/companion/projects/{project_id}/artifacts/{name}`
pub async fn get_artifact(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Path((project_id, name)): Path<(String, String)>,
) -> axum::response::Response {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable")
            .into_response();
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized").into_response(),
    };
    let store = state.store.clone();
    let result =
        tokio::task::spawn_blocking(move || store.get_artifact(&email, &project_id, &name)).await;
    match flatten(result) {
        Ok((meta, bytes)) => {
            let mut res = (StatusCode::OK, Bytes::from(bytes)).into_response();
            if let Ok(value) = meta.content_type.parse() {
                res.headers_mut().insert(header::CONTENT_TYPE, value);
            }
            if let Ok(value) = meta.sha256.parse() {
                res.headers_mut().insert("x-content-sha256", value);
            }
            res
        }
        Err(err) => map_store(err).into_response(),
    }
}

#[derive(Deserialize)]
pub struct CreateProposalBody {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub created_at: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// `POST /v1/companion/projects/{project_id}/proposals`
pub async fn create_proposal(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Json(body): Json<CreateProposalBody>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let proposal = Proposal {
        id: body.id,
        kind: body.kind,
        title: body.title,
        summary: body.summary,
        created_at: body.created_at,
        payload: body.payload,
        status: "pending".into(),
        decision: None,
        note: None,
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.upsert_proposal(&email, &project_id, &proposal)?;
        Ok::<_, StoreError>(proposal)
    })
    .await;
    match flatten(result) {
        Ok(proposal) => (
            StatusCode::OK,
            Json(serde_json::to_value(proposal).expect("serialize proposal")),
        ),
        Err(err) => map_store(err),
    }
}

#[derive(Deserialize)]
pub struct ListProposalsQuery {
    pub status: Option<String>,
}

#[derive(Serialize)]
struct ProposalsResponse {
    proposals: Vec<Proposal>,
}

/// `GET /v1/companion/projects/{project_id}/proposals`
pub async fn list_proposals(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(query): Query<ListProposalsQuery>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let status = query.status;
    let result = tokio::task::spawn_blocking(move || {
        store.list_proposals(&email, &project_id, status.as_deref())
    })
    .await;
    match flatten(result) {
        Ok(proposals) => (
            StatusCode::OK,
            Json(
                serde_json::to_value(ProposalsResponse { proposals }).expect("serialize proposals"),
            ),
        ),
        Err(err) => map_store(err),
    }
}

#[derive(Deserialize)]
pub struct DecisionBody {
    pub decision: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// `POST /v1/companion/projects/{project_id}/proposals/{proposal_id}/decision`
pub async fn decide_proposal(
    State(state): State<Option<Arc<CompanionState>>>,
    headers: HeaderMap,
    Path((project_id, proposal_id)): Path<(String, String)>,
    Json(body): Json<DecisionBody>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "companion_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.decide_proposal(
            &email,
            &project_id,
            &proposal_id,
            &body.decision,
            body.note.as_deref(),
        )
    })
    .await;
    match flatten(result) {
        Ok(proposal) => (
            StatusCode::OK,
            Json(serde_json::to_value(proposal).expect("serialize proposal")),
        ),
        Err(err) => map_store(err),
    }
}

fn flatten<T>(
    result: Result<Result<T, StoreError>, tokio::task::JoinError>,
) -> Result<T, StoreError> {
    match result {
        Ok(inner) => inner,
        Err(err) => {
            tracing::error!(%err, "companion worker join failed");
            Err(StoreError::Io(std::io::Error::other("join failed")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        routing::{get, post, put},
        Router,
    };
    use http_body_util::BodyExt;
    use tokito_ai_auth::issue_token;
    use tower::ServiceExt;

    fn app(state: Option<Arc<CompanionState>>) -> Router {
        Router::new()
            .route("/v1/companion/devices", post(register_device))
            .route("/v1/companion/bootstrap", get(bootstrap))
            .route("/v1/companion/commands", post(submit_command))
            .route("/v1/companion/events", get(events))
            .route("/v1/companion/projects", get(list_projects))
            .route(
                "/v1/companion/projects/:project_id",
                put(put_project).get(get_project),
            )
            .route(
                "/v1/companion/projects/:project_id/artifacts/:name",
                put(put_artifact).get(get_artifact),
            )
            .route(
                "/v1/companion/projects/:project_id/proposals",
                post(create_proposal).get(list_proposals),
            )
            .route(
                "/v1/companion/projects/:project_id/proposals/:proposal_id/decision",
                post(decide_proposal),
            )
            .with_state(state)
    }

    fn token() -> String {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        issue_token("test-secret", "a@b.dev", "free", now).unwrap()
    }

    fn state() -> Arc<CompanionState> {
        Arc::new(CompanionState::new(
            "test-secret".into(),
            Arc::new(CompanionStore::open_in_memory().unwrap()),
        ))
    }

    #[tokio::test]
    async fn put_list_get_project() {
        let app = app(Some(state()));
        let snap = ProjectSnapshot {
            name: "Shield".into(),
            slug: "shield".into(),
            updated_at: "2026-07-28T12:00:00Z".into(),
            designs: vec![],
            artifact_manifest: vec![],
        };
        let put = axum::http::Request::builder()
            .method("PUT")
            .uri("/v1/companion/projects/proj-1")
            .header("authorization", format!("Bearer {}", token()))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&snap).unwrap()))
            .unwrap();
        let res = app.clone().oneshot(put).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let list = axum::http::Request::builder()
            .uri("/v1/companion/projects")
            .header("authorization", format!("Bearer {}", token()))
            .body(axum::body::Body::empty())
            .unwrap();
        let res = app.clone().oneshot(list).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["projects"][0]["id"], "proj-1");
    }

    #[tokio::test]
    async fn unavailable_without_state() {
        let app = app(None);
        let req = axum::http::Request::builder()
            .uri("/v1/companion/projects")
            .header("authorization", format!("Bearer {}", token()))
            .body(axum::body::Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn realtime_register_command_bootstrap_and_sse_resume() {
        let app = app(Some(state()));
        let auth = format!("Bearer {}", token());
        let post_json = |uri: &'static str, body: serde_json::Value| {
            axum::http::Request::builder()
                .method("POST")
                .uri(uri)
                .header("authorization", auth.clone())
                .header("content-type", "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap()
        };
        let register = app
            .clone()
            .oneshot(post_json(
                "/v1/companion/devices",
                serde_json::json!({"device_id":"phone-1","label":"Phone","platform":"android"}),
            ))
            .await
            .unwrap();
        assert_eq!(register.status(), StatusCode::OK);

        let command_body = serde_json::json!({
            "device_id":"phone-1", "command_id":"cmd-1", "project_id":"proj-1",
            "design_id":null, "resource":"project", "base_version":0,
            "payload":{"name":"Realtime project"}
        });
        let command = app
            .clone()
            .oneshot(post_json("/v1/companion/commands", command_body.clone()))
            .await
            .unwrap();
        assert_eq!(command.status(), StatusCode::OK);
        let event_body = command.into_body().collect().await.unwrap().to_bytes();
        let event: serde_json::Value = serde_json::from_slice(&event_body).unwrap();
        assert_eq!(event["version"], 1);

        // Retrying the exact command is idempotent: it returns the same seq.
        let duplicate = app
            .clone()
            .oneshot(post_json("/v1/companion/commands", command_body))
            .await
            .unwrap();
        let duplicate_body = duplicate.into_body().collect().await.unwrap().to_bytes();
        let duplicate: serde_json::Value = serde_json::from_slice(&duplicate_body).unwrap();
        assert_eq!(duplicate["seq"], event["seq"]);

        let bootstrap = axum::http::Request::builder()
            .uri("/v1/companion/bootstrap?project_id=proj-1")
            .header("authorization", auth.clone())
            .body(axum::body::Body::empty())
            .unwrap();
        let bootstrap = app.clone().oneshot(bootstrap).await.unwrap();
        let bootstrap_body = bootstrap.into_body().collect().await.unwrap().to_bytes();
        let bootstrap: serde_json::Value = serde_json::from_slice(&bootstrap_body).unwrap();
        assert_eq!(
            bootstrap["resources"][0]["payload"]["name"],
            "Realtime project"
        );

        let events = axum::http::Request::builder()
            .uri("/v1/companion/events?cursor=0&project_id=proj-1")
            .header("authorization", auth)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.oneshot(events).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        let frame = tokio::time::timeout(Duration::from_secs(1), response.into_body().frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let data = frame.into_data().unwrap();
        let text = String::from_utf8(data.to_vec()).unwrap();
        assert!(text.contains("event: sync"), "{text}");
        assert!(text.contains("Realtime project"), "{text}");
    }

    #[tokio::test]
    async fn sse_resume_replays_every_page_before_waiting_for_live_events() {
        let state = state();
        state
            .store
            .register_device("a@b.dev", "phone-1", "Phone", "android")
            .unwrap();
        let event_count = MAX_REPLAY_EVENTS + 5;
        for index in 0..event_count {
            state
                .store
                .submit_command(
                    "a@b.dev",
                    &SyncCommand {
                        device_id: "phone-1".into(),
                        command_id: format!("cmd-{index}"),
                        project_id: "proj-1".into(),
                        design_id: None,
                        resource: "project".into(),
                        base_version: index as u64,
                        payload: serde_json::json!({"revision": index}),
                    },
                )
                .unwrap();
        }

        let request = axum::http::Request::builder()
            .uri("/v1/companion/events?cursor=0&project_id=proj-1")
            .header("authorization", format!("Bearer {}", token()))
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app(Some(state)).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body();
        let final_id = format!("id: {event_count}");
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let frame = body.frame().await.unwrap().unwrap();
                let Ok(data) = frame.into_data() else {
                    continue;
                };
                if String::from_utf8_lossy(&data).contains(&final_id) {
                    break;
                }
            }
        })
        .await
        .expect("SSE replay stopped after its first 1,000-event page");
    }
}
