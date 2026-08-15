//! Publish a local project to Tokito Companion via `/v1/companion/*`.
//!
//! Requires a signed-in Tokito Cloud JWT (`CloudSettings.cloud_token`). Builds
//! a review snapshot (designs + BOM) and uploads SVG artifacts per design.
//! Also posts chat suggestion proposals and polls companion decisions for
//! the desktop apply loop (M5).

use crate::error::{AppError, AppResult};
use crate::services::cloud::resolve_base_url;
use crate::services::svg_export;
use crate::store::{bom, designs, projects, schematic_document};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Serialize)]
struct BomLineOut {
    r#ref: String,
    value: String,
    footprint: String,
    qty: i64,
}

#[derive(Debug, Serialize)]
struct DesignOut {
    id: String,
    name: String,
    sheet_count: i64,
    bom_lines: Vec<BomLineOut>,
}

#[derive(Debug, Serialize)]
struct ArtifactMetaOut {
    name: String,
    content_type: String,
    sha256: String,
    bytes: i64,
}

#[derive(Debug, Serialize)]
struct SnapshotOut {
    name: String,
    slug: String,
    updated_at: String,
    designs: Vec<DesignOut>,
    artifact_manifest: Vec<ArtifactMetaOut>,
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .expect("reqwest builder")
}

/// Publish `project_id` to Companion Cloud for the signed-in account.
pub async fn share_project(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    cloud_base: &str,
    token: &str,
) -> AppResult<()> {
    if token.trim().is_empty() {
        return Err(AppError::BadRequest(
            "sign in to Tokito Cloud before sharing to Companion".into(),
        ));
    }
    let base = resolve_base_url(cloud_base);
    let project = projects::get(pool, project_id).await?;
    let design_list = designs::list_for_project(pool, project_id, user_id, 200).await?;

    let mut design_outs = Vec::new();
    let mut artifacts: Vec<(String, String, Vec<u8>)> = Vec::new();

    for design in &design_list {
        let doc = schematic_document::get(pool, design.id).await?;
        let sheet_count = doc
            .as_ref()
            .map(|d| d.sheets.len().max(1) as i64)
            .unwrap_or(1);
        let bom_rows: Vec<(String, f64, String)> = sqlx::query_as(
            r#"
            SELECT p.mpn, b.quantity, COALESCE(b.notes, '')
            FROM bom_lines b
            JOIN parts p ON p.id = b.part_id
            WHERE b.design_id = $1
            ORDER BY b.sort_order ASC, b.updated_at ASC
            "#,
        )
        .bind(design.id)
        .fetch_all(pool)
        .await?;
        let bom_lines = bom_rows
            .iter()
            .enumerate()
            .map(|(i, (mpn, qty, notes))| BomLineOut {
                r#ref: if notes.trim().is_empty() {
                    format!("L{}", i + 1)
                } else {
                    notes.trim().to_string()
                },
                value: mpn.clone(),
                footprint: String::new(),
                qty: qty.round().max(1.0) as i64,
            })
            .collect();

        if let Some(doc) = &doc {
            let svg = svg_export::document_to_svg_titled(doc, &design.name);
            let safe = sanitize_name(&design.name);
            let name = format!("{safe}.svg");
            artifacts.push((name, "image/svg+xml".into(), svg.into_bytes()));
        }

        let bom_csv = bom::csv_export(pool, design.id).await.unwrap_or_default();
        if !bom_csv.trim().is_empty() {
            let safe = sanitize_name(&design.name);
            artifacts.push((
                format!("{safe}_bom.csv"),
                "text/csv".into(),
                bom_csv.into_bytes(),
            ));
        }

        design_outs.push(DesignOut {
            id: design.id.to_string(),
            name: design.name.clone(),
            sheet_count,
            bom_lines,
        });
    }

    let mut manifest = Vec::new();
    for (name, content_type, bytes) in &artifacts {
        manifest.push(ArtifactMetaOut {
            name: name.clone(),
            content_type: content_type.clone(),
            sha256: hex::encode(Sha256::digest(bytes)),
            bytes: bytes.len() as i64,
        });
    }

    let snapshot = SnapshotOut {
        name: project.name.clone(),
        slug: project.slug.clone(),
        updated_at: project.updated_at.to_rfc3339(),
        designs: design_outs,
        artifact_manifest: manifest,
    };

    let project_id_str = project.id.to_string();
    put_json(
        &base,
        token,
        &format!("/v1/companion/projects/{project_id_str}"),
        &snapshot,
    )
    .await?;

    for (name, content_type, bytes) in artifacts {
        put_bytes(
            &base,
            token,
            &format!("/v1/companion/projects/{project_id_str}/artifacts/{name}"),
            &content_type,
            &bytes,
        )
        .await?;
    }

    Ok(())
}

/// Wire shape for a companion proposal (matches tokito-ai companion API).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanionProposal {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub created_at: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    pub status: String,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize)]
struct ProposalsResponse {
    proposals: Vec<CompanionProposal>,
}

/// Post (upsert) a proposal for phone review.
pub async fn post_proposal(
    cloud_base: &str,
    token: &str,
    project_id: &str,
    proposal: &CompanionProposal,
) -> AppResult<()> {
    if token.trim().is_empty() {
        return Err(AppError::BadRequest(
            "sign in to Tokito Cloud before posting companion proposals".into(),
        ));
    }
    let base = resolve_base_url(cloud_base);
    let url = format!("{base}/v1/companion/projects/{project_id}/proposals");
    let resp = client()
        .post(url)
        .bearer_auth(token)
        .json(proposal)
        .send()
        .await
        .map_err(|e| AppError::Any(anyhow::anyhow!("companion post proposal failed: {e}")))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let text = resp.text().await.unwrap_or_default();
    Err(AppError::Any(anyhow::anyhow!(
        "companion post proposal HTTP {status}: {text}"
    )))
}

