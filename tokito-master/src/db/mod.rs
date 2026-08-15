//! Embedded PostgreSQL via pg-embed (local data dir, no Docker).

mod embedded;
pub mod pg_backup;
mod pg_embed_util;

use anyhow::Context;
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::path::PathBuf;

pub use embedded::EmbeddedPostgres;

const LEGACY_INITIAL_MIGRATION_VERSION: i64 = 20240507120000;
const CHAT_PERSISTENCE_MIGRATION_VERSION: i64 = 20260624120000;
const SCHEMATIC_DOCUMENT_BACKUPS_MIGRATION_VERSION: i64 = 20260710000000;
const SCHEMATIC_DOCUMENT_BACKUPS_CRLF_CHECKSUM: &[u8] = &[
    0x13, 0x3e, 0xc1, 0x4e, 0xab, 0xc6, 0x9b, 0xad, 0xb9, 0xf1, 0x22, 0x6a, 0xe7, 0x5c, 0xf1, 0x7d,
    0x7c, 0x6e, 0x42, 0x9b, 0x1f, 0x2d, 0xcd, 0xc9, 0x02, 0x89, 0xc5, 0xef, 0x6e, 0xaa, 0xfd, 0x8c,
    0xb2, 0x51, 0x8d, 0x72, 0x55, 0xde, 0x7e, 0xcd, 0xd8, 0xf9, 0x1f, 0x72, 0xa1, 0x9e, 0x3e, 0x80,
];
const INITIAL_SCHEMA_TABLES: &[&str] = &[
    "manufacturers",
    "parts",
    "part_offers",
    "designs",
    "schematic_instances",
    "schematic_nets",
    "schematic_pins",
    "bom_lines",
];
const CHAT_PERSISTENCE_TABLES: &[&str] = &["chat_threads", "chat_entries"];
const CHAT_PERSISTENCE_COLUMNS: &[(&str, &str)] = &[
    ("chat_threads", "id"),
    ("chat_threads", "design_id"),
    ("chat_threads", "title"),
    ("chat_threads", "is_workshop"),
    ("chat_threads", "created_at"),
    ("chat_threads", "updated_at"),
    ("chat_entries", "id"),
    ("chat_entries", "thread_id"),
    ("chat_entries", "kind"),
    ("chat_entries", "body_json"),
    ("chat_entries", "created_at"),
    ("chat_entries", "updated_at"),
];

/// Start embedded Postgres, connect, run migrations, return pool (hold `EmbeddedPostgres` for process lifetime).
pub async fn connect(cfg: &crate::config::Config) -> anyhow::Result<(PgPool, EmbeddedPostgres)> {
    connect_embedded_at(&cfg.postgres_data_dir, cfg).await
}

/// Per-project embedded Postgres (`{workspace}/.data/postgres`).
pub async fn connect_project_embedded(
    workspace: &std::path::Path,
    cfg: &crate::config::Config,
) -> anyhow::Result<(PgPool, EmbeddedPostgres)> {
    let data_dir = crate::project_toml::ProjectToml::embedded_data_dir(workspace);
    let port = available_project_port(cfg.embedded_port)
        .context("find available port for project PostgreSQL")?;
    connect_embedded_at_port(&data_dir, cfg, port).await
}

async fn connect_embedded_at(
    data_dir: &std::path::Path,
    cfg: &crate::config::Config,
) -> anyhow::Result<(PgPool, EmbeddedPostgres)> {
    connect_embedded_at_port(data_dir, cfg, cfg.embedded_port).await
}

async fn connect_embedded_at_port(
    data_dir: &std::path::Path,
    cfg: &crate::config::Config,
    port: u16,
) -> anyhow::Result<(PgPool, EmbeddedPostgres)> {
    let embedded = EmbeddedPostgres::start(data_dir, port, cfg.pg_embed_version).await?;
    let url = embedded.database_url();
    let pool = PgPoolOptions::new()
        .max_connections(cfg.db_max_connections)
        .connect(&url)
        .await
        .with_context(|| format!("connect embedded postgres at {url}"))?;
    run_migrations(&pool).await.context("run migrations")?;
    Ok((pool, embedded))
}

