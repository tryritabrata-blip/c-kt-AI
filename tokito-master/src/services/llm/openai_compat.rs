//! The tokito-ai gateway client (`POST /chat/completions`).
//!
//! The gateway is OpenAI chat-completions + SSE shaped and does all upstream
//! provider translation server-side, so the app speaks one wire format to one
//! endpoint. Auth is `Authorization: Bearer <jwt>` when signed in; the gateway
//! does not require auth yet, so an empty key sends an unauthenticated request.

use super::common::{find_subsequence, DEFAULT_MAX_COMPLETION_TOKENS};
use super::types::{LlmRequest, LlmResponse, ProviderCaps};
use super::LlmProvider;
use crate::error::{AppError, AppResult};
use futures::stream::{BoxStream, Stream, StreamExt};
use serde_json::Value;

/// Default hosted gateway base URL (chat-completions root). Used when no
/// `llm_base_url` override is configured.
pub const DEFAULT_GATEWAY_BASE_URL: &str = "https://api.tokito.dev/v1";

/// Diagnostic name for the gateway, shown in the data-flow audit event.
const GATEWAY_NAME: &str = "tokito";

/// The model string the gateway currently serves by default.
const GATEWAY_DEFAULT_MODEL: &str = "claude-opus-5";

pub struct OpenAiCompatProvider {
    api_key: String,
    base_url: String,
    http: reqwest::Client,
}

impl OpenAiCompatProvider {
    pub fn new(api_key: String, base_url: String) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("tokito/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(15))
            .read_timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("reqwest::Client::new infallible with default builder");
        Self {
            api_key,
            base_url,
            http,
        }
    }

    fn endpoint(&self) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            "chat/completions"
        )
    }

    /// Attach `Authorization: Bearer` only when a key is present. An empty key
    /// means "signed out" — the gateway accepts unauthenticated calls for now.
    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.api_key.trim().is_empty() {
            req
        } else {
            req.bearer_auth(&self.api_key)
        }
    }

    fn cap_token_field(obj: &mut serde_json::Map<String, Value>, key: &str, max_tokens: i64) {
        let current = obj.get(key).and_then(|v| v.as_i64());
        if current.map(|n| n > max_tokens).unwrap_or(true) {
            obj.insert(key.to_string(), Value::from(max_tokens));
        }
    }

    fn prepare_body(body: Value) -> Value {
        let mut body = body;
        if let Some(obj) = body.as_object_mut() {
            Self::cap_token_field(obj, "max_tokens", DEFAULT_MAX_COMPLETION_TOKENS);
            if obj.contains_key("max_completion_tokens") {
                Self::cap_token_field(obj, "max_completion_tokens", DEFAULT_MAX_COMPLETION_TOKENS);
            }
            // The caller sets `stream` per method; strip any stale value so
            // `complete()` never accidentally streams.
            obj.remove("stream");
        }
        body
    }
}

