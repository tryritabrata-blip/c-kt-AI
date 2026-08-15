//! Durable two-way Companion workspace transport.
//!
//! SQLite is the crash boundary: commands are committed before submission and
//! SSE cursor advancement is atomic with materialized resource application.

use futures::StreamExt;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::watch;

use crate::services::cloud::resolve_base_url;

const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("session expired")]
    Unauthorized,
    #[error("sync conflict at version {current_version}")]
    Conflict {
        current_version: u64,
        current_payload: String,
    },
    #[error("network error: {0}")]
    Network(String),
    #[error("sync state error: {0}")]
    State(String),
    #[error("unexpected server response")]
    Unexpected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResource {
    pub project_id: String,
    #[serde(default)]
    pub design_id: Option<String>,
    pub resource: String,
    pub version: u64,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncCommand {
    pub device_id: String,
    pub command_id: String,
    pub project_id: String,
    #[serde(default)]
    pub design_id: Option<String>,
    pub resource: String,
    pub base_version: u64,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncEvent {
    pub seq: u64,
    pub project_id: String,
    #[serde(default)]
    pub design_id: Option<String>,
    pub resource: String,
    pub version: u64,
    pub command_id: String,
    pub actor_device_id: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncBootstrap {
    pub cursor: u64,
    pub resources: Vec<SyncResource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    Connecting,
    Live,
    Reconnecting,
    Stopped,
}

pub struct SyncStateStore {
    conn: Mutex<Connection>,
}

impl SyncStateStore {
    pub fn open(path: &Path) -> Result<Self, SyncError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(state_io)?;
        }
        let conn = Connection::open(path).map_err(db)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(db)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sync_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sync_resources(
               project_id TEXT NOT NULL,design_id TEXT NOT NULL,resource TEXT NOT NULL,
               version INTEGER NOT NULL,payload_json TEXT NOT NULL,
               PRIMARY KEY(project_id,design_id,resource));
             CREATE TABLE IF NOT EXISTS sync_outbox(
               command_id TEXT PRIMARY KEY,body_json TEXT NOT NULL,created_at INTEGER NOT NULL,
               blocked INTEGER NOT NULL DEFAULT 0,conflict_version INTEGER,
               conflict_payload_json TEXT);",
        )
        .map_err(db)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn cursor(&self) -> Result<u64, SyncError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM sync_meta WHERE key='cursor'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(db)?;
        Ok(value.and_then(|value| value.parse().ok()).unwrap_or(0))
    }

    pub fn apply_bootstrap(&self, bootstrap: &SyncBootstrap) -> Result<(), SyncError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let tx = conn.transaction().map_err(db)?;
        tx.execute("DELETE FROM sync_resources", []).map_err(db)?;
        for resource in &bootstrap.resources {
            upsert_resource(&tx, resource)?;
        }
        set_cursor(&tx, bootstrap.cursor)?;
        tx.commit().map_err(db)
    }

    pub fn apply_event(&self, event: &SyncEvent) -> Result<(), SyncError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let tx = conn.transaction().map_err(db)?;
        upsert_resource(&tx, &resource_from_event(event))?;
        set_cursor(&tx, event.seq)?;
        tx.execute(
            "DELETE FROM sync_outbox WHERE command_id=?1",
            params![event.command_id],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    pub fn apply_ack(&self, event: &SyncEvent) -> Result<(), SyncError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let tx = conn.transaction().map_err(db)?;
        upsert_resource(&tx, &resource_from_event(event))?;
        tx.execute(
            "DELETE FROM sync_outbox WHERE command_id=?1",
            params![event.command_id],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    pub fn enqueue(
        &self,
        device_id: &str,
        project_id: &str,
        design_id: Option<&str>,
        resource: &str,
        payload: serde_json::Value,
    ) -> Result<Option<String>, SyncError> {
        validate_scope(resource, design_id)?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let tx = conn.transaction().map_err(db)?;
        let current: Option<i64> = tx.query_row(
            "SELECT version FROM sync_resources WHERE project_id=?1 AND design_id=?2 AND resource=?3",
            params![project_id, design_id.unwrap_or(""), resource], |row| row.get(0))
            .optional().map_err(db)?;
        let payload_json =
            serde_json::to_string(&payload).map_err(|error| SyncError::State(error.to_string()))?;
        if payload_json.len() > MAX_FRAME_BYTES {
            return Err(SyncError::State(format!(
                "sync resource exceeds {MAX_FRAME_BYTES} bytes"
            )));
        }
        let current_payload: Option<String> = tx
            .query_row(
                "SELECT payload_json FROM sync_resources WHERE project_id=?1 AND design_id=?2 AND resource=?3",
                params![project_id, design_id.unwrap_or(""), resource],
                |row| row.get(0),
            )
            .optional()
            .map_err(db)?;
        let last_pending: Option<String> = tx
            .query_row(
                "SELECT body_json FROM sync_outbox WHERE blocked=0
                 AND json_extract(body_json,'$.project_id')=?1
                 AND COALESCE(json_extract(body_json,'$.design_id'),'')=?2
                 AND json_extract(body_json,'$.resource')=?3
                 ORDER BY created_at DESC,rowid DESC LIMIT 1",
                params![project_id, design_id.unwrap_or(""), resource],
                |row| row.get(0),
            )
            .optional()
            .map_err(db)?;
        let pending_payload_matches = last_pending
            .as_deref()
            .and_then(|body| serde_json::from_str::<SyncCommand>(body).ok())
            .is_some_and(|command| command.payload == payload);
        if pending_payload_matches
            || (last_pending.is_none() && current_payload.as_deref() == Some(payload_json.as_str()))
        {
            return Ok(None);
        }
        let queued: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM sync_outbox WHERE blocked=0
             AND json_extract(body_json,'$.project_id')=?1
             AND COALESCE(json_extract(body_json,'$.design_id'),'')=?2
             AND json_extract(body_json,'$.resource')=?3",
                params![project_id, design_id.unwrap_or(""), resource],
                |row| row.get(0),
            )
            .map_err(db)?;
        let command_id = uuid::Uuid::new_v4().to_string();
        let command = SyncCommand {
            device_id: device_id.into(),
            command_id: command_id.clone(),
            project_id: project_id.into(),
            design_id: design_id.map(str::to_owned),
            resource: resource.into(),
            base_version: current.unwrap_or(0) as u64 + queued as u64,
            payload,
        };
        let body =
            serde_json::to_string(&command).map_err(|error| SyncError::State(error.to_string()))?;
        let now = chrono::Utc::now().timestamp_millis();
        tx.execute(
            "INSERT INTO sync_outbox(command_id,body_json,created_at) VALUES(?1,?2,?3)",
            params![command_id, body, now],
        )
        .map_err(db)?;
        tx.commit().map_err(db)?;
        Ok(Some(command_id))
    }

    pub fn pending(&self) -> Result<Vec<SyncCommand>, SyncError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let mut stmt = conn
            .prepare("SELECT body_json FROM sync_outbox WHERE blocked=0 ORDER BY created_at,rowid")
            .map_err(db)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(db)?;
        let mut commands = Vec::new();
        for row in rows {
            commands.push(
                serde_json::from_str(&row.map_err(db)?)
                    .map_err(|error| SyncError::State(error.to_string()))?,
            );
        }
        Ok(commands)
    }

    pub fn resources(&self, project_id: Option<&str>) -> Result<Vec<SyncResource>, SyncError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let mut resources = Vec::new();
        let mut stmt = conn
            .prepare(
                "SELECT project_id,design_id,resource,version,payload_json FROM sync_resources
                 WHERE (?1 IS NULL OR project_id=?1) ORDER BY project_id,design_id,resource",
            )
            .map_err(db)?;
        let rows = stmt
            .query_map(params![project_id], |row| {
                let design_id: String = row.get(1)?;
                let payload: String = row.get(4)?;
                Ok((
                    row.get::<_, String>(0)?,
                    design_id,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    payload,
                ))
            })
            .map_err(db)?;
        for row in rows {
            let (project_id, design_id, resource, version, payload) = row.map_err(db)?;
            resources.push(SyncResource {
                project_id,
                design_id: (!design_id.is_empty()).then_some(design_id),
                resource,
                version: version as u64,
                payload: serde_json::from_str(&payload)
                    .map_err(|error| SyncError::State(error.to_string()))?,
            });
        }
        Ok(resources)
    }

    pub fn mark_conflict(&self, id: &str, version: u64, payload: &str) -> Result<(), SyncError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let tx = conn.transaction().map_err(db)?;
        let (rowid, body): (i64, String) = tx
            .query_row(
                "SELECT rowid,body_json FROM sync_outbox WHERE command_id=?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(db)?;
        let command: SyncCommand =
            serde_json::from_str(&body).map_err(|error| SyncError::State(error.to_string()))?;
        tx.execute(
            "UPDATE sync_outbox SET blocked=1,
             conflict_version=CASE WHEN command_id=?5 THEN ?6 ELSE conflict_version END,
             conflict_payload_json=CASE WHEN command_id=?5 THEN ?7 ELSE conflict_payload_json END
             WHERE rowid>=?1 AND json_extract(body_json,'$.project_id')=?2
             AND COALESCE(json_extract(body_json,'$.design_id'),'')=?3
             AND json_extract(body_json,'$.resource')=?4",
            params![
                rowid,
                command.project_id,
                command.design_id.unwrap_or_default(),
                command.resource,
                id,
                version as i64,
                payload
            ],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }

    pub fn resolve_conflict(&self, command_id: &str, keep_local: bool) -> Result<(), SyncError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| SyncError::State("lock poisoned".into()))?;
        let tx = conn.transaction().map_err(db)?;
        let row: Option<(i64, String, i64)> = tx
            .query_row(
                "SELECT rowid,body_json,conflict_version FROM sync_outbox WHERE command_id=?1 AND blocked=1",
                params![command_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(db)?;
        let Some((conflicted_rowid, body, version)) = row else {
            return Err(SyncError::State("conflict no longer exists".into()));
        };
        let conflicted: SyncCommand =
            serde_json::from_str(&body).map_err(|error| SyncError::State(error.to_string()))?;
        if !keep_local {
            tx.execute(
                "DELETE FROM sync_outbox WHERE rowid>=?1
                 AND json_extract(body_json,'$.project_id')=?2
                 AND COALESCE(json_extract(body_json,'$.design_id'),'')=?3
                 AND json_extract(body_json,'$.resource')=?4",
                params![
                    conflicted_rowid,
                    conflicted.project_id,
                    conflicted.design_id.as_deref().unwrap_or(""),
                    conflicted.resource
                ],
            )
            .map_err(db)?;
            return tx.commit().map_err(db);
        }
        let mut queued = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT command_id,body_json FROM sync_outbox
                     WHERE json_extract(body_json,'$.project_id')=?1
                     AND COALESCE(json_extract(body_json,'$.design_id'),'')=?2
                     AND json_extract(body_json,'$.resource')=?3
                     ORDER BY created_at,rowid",
                )
                .map_err(db)?;
            let rows = stmt
                .query_map(
                    params![
                        conflicted.project_id,
                        conflicted.design_id.as_deref().unwrap_or(""),
                        conflicted.resource
                    ],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .map_err(db)?;
            for row in rows {
                queued.push(row.map_err(db)?);
            }
        }
        for (offset, (id, body)) in queued.into_iter().enumerate() {
            let mut command: SyncCommand =
                serde_json::from_str(&body).map_err(|error| SyncError::State(error.to_string()))?;
            command.base_version = version as u64 + offset as u64;
            let body = serde_json::to_string(&command)
                .map_err(|error| SyncError::State(error.to_string()))?;
            tx.execute(
                "UPDATE sync_outbox SET body_json=?2,blocked=0,
                 conflict_version=NULL,conflict_payload_json=NULL WHERE command_id=?1",
                params![id, body],
            )
            .map_err(db)?;
        }
        tx.commit().map_err(db)
    }
}

