//! SQLite-backed accounts + OTP storage.
//!
//! Mirrors the waitlist store: `Mutex<Connection>` accessed from blocking
//! tasks, opened under `TOKITO_AI_DATA_DIR` with WAL journaling. Failure to
//! open is tolerated by the caller so a missing volume never 500s auth.

use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Mutex;

/// A stored user account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub email: String,
    pub plan: String,
}

/// A stored Razorpay subscription, keyed by its provider id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub email: String,
    pub subscription_id: String,
    pub status: String,
}

/// Result of consuming an OTP row lookup.
pub(crate) struct PendingCode {
    pub id: i64,
    pub code_hash: String,
    pub expires_at: i64,
}

/// A consumed OAuth CSRF state: which provider it was for and the optional
/// loopback port the desktop app asked us to redirect the pairing code to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OauthStateRow {
    pub provider: String,
    pub redirect_port: Option<u16>,
}

/// A pending one-time pairing (login) code minted after a successful OAuth
/// callback, exchanged by the desktop app for a JWT.
pub(crate) struct PendingLoginCode {
    pub id: i64,
    pub email: String,
    pub expires_at: i64,
}

pub struct AuthStore {
    conn: Mutex<Connection>,
}

impl AuthStore {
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
            "CREATE TABLE IF NOT EXISTS users (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL UNIQUE,
                plan TEXT NOT NULL DEFAULT 'free',
                created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            );
            CREATE TABLE IF NOT EXISTS otp_codes (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL,
                code_hash TEXT NOT NULL,
                expires_at INTEGER NOT NULL,
                consumed INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_otp_email ON otp_codes (email);
            CREATE TABLE IF NOT EXISTS subscriptions (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL,
                subscription_id TEXT NOT NULL UNIQUE,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_subscriptions_email ON subscriptions (email);
            CREATE TABLE IF NOT EXISTS oauth_states (
                id INTEGER PRIMARY KEY,
                state TEXT NOT NULL UNIQUE,
                provider TEXT NOT NULL,
                redirect_port INTEGER NULL,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS login_codes (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL,
                code_hash TEXT NOT NULL,
                expires_at INTEGER NOT NULL,
                consumed INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_login_codes_hash ON login_codes (code_hash);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("auth mutex poisoned")
    }

    /// Number of codes requested for `email` since `since` (unix secs).
    /// Used for the rolling-hour rate limit.
    pub fn recent_request_count(&self, email: &str, since: i64) -> Result<u32, rusqlite::Error> {
        let conn = self.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM otp_codes WHERE email = ?1 AND created_at >= ?2",
            params![email, since],
            |row| row.get(0),
        )?;
        Ok(count as u32)
    }

    /// Timestamp (unix secs) of the most recent code request for `email`,
    /// used for the per-email cooldown.
    pub fn last_request_at(&self, email: &str) -> Result<Option<i64>, rusqlite::Error> {
        let conn = self.lock();
        conn.query_row(
            "SELECT MAX(created_at) FROM otp_codes WHERE email = ?1",
            params![email],
            |row| row.get::<_, Option<i64>>(0),
        )
    }

    /// Invalidate any outstanding codes for `email`, then store a fresh one.
    pub fn store_code(
        &self,
        email: &str,
        code_hash: &str,
        created_at: i64,
        expires_at: i64,
    ) -> Result<(), rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "UPDATE otp_codes SET consumed = 1 WHERE email = ?1 AND consumed = 0",
            params![email],
        )?;
        conn.execute(
            "INSERT INTO otp_codes (email, code_hash, expires_at, consumed, created_at)
             VALUES (?1, ?2, ?3, 0, ?4)",
            params![email, code_hash, expires_at, created_at],
        )?;
        Ok(())
    }

    /// The newest unconsumed code for `email`, if any.
    pub(crate) fn active_code(&self, email: &str) -> Result<Option<PendingCode>, rusqlite::Error> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, code_hash, expires_at FROM otp_codes
             WHERE email = ?1 AND consumed = 0
             ORDER BY id DESC LIMIT 1",
            params![email],
            |row| {
                Ok(PendingCode {
                    id: row.get(0)?,
                    code_hash: row.get(1)?,
                    expires_at: row.get(2)?,
                })
            },
        )
        .optional()
    }

    /// Mark a specific code row consumed.
    pub(crate) fn consume_code(&self, id: i64) -> Result<(), rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "UPDATE otp_codes SET consumed = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Insert the user if new (plan 'free'); always return the current row.
    pub fn upsert_user(&self, email: &str) -> Result<User, rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "INSERT OR IGNORE INTO users (email) VALUES (?1)",
            params![email],
        )?;
        conn.query_row(
            "SELECT email, plan FROM users WHERE email = ?1",
            params![email],
            |row| {
                Ok(User {
                    email: row.get(0)?,
                    plan: row.get(1)?,
                })
            },
        )
    }

    /// Load a user by email.
    pub fn find_user(&self, email: &str) -> Result<Option<User>, rusqlite::Error> {
        let conn = self.lock();
        conn.query_row(
            "SELECT email, plan FROM users WHERE email = ?1",
            params![email],
            |row| {
                Ok(User {
                    email: row.get(0)?,
                    plan: row.get(1)?,
                })
            },
        )
        .optional()
    }

    /// Set a user's plan. Returns `true` if a row was updated (the user
    /// exists), `false` otherwise.
    pub fn set_plan(&self, email: &str, plan: &str) -> Result<bool, rusqlite::Error> {
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE users SET plan = ?2 WHERE email = ?1",
            params![email, plan],
        )?;
        Ok(changed > 0)
    }

    /// Insert or update a subscription row by its Razorpay `subscription_id`.
    pub fn upsert_subscription(
        &self,
        email: &str,
        subscription_id: &str,
        status: &str,
        now: i64,
    ) -> Result<(), rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO subscriptions (email, subscription_id, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(subscription_id) DO UPDATE SET
                email = excluded.email,
                status = excluded.status,
                updated_at = excluded.updated_at",
            params![email, subscription_id, status, now],
        )?;
        Ok(())
    }

    /// Resolve the email associated with a Razorpay subscription id.
    pub fn find_email_by_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<Option<String>, rusqlite::Error> {
        let conn = self.lock();
        conn.query_row(
            "SELECT email FROM subscriptions WHERE subscription_id = ?1",
            params![subscription_id],
            |row| row.get(0),
        )
        .optional()
    }

    /// The most recently updated subscription for `email`, if any.
    pub fn latest_subscription_for_email(
        &self,
        email: &str,
    ) -> Result<Option<Subscription>, rusqlite::Error> {
        let conn = self.lock();
        conn.query_row(
            "SELECT email, subscription_id, status FROM subscriptions
             WHERE email = ?1
             ORDER BY updated_at DESC, id DESC LIMIT 1",
            params![email],
            |row| {
                Ok(Subscription {
                    email: row.get(0)?,
                    subscription_id: row.get(1)?,
                    status: row.get(2)?,
                })
            },
        )
        .optional()
    }

    // ---- OAuth CSRF state ---------------------------------------------------

    /// Persist a fresh OAuth CSRF `state` for `provider`, optionally carrying a
    /// loopback `redirect_port` for the desktop app.
    pub fn store_oauth_state(
        &self,
        state: &str,
        provider: &str,
        redirect_port: Option<u16>,
        created_at: i64,
    ) -> Result<(), rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO oauth_states (state, provider, redirect_port, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![state, provider, redirect_port.map(|p| p as i64), created_at],
        )?;
        Ok(())
    }

    /// Consume an OAuth CSRF state single-use: delete the row and return what
    /// it carried, but only if it was created no earlier than `min_created_at`
    /// (the TTL floor). Returns `None` for unknown or expired states — the row
    /// is deleted either way so a replay always fails.
    pub fn consume_oauth_state(
        &self,
        state: &str,
        min_created_at: i64,
    ) -> Result<Option<OauthStateRow>, rusqlite::Error> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT provider, redirect_port, created_at FROM oauth_states WHERE state = ?1",
                params![state],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        // Single-use: delete regardless of freshness so it can never replay.
        conn.execute("DELETE FROM oauth_states WHERE state = ?1", params![state])?;
        Ok(row.and_then(|(provider, port, created_at)| {
            if created_at < min_created_at {
                None
            } else {
                Some(OauthStateRow {
                    provider,
                    redirect_port: port.map(|p| p as u16),
                })
            }
        }))
    }

    // ---- OAuth login (pairing) codes ---------------------------------------

    /// Store a one-time login code hash for `email`.
    pub fn store_login_code(
        &self,
        email: &str,
        code_hash: &str,
        created_at: i64,
        expires_at: i64,
    ) -> Result<(), rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO login_codes (email, code_hash, expires_at, consumed, created_at)
             VALUES (?1, ?2, ?3, 0, ?4)",
            params![email, code_hash, expires_at, created_at],
        )?;
        Ok(())
    }

    /// The newest unconsumed login code matching `code_hash`, if any.
    pub(crate) fn active_login_code(
        &self,
        code_hash: &str,
    ) -> Result<Option<PendingLoginCode>, rusqlite::Error> {
        let conn = self.lock();
        conn.query_row(
            "SELECT id, email, expires_at FROM login_codes
             WHERE code_hash = ?1 AND consumed = 0
             ORDER BY id DESC LIMIT 1",
            params![code_hash],
            |row| {
                Ok(PendingLoginCode {
                    id: row.get(0)?,
                    email: row.get(1)?,
                    expires_at: row.get(2)?,
                })
            },
        )
        .optional()
    }

    /// Mark a specific login-code row consumed.
    pub(crate) fn consume_login_code(&self, id: i64) -> Result<(), rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "UPDATE login_codes SET consumed = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_is_idempotent_and_defaults_free() {
        let store = AuthStore::open_in_memory().unwrap();
        let a = store.upsert_user("joel@example.com").unwrap();
        assert_eq!(a.plan, "free");
        let b = store.upsert_user("joel@example.com").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn store_code_invalidates_prior() {
        let store = AuthStore::open_in_memory().unwrap();
        store.store_code("a@b.co", "h1", 100, 700).unwrap();
        store.store_code("a@b.co", "h2", 200, 800).unwrap();
        let active = store.active_code("a@b.co").unwrap().unwrap();
        assert_eq!(active.code_hash, "h2");
    }

    #[test]
    fn recent_request_count_windows() {
        let store = AuthStore::open_in_memory().unwrap();
        store.store_code("a@b.co", "h", 100, 700).unwrap();
        store.store_code("a@b.co", "h", 200, 800).unwrap();
        assert_eq!(store.recent_request_count("a@b.co", 150).unwrap(), 1);
        assert_eq!(store.recent_request_count("a@b.co", 50).unwrap(), 2);
    }

    #[test]
    fn set_plan_updates_existing_user_only() {
        let store = AuthStore::open_in_memory().unwrap();
        store.upsert_user("a@b.co").unwrap();
        assert!(store.set_plan("a@b.co", "pro").unwrap());
        assert_eq!(store.find_user("a@b.co").unwrap().unwrap().plan, "pro");
        assert!(!store.set_plan("nobody@b.co", "pro").unwrap());
    }

    #[test]
    fn subscription_upsert_and_lookup() {
        let store = AuthStore::open_in_memory().unwrap();
        store.upsert_user("a@b.co").unwrap();
        store
            .upsert_subscription("a@b.co", "sub_1", "created", 100)
            .unwrap();
        assert_eq!(
            store.find_email_by_subscription("sub_1").unwrap(),
            Some("a@b.co".to_string())
        );
        let latest = store.latest_subscription_for_email("a@b.co").unwrap();
        assert_eq!(latest.as_ref().map(|s| s.status.as_str()), Some("created"));

        // Re-upsert with the same subscription_id updates status in place.
        store
            .upsert_subscription("a@b.co", "sub_1", "active", 200)
            .unwrap();
        let latest = store.latest_subscription_for_email("a@b.co").unwrap();
        assert_eq!(latest.as_ref().map(|s| s.status.as_str()), Some("active"));
        assert_eq!(store.find_email_by_subscription("missing").unwrap(), None);
    }

    #[test]
    fn latest_subscription_picks_most_recently_updated() {
        let store = AuthStore::open_in_memory().unwrap();
        store.upsert_user("a@b.co").unwrap();
        store
            .upsert_subscription("a@b.co", "sub_old", "cancelled", 100)
            .unwrap();
        store
            .upsert_subscription("a@b.co", "sub_new", "active", 200)
            .unwrap();
        let latest = store.latest_subscription_for_email("a@b.co").unwrap();
        assert_eq!(
            latest.as_ref().map(|s| s.subscription_id.as_str()),
            Some("sub_new")
        );
    }

    #[test]
    fn oauth_state_is_single_use() {
        let store = AuthStore::open_in_memory().unwrap();
        store
            .store_oauth_state("st1", "google", Some(7777), 100)
            .unwrap();
        let row = store.consume_oauth_state("st1", 0).unwrap().unwrap();
        assert_eq!(row.provider, "google");
        assert_eq!(row.redirect_port, Some(7777));
        // Second consume finds nothing — the row was deleted.
        assert_eq!(store.consume_oauth_state("st1", 0).unwrap(), None);
    }

    #[test]
    fn oauth_state_expiry_rejected_but_still_deleted() {
        let store = AuthStore::open_in_memory().unwrap();
        store.store_oauth_state("st2", "github", None, 100).unwrap();
        // min_created_at above the row's created_at => treated as expired.
        assert_eq!(store.consume_oauth_state("st2", 200).unwrap(), None);
        // And it was deleted, so a later fresh-enough consume also finds nothing.
        assert_eq!(store.consume_oauth_state("st2", 0).unwrap(), None);
    }

    #[test]
    fn oauth_state_unknown_is_none() {
        let store = AuthStore::open_in_memory().unwrap();
        assert_eq!(store.consume_oauth_state("nope", 0).unwrap(), None);
    }

    #[test]
    fn login_code_lifecycle() {
        let store = AuthStore::open_in_memory().unwrap();
        store.store_login_code("a@b.co", "hash1", 100, 400).unwrap();
        let row = store.active_login_code("hash1").unwrap().unwrap();
        assert_eq!(row.email, "a@b.co");
        assert_eq!(row.expires_at, 400);
        // Consume it; it must no longer be active.
        store.consume_login_code(row.id).unwrap();
        assert!(store.active_login_code("hash1").unwrap().is_none());
    }

    #[test]
    fn login_code_lookup_is_by_hash() {
        let store = AuthStore::open_in_memory().unwrap();
        store.store_login_code("a@b.co", "h1", 100, 400).unwrap();
        store.store_login_code("c@d.co", "h2", 100, 400).unwrap();
        assert_eq!(
            store.active_login_code("h2").unwrap().map(|r| r.email),
            Some("c@d.co".to_string())
        );
        assert!(store.active_login_code("missing").unwrap().is_none());
    }
}
