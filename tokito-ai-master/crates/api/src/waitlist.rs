//! Landing-page waitlist: SQLite-backed email capture behind `POST /v1/waitlist`.
//!
//! Storage is optional — if the data directory is missing or unwritable the
//! gateway still serves LLM traffic and the endpoint answers 503.

use axum::{extract::State, http::StatusCode, Json};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct WaitlistStore {
    conn: Mutex<Connection>,
}

impl WaitlistStore {
    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, rusqlite::Error> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, rusqlite::Error> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS waitlist (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            );",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Insert an already-normalized email. Returns `true` if newly added,
    /// `false` if it was on the list already.
    pub fn insert(&self, email: &str) -> Result<bool, rusqlite::Error> {
        let conn = self.conn.lock().expect("waitlist mutex poisoned");
        let inserted = conn.execute(
            "INSERT OR IGNORE INTO waitlist (email) VALUES (?1)",
            [email],
        )?;
        Ok(inserted > 0)
    }
}

/// Open the store under `TOKITO_AI_DATA_DIR` (default `data/`). Failure is
/// logged and tolerated so a missing volume never takes the gateway down.
pub fn store_from_env() -> Option<Arc<WaitlistStore>> {
    let dir = std::env::var("TOKITO_AI_DATA_DIR").unwrap_or_else(|_| "data".into());
    let dir = std::path::PathBuf::from(dir);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        tracing::warn!(?dir, %err, "waitlist disabled: cannot create data dir");
        return None;
    }
    match WaitlistStore::open(&dir.join("waitlist.sqlite")) {
        Ok(store) => Some(Arc::new(store)),
        Err(err) => {
            tracing::warn!(?dir, %err, "waitlist disabled: cannot open sqlite store");
            None
        }
    }
}

/// Lowercase/trim and check the rough shape of an address. Deliverability is
/// not verified — the list is only used for launch outreach.
pub fn normalize_email(raw: &str) -> Option<String> {
    let email = raw.trim().to_ascii_lowercase();
    if email.len() < 5 || email.len() > 254 {
        return None;
    }
    if email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    if local.is_empty() || domain.contains('@') {
        return None;
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return None;
    }
    Some(email)
}

#[derive(Deserialize)]
pub struct WaitlistRequest {
    pub email: String,
}

#[derive(Serialize)]
pub struct WaitlistResponse {
    pub status: &'static str,
}

pub async fn join_waitlist(
    State(store): State<Option<Arc<WaitlistStore>>>,
    Json(req): Json<WaitlistRequest>,
) -> (StatusCode, Json<WaitlistResponse>) {
    let Some(store) = store else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(WaitlistResponse {
                status: "waitlist_unavailable",
            }),
        );
    };
    let Some(email) = normalize_email(&req.email) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(WaitlistResponse {
                status: "invalid_email",
            }),
        );
    };

    let result = tokio::task::spawn_blocking(move || store.insert(&email)).await;
    match result {
        Ok(Ok(newly_added)) => {
            if newly_added {
                tracing::info!("waitlist signup");
            }
            (StatusCode::OK, Json(WaitlistResponse { status: "ok" }))
        }
        Ok(Err(err)) => {
            tracing::error!(%err, "waitlist insert failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(WaitlistResponse { status: "error" }),
            )
        }
        Err(err) => {
            tracing::error!(%err, "waitlist task panicked");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(WaitlistResponse { status: "error" }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_and_lowercases() {
        assert_eq!(
            normalize_email("  Joel@Example.COM "),
            Some("joel@example.com".into())
        );
        assert_eq!(normalize_email("a@b.co"), Some("a@b.co".into()));
    }

    #[test]
    fn normalize_rejects_malformed() {
        for bad in [
            "",
            "plainaddress",
            "@example.com",
            "a@b",
            "a@.com",
            "a@com.",
            "two@@example.com",
            "sp ace@example.com",
        ] {
            assert_eq!(normalize_email(bad), None, "should reject {bad:?}");
        }
        let long_local = "a".repeat(255);
        assert_eq!(normalize_email(&format!("{long_local}@example.com")), None);
    }

    #[test]
    fn insert_dedupes_by_email() {
        let store = WaitlistStore::open_in_memory().expect("open");
        assert!(store.insert("joel@example.com").expect("insert"));
        assert!(!store.insert("joel@example.com").expect("insert"));
        assert!(store.insert("afnan@example.com").expect("insert"));
    }
}