async fn run_migrations(pool: &PgPool) -> Result<(), MigrateError> {
    let migrator = sqlx::migrate!("./migrations");
    let mut repairs = 0;
    loop {
        // `Migrator::run` takes a session-level PostgreSQL advisory lock. On a
        // checksum mismatch, sqlx returns before releasing that lock. If the
        // next attempt happens to use another pooled connection it waits on
        // the idle lock holder forever. Keep the failing connection long
        // enough to release its session locks explicitly before returning it
        // to the pool and attempting the verified checksum repair.
        let migration_result = {
            let mut connection = pool.acquire().await?;
            let result = migrator.run(&mut *connection).await;
            if result.is_err() {
                sqlx::query("SELECT pg_advisory_unlock_all()")
                    .execute(&mut *connection)
                    .await?;
            }
            result
        };
        match migration_result {
            Ok(()) => return Ok(()),
            Err(MigrateError::VersionMismatch(version)) if can_reconcile_checksum(version) => {
                repairs += 1;
                if repairs > 4 {
                    return Err(MigrateError::VersionMismatch(version));
                }
                reconcile_known_migration_checksum(pool, &migrator, version).await?;
            }
            Err(err) => return Err(err),
        }
    }
}

fn can_reconcile_checksum(version: i64) -> bool {
    matches!(
        version,
        LEGACY_INITIAL_MIGRATION_VERSION
            | CHAT_PERSISTENCE_MIGRATION_VERSION
            | SCHEMATIC_DOCUMENT_BACKUPS_MIGRATION_VERSION
    )
}

async fn reconcile_known_migration_checksum(
    pool: &PgPool,
    migrator: &Migrator,
    version: i64,
) -> Result<(), MigrateError> {
    if !known_applied_checksum_is_compatible(pool, version).await?
        || !known_migration_schema_looks_compatible(pool, version).await?
    {
        return Err(MigrateError::VersionMismatch(version));
    }

    let Some(migration) = migrator
        .iter()
        .find(|migration| migration.version == version)
    else {
        return Err(MigrateError::VersionMismatch(version));
    };

    let result = sqlx::query(
        r#"
        UPDATE _sqlx_migrations
           SET checksum = $1
         WHERE version = $2
           AND success = TRUE
        "#,
    )
    .bind(migration.checksum.as_ref())
    .bind(version)
    .execute(pool)
    .await?;

    if result.rows_affected() != 1 {
        return Err(MigrateError::VersionMismatch(version));
    }

    tracing::warn!(
        version,
        "reconciled local database migration checksum after schema compatibility check",
    );

    Ok(())
}

async fn known_applied_checksum_is_compatible(
    pool: &PgPool,
    version: i64,
) -> Result<bool, sqlx::Error> {
    if version != SCHEMATIC_DOCUMENT_BACKUPS_MIGRATION_VERSION {
        return Ok(true);
    }

    let checksum = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT checksum FROM _sqlx_migrations WHERE version = $1 AND success = TRUE",
    )
    .bind(version)
    .fetch_optional(pool)
    .await?;

    Ok(checksum.as_deref() == Some(SCHEMATIC_DOCUMENT_BACKUPS_CRLF_CHECKSUM))
}

async fn known_migration_schema_looks_compatible(
    pool: &PgPool,
    version: i64,
) -> Result<bool, sqlx::Error> {
    match version {
        LEGACY_INITIAL_MIGRATION_VERSION => tables_exist(pool, INITIAL_SCHEMA_TABLES).await,
        CHAT_PERSISTENCE_MIGRATION_VERSION => Ok(tables_exist(pool, CHAT_PERSISTENCE_TABLES)
            .await?
            && columns_exist(pool, CHAT_PERSISTENCE_COLUMNS).await?),
        SCHEMATIC_DOCUMENT_BACKUPS_MIGRATION_VERSION => {
            schematic_document_backups_schema_is_compatible(pool).await
        }
        _ => Ok(false),
    }
}

