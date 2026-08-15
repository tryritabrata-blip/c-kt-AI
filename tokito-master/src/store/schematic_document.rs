use crate::error::{AppError, AppResult};
use crate::models::{SchematicDocument, SCHEMATIC_DOCUMENT_SCHEMA_VERSION};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

pub async fn get(pool: &PgPool, design_id: Uuid) -> AppResult<Option<SchematicDocument>> {
    let row = sqlx::query_scalar::<_, serde_json::Value>(
        r#"
        SELECT document_json
        FROM design_schematic_documents
        WHERE design_id = $1
        "#,
    )
    .bind(design_id)
    .fetch_optional(pool)
    .await?;

    let Some(original_value) = row else {
        return Ok(None);
    };
    let mut doc: SchematicDocument = serde_json::from_value(original_value.clone())
        .map_err(|error| AppError::Any(anyhow::anyhow!(error)))?;
    let original_schema_version = doc.schema_version;
    let needs_save = doc.schema_version < SCHEMATIC_DOCUMENT_SCHEMA_VERSION;
    doc = SchematicDocument::upgrade_to_current(doc);
    crate::models::core_from_v2(&doc)
        .map_err(|error| AppError::Any(anyhow::anyhow!("invalid schematic document: {error}")))?;
    if needs_save {
        backup_and_upgrade(
            pool,
            design_id,
            original_value,
            original_schema_version,
            &doc,
        )
        .await?;
    }
    Ok(Some(doc))
}

async fn backup_and_upgrade(
    pool: &PgPool,
    design_id: Uuid,
    original_value: serde_json::Value,
    original_schema_version: u32,
    upgraded: &SchematicDocument,
) -> AppResult<()> {
    let upgraded_value = serde_json::to_value(upgraded).map_err(|error| anyhow::anyhow!(error))?;
    let mut transaction = pool.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO design_schematic_document_backups
            (id, design_id, document_json, schema_version, reason)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(design_id)
    .bind(original_value)
    .bind(original_schema_version as i32)
    .bind("automatic schema upgrade")
    .execute(&mut *transaction)
    .await?;
    upsert_connection(
        &mut transaction,
        design_id,
        upgraded_value,
        upgraded.schema_version,
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn upsert(pool: &PgPool, design_id: Uuid, document: &SchematicDocument) -> AppResult<()> {
    let value = serde_json::to_value(document).map_err(|e| anyhow::anyhow!(e))?;
    let mut connection = pool.acquire().await?;
    upsert_connection(&mut connection, design_id, value, document.schema_version).await
}

pub(crate) async fn upsert_connection(
    connection: &mut PgConnection,
    design_id: Uuid,
    value: serde_json::Value,
    schema_version: u32,
) -> AppResult<()> {
    sqlx::query(
        r#"
        INSERT INTO design_schematic_documents
            (design_id, document_json, schema_version, updated_at)
        VALUES ($1, $2, $3, now())
        ON CONFLICT (design_id) DO UPDATE SET
            document_json = EXCLUDED.document_json,
            schema_version = EXCLUDED.schema_version,
            updated_at = now()
        "#,
    )
    .bind(design_id)
    .bind(value)
    .bind(schema_version as i32)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn delete(pool: &PgPool, design_id: Uuid) -> AppResult<()> {
    sqlx::query(
        r#"
        DELETE FROM design_schematic_documents
        WHERE design_id = $1
        "#,
    )
    .bind(design_id)
    .execute(pool)
    .await?;
    Ok(())
}