fn validate_scope(resource: &str, design_id: Option<&str>) -> Result<(), SyncError> {
    let valid = match resource {
        "project" => design_id.is_none(),
        "design" | "schematic" | "bom" | "chat" | "suggestions" | "dsvire_jobs" => {
            design_id.is_some()
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(SyncError::State("invalid resource scope".into()))
    }
}

fn resource_from_event(event: &SyncEvent) -> SyncResource {
    SyncResource {
        project_id: event.project_id.clone(),
        design_id: event.design_id.clone(),
        resource: event.resource.clone(),
        version: event.version,
        payload: event.payload.clone(),
    }
}

fn upsert_resource(conn: &Connection, resource: &SyncResource) -> Result<(), SyncError> {
    let payload = serde_json::to_string(&resource.payload)
        .map_err(|error| SyncError::State(error.to_string()))?;
    conn.execute(
        "INSERT INTO sync_resources(project_id,design_id,resource,version,payload_json) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(project_id,design_id,resource) DO UPDATE SET version=excluded.version,payload_json=excluded.payload_json
         WHERE excluded.version>=sync_resources.version",
        params![resource.project_id, resource.design_id.as_deref().unwrap_or(""), resource.resource, resource.version as i64, payload],
    ).map_err(db)?;
    Ok(())
}

fn set_cursor(conn: &Connection, cursor: u64) -> Result<(), SyncError> {
    conn.execute("INSERT INTO sync_meta(key,value) VALUES('cursor',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![cursor.to_string()]).map_err(db)?;
    Ok(())
}

fn db(error: rusqlite::Error) -> SyncError {
    SyncError::State(error.to_string())
}
fn state_io(error: std::io::Error) -> SyncError {
    SyncError::State(error.to_string())
}

fn api_client(stream: bool) -> Result<reqwest::Client, SyncError> {
    let mut builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(15));
    if !stream {
        builder = builder.timeout(Duration::from_secs(30));
    }
    builder
        .build()
        .map_err(|error| SyncError::Network(error.to_string()))
}

async fn response_error(response: reqwest::Response) -> SyncError {
    let status = response.status().as_u16();
    let body = response
        .json::<serde_json::Value>()
        .await
        .unwrap_or_default();
    match status {
        401 | 403 => SyncError::Unauthorized,
        409 => SyncError::Conflict {
            current_version: body
                .get("current_version")
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            current_payload: body
                .get("current_payload")
                .cloned()
                .unwrap_or(serde_json::Value::Null)
                .to_string(),
        },
        404 | 503 => SyncError::Network(format!("service unavailable ({status})")),
        _ => SyncError::Unexpected,
    }
}

pub async fn register_device(
    base: &str,
    token: &str,
    id: &str,
    label: &str,
) -> Result<(), SyncError> {
    let response = api_client(false)?
        .post(format!("{}/v1/companion/devices", resolve_base_url(base)))
        .bearer_auth(token)
        .json(&serde_json::json!({"device_id":id,"label":label,"platform":"desktop"}))
        .send()
        .await
        .map_err(|error| SyncError::Network(error.to_string()))?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(response_error(response).await)
    }
}