async fn schematic_document_backups_schema_is_compatible(
    pool: &PgPool,
) -> Result<bool, sqlx::Error> {
    let expected_columns = [
        ("id", "uuid", "NO", None),
        ("design_id", "uuid", "NO", None),
        ("document_json", "jsonb", "NO", None),
        ("schema_version", "integer", "NO", None),
        ("reason", "text", "NO", None),
        (
            "created_at",
            "timestamp with time zone",
            "NO",
            Some("now()"),
        ),
    ];
    let columns = sqlx::query_as::<_, (String, String, String, Option<String>)>(
        r#"
        SELECT column_name, data_type, is_nullable, column_default
          FROM information_schema.columns
         WHERE table_schema = 'public'
           AND table_name = 'design_schematic_document_backups'
         ORDER BY ordinal_position
        "#,
    )
    .fetch_all(pool)
    .await?;
    if columns.len() != expected_columns.len()
        || columns
            .iter()
            .zip(expected_columns)
            .any(|(actual, expected)| {
                actual.0 != expected.0
                    || actual.1 != expected.1
                    || actual.2 != expected.2
                    || actual.3.as_deref() != expected.3
            })
    {
        return Ok(false);
    }

    let primary_key_matches: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
              FROM pg_constraint AS c
              JOIN pg_class AS relation ON relation.oid = c.conrelid
              JOIN pg_namespace AS namespace ON namespace.oid = relation.relnamespace
             WHERE namespace.nspname = 'public'
               AND relation.relname = 'design_schematic_document_backups'
               AND c.contype = 'p'
               AND pg_get_constraintdef(c.oid) = 'PRIMARY KEY (id)'
        )
        "#,
    )
    .fetch_one(pool)
    .await?;
    if !primary_key_matches {
        return Ok(false);
    }

    let foreign_key_matches: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
              FROM pg_constraint AS c
              JOIN pg_class AS relation ON relation.oid = c.conrelid
              JOIN pg_namespace AS namespace ON namespace.oid = relation.relnamespace
             WHERE namespace.nspname = 'public'
               AND relation.relname = 'design_schematic_document_backups'
               AND c.contype = 'f'
               AND pg_get_constraintdef(c.oid)
                   = 'FOREIGN KEY (design_id) REFERENCES designs(id) ON DELETE CASCADE'
        )
        "#,
    )
    .fetch_one(pool)
    .await?;
    if !foreign_key_matches {
        return Ok(false);
    }

    sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
              FROM pg_index AS idx
              JOIN pg_class AS index_relation ON index_relation.oid = idx.indexrelid
              JOIN pg_class AS table_relation ON table_relation.oid = idx.indrelid
              JOIN pg_namespace AS namespace ON namespace.oid = table_relation.relnamespace
              JOIN pg_am AS access_method ON access_method.oid = index_relation.relam
             WHERE namespace.nspname = 'public'
               AND table_relation.relname = 'design_schematic_document_backups'
               AND index_relation.relname = 'idx_schematic_document_backups_design'
               AND access_method.amname = 'btree'
               AND idx.indisvalid
               AND idx.indisready
               AND NOT idx.indisunique
               AND idx.indnkeyatts = 2
               AND pg_get_indexdef(idx.indexrelid, 1, TRUE) = 'design_id'
               AND pg_get_indexdef(idx.indexrelid, 2, TRUE) = 'created_at'
               AND idx.indoption[0] = 0
               AND idx.indoption[1] = 3
        )
        "#,
    )
    .fetch_one(pool)
    .await
}

#[cfg(feature = "test-support")]
pub async fn run_migrations_for_tests(pool: &PgPool) -> Result<(), MigrateError> {
    run_migrations(pool).await
}

async fn tables_exist(pool: &PgPool, tables: &[&str]) -> Result<bool, sqlx::Error> {
    for table in tables {
        let exists: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM information_schema.tables
                 WHERE table_schema = 'public'
                   AND table_name = $1
            )
            "#,
        )
        .bind(table)
        .fetch_one(pool)
        .await?;
        if !exists {
            return Ok(false);
        }
    }

    Ok(true)
}

async fn columns_exist(pool: &PgPool, columns: &[(&str, &str)]) -> Result<bool, sqlx::Error> {
    for (table, column) in columns {
        let exists: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM information_schema.columns
                 WHERE table_schema = 'public'
                   AND table_name = $1
                   AND column_name = $2
            )
            "#,
        )
        .bind(table)
        .bind(column)
        .fetch_one(pool)
        .await?;
        if !exists {
            return Ok(false);
        }
    }

    Ok(true)
}

fn available_project_port(global_port: u16) -> anyhow::Result<u16> {
    for candidate in ((global_port as u32 + 1)..=65_535).chain(10_240..global_port as u32) {
        let Ok(port) = u16::try_from(candidate) else {
            continue;
        };
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    anyhow::bail!("no local TCP port available for project PostgreSQL")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseStatus {
    Starting,
    Ready,
    Degraded,
    Error,
}

pub async fn test_connection(pool: &PgPool) -> DatabaseStatus {
    match sqlx::query("SELECT 1").execute(pool).await {
        Ok(_) => DatabaseStatus::Ready,
        Err(_) => DatabaseStatus::Error,
    }
}

pub fn repair_cluster_dir(data_dir: &std::path::Path) -> anyhow::Result<()> {
    embedded::reset_cluster_dir(data_dir)
}

pub fn default_data_dir() -> PathBuf {
    crate::paths::default_postgres_data_dir()
}
