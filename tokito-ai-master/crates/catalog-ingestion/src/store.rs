//! The generated-symbol store: immutable published revisions plus an audit log.
//!
//! Same shape as the auth/companion stores — `Mutex<Connection>` reached from
//! blocking tasks — but in its own `generated.sqlite` file, because published
//! revisions are catalog content with a different lifecycle from user rows and
//! `tokito-mcp-pack --generated` reads this database directly during sync.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

/// DDL lives in `migrations/` so the schema has one reviewable home.
const SCHEMA: &str = include_str!("../../../migrations/generated_0001_init.sql");

/// A published revision as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRevision {
    pub revision_id: String,
    pub manufacturer_norm: String,
    pub mpn: String,
    pub package: String,
    pub lib: String,
    pub name: String,
    pub reference_prefix: String,
    pub description: String,
    pub keywords: String,
    pub datasheet: String,
    pub footprint: String,
    pub pin_count: i64,
    pub symbol_text: String,
    pub content_hash: String,
    pub status: String,
    pub provenance_json: String,
    pub published_at: String,
}

/// Everything needed to persist one revision.
#[derive(Debug, Clone)]
pub struct NewRevision {
    pub revision_id: String,
    pub manufacturer_norm: String,
    pub mpn: String,
    pub package: String,
    pub lib: String,
    pub name: String,
    pub reference_prefix: String,
    pub description: String,
    pub keywords: String,
    pub datasheet: String,
    pub footprint: String,
    pub pin_count: i64,
    pub symbol_text: String,
    pub content_hash: String,
    pub status: String,
    pub spec_json: String,
    pub evidence_json: String,
    pub provenance_json: String,
    pub idempotency_key: String,
    pub source_hash: String,
    pub extractor_version: String,
    pub compiler_version: String,
    pub layout_policy_version: String,
    pub published_at: String,
    pub ingested_by: String,
}

/// What an insert did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertOutcome {
    /// A new revision was written.
    Created,
    /// The `(source_hash, extractor_version, compiler_version)` triple was
    /// already published, and it published *this same* revision. CONTRACTS.md §6:
    /// an idempotency hit is a success, not a fault.
    AlreadyPublished,
    /// The triple was already published but produced a **different** revision id.
    ///
    /// **Why this is not an idempotency hit:** identical inputs through identical
    /// versions must compile to identical bytes. Two different revisions under one
    /// triple means the determinism gate is broken somewhere upstream, and quietly
    /// returning either revision would hide that.
    DeterminismConflict { existing_revision_id: String },
}

pub struct GeneratedStore {
    conn: Mutex<Connection>,
}

impl GeneratedStore {
    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, rusqlite::Error> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, rusqlite::Error> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Insert a revision, treating a repeat of the same triple as success.
    pub fn insert_revision(&self, new: &NewRevision) -> Result<InsertOutcome, rusqlite::Error> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(existing) = conn
            .prepare_cached(
                "SELECT revision_id FROM generated_revision WHERE idempotency_key = ?1",
            )?
            .query_row(params![new.idempotency_key], |row| row.get::<_, String>(0))
            .optional()?
        {
            return Ok(if existing == new.revision_id {
                InsertOutcome::AlreadyPublished
            } else {
                InsertOutcome::DeterminismConflict {
                    existing_revision_id: existing,
                }
            });
        }

        // A revision id is a content hash, so the same id arriving under a new
        // triple (a re-extraction with a bumped extractor version, say) is the
        // same bytes and must not be duplicated.
        if conn
            .prepare_cached("SELECT 1 FROM generated_revision WHERE revision_id = ?1")?
            .query_row(params![new.revision_id], |row| row.get::<_, i64>(0))
            .optional()?
            .is_some()
        {
            return Ok(InsertOutcome::AlreadyPublished);
        }

