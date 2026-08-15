//! SQLite-backed usage events.
//!
//! Shares the auth crate's `tokito-ai.sqlite` (WAL already enabled there) via a
//! separate `Mutex<Connection>`, mirroring the waitlist/auth store pattern:
//! opened under `TOKITO_AI_DATA_DIR`, accessed from blocking tasks, and tolerant
//! of open failures so a missing volume never takes the gateway down.

use rusqlite::{params, Connection, TransactionBehavior};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct MeteringStore {
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestAdmission {
    Admitted,
    Limited { retry_after_seconds: i64 },
}

impl MeteringStore {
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
            "CREATE TABLE IF NOT EXISTS usage_events (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL,
                model TEXT NOT NULL,
                prompt_tokens INTEGER NOT NULL DEFAULT 0,
                completion_tokens INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_usage_email_created
                ON usage_events (email, created_at);
            CREATE TABLE IF NOT EXISTS request_admissions (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_request_admissions_email_created
                ON request_admissions (email, created_at);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("metering mutex poisoned")
    }

    /// Record a usage event stamped with the current time.
    pub fn record(
        &self,
        email: &str,
        model: &str,
        prompt_tokens: i64,
        completion_tokens: i64,
    ) -> Result<(), rusqlite::Error> {
        self.record_at(email, model, prompt_tokens, completion_tokens, now_unix())
    }

    /// Record a usage event at an explicit unix timestamp (used by tests to
    /// place events in prior months).
    pub fn record_at(
        &self,
        email: &str,
        model: &str,
        prompt_tokens: i64,
        completion_tokens: i64,
        created_at: i64,
    ) -> Result<(), rusqlite::Error> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO usage_events
                 (email, model, prompt_tokens, completion_tokens, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![email, model, prompt_tokens, completion_tokens, created_at],
        )?;
        Ok(())
    }

    /// Total prompt+completion tokens for `email` since the start of the current
    /// UTC calendar month.
    pub fn tokens_this_month(&self, email: &str) -> Result<i64, rusqlite::Error> {
        self.tokens_since_month_of(email, now_unix())
    }

    /// Atomically admit one request into a durable rolling window. SQLite's
    /// immediate transaction serializes competing processes before either can
    /// count and insert, so replicas sharing the data volume cannot overshoot.
    pub fn admit_request(
        &self,
        email: &str,
        limit: i64,
        window_seconds: i64,
    ) -> Result<RequestAdmission, rusqlite::Error> {
        self.admit_request_at(email, limit, window_seconds, now_unix())
    }

    pub fn admit_request_at(
        &self,
        email: &str,
        limit: i64,
        window_seconds: i64,
        now: i64,
    ) -> Result<RequestAdmission, rusqlite::Error> {
        if limit <= 0 {
            return Ok(RequestAdmission::Admitted);
        }
        let cutoff = now.saturating_sub(window_seconds.max(1));
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM request_admissions WHERE created_at < ?1",
            params![cutoff],
        )?;
        let (count, oldest): (i64, Option<i64>) = tx.query_row(
            "SELECT COUNT(*), MIN(created_at) FROM request_admissions
             WHERE email = ?1 AND created_at >= ?2",
            params![email, cutoff],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if count >= limit {
            let retry_after_seconds = oldest
                .unwrap_or(now)
                .saturating_add(window_seconds.max(1))
                .saturating_sub(now)
                .max(1);
            tx.commit()?;
            return Ok(RequestAdmission::Limited {
                retry_after_seconds,
            });
        }
        tx.execute(
            "INSERT INTO request_admissions (email, created_at) VALUES (?1, ?2)",
            params![email, now],
        )?;
        tx.commit()?;
        Ok(RequestAdmission::Admitted)
    }

    /// Total tokens for `email` since the start of the UTC calendar month that
    /// contains `reference` (unix secs). Split out for deterministic tests.
    pub fn tokens_since_month_of(
        &self,
        email: &str,
        reference: i64,
    ) -> Result<i64, rusqlite::Error> {
        let start = start_of_utc_month(reference);
        let conn = self.lock();
        let total: i64 = conn.query_row(
            "SELECT COALESCE(SUM(prompt_tokens + completion_tokens), 0)
             FROM usage_events
             WHERE email = ?1 AND created_at >= ?2",
            params![email, start],
            |row| row.get(0),
        )?;
        Ok(total)
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unix-seconds timestamp of 00:00:00 UTC on the first day of the calendar
/// month containing `ts`. Pure civil-date math (no chrono dependency).
pub(crate) fn start_of_utc_month(ts: i64) -> i64 {
    let days = ts.div_euclid(86_400); // days since 1970-01-01 (floor toward -inf)
    let (year, month, _day) = civil_from_days(days);
    let first = days_from_civil(year, month, 1);
    first * 86_400
}

/// Convert a count of days since the Unix epoch to a (year, month, day) civil
/// date. From Howard Hinnant's public-domain `civil_from_days` algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

/// Inverse of [`civil_from_days`]. Days since the Unix epoch for a civil date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let m = m as i64;
    let d = d as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2024-03-15T12:00:00Z
    const MID_MARCH_2024: i64 = 1_710_504_000;
    // 2024-03-01T00:00:00Z
    const START_MARCH_2024: i64 = 1_709_251_200;
    // 2024-02-15T00:00:00Z (prior month)
    const MID_FEB_2024: i64 = 1_707_955_200;

    #[test]
    fn start_of_month_is_correct() {
        assert_eq!(start_of_utc_month(MID_MARCH_2024), START_MARCH_2024);
        // Exactly at the boundary stays put.
        assert_eq!(start_of_utc_month(START_MARCH_2024), START_MARCH_2024);
    }

    #[test]
    fn start_of_month_handles_year_start() {
        // 2024-01-10T00:00:00Z -> 2024-01-01T00:00:00Z
        let jan_10 = days_from_civil(2024, 1, 10) * 86_400;
        let jan_01 = days_from_civil(2024, 1, 1) * 86_400;
        assert_eq!(start_of_utc_month(jan_10), jan_01);
    }

    #[test]
    fn record_and_monthly_sum() {
        let store = MeteringStore::open_in_memory().unwrap();
        store
            .record_at("a@b.co", "grok", 100, 50, MID_MARCH_2024)
            .unwrap();
        store
            .record_at("a@b.co", "grok", 200, 20, MID_MARCH_2024 + 60)
            .unwrap();
        // Different user, ignored.
        store
            .record_at("z@b.co", "grok", 999, 999, MID_MARCH_2024)
            .unwrap();
        let total = store
            .tokens_since_month_of("a@b.co", MID_MARCH_2024)
            .unwrap();
        assert_eq!(total, 100 + 50 + 200 + 20);
    }

    #[test]
    fn prior_month_events_excluded() {
        let store = MeteringStore::open_in_memory().unwrap();
        // One event in February, one in March.
        store
            .record_at("a@b.co", "grok", 1_000, 1_000, MID_FEB_2024)
            .unwrap();
        store
            .record_at("a@b.co", "grok", 7, 3, MID_MARCH_2024)
            .unwrap();
        // Summing "this month" as of mid-March excludes February.
        let total = store
            .tokens_since_month_of("a@b.co", MID_MARCH_2024)
            .unwrap();
        assert_eq!(total, 10);
    }

    #[test]
    fn empty_user_is_zero() {
        let store = MeteringStore::open_in_memory().unwrap();
        assert_eq!(
            store
                .tokens_since_month_of("nobody@b.co", MID_MARCH_2024)
                .unwrap(),
            0
        );
    }

    #[test]
    fn request_window_is_durable_and_isolated_per_user() {
        let store = MeteringStore::open_in_memory().unwrap();
        assert_eq!(
            store.admit_request_at("a@b.co", 2, 60, 100).unwrap(),
            RequestAdmission::Admitted
        );
        assert_eq!(
            store.admit_request_at("a@b.co", 2, 60, 110).unwrap(),
            RequestAdmission::Admitted
        );
        assert_eq!(
            store.admit_request_at("a@b.co", 2, 60, 120).unwrap(),
            RequestAdmission::Limited {
                retry_after_seconds: 40
            }
        );
        assert_eq!(
            store.admit_request_at("other@b.co", 2, 60, 120).unwrap(),
            RequestAdmission::Admitted
        );
        assert_eq!(
            store.admit_request_at("a@b.co", 2, 60, 161).unwrap(),
            RequestAdmission::Admitted
        );
    }

    #[test]
    fn request_window_coordinates_independent_store_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metering.sqlite");
        let first = MeteringStore::open(&path).unwrap();
        let second = MeteringStore::open(&path).unwrap();

        assert_eq!(
            first.admit_request_at("shared@b.co", 1, 60, 100).unwrap(),
            RequestAdmission::Admitted
        );
        assert_eq!(
            second.admit_request_at("shared@b.co", 1, 60, 101).unwrap(),
            RequestAdmission::Limited {
                retry_after_seconds: 59
            }
        );
    }
}