pub async fn bootstrap(base: &str, token: &str) -> Result<SyncBootstrap, SyncError> {
    let response = api_client(false)?
        .get(format!("{}/v1/companion/bootstrap", resolve_base_url(base)))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| SyncError::Network(error.to_string()))?;
    if response.status().is_success() {
        response.json().await.map_err(|_| SyncError::Unexpected)
    } else {
        Err(response_error(response).await)
    }
}

pub async fn submit(
    base: &str,
    token: &str,
    command: &SyncCommand,
) -> Result<SyncEvent, SyncError> {
    let response = api_client(false)?
        .post(format!("{}/v1/companion/commands", resolve_base_url(base)))
        .bearer_auth(token)
        .json(command)
        .send()
        .await
        .map_err(|error| SyncError::Network(error.to_string()))?;
    if response.status().is_success() {
        response.json().await.map_err(|_| SyncError::Unexpected)
    } else {
        Err(response_error(response).await)
    }
}

pub async fn run_event_stream<FE, FS>(
    base: &str,
    token: &str,
    mut cursor: u64,
    mut stop: watch::Receiver<bool>,
    mut on_event: FE,
    mut on_status: FS,
) -> Result<(), SyncError>
where
    FE: FnMut(SyncEvent) -> Result<(), SyncError>,
    FS: FnMut(SyncStatus),
{
    let mut attempt = 0u32;
    on_status(SyncStatus::Connecting);
    while !*stop.borrow() {
        match stream_once(
            base,
            token,
            cursor,
            &mut stop,
            &mut on_event,
            &mut on_status,
        )
        .await
        {
            Ok(next) => {
                cursor = next;
                attempt = 0;
            }
            Err(SyncError::Unauthorized) => return Err(SyncError::Unauthorized),
            Err(error) => {
                if !matches!(error, SyncError::Network(_) | SyncError::Unexpected) {
                    return Err(error);
                }
                attempt = attempt.saturating_add(1);
                on_status(SyncStatus::Reconnecting);
                let seconds = (1u64 << attempt.min(5)).min(30);
                let jitter = (cursor ^ (attempt as u64 * 1_103_515_245)) % 750;
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(seconds * 1000 + jitter)) => {},
                    changed = stop.changed() => if changed.is_err() || *stop.borrow() { break; },
                }
            }
        }
    }
    on_status(SyncStatus::Stopped);
    Ok(())
}