        conn.prepare_cached(
            "INSERT INTO generated_revision( \
                 revision_id, manufacturer_norm, mpn, package, lib, name, \
                 reference_prefix, description, keywords, datasheet, footprint, \
                 pin_count, symbol_text, content_hash, status, spec_json, \
                 evidence_json, provenance_json, idempotency_key, source_hash, \
                 extractor_version, compiler_version, layout_policy_version, \
                 published_at, ingested_by \
             ) VALUES( \
                 ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
                 ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25 \
             )",
        )?
        .execute(params![
            new.revision_id,
            new.manufacturer_norm,
            new.mpn,
            new.package,
            new.lib,
            new.name,
            new.reference_prefix,
            new.description,
            new.keywords,
            new.datasheet,
            new.footprint,
            new.pin_count,
            new.symbol_text,
            new.content_hash,
            new.status,
            new.spec_json,
            new.evidence_json,
            new.provenance_json,
            new.idempotency_key,
            new.source_hash,
            new.extractor_version,
            new.compiler_version,
            new.layout_policy_version,
            new.published_at,
            new.ingested_by,
        ])?;

        Ok(InsertOutcome::Created)
    }

    pub fn revision(&self, revision_id: &str) -> Result<Option<StoredRevision>, rusqlite::Error> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Bound rather than chained off the tail expression: the cached statement
        // borrows `conn`, and a tail-position temporary outlives the guard.
        let mut stmt = conn.prepare_cached(
            "SELECT revision_id, manufacturer_norm, mpn, package, lib, name, \
                    reference_prefix, description, keywords, datasheet, footprint, \
                    pin_count, symbol_text, content_hash, status, provenance_json, \
                    published_at \
               FROM generated_revision WHERE revision_id = ?1",
        )?;
        let found = stmt
            .query_row(params![revision_id], row_to_revision)
            .optional()?;
        Ok(found)
    }

    /// Append one audit line. Never fails the caller's request.
    pub fn audit(
        &self,
        at: &str,
        actor: &str,
        action: &str,
        revision_id: Option<&str>,
        source_hash: &str,
        detail: &str,
    ) {
        let conn = match self.conn.lock() {
            Ok(conn) => conn,
            Err(_) => return,
        };
        if let Err(error) = conn.execute(
            "INSERT INTO generated_audit(at, actor, action, revision_id, source_hash, detail) \
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![at, actor, action, revision_id, source_hash, detail],
        ) {
            tracing::warn!(%error, action, "could not write generated_audit row");
        }
    }

    #[cfg(test)]
    pub(crate) fn audit_actions(&self) -> Vec<String> {
        let conn = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn
            .prepare("SELECT action FROM generated_audit ORDER BY id")
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query");
        rows.map(|r| r.expect("row")).collect()
    }
}