#[async_trait::async_trait]
impl LlmProvider for OpenAiCompatProvider {
    fn name(&self) -> &'static str {
        GATEWAY_NAME
    }

    fn default_model(&self) -> &'static str {
        GATEWAY_DEFAULT_MODEL
    }

    fn caps(&self) -> ProviderCaps {
        ProviderCaps {
            // The gateway does not expose native server-side web search, so the
            // client-side Firecrawl web tools keep auto-attaching.
            native_web_search: false,
            structured_output: true,
            streaming: true,
            function_tools: true,
        }
    }

    async fn complete(&self, req: LlmRequest) -> AppResult<LlmResponse> {
        let body = Self::prepare_body(req.body);
        let resp = self
            .apply_auth(self.http.post(self.endpoint()))
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("{} request failed: {e}", self.name())))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| {
            AppError::Upstream(format!("{} response body read failed: {e}", self.name()))
        })?;
        if !status.is_success() {
            return Err(AppError::Upstream(format!(
                "{} → HTTP {status}: {text}",
                self.name()
            )));
        }
        let openai_body: Value = serde_json::from_str(&text).map_err(|e| {
            AppError::Upstream(format!("{} decode: {e} (body: {text})", self.name()))
        })?;
        Ok(LlmResponse {
            body: openai_body,
            citations: Vec::new(),
        })
    }

    async fn stream(&self, req: LlmRequest) -> AppResult<BoxStream<'static, AppResult<Value>>> {
        let mut body = Self::prepare_body(req.body);
        if let Some(obj) = body.as_object_mut() {
            obj.insert("stream".into(), Value::Bool(true));
        }
        let resp = self
            .apply_auth(self.http.post(self.endpoint()))
            .json(&body)
            .send()
            .await
            .map_err(|e| AppError::Upstream(format!("{} stream failed: {e}", self.name())))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(AppError::Upstream(format!(
                "{} stream → HTTP {status}: {text}",
                self.name()
            )));
        }
        let byte_stream = resp.bytes_stream();
        Ok(Box::pin(sse_chunks_to_json(byte_stream)))
    }
}

fn sse_chunks_to_json<S>(byte_stream: S) -> impl Stream<Item = AppResult<Value>>
where
    S: Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + 'static,
{
    let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    byte_stream.flat_map(move |chunk_res| {
        let buf = buf.clone();
        let chunk = match chunk_res {
            Ok(b) => b,
            Err(e) => {
                return futures::stream::iter(vec![Err(AppError::Any(e.into()))]);
            }
        };
        let mut g = buf.lock().unwrap_or_else(|p| p.into_inner());
        g.extend_from_slice(&chunk);
        let mut out: Vec<AppResult<Value>> = Vec::new();
        while let Some(pos) = find_subsequence(&g, b"\n\n") {
            let record: Vec<u8> = g.drain(..pos + 2).collect();
            let record_str = match std::str::from_utf8(&record[..record.len().saturating_sub(2)]) {
                Ok(s) => s,
                Err(e) => {
                    out.push(Err(AppError::Upstream(format!("SSE non-utf8: {e}"))));
                    continue;
                }
            };
            for line in record_str.lines() {
                let line = line.trim();
                let Some(payload) = line.strip_prefix("data:") else {
                    continue;
                };
                let payload = payload.trim();
                if payload == "[DONE]" {
                    return futures::stream::iter(out);
                }
                if payload.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(payload) {
                    Ok(v) => out.push(Ok(v)),
                    Err(e) => out.push(Err(AppError::Upstream(format!(
                        "SSE chunk parse failed: {e}"
                    )))),
                }
            }
        }
        futures::stream::iter(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    #[test]
    fn endpoint_appends_chat_completions_to_base() {
        let p = OpenAiCompatProvider::new(String::new(), "https://api.tokito.dev/v1".into());
        assert_eq!(p.endpoint(), "https://api.tokito.dev/v1/chat/completions");
        let p = OpenAiCompatProvider::new(String::new(), "http://localhost:8787/v1/".into());
        assert_eq!(p.endpoint(), "http://localhost:8787/v1/chat/completions");
    }

    #[tokio::test]
    async fn sse_chunks_to_json_handles_split_records() {
        let stream = futures::stream::iter(vec![
            Ok::<_, reqwest::Error>(bytes::Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n",
            )),
            Ok(bytes::Bytes::from_static(
                b"\ndata: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n",
            )),
            Ok(bytes::Bytes::from_static(b"data: [DONE]\n\n")),
        ]);
        let mut parsed = sse_chunks_to_json(stream);
        let mut texts = Vec::new();
        while let Some(item) = parsed.next().await {
            let v = item.expect("parse");
            let t = v
                .pointer("/choices/0/delta/content")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if !t.is_empty() {
                texts.push(t);
            }
        }
        assert_eq!(texts, vec!["hello", " world"]);
    }
}
