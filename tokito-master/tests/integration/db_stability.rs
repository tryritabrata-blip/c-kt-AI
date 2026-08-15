//! Embedded Postgres stability (§7). Requires `TOKITO_RUN_DB_INTEGRATION=1`.

use sqlx::PgPool;
use std::net::TcpListener;
use std::path::PathBuf;
use tokito::db::EmbeddedPostgres;

const BACKUP_MIGRATION_VERSION: i64 = 20260710000000;

fn enabled() -> bool {
    tokito::test_support::database_integration_tests_enabled()
}

async fn pool_for(url: &str) -> anyhow::Result<PgPool> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(3)
        .connect(url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

#[tokio::test]
async fn postgres_data_survives_sequential_start() -> anyhow::Result<()> {
    if !enabled() {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("tokito_pg_seq_{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir)?;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();

    let mut pg1 = EmbeddedPostgres::start(&dir, port, 16).await?;
    let pool = pool_for(&pg1.database_url()).await?;
    let marker = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO designs (id, name) VALUES ($1, $2)")
        .bind(marker)
        .bind("stability-probe")
        .execute(&pool)
        .await?;
    pool.close().await;
    pg1.graceful_stop().await;
    drop(pg1);

    let _pg2 = EmbeddedPostgres::start(&dir, port, 16).await?;
    let pool2 = pool_for(&_pg2.database_url()).await?;
    let row: Option<(uuid::Uuid,)> = sqlx::query_as("SELECT id FROM designs WHERE id = $1")
        .bind(marker)
        .fetch_optional(&pool2)
        .await?;
    assert!(row.is_some());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn port_conflict_does_not_wipe_cluster() -> anyhow::Result<()> {
    if !enabled() {
        return Ok(());
    }
    let dir =
        std::env::temp_dir().join(format!("tokito_pg_port_{}", uuid::Uuid::new_v4().simple()));
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();

    let mut pg = EmbeddedPostgres::start(&dir, port, 16).await?;
    pg.graceful_stop().await;
    drop(pg);

    let version_file: PathBuf = dir.join("PG_VERSION");
    assert!(version_file.is_file());

    // Postgres respects `listen_addresses = 'localhost'` which expands to BOTH
    // 127.0.0.1 and [::1] on IPv6-enabled hosts. Block both, or pg-embed will
    // happily bind the IPv6 half and the test premise (port conflict) breaks.
    let _v4 = TcpListener::bind(("127.0.0.1", port))?;
    let _v6 = TcpListener::bind(("::1", port)).ok();
    let err = EmbeddedPostgres::start(&dir, port, 16).await;
    assert!(
        err.is_err(),
        "pg-embed must fail when localhost:{port} is held"
    );
    assert!(version_file.is_file());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn known_backup_migration_checksum_drift_is_repaired_safely() -> anyhow::Result<()> {
    use sha2::{Digest, Sha384};
    use sqlx::migrate::MigrateError;

    if !enabled() {
        return Ok(());
    }

    let pool = tokito::test_support::test_pool().await?;
    let current_checksum: Vec<u8> =
        sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version = $1")
            .bind(BACKUP_MIGRATION_VERSION)
            .fetch_one(&pool)
            .await?;
    let migration_lf =
        include_bytes!("../../migrations/20260710000000_schematic_document_backups.sql");
    let mut migration_crlf = Vec::with_capacity(migration_lf.len() + 16);
    for byte in migration_lf {
        if *byte == b'\n' {
            migration_crlf.extend_from_slice(b"\r\n");
        } else {
            migration_crlf.push(*byte);
        }
    }
    let historical_checksum = Sha384::digest(&migration_crlf).to_vec();

    let test_result = async {
        sqlx::query("UPDATE _sqlx_migrations SET checksum = $1 WHERE version = $2")
            .bind(&historical_checksum)
            .bind(BACKUP_MIGRATION_VERSION)
            .execute(&pool)
            .await?;
        tokito::db::run_migrations_for_tests(&pool).await?;
        let repaired_checksum: Vec<u8> =
            sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version = $1")
                .bind(BACKUP_MIGRATION_VERSION)
                .fetch_one(&pool)
                .await?;
        anyhow::ensure!(
            repaired_checksum == current_checksum,
            "known CRLF checksum was not repaired to the bundled checksum"
        );

        sqlx::query("UPDATE _sqlx_migrations SET checksum = $1 WHERE version = $2")
            .bind(&historical_checksum)
            .bind(BACKUP_MIGRATION_VERSION)
            .execute(&pool)
            .await?;
        sqlx::query("DROP INDEX idx_schematic_document_backups_design")
            .execute(&pool)
            .await?;
        let wrong_schema = tokito::db::run_migrations_for_tests(&pool).await;
        anyhow::ensure!(
            matches!(
                wrong_schema,
                Err(MigrateError::VersionMismatch(BACKUP_MIGRATION_VERSION))
            ),
            "known checksum with incompatible schema must remain rejected"
        );
        sqlx::query(
            "CREATE INDEX idx_schematic_document_backups_design \
             ON design_schematic_document_backups (design_id, created_at DESC)",
        )
        .execute(&pool)
        .await?;

        sqlx::query("UPDATE _sqlx_migrations SET checksum = $1 WHERE version = $2")
            .bind(vec![0xAA_u8; 48])
            .bind(BACKUP_MIGRATION_VERSION)
            .execute(&pool)
            .await?;
        let unknown_checksum = tokito::db::run_migrations_for_tests(&pool).await;
        anyhow::ensure!(
            matches!(
                unknown_checksum,
                Err(MigrateError::VersionMismatch(BACKUP_MIGRATION_VERSION))
            ),
            "unknown checksum must remain rejected"
        );

        Ok::<_, anyhow::Error>(())
    }
    .await;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_schematic_document_backups_design \
         ON design_schematic_document_backups (design_id, created_at DESC)",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE _sqlx_migrations SET checksum = $1 WHERE version = $2")
        .bind(current_checksum)
        .bind(BACKUP_MIGRATION_VERSION)
        .execute(&pool)
        .await?;

    test_result
}