fn row_to_revision(row: &rusqlite::Row<'_>) -> Result<StoredRevision, rusqlite::Error> {
    Ok(StoredRevision {
        revision_id: row.get(0)?,
        manufacturer_norm: row.get(1)?,
        mpn: row.get(2)?,
        package: row.get(3)?,
        lib: row.get(4)?,
        name: row.get(5)?,
        reference_prefix: row.get(6)?,
        description: row.get(7)?,
        keywords: row.get(8)?,
        datasheet: row.get(9)?,
        footprint: row.get(10)?,
        pin_count: row.get(11)?,
        symbol_text: row.get(12)?,
        content_hash: row.get(13)?,
        status: row.get(14)?,
        provenance_json: row.get(15)?,
        published_at: row.get(16)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision(revision_id: &str, key: &str) -> NewRevision {
        NewRevision {
            revision_id: revision_id.into(),
            manufacturer_norm: "texas instruments".into(),
            mpn: "TPS5430DDAR".into(),
            package: "SO-PowerPAD-8".into(),
            lib: "generated:texas-instruments".into(),
            name: "TPS5430DDAR".into(),
            reference_prefix: "U".into(),
            description: "3-A step-down converter".into(),
            keywords: "buck regulator".into(),
            datasheet: String::new(),
            footprint: String::new(),
            pin_count: 8,
            symbol_text: "(symbol \"TPS5430DDAR\")\n".into(),
            content_hash: format!("sha256:{}", "c".repeat(64)),
            status: "published".into(),
            spec_json: "{}".into(),
            evidence_json: "{}".into(),
            provenance_json: "{\"status\":\"published\"}".into(),
            idempotency_key: key.into(),
            source_hash: "d".repeat(64),
            extractor_version: "tokito-ai.symbol-extractor@0.4.1".into(),
            compiler_version: "tokito-catalog.compiler@0.1.0".into(),
            layout_policy_version: "layout@0.1.0".into(),
            published_at: "2026-08-08T07:15:00Z".into(),
            ingested_by: "engineer@example.com".into(),
        }
    }

    #[test]
    fn insert_then_read_back() {
        let store = GeneratedStore::open_in_memory().unwrap();
        let new = revision("gen_sha256_aaa", "key-1");
        assert_eq!(store.insert_revision(&new).unwrap(), InsertOutcome::Created);

        let stored = store.revision("gen_sha256_aaa").unwrap().expect("stored");
        assert_eq!(stored.mpn, "TPS5430DDAR");
        assert_eq!(stored.pin_count, 8);
        assert_eq!(stored.status, "published");
        assert!(store.revision("gen_sha256_missing").unwrap().is_none());
    }

    #[test]
    fn repeating_the_same_triple_is_an_idempotency_hit() {
        let store = GeneratedStore::open_in_memory().unwrap();
        let new = revision("gen_sha256_aaa", "key-1");
        store.insert_revision(&new).unwrap();
        assert_eq!(
            store.insert_revision(&new).unwrap(),
            InsertOutcome::AlreadyPublished
        );
    }

    #[test]
    fn same_triple_with_different_bytes_is_reported_not_hidden() {
        let store = GeneratedStore::open_in_memory().unwrap();
        store
            .insert_revision(&revision("gen_sha256_aaa", "key-1"))
            .unwrap();
        let drifted = revision("gen_sha256_bbb", "key-1");
        assert_eq!(
            store.insert_revision(&drifted).unwrap(),
            InsertOutcome::DeterminismConflict {
                existing_revision_id: "gen_sha256_aaa".into()
            }
        );
    }

    /// Same content arriving under a new triple must not duplicate the revision.
    #[test]
    fn same_revision_id_under_a_new_triple_does_not_duplicate() {
        let store = GeneratedStore::open_in_memory().unwrap();
        store
            .insert_revision(&revision("gen_sha256_aaa", "key-1"))
            .unwrap();
        assert_eq!(
            store
                .insert_revision(&revision("gen_sha256_aaa", "key-2"))
                .unwrap(),
            InsertOutcome::AlreadyPublished
        );
    }

    #[test]
    fn published_rows_are_immutable_in_the_database() {
        let store = GeneratedStore::open_in_memory().unwrap();
        store
            .insert_revision(&revision("gen_sha256_aaa", "key-1"))
            .unwrap();

        let conn = store.conn.lock().unwrap();
        let update = conn.execute(
            "UPDATE generated_revision SET status = 'quarantined' WHERE revision_id = ?1",
            params!["gen_sha256_aaa"],
        );
        assert!(update.is_err(), "update must be refused by the trigger");
        let delete = conn.execute(
            "DELETE FROM generated_revision WHERE revision_id = ?1",
            params!["gen_sha256_aaa"],
        );
        assert!(delete.is_err(), "delete must be refused by the trigger");
    }

    #[test]
    fn audit_rows_accumulate() {
        let store = GeneratedStore::open_in_memory().unwrap();
        store.audit(
            "2026-08-08T07:15:00Z",
            "a@b.com",
            "published",
            Some("gen_sha256_aaa"),
            "d",
            "ok",
        );
        store.audit(
            "2026-08-08T07:16:00Z",
            "a@b.com",
            "rejected",
            None,
            "d",
            "spec invalid",
        );
        assert_eq!(store.audit_actions(), vec!["published", "rejected"]);
    }
}