async fn stream_once<FE, FS>(
    base: &str,
    token: &str,
    cursor: u64,
    stop: &mut watch::Receiver<bool>,
    on_event: &mut FE,
    on_status: &mut FS,
) -> Result<u64, SyncError>
where
    FE: FnMut(SyncEvent) -> Result<(), SyncError>,
    FS: FnMut(SyncStatus),
{
    let response = api_client(true)?
        .get(format!(
            "{}/v1/companion/events?cursor={cursor}",
            resolve_base_url(base)
        ))
        .bearer_auth(token)
        .header("last-event-id", cursor.to_string())
        .send()
        .await
        .map_err(|error| SyncError::Network(error.to_string()))?;
    if !response.status().is_success() {
        return Err(response_error(response).await);
    }
    on_status(SyncStatus::Live);
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut last = cursor;
    loop {
        tokio::select! {
            changed = stop.changed() => if changed.is_err() || *stop.borrow() { return Ok(last); },
            chunk = stream.next() => match chunk {
                Some(Ok(chunk)) => {
                    buffer.extend_from_slice(&chunk);
                    while let Some((end, separator)) = boundary(&buffer) {
                        let frame = buffer.drain(..end).collect::<Vec<_>>();
                        buffer.drain(..separator);
                        if let Some(event) = parse_frame(&frame)? {
                            if event.seq > last { last = event.seq; on_event(event)?; }
                        }
                    }
                    if buffer.len() > MAX_FRAME_BYTES { return Err(SyncError::Unexpected); }
                }
                Some(Err(error)) => return Err(SyncError::Network(error.to_string())),
                None => return Err(SyncError::Network("event stream closed".into())),
            }
        }
    }
}

