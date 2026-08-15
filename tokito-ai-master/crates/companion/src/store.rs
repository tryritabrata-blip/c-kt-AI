//! Companion sync store — projects, artifacts, proposals, decisions.
//!
//! SQLite metadata under `companion.sqlite`; artifact bytes under
//! `companion_artifacts/`. Same graceful-open pattern as auth/waitlist.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::broadcast;
use tokito_ai_dsvire_jobs::{JobUpdate, JobUpdateSink};

pub const MAX_ARTIFACT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SYNC_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_REPLAY_EVENTS: usize = 1_000;
const MAX_MATERIALIZED_DSVIRE_JOBS: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BomLine {
    pub r#ref: String,
    pub value: String,
    #[serde(default)]
    pub footprint: String,
    pub qty: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DesignSummary {
    pub id: String,
    pub name: String,
    pub sheet_count: i64,
    #[serde(default)]
    pub bom_lines: Vec<BomLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArtifactMeta {
    pub name: String,
    pub content_type: String,
    pub sha256: String,
    pub bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectSnapshot {
    pub name: String,
    pub slug: String,
    pub updated_at: String,
    #[serde(default)]
    pub designs: Vec<DesignSummary>,
    #[serde(default)]
    pub artifact_manifest: Vec<ArtifactMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectListItem {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectDetail {
    pub id: String,
    #[serde(flatten)]
    pub snapshot: ProjectSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Proposal {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub created_at: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncDevice {
    pub id: String,
    pub label: String,
    pub platform: String,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncResource {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_id: Option<String>,
    pub resource: String,
    pub version: u64,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncEvent {
    pub seq: u64,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_id: Option<String>,
    pub resource: String,
    pub version: u64,
    pub command_id: String,
    pub actor_device_id: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
    #[serde(skip)]
    pub(crate) owner_email: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncConflict {
    pub current_version: u64,
    pub current_payload: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncBootstrap {
    pub cursor: u64,
    pub resources: Vec<SyncResource>,
}

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    ArtifactTooLarge,
    ShaMismatch,
    NotFound,
    Forbidden,
    BadName,
    PayloadTooLarge,
    Conflict(SyncConflict),
}

impl From<rusqlite::Error> for StoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "sqlite: {e}"),
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Json(e) => write!(f, "json: {e}"),
            Self::ArtifactTooLarge => write!(f, "artifact too large"),
            Self::ShaMismatch => write!(f, "sha256 mismatch"),
            Self::NotFound => write!(f, "not found"),
            Self::Forbidden => write!(f, "forbidden"),
            Self::BadName => write!(f, "bad name"),
            Self::PayloadTooLarge => write!(f, "sync payload too large"),
            Self::Conflict(conflict) => {
                write!(f, "version conflict at {}", conflict.current_version)
            }
        }
    }
}

impl std::error::Error for StoreError {}

pub struct CompanionStore {
    conn: Mutex<Connection>,
    artifact_root: PathBuf,
    sync_tx: broadcast::Sender<SyncEvent>,
}

impl CompanionStore {
    pub fn open(data_dir: &Path) -> Result<Self, StoreError> {
        fs::create_dir_all(data_dir)?;
        let artifact_root = data_dir.join("companion_artifacts");
        fs::create_dir_all(&artifact_root)?;
        let conn = Connection::open(data_dir.join("companion.sqlite"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn, artifact_root)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let artifact_root =
            std::env::temp_dir().join(format!("tokito-companion-artifacts-{}", std::process::id()));
        fs::create_dir_all(&artifact_root)?;
        Self::init(Connection::open_in_memory()?, artifact_root)
    }

    fn init(conn: Connection, artifact_root: PathBuf) -> Result<Self, StoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS projects (
                id TEXT NOT NULL,
                owner_email TEXT NOT NULL,
                name TEXT NOT NULL,
                slug TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                body_json TEXT NOT NULL,
                PRIMARY KEY (owner_email, id)
            );
            CREATE TABLE IF NOT EXISTS artifacts (
                owner_email TEXT NOT NULL,
                project_id TEXT NOT NULL,
                name TEXT NOT NULL,
                content_type TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                PRIMARY KEY (owner_email, project_id, name)
            );
            CREATE TABLE IF NOT EXISTS proposals (
                owner_email TEXT NOT NULL,
                project_id TEXT NOT NULL,
                id TEXT NOT NULL,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                created_at TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                status TEXT NOT NULL,
                decision TEXT,
                note TEXT,
                PRIMARY KEY (owner_email, project_id, id)
            );
            CREATE TABLE IF NOT EXISTS sync_devices (
                owner_email TEXT NOT NULL,
                id TEXT NOT NULL,
                label TEXT NOT NULL,
                platform TEXT NOT NULL,
                last_seen_at INTEGER NOT NULL,
                PRIMARY KEY (owner_email, id)
            );
            CREATE TABLE IF NOT EXISTS sync_resources (
                owner_email TEXT NOT NULL,
                project_id TEXT NOT NULL,
                design_id TEXT NOT NULL,
                resource TEXT NOT NULL,
                version INTEGER NOT NULL,
                payload_json TEXT NOT NULL,
                PRIMARY KEY (owner_email, project_id, design_id, resource)
            );
            CREATE TABLE IF NOT EXISTS sync_events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                owner_email TEXT NOT NULL,
                project_id TEXT NOT NULL,
                design_id TEXT NOT NULL,
                resource TEXT NOT NULL,
                version INTEGER NOT NULL,
                command_id TEXT NOT NULL,
                actor_device_id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                UNIQUE (owner_email, actor_device_id, command_id)
            );",
        )?;
        let (sync_tx, _) = broadcast::channel(1024);
        Ok(Self {
            conn: Mutex::new(conn),
            artifact_root,
            sync_tx,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SyncEvent> {
        self.sync_tx.subscribe()
    }

    pub fn upsert_project(
        &self,
        owner_email: &str,
        project_id: &str,
        snapshot: &ProjectSnapshot,
    ) -> Result<(), StoreError> {
        validate_id(project_id)?;
        let body = serde_json::to_string(snapshot)?;
        let conn = self.conn.lock().expect("companion store lock");
        conn.execute(
            "INSERT INTO projects (id, owner_email, name, slug, updated_at, body_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(owner_email, id) DO UPDATE SET
               name=excluded.name,
               slug=excluded.slug,
               updated_at=excluded.updated_at,
               body_json=excluded.body_json",
            params![
                project_id,
                owner_email,
                snapshot.name,
                snapshot.slug,
                snapshot.updated_at,
                body
            ],
        )?;
        Ok(())
    }

    pub fn list_projects(&self, owner_email: &str) -> Result<Vec<ProjectListItem>, StoreError> {
        let conn = self.conn.lock().expect("companion store lock");
        let mut stmt = conn.prepare(
            "SELECT id, name, slug, updated_at FROM projects
             WHERE owner_email = ?1
             ORDER BY updated_at DESC, id ASC",
        )?;
        let rows = stmt.query_map(params![owner_email], |row| {
            Ok(ProjectListItem {
                id: row.get(0)?,
                name: row.get(1)?,
                slug: row.get(2)?,
                updated_at: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_project(
        &self,
        owner_email: &str,
        project_id: &str,
    ) -> Result<ProjectDetail, StoreError> {
        let conn = self.conn.lock().expect("companion store lock");
        let body: String = conn
            .query_row(
                "SELECT body_json FROM projects WHERE owner_email = ?1 AND id = ?2",
                params![owner_email, project_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        let snapshot: ProjectSnapshot = serde_json::from_str(&body)?;
        Ok(ProjectDetail {
            id: project_id.to_string(),
            snapshot,
        })
    }

    pub fn register_device(
        &self,
        owner_email: &str,
        device_id: &str,
        label: &str,
        platform: &str,
    ) -> Result<SyncDevice, StoreError> {
        validate_id(device_id)?;
        if label.trim().is_empty()
            || label.len() > 120
            || platform.trim().is_empty()
            || platform.len() > 40
        {
            return Err(StoreError::BadName);
        }
        let now = unix_timestamp();
        let conn = self.conn.lock().expect("companion store lock");
        conn.execute(
            "INSERT INTO sync_devices (owner_email, id, label, platform, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(owner_email, id) DO UPDATE SET
               label=excluded.label, platform=excluded.platform, last_seen_at=excluded.last_seen_at",
            params![owner_email, device_id, label.trim(), platform.trim(), now],
        )?;
        Ok(SyncDevice {
            id: device_id.to_string(),
            label: label.trim().to_string(),
            platform: platform.trim().to_string(),
            last_seen_at: now,
        })
    }

    pub fn bootstrap(
        &self,
        owner_email: &str,
        project_id: Option<&str>,
    ) -> Result<SyncBootstrap, StoreError> {
        if let Some(project_id) = project_id {
            validate_id(project_id)?;
        }
        let conn = self.conn.lock().expect("companion store lock");
        let cursor: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM sync_events WHERE owner_email = ?1",
            params![owner_email],
            |row| row.get(0),
        )?;
        let mut resources = Vec::new();
        if let Some(project_id) = project_id {
            let mut stmt = conn.prepare(
                "SELECT project_id, design_id, resource, version, payload_json
                 FROM sync_resources WHERE owner_email = ?1 AND project_id = ?2
                 ORDER BY design_id, resource",
            )?;
            let rows = stmt.query_map(params![owner_email, project_id], map_sync_resource)?;
            for row in rows {
                resources.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT project_id, design_id, resource, version, payload_json
                 FROM sync_resources WHERE owner_email = ?1
                 ORDER BY project_id, design_id, resource",
            )?;
            let rows = stmt.query_map(params![owner_email], map_sync_resource)?;
            for row in rows {
                resources.push(row?);
            }
        }
        Ok(SyncBootstrap {
            cursor: cursor as u64,
            resources,
        })
    }

    pub fn submit_command(
        &self,
        owner_email: &str,
        command: &SyncCommand,
    ) -> Result<SyncEvent, StoreError> {
        validate_id(&command.device_id)?;
        validate_id(&command.command_id)?;
        validate_id(&command.project_id)?;
        if let Some(design_id) = command.design_id.as_deref() {
            validate_id(design_id)?;
        }
        validate_resource(&command.resource)?;
        if (command.resource == "project") != command.design_id.is_none() {
            return Err(StoreError::BadName);
        }
        let payload_json = serde_json::to_string(&command.payload)?;
        if payload_json.len() > MAX_SYNC_PAYLOAD_BYTES {
            return Err(StoreError::PayloadTooLarge);
        }
        let design_id = command.design_id.as_deref().unwrap_or("");
        let now = unix_timestamp();
        let mut conn = self.conn.lock().expect("companion store lock");
        let tx = conn.transaction()?;

        let registered: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sync_devices WHERE owner_email = ?1 AND id = ?2)",
            params![owner_email, command.device_id],
            |row| row.get(0),
        )?;
        if !registered {
            return Err(StoreError::Forbidden);
        }

        let prior = tx
            .query_row(
                "SELECT seq, project_id, design_id, resource, version, command_id,
                    actor_device_id, payload_json, created_at, owner_email
             FROM sync_events WHERE owner_email = ?1 AND actor_device_id = ?2 AND command_id = ?3",
                params![owner_email, command.device_id, command.command_id],
                map_sync_event,
            )
            .optional()?;
        if let Some(event) = prior {
            return Ok(event);
        }

        let current: Option<(i64, String)> = tx
            .query_row(
                "SELECT version, payload_json FROM sync_resources
             WHERE owner_email = ?1 AND project_id = ?2 AND design_id = ?3 AND resource = ?4",
                params![owner_email, command.project_id, design_id, command.resource],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let current_version = current.as_ref().map(|v| v.0 as u64).unwrap_or(0);
        if current_version != command.base_version {
            let current_payload = current
                .and_then(|v| serde_json::from_str(&v.1).ok())
                .unwrap_or(serde_json::Value::Null);
            return Err(StoreError::Conflict(SyncConflict {
                current_version,
                current_payload,
            }));
        }
        let version = current_version + 1;
        tx.execute(
            "INSERT INTO sync_resources (owner_email, project_id, design_id, resource, version, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(owner_email, project_id, design_id, resource) DO UPDATE SET
               version=excluded.version, payload_json=excluded.payload_json",
            params![owner_email, command.project_id, design_id, command.resource, version as i64, payload_json],
        )?;
        tx.execute(
            "INSERT INTO sync_events (owner_email, project_id, design_id, resource, version,
              command_id, actor_device_id, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                owner_email,
                command.project_id,
                design_id,
                command.resource,
                version as i64,
                command.command_id,
                command.device_id,
                payload_json,
                now
            ],
        )?;
        let seq = tx.last_insert_rowid() as u64;
        tx.execute(
            "UPDATE sync_devices SET last_seen_at = ?1 WHERE owner_email = ?2 AND id = ?3",
            params![now, owner_email, command.device_id],
        )?;
        tx.commit()?;
        let event = SyncEvent {
            seq,
            project_id: command.project_id.clone(),
            design_id: command.design_id.clone(),
            resource: command.resource.clone(),
            version,
            command_id: command.command_id.clone(),
            actor_device_id: command.device_id.clone(),
            payload: command.payload.clone(),
            created_at: now,
            owner_email: owner_email.to_string(),
        };
        let _ = self.sync_tx.send(event.clone());
        Ok(event)
    }

    /// Publish a trusted server-owned resource without impersonating a user
    /// device. Identical payloads are coalesced, so worker heartbeats cannot
    /// flood the journal.
    pub fn publish_system_resource(
        &self,
        owner_email: &str,
        project_id: &str,
        design_id: &str,
        resource: &str,
        payload: &serde_json::Value,
    ) -> Result<Option<SyncEvent>, StoreError> {
        validate_id(project_id)?;
        validate_id(design_id)?;
        validate_resource(resource)?;
        let payload_json = serde_json::to_string(payload)?;
        if payload_json.len() > MAX_SYNC_PAYLOAD_BYTES {
            return Err(StoreError::PayloadTooLarge);
        }
        let now = unix_timestamp();
        let mut conn = self.conn.lock().expect("companion store lock");
        let tx = conn.transaction()?;
        let current: Option<(i64, String)> = tx
            .query_row(
                "SELECT version, payload_json FROM sync_resources
                 WHERE owner_email=?1 AND project_id=?2 AND design_id=?3 AND resource=?4",
                params![owner_email, project_id, design_id, resource],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if current
            .as_ref()
            .is_some_and(|(_, body)| body == &payload_json)
        {
            return Ok(None);
        }
        let version = current.map_or(1, |(version, _)| version.saturating_add(1));
        let command_id = format!("system-{resource}-{project_id}-{design_id}-{version}");
        tx.execute(
            "INSERT INTO sync_resources (owner_email, project_id, design_id, resource, version, payload_json)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(owner_email, project_id, design_id, resource) DO UPDATE SET
               version=excluded.version,payload_json=excluded.payload_json",
            params![owner_email, project_id, design_id, resource, version, payload_json],
        )?;
        tx.execute(
            "INSERT INTO sync_events (owner_email, project_id, design_id, resource, version,
              command_id, actor_device_id, payload_json, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,'tokito-cloud',?7,?8)",
            params![
                owner_email,
                project_id,
                design_id,
                resource,
                version,
                command_id,
                payload_json,
                now
            ],
        )?;
        let seq = tx.last_insert_rowid() as u64;
        tx.commit()?;
        let event = SyncEvent {
            seq,
            project_id: project_id.into(),
            design_id: Some(design_id.into()),
            resource: resource.into(),
            version: version as u64,
            command_id,
            actor_device_id: "tokito-cloud".into(),
            payload: payload.clone(),
            created_at: now,
            owner_email: owner_email.into(),
        };
        let _ = self.sync_tx.send(event.clone());
        Ok(Some(event))
    }

    fn publish_job_update(
        &self,
        owner_email: &str,
        update: &JobUpdate,
    ) -> Result<Option<SyncEvent>, StoreError> {
        validate_id(&update.project_id)?;
        validate_id(&update.design_id)?;
        let resource = "dsvire_jobs";
        let now = unix_timestamp();
        let mut conn = self.conn.lock().expect("companion store lock");
        let tx = conn.transaction()?;
        let current: Option<(i64, String)> = tx
            .query_row(
                "SELECT version, payload_json FROM sync_resources
                 WHERE owner_email=?1 AND project_id=?2 AND design_id=?3 AND resource=?4",
                params![owner_email, update.project_id, update.design_id, resource],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let mut payload = current
            .as_ref()
            .and_then(|(_, body)| serde_json::from_str(body).ok())
            .unwrap_or_else(|| serde_json::json!({ "jobs": {} }));
        let jobs = payload
            .get_mut("jobs")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or(StoreError::BadName)?;
        let update_value = serde_json::to_value(update)?;
        if jobs.get(&update.id) == Some(&update_value) {
            return Ok(None);
        }
        jobs.insert(update.id.clone(), update_value);
        if jobs.len() > MAX_MATERIALIZED_DSVIRE_JOBS {
            let mut terminal =
                jobs.iter()
                    .filter_map(|(id, value)| {
                        let status = value.get("status")?.as_str()?;
                        matches!(status, "succeeded" | "abstained" | "failed" | "cancelled")
                            .then_some((
                                value
                                    .get("updated_at")
                                    .and_then(serde_json::Value::as_i64)
                                    .unwrap_or(0),
                                id.clone(),
                            ))
                    })
                    .collect::<Vec<_>>();
            terminal.sort_unstable();
            let remove_count = jobs.len().saturating_sub(MAX_MATERIALIZED_DSVIRE_JOBS);
            if terminal.len() < remove_count {
                return Err(StoreError::PayloadTooLarge);
            }
            for (_, id) in terminal.into_iter().take(remove_count) {
                jobs.remove(&id);
            }
        }
        let payload_json = serde_json::to_string(&payload)?;
        if payload_json.len() > MAX_SYNC_PAYLOAD_BYTES {
            return Err(StoreError::PayloadTooLarge);
        }
        let version = current.map_or(1, |(version, _)| version.saturating_add(1));
        let command_id = format!(
            "system-{resource}-{}-{}-{version}",
            update.project_id, update.design_id
        );
        tx.execute(
            "INSERT INTO sync_resources (owner_email, project_id, design_id, resource, version, payload_json)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(owner_email, project_id, design_id, resource) DO UPDATE SET
               version=excluded.version,payload_json=excluded.payload_json",
            params![owner_email, update.project_id, update.design_id, resource, version, payload_json],
        )?;
        tx.execute(
            "INSERT INTO sync_events (owner_email, project_id, design_id, resource, version,
              command_id, actor_device_id, payload_json, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,'tokito-cloud',?7,?8)",
            params![
                owner_email,
                update.project_id,
                update.design_id,
                resource,
                version,
                command_id,
                payload_json,
                now
            ],
        )?;
        let seq = tx.last_insert_rowid() as u64;
        tx.commit()?;
        let event = SyncEvent {
            seq,
            project_id: update.project_id.clone(),
            design_id: Some(update.design_id.clone()),
            resource: resource.into(),
            version: version as u64,
            command_id,
            actor_device_id: "tokito-cloud".into(),
            payload,
            created_at: now,
            owner_email: owner_email.into(),
        };
        let _ = self.sync_tx.send(event.clone());
        Ok(Some(event))
    }

    pub fn events_since(
        &self,
        owner_email: &str,
        cursor: u64,
        project_id: Option<&str>,
    ) -> Result<Vec<SyncEvent>, StoreError> {
        if let Some(project_id) = project_id {
            validate_id(project_id)?;
        }
        let conn = self.conn.lock().expect("companion store lock");
        let mut out = Vec::new();
        if let Some(project_id) = project_id {
            let mut stmt = conn.prepare(
                "SELECT seq, project_id, design_id, resource, version, command_id,
                        actor_device_id, payload_json, created_at, owner_email
                 FROM sync_events WHERE owner_email = ?1 AND project_id = ?2 AND seq > ?3
                 ORDER BY seq LIMIT ?4",
            )?;
            let rows = stmt.query_map(
                params![
                    owner_email,
                    project_id,
                    cursor as i64,
                    MAX_REPLAY_EVENTS as i64
                ],
                map_sync_event,
            )?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT seq, project_id, design_id, resource, version, command_id,
                        actor_device_id, payload_json, created_at, owner_email
                 FROM sync_events WHERE owner_email = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
            )?;
            let rows = stmt.query_map(
                params![owner_email, cursor as i64, MAX_REPLAY_EVENTS as i64],
                map_sync_event,
            )?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn put_artifact(
        &self,
        owner_email: &str,
        project_id: &str,
        name: &str,
        content_type: &str,
        bytes: &[u8],
        expected_sha: Option<&str>,
    ) -> Result<ArtifactMeta, StoreError> {
        validate_id(project_id)?;
        validate_artifact_name(name)?;
        if bytes.len() > MAX_ARTIFACT_BYTES {
            return Err(StoreError::ArtifactTooLarge);
        }
        // Owner must already have published the project.
        self.get_project(owner_email, project_id)?;

        let sha = hex::encode(Sha256::digest(bytes));
        if let Some(expected) = expected_sha {
            if expected != sha {
                return Err(StoreError::ShaMismatch);
            }
        }

        let path = self.artifact_path(owner_email, project_id, name)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, bytes)?;

        let meta = ArtifactMeta {
            name: name.to_string(),
            content_type: content_type.to_string(),
            sha256: sha,
            bytes: bytes.len() as i64,
        };
        let conn = self.conn.lock().expect("companion store lock");
        conn.execute(
            "INSERT INTO artifacts (owner_email, project_id, name, content_type, sha256, bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(owner_email, project_id, name) DO UPDATE SET
               content_type=excluded.content_type,
               sha256=excluded.sha256,
               bytes=excluded.bytes",
            params![
                owner_email,
                project_id,
                meta.name,
                meta.content_type,
                meta.sha256,
                meta.bytes
            ],
        )?;
        Ok(meta)
    }

    pub fn get_artifact(
        &self,
        owner_email: &str,
        project_id: &str,
        name: &str,
    ) -> Result<(ArtifactMeta, Vec<u8>), StoreError> {
        validate_artifact_name(name)?;
        let conn = self.conn.lock().expect("companion store lock");
        let meta = conn
            .query_row(
                "SELECT content_type, sha256, bytes FROM artifacts
                 WHERE owner_email = ?1 AND project_id = ?2 AND name = ?3",
                params![owner_email, project_id, name],
                |row| {
                    Ok(ArtifactMeta {
                        name: name.to_string(),
                        content_type: row.get(0)?,
                        sha256: row.get(1)?,
                        bytes: row.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        drop(conn);
        let path = self.artifact_path(owner_email, project_id, name)?;
        let bytes = fs::read(path).map_err(|_| StoreError::NotFound)?;
        Ok((meta, bytes))
    }

    pub fn upsert_proposal(
        &self,
        owner_email: &str,
        project_id: &str,
        proposal: &Proposal,
    ) -> Result<(), StoreError> {
        validate_id(project_id)?;
        validate_id(&proposal.id)?;
        self.get_project(owner_email, project_id)?;
        let payload = serde_json::to_string(&proposal.payload)?;
        let conn = self.conn.lock().expect("companion store lock");
        conn.execute(
            "INSERT INTO proposals (
                owner_email, project_id, id, kind, title, summary, created_at,
                payload_json, status, decision, note
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(owner_email, project_id, id) DO UPDATE SET
               kind=excluded.kind,
               title=excluded.title,
               summary=excluded.summary,
               created_at=excluded.created_at,
               payload_json=excluded.payload_json,
               status=excluded.status,
               decision=excluded.decision,
               note=excluded.note",
            params![
                owner_email,
                project_id,
                proposal.id,
                proposal.kind,
                proposal.title,
                proposal.summary,
                proposal.created_at,
                payload,
                proposal.status,
                proposal.decision,
                proposal.note
            ],
        )?;
        Ok(())
    }

    pub fn list_proposals(
        &self,
        owner_email: &str,
        project_id: &str,
        status: Option<&str>,
    ) -> Result<Vec<Proposal>, StoreError> {
        self.get_project(owner_email, project_id)?;
        let conn = self.conn.lock().expect("companion store lock");
        let mut out = Vec::new();
        if let Some(status) = status {
            let mut stmt = conn.prepare(
                "SELECT id, kind, title, summary, created_at, payload_json, status, decision, note
                 FROM proposals
                 WHERE owner_email = ?1 AND project_id = ?2 AND status = ?3
                 ORDER BY created_at DESC, id ASC",
            )?;
            let rows = stmt.query_map(params![owner_email, project_id, status], map_proposal)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, kind, title, summary, created_at, payload_json, status, decision, note
                 FROM proposals
                 WHERE owner_email = ?1 AND project_id = ?2
                 ORDER BY created_at DESC, id ASC",
            )?;
            let rows = stmt.query_map(params![owner_email, project_id], map_proposal)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn decide_proposal(
        &self,
        owner_email: &str,
        project_id: &str,
        proposal_id: &str,
        decision: &str,
        note: Option<&str>,
    ) -> Result<Proposal, StoreError> {
        if decision != "approve" && decision != "reject" {
            return Err(StoreError::BadName);
        }
        let conn = self.conn.lock().expect("companion store lock");
        let updated = conn.execute(
            "UPDATE proposals
             SET status = 'decided', decision = ?1, note = ?2
             WHERE owner_email = ?3 AND project_id = ?4 AND id = ?5",
            params![decision, note, owner_email, project_id, proposal_id],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound);
        }
        let proposal = conn.query_row(
            "SELECT id, kind, title, summary, created_at, payload_json, status, decision, note
             FROM proposals
             WHERE owner_email = ?1 AND project_id = ?2 AND id = ?3",
            params![owner_email, project_id, proposal_id],
            map_proposal,
        )?;
        Ok(proposal)
    }

    fn artifact_path(
        &self,
        owner_email: &str,
        project_id: &str,
        name: &str,
    ) -> Result<PathBuf, StoreError> {
        let owner_hash = hex::encode(Sha256::digest(owner_email.as_bytes()));
        Ok(self
            .artifact_root
            .join(owner_hash)
            .join(project_id)
            .join(name))
    }
}

fn map_proposal(row: &rusqlite::Row<'_>) -> Result<Proposal, rusqlite::Error> {
    let payload_json: String = row.get(5)?;
    let payload = serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null);
    Ok(Proposal {
        id: row.get(0)?,
        kind: row.get(1)?,
        title: row.get(2)?,
        summary: row.get(3)?,
        created_at: row.get(4)?,
        payload,
        status: row.get(6)?,
        decision: row.get(7)?,
        note: row.get(8)?,
    })
}

fn map_sync_resource(row: &rusqlite::Row<'_>) -> Result<SyncResource, rusqlite::Error> {
    let design_id: String = row.get(1)?;
    let payload_json: String = row.get(4)?;
    Ok(SyncResource {
        project_id: row.get(0)?,
        design_id: (!design_id.is_empty()).then_some(design_id),
        resource: row.get(2)?,
        version: row.get::<_, i64>(3)? as u64,
        payload: serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null),
    })
}

fn map_sync_event(row: &rusqlite::Row<'_>) -> Result<SyncEvent, rusqlite::Error> {
    let design_id: String = row.get(2)?;
    let payload_json: String = row.get(7)?;
    Ok(SyncEvent {
        seq: row.get::<_, i64>(0)? as u64,
        project_id: row.get(1)?,
        design_id: (!design_id.is_empty()).then_some(design_id),
        resource: row.get(3)?,
        version: row.get::<_, i64>(4)? as u64,
        command_id: row.get(5)?,
        actor_device_id: row.get(6)?,
        payload: serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null),
        created_at: row.get(8)?,
        owner_email: row.get(9)?,
    })
}

fn unix_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn validate_resource(resource: &str) -> Result<(), StoreError> {
    const ALLOWED: &[&str] = &[
        "project",
        "design",
        "schematic",
        "bom",
        "chat",
        "suggestions",
        "dsvire_jobs",
    ];
    if !ALLOWED.contains(&resource) {
        return Err(StoreError::BadName);
    }
    Ok(())
}

impl JobUpdateSink for CompanionStore {
    fn publish(&self, owner_email: &str, update: &JobUpdate) -> Result<(), String> {
        self.publish_job_update(owner_email, update)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

fn validate_id(id: &str) -> Result<(), StoreError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(StoreError::BadName);
    }
    Ok(())
}

fn validate_artifact_name(name: &str) -> Result<(), StoreError> {
    if name.is_empty()
        || name.len() > 200
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
    {
        return Err(StoreError::BadName);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> ProjectSnapshot {
        ProjectSnapshot {
            name: "Shield".into(),
            slug: "shield".into(),
            updated_at: "2026-07-28T12:00:00Z".into(),
            designs: vec![DesignSummary {
                id: "d1".into(),
                name: "Main".into(),
                sheet_count: 1,
                bom_lines: vec![BomLine {
                    r#ref: "U1".into(),
                    value: "ATmega".into(),
                    footprint: "DIP-28".into(),
                    qty: 1,
                }],
            }],
            artifact_manifest: vec![],
        }
    }

    #[test]
    fn upsert_list_get_round_trip() {
        let store = CompanionStore::open_in_memory().unwrap();
        store
            .upsert_project("a@b.dev", "proj-1", &sample_snapshot())
            .unwrap();
        let list = store.list_projects("a@b.dev").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "proj-1");
        let detail = store.get_project("a@b.dev", "proj-1").unwrap();
        assert_eq!(detail.snapshot.name, "Shield");
        assert_eq!(detail.snapshot.designs[0].bom_lines[0].r#ref, "U1");
    }

    #[test]
    fn artifact_put_get() {
        let store = CompanionStore::open_in_memory().unwrap();
        store
            .upsert_project("a@b.dev", "proj-1", &sample_snapshot())
            .unwrap();
        let body = b"<svg></svg>";
        let meta = store
            .put_artifact("a@b.dev", "proj-1", "main.svg", "image/svg+xml", body, None)
            .unwrap();
        assert_eq!(meta.bytes, body.len() as i64);
        let (got_meta, got) = store.get_artifact("a@b.dev", "proj-1", "main.svg").unwrap();
        assert_eq!(got, body);
        assert_eq!(got_meta.sha256, meta.sha256);
    }

    #[test]
    fn proposal_decide() {
        let store = CompanionStore::open_in_memory().unwrap();
        store
            .upsert_project("a@b.dev", "proj-1", &sample_snapshot())
            .unwrap();
        let proposal = Proposal {
            id: "p1".into(),
            kind: "bom_edits".into(),
            title: "Caps".into(),
            summary: "add caps".into(),
            created_at: "2026-07-28T12:00:00Z".into(),
            payload: serde_json::json!({"n": 1}),
            status: "pending".into(),
            decision: None,
            note: None,
        };
        store
            .upsert_proposal("a@b.dev", "proj-1", &proposal)
            .unwrap();
        let decided = store
            .decide_proposal("a@b.dev", "proj-1", "p1", "approve", Some("lgtm"))
            .unwrap();
        assert_eq!(decided.status, "decided");
        assert_eq!(decided.decision.as_deref(), Some("approve"));
        let pending = store
            .list_proposals("a@b.dev", "proj-1", Some("pending"))
            .unwrap();
        assert!(pending.is_empty());
    }

    #[test]
    fn sync_command_is_atomic_idempotent_and_conflict_aware() {
        let store = CompanionStore::open_in_memory().unwrap();
        store
            .register_device("a@b.dev", "desktop-1", "Desktop", "windows")
            .unwrap();
        let command = SyncCommand {
            device_id: "desktop-1".into(),
            command_id: "cmd-1".into(),
            project_id: "proj-1".into(),
            design_id: Some("design-1".into()),
            resource: "bom".into(),
            base_version: 0,
            payload: serde_json::json!({"lines":[{"ref":"R1","qty":1}]}),
        };
        let first = store.submit_command("a@b.dev", &command).unwrap();
        let duplicate = store.submit_command("a@b.dev", &command).unwrap();
        assert_eq!(first, duplicate);
        assert_eq!(store.events_since("a@b.dev", 0, None).unwrap().len(), 1);

        let stale = SyncCommand {
            command_id: "cmd-2".into(),
            payload: serde_json::json!({"lines":[]}),
            ..command
        };
        match store.submit_command("a@b.dev", &stale).unwrap_err() {
            StoreError::Conflict(conflict) => {
                assert_eq!(conflict.current_version, 1);
                assert_eq!(conflict.current_payload["lines"][0]["ref"], "R1");
            }
            other => panic!("expected conflict, got {other}"),
        }
    }

    #[test]
    fn system_job_updates_merge_coalesce_and_remain_tenant_scoped() {
        let store = CompanionStore::open_in_memory().unwrap();
        let update = JobUpdate {
            id: "dsv-job-1".into(),
            trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".into(),
            project_id: "proj-1".into(),
            design_id: "design-1".into(),
            manufacturer: "Texas-Instruments".into(),
            mpn: "TPS5430".into(),
            package: "SOIC-8".into(),
            status: tokito_ai_dsvire_jobs::JobStatus::Queued,
            stage: "queued".into(),
            attempt_count: 0,
            max_attempts: 5,
            cancel_requested: false,
            revision_id: None,
            error_code: None,
            error_detail: None,
            created_at: 10,
            updated_at: 10,
            completed_at: None,
        };
        JobUpdateSink::publish(&store, "a@b.dev", &update).unwrap();
        JobUpdateSink::publish(&store, "a@b.dev", &update).unwrap();
        assert_eq!(store.events_since("a@b.dev", 0, None).unwrap().len(), 1);

        let mut second = update.clone();
        second.id = "dsv-job-2".into();
        JobUpdateSink::publish(&store, "a@b.dev", &second).unwrap();
        let bootstrap = store.bootstrap("a@b.dev", Some("proj-1")).unwrap();
        assert_eq!(bootstrap.resources.len(), 1);
        let jobs = bootstrap.resources[0].payload["jobs"].as_object().unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs["dsv-job-1"]["status"], "queued");
        assert!(store
            .bootstrap("other@b.dev", Some("proj-1"))
            .unwrap()
            .resources
            .is_empty());

        let mut completed = update;
        completed.status = tokito_ai_dsvire_jobs::JobStatus::Succeeded;
        completed.stage = "succeeded".into();
        completed.revision_id = Some("revision-1".into());
        completed.updated_at = 20;
        completed.completed_at = Some(20);
        JobUpdateSink::publish(&store, "a@b.dev", &completed).unwrap();
        let events = store.events_since("a@b.dev", 0, Some("proj-1")).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events.last().unwrap().version, 3);
        assert_eq!(
            events.last().unwrap().payload["jobs"]["dsv-job-1"]["status"],
            "succeeded"
        );
    }

    #[test]
    fn bootstrap_and_replay_are_owner_and_project_scoped() {
        let store = CompanionStore::open_in_memory().unwrap();
        for owner in ["a@b.dev", "other@b.dev"] {
            store
                .register_device(owner, "device-1", "Phone", "android")
                .unwrap();
        }
        for (index, project_id) in ["proj-1", "proj-2"].into_iter().enumerate() {
            store
                .submit_command(
                    "a@b.dev",
                    &SyncCommand {
                        device_id: "device-1".into(),
                        command_id: format!("cmd-{index}"),
                        project_id: project_id.into(),
                        design_id: None,
                        resource: "project".into(),
                        base_version: 0,
                        payload: serde_json::json!({"name":project_id}),
                    },
                )
                .unwrap();
        }
        store
            .submit_command(
                "other@b.dev",
                &SyncCommand {
                    device_id: "device-1".into(),
                    command_id: "cmd-other".into(),
                    project_id: "proj-1".into(),
                    design_id: None,
                    resource: "project".into(),
                    base_version: 0,
                    payload: serde_json::json!({"name":"private"}),
                },
            )
            .unwrap();

        let bootstrap = store.bootstrap("a@b.dev", Some("proj-1")).unwrap();
        assert_eq!(bootstrap.resources.len(), 1);
        assert_eq!(bootstrap.resources[0].payload["name"], "proj-1");
        let replay = store.events_since("a@b.dev", 0, Some("proj-1")).unwrap();
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].owner_email, "a@b.dev");
    }

    #[test]
    fn unregistered_device_cannot_submit() {
        let store = CompanionStore::open_in_memory().unwrap();
        let error = store
            .submit_command(
                "a@b.dev",
                &SyncCommand {
                    device_id: "unknown".into(),
                    command_id: "cmd-1".into(),
                    project_id: "proj-1".into(),
                    design_id: None,
                    resource: "project".into(),
                    base_version: 0,
                    payload: serde_json::json!({}),
                },
            )
            .unwrap_err();
        assert!(matches!(error, StoreError::Forbidden));
    }
}