/// List proposals for a project, optionally filtered by status (`pending` / `decided`).
pub async fn list_proposals(
    cloud_base: &str,
    token: &str,
    project_id: &str,
    status: Option<&str>,
) -> AppResult<Vec<CompanionProposal>> {
    if token.trim().is_empty() {
        return Err(AppError::BadRequest(
            "sign in to Tokito Cloud before listing companion proposals".into(),
        ));
    }
    let base = resolve_base_url(cloud_base);
    let q = match status {
        Some(s) => format!("?status={s}"),
        None => String::new(),
    };
    let url = format!("{base}/v1/companion/projects/{project_id}/proposals{q}");
    let resp = client()
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| AppError::Any(anyhow::anyhow!("companion list proposals failed: {e}")))?;
    let http_status = resp.status();
    if !http_status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(AppError::Any(anyhow::anyhow!(
            "companion list proposals HTTP {http_status}: {text}"
        )));
    }
    let body: ProposalsResponse = resp
        .json()
        .await
        .map_err(|e| AppError::Any(anyhow::anyhow!("companion proposals decode: {e}")))?;
    Ok(body.proposals)
}

/// Round-trip payload embedded in companion proposals for desktop apply.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompanionApplyPayload {
    pub design_id: String,
    pub thread_id: String,
    pub entry_id: String,
    /// All-ops selected mask at publish time (phone approves/rejects whole card).
    pub op_selected: Vec<bool>,
    pub suggestion: serde_json::Value,
}

async fn put_json<T: Serialize>(base: &str, token: &str, path: &str, body: &T) -> AppResult<()> {
    let url = format!("{base}{path}");
    let resp = client()
        .put(url)
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .map_err(|e| AppError::Any(anyhow::anyhow!("companion publish failed: {e}")))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let text = resp.text().await.unwrap_or_default();
    Err(AppError::Any(anyhow::anyhow!(
        "companion publish HTTP {status}: {text}"
    )))
}

async fn put_bytes(
    base: &str,
    token: &str,
    path: &str,
    content_type: &str,
    bytes: &[u8],
) -> AppResult<()> {
    let url = format!("{base}{path}");
    let sha = hex::encode(Sha256::digest(bytes));
    let resp = client()
        .put(url)
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .header("x-content-sha256", sha)
        .body(bytes.to_vec())
        .send()
        .await
        .map_err(|e| AppError::Any(anyhow::anyhow!("companion artifact upload failed: {e}")))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let text = resp.text().await.unwrap_or_default();
    Err(AppError::Any(anyhow::anyhow!(
        "companion artifact HTTP {status}: {text}"
    )))
}

fn sanitize_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        "design".into()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{post, put};
    use axum::{Json, Router};
    use std::net::SocketAddr;

    async fn spawn_fake(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn sanitize_replaces_spaces() {
        assert_eq!(sanitize_name("Main Board"), "Main_Board");
    }

    #[tokio::test]
    async fn companion_http_contract_covers_snapshot_artifact_and_proposals() {
        async fn requires_bearer(headers: HeaderMap) -> StatusCode {
            assert_eq!(headers.get("authorization").unwrap(), "Bearer test-jwt");
            StatusCode::NO_CONTENT
        }
        async fn artifact(headers: HeaderMap, body: Bytes) -> StatusCode {
            assert_eq!(headers.get("authorization").unwrap(), "Bearer test-jwt");
            assert_eq!(headers.get("content-type").unwrap(), "image/svg+xml");
            assert_eq!(
                headers.get("x-content-sha256").unwrap().to_str().unwrap(),
                hex::encode(Sha256::digest(&body))
            );
            assert_eq!(body.as_ref(), b"<svg />");
            StatusCode::NO_CONTENT
        }
        async fn proposals() -> Json<serde_json::Value> {
            Json(serde_json::json!({"proposals":[{
                "id":"proposal-1", "kind":"schematic_edit", "title":"Edit",
                "summary":"One edit", "created_at":"1", "payload":{},
                "status":"decided", "decision":"approve", "note":null
            }]}))
        }

        let router = Router::new()
            .route("/v1/companion/projects/project-1", put(requires_bearer))
            .route(
                "/v1/companion/projects/project-1/artifacts/main.svg",
                put(artifact),
            )
            .route(
                "/v1/companion/projects/project-1/proposals",
                post(requires_bearer).get(proposals),
            );
        let (base, handle) = spawn_fake(router).await;

        put_json(
            &base,
            "test-jwt",
            "/v1/companion/projects/project-1",
            &serde_json::json!({"name":"Main"}),
        )
        .await
        .unwrap();
        put_bytes(
            &base,
            "test-jwt",
            "/v1/companion/projects/project-1/artifacts/main.svg",
            "image/svg+xml",
            b"<svg />",
        )
        .await
        .unwrap();
        let proposal = CompanionProposal {
            id: "proposal-1".into(),
            kind: "schematic_edit".into(),
            title: "Edit".into(),
            summary: "One edit".into(),
            created_at: "1".into(),
            payload: serde_json::json!({}),
            status: "pending".into(),
            decision: None,
            note: None,
        };
        post_proposal(&base, "test-jwt", "project-1", &proposal)
            .await
            .unwrap();
        let listed = list_proposals(&base, "test-jwt", "project-1", Some("decided"))
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].decision.as_deref(), Some("approve"));
        handle.abort();
    }
}