fn boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    buffer
        .windows(2)
        .position(|window| window == b"\n\n")
        .map(|end| (end, 2))
        .or_else(|| {
            buffer
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|end| (end, 4))
        })
}

fn parse_frame(frame: &[u8]) -> Result<Option<SyncEvent>, SyncError> {
    let text = std::str::from_utf8(frame).map_err(|_| SyncError::Unexpected)?;
    let mut kind = "message";
    let mut data = String::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(value) = line.strip_prefix("event:") {
            kind = value.trim();
        }
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.trim_start());
        }
    }
    if kind != "sync" || data.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&data)
        .map(Some)
        .map_err(|_| SyncError::Unexpected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_multiline_crlf_event() {
        let frame = b"id: 2\r\nevent: sync\r\ndata: {\"seq\":2,\"project_id\":\"p\",\"design_id\":null,\"resource\":\"project\",\r\ndata: \"version\":1,\"command_id\":\"c\",\"actor_device_id\":\"d\",\"payload\":{},\"created_at\":1}";
        assert_eq!(parse_frame(frame).unwrap().unwrap().seq, 2);
    }

    #[test]
    fn outbox_is_durable_sequential_deduplicated_and_conflict_resolvable() {
        let path =
            std::env::temp_dir().join(format!("tokito-sync-{}.sqlite3", uuid::Uuid::new_v4()));
        let store = SyncStateStore::open(&path).unwrap();
        let payload = serde_json::json!({"messages":[]});
        let first = store
            .enqueue("d", "p", Some("s"), "chat", payload.clone())
            .unwrap()
            .unwrap();
        assert!(store
            .enqueue("d", "p", Some("s"), "chat", payload.clone())
            .unwrap()
            .is_none());
        let second_payload = serde_json::json!({"messages":[{"id":"1"}]});
        store
            .enqueue("d", "p", Some("s"), "chat", second_payload)
            .unwrap();
        let pending = store.pending().unwrap();
        assert_eq!(pending[0].base_version, 0);
        assert_eq!(pending[1].base_version, 1);
        store.mark_conflict(&first, 4, "{}").unwrap();
        assert!(store.pending().unwrap().is_empty());
        store.resolve_conflict(&first, true).unwrap();
        let pending = store.pending().unwrap();
        assert_eq!(
            pending
                .iter()
                .find(|command| command.command_id == first)
                .unwrap()
                .base_version,
            4
        );
        assert_eq!(
            pending
                .iter()
                .find(|command| command.command_id != first)
                .unwrap()
                .base_version,
            5
        );
        store.mark_conflict(&first, 6, "{}").unwrap();
        store.resolve_conflict(&first, false).unwrap();
        assert!(store.pending().unwrap().is_empty());
        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite3-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite3-shm"));
    }
}
