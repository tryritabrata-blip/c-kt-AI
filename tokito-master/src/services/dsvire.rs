//! Authenticated desktop client for durable DS-ViRe indexing jobs.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::services::cloud::resolve_base_url;

pub const MAX_UPLOAD_BYTES: u64 = 25 * 1_024 * 1_024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub project_id: String,
    pub design_id: String,
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
    pub status: String,
    pub stage: String,
    pub attempt_count: i64,
    pub max_attempts: i64,
    #[serde(default)]
    pub cancel_requested: bool,
    pub revision_id: Option<String>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
}

impl Job {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "succeeded" | "abstained" | "failed" | "cancelled"
        )
    }
}

#[derive(Debug, Clone)]
pub struct Upload<'a> {
    pub project_id: &'a str,
    pub design_id: &'a str,
    pub manufacturer: &'a str,
    pub mpn: &'a str,
    pub package: &'a str,
    pub datasheet_url: Option<&'a str>,
    pub path: &'a Path,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("sign in to Tokito Cloud before indexing a datasheet")]
    Unauthorized,
    #[error("the DS-ViRe service is temporarily unavailable")]
    Unavailable,
    #[error("the selected datasheet is larger than 25 MiB")]
    TooLarge,
    #[error("the selected file could not be read: {0}")]
    File(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("DS-ViRe rejected the request ({0})")]
    Rejected(String),
    #[error("unexpected server response")]
    Unexpected,
}

pub async fn upload(base: &str, token: &str, input: Upload<'_>) -> Result<Job, Error> {
    let metadata = tokio::fs::metadata(input.path)
        .await
        .map_err(|error| Error::File(error.to_string()))?;
    if !metadata.is_file() {
        return Err(Error::File("not a regular file".into()));
    }
    if metadata.len() == 0 || metadata.len() > MAX_UPLOAD_BYTES {
        return Err(Error::TooLarge);
    }
    let bytes = tokio::fs::read(input.path)
        .await
        .map_err(|error| Error::File(error.to_string()))?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_UPLOAD_BYTES {
        return Err(Error::TooLarge);
    }
    let source_sha = format!("{:x}", Sha256::digest(&bytes));
    let idempotency = stable_idempotency(&input, &source_sha);
    let filename = input
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("datasheet.pdf")
        .to_string();
    let mut form = reqwest::multipart::Form::new()
        .text("project_id", input.project_id.to_string())
        .text("design_id", input.design_id.to_string())
        .text("manufacturer", input.manufacturer.to_string())
        .text("mpn", input.mpn.to_string())
        .text("package", input.package.to_string())
        .part(
            "datasheet",
            reqwest::multipart::Part::bytes(bytes)
                .file_name(filename)
                .mime_str("application/pdf")
                .map_err(|_| Error::Unexpected)?,
        );
    if let Some(url) = input.datasheet_url.filter(|url| !url.trim().is_empty()) {
        form = form.text("datasheet_url", url.to_string());
    }
    let response = client()?
        .post(format!("{}/v1/dsvire/jobs", resolve_base_url(base)))
        .bearer_auth(token)
        .header("idempotency-key", idempotency)
        .multipart(form)
        .send()
        .await
        .map_err(|error| Error::Network(error.to_string()))?;
    parse(response).await
}

pub async fn cancel(base: &str, token: &str, job_id: &str) -> Result<Job, Error> {
    let response = client()?
        .post(format!(
            "{}/v1/dsvire/jobs/{job_id}/cancel",
            resolve_base_url(base)
        ))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|error| Error::Network(error.to_string()))?;
    parse(response).await
}

pub async fn list(
    base: &str,
    token: &str,
    project_id: &str,
    design_id: &str,
) -> Result<Vec<Job>, Error> {
    #[derive(Deserialize)]
    struct Page {
        jobs: Vec<Job>,
        next_cursor: Option<String>,
    }
    let client = client()?;
    let url = format!("{}/v1/dsvire/jobs", resolve_base_url(base));
    let mut cursor: Option<String> = None;
    let mut jobs = Vec::new();
    loop {
        let mut request = client.get(&url).bearer_auth(token).query(&[
            ("project_id", project_id),
            ("design_id", design_id),
            ("limit", "100"),
        ]);
        if let Some(value) = cursor.as_deref() {
            request = request.query(&[("cursor", value)]);
        }
        let response = request
            .send()
            .await
            .map_err(|error| Error::Network(error.to_string()))?;
        match response.status().as_u16() {
            200 => {
                let page: Page = response.json().await.map_err(|_| Error::Unexpected)?;
                jobs.extend(page.jobs);
                cursor = page.next_cursor;
                if cursor.is_none() {
                    return Ok(jobs);
                }
            }
            401 => return Err(Error::Unauthorized),
            429 | 503 => return Err(Error::Unavailable),
            _ => return Err(Error::Unexpected),
        }
    }
}

fn client() -> Result<reqwest::Client, Error> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|error| Error::Network(error.to_string()))
}

async fn parse(response: reqwest::Response) -> Result<Job, Error> {
    match response.status().as_u16() {
        200 | 201 => response.json().await.map_err(|_| Error::Unexpected),
        401 => Err(Error::Unauthorized),
        413 => Err(Error::TooLarge),
        429 | 503 => Err(Error::Unavailable),
        status => {
            let code = response
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|body| body.get("status")?.as_str().map(str::to_string))
                .unwrap_or_else(|| status.to_string());
            Err(Error::Rejected(code))
        }
    }
}

fn stable_idempotency(input: &Upload<'_>, source_sha: &str) -> String {
    let mut hasher = Sha256::new();
    for value in [
        input.project_id,
        input.design_id,
        input.manufacturer,
        input.mpn,
        input.package,
        source_sha,
    ] {
        hasher.update(value.as_bytes());
        hasher.update([0]);
    }
    format!("desktop-{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_states_are_explicit() {
        let mut job = Job {
            id: "job".into(),
            project_id: "p".into(),
            design_id: "d".into(),
            manufacturer: "m".into(),
            mpn: "n".into(),
            package: "q".into(),
            status: "running".into(),
            stage: "retrieving".into(),
            attempt_count: 1,
            max_attempts: 5,
            cancel_requested: false,
            revision_id: None,
            error_code: None,
            error_detail: None,
            created_at: 1,
            updated_at: 1,
            completed_at: None,
        };
        assert!(!job.is_terminal());
        for status in ["succeeded", "abstained", "failed", "cancelled"] {
            job.status = status.into();
            assert!(job.is_terminal());
        }
    }
}
