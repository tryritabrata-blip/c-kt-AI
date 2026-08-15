use crate::anthropic::{
    anthropic_body_to_openai, check_refusal, openai_body_to_anthropic_request,
    translate_anthropic_sse,
};
use crate::azure::azure_endpoint;
use crate::common::join_base_path;
use crate::config::GatewayConfig;
use crate::error::GatewayError;
use crate::provider::Provider;
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, Method, StatusCode},
    response::Response,
};
use futures::StreamExt;
use reqwest::Client;
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone)]
pub struct GatewayState {
    pub config: GatewayConfig,
    pub http: Client,
}

impl GatewayState {
    pub fn new(config: GatewayConfig) -> Result<Self, reqwest::Error> {
        let http = Client::builder()
            .user_agent(concat!("tokito-ai/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.read_timeout)
            .build()?;
        Ok(Self { config, http })
    }
}

pub async fn chat_completions(
    State(state): State<Arc<GatewayState>>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, GatewayError> {
    proxy(&state, &headers, body, "chat/completions", StatusCode::OK).await
}

pub async fn responses(
    State(state): State<Arc<GatewayState>>,
    headers: HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, GatewayError> {
    proxy(&state, &headers, body, "responses", StatusCode::OK).await
}

/// Dispatch a request to the configured upstream provider. The client always
/// speaks OpenAI chat-completions shape; the gateway translates to the
/// upstream wire format and translates the response back to OpenAI shape.
async fn proxy(
    state: &GatewayState,
    headers: &HeaderMap,
    body: bytes::Bytes,
    path_suffix: &str,
    _ok_status: StatusCode,
) -> Result<Response, GatewayError> {
    authorize_client(state, headers)?;

    match state.config.provider {
        // Unchanged verbatim passthrough — xAI / OpenAI / Kimi / any compat host.
        Provider::OpenAiCompat => proxy_openai_compat(state, headers, body, path_suffix).await,
        // Azure Foundry: OpenAI-shaped body, `api-key` auth, `api-version` query,
        // `/models/chat/completions` path. Streaming passes through (Azure emits
        // OpenAI SSE). Both client routes land on chat/completions.
        Provider::Azure => proxy_azure(state, headers, body).await,
        // Anthropic: translate request → `/messages`, translate response
        // (unary JSON or SSE) back to OpenAI chat-completions. Both client
        // routes land on `/messages`.
        Provider::Anthropic => proxy_anthropic(state, body).await,
    }
}

/// The original blind passthrough: POST the client body verbatim with a
/// `Bearer` header to `{base}/{chat/completions|responses}` and relay the
/// response (streaming or unary) unchanged.
async fn proxy_openai_compat(
    state: &GatewayState,
    headers: &HeaderMap,
    body: bytes::Bytes,
    path_suffix: &str,
) -> Result<Response, GatewayError> {
    let mut url = state
        .config
        .upstream_base_url
        .trim_end_matches('/')
        .to_string();
    url.push('/');
    url.push_str(path_suffix);

    let upstream = state
        .http
        .request(Method::POST, &url)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", state.config.upstream_api_key),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, accept_header(headers))
        .body(body)
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(%url, error = %e, "upstream request failed");
            GatewayError::Unavailable
        })?;

    relay_response(upstream, &url).await
}

/// Azure Foundry adapter: same OpenAI-shaped body, but `api-key` auth, the
/// `api-version` query parameter, and the normalized `/models/chat/completions`
/// path. The response is already OpenAI-shaped (streaming or unary) and relays
/// through unchanged.
async fn proxy_azure(
    state: &GatewayState,
    headers: &HeaderMap,
    body: bytes::Bytes,
) -> Result<Response, GatewayError> {
    let url = azure_endpoint(&state.config.upstream_base_url);

    let upstream = state
        .http
        .request(Method::POST, &url)
        .header("api-key", &state.config.upstream_api_key)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, accept_header(headers))
        .body(body)
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(%url, error = %e, "azure request failed");
            GatewayError::Unavailable
        })?;

    relay_response(upstream, &url).await
}

/// Anthropic adapter: translate the OpenAI request body to `/messages`, then
/// translate the response back to OpenAI chat-completions shape — streaming
/// SSE-to-SSE, or unary JSON-to-JSON with refusal handling.
async fn proxy_anthropic(
    state: &GatewayState,
    body: bytes::Bytes,
) -> Result<Response, GatewayError> {
    let openai: Value = serde_json::from_slice(&body)
        .map_err(|e| GatewayError::Upstream(format!("invalid request JSON: {e}")))?;
    let want_stream = openai
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut anth_body = openai_body_to_anthropic_request(&openai);
    let url = join_base_path(&state.config.upstream_base_url, "messages");

    if want_stream {
        anth_body["stream"] = Value::Bool(true);
        let upstream = state
            .http
            .post(&url)
            .header("x-api-key", &state.config.upstream_api_key)
            .header("anthropic-version", "2023-06-01")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "text/event-stream")
            .json(&anth_body)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(%url, error = %e, "anthropic stream request failed");
                GatewayError::Unavailable
            })?;

        let status = upstream.status();
        if !status.is_success() {
            let message = upstream.text().await.unwrap_or_else(|_| status.to_string());
            tracing::warn!(%url, %status, body = %message, "anthropic returned error");
            return Err(GatewayError::Upstream(message));
        }

        // Translate the Anthropic SSE byte stream → OpenAI chat-completions SSE.
        // Each translated chunk is re-serialized as a `data:` line; the stream
        // is terminated with `data: [DONE]` so OpenAI-shaped clients (and the
        // api-crate usage scanner) see a well-formed chat-completions stream.
        let translated = translate_anthropic_sse(upstream.bytes_stream()).map(|item| {
            let line = match item {
                Ok(chunk) => format!("data: {chunk}\n\n"),
                Err(err) => {
                    let payload = serde_json::json!({
                        "error": { "message": err.to_string(), "type": "api_error" }
                    });
                    format!("data: {payload}\n\n")
                }
            };
            Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(line))
        });
        let done = futures::stream::once(async {
            Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from_static(b"data: [DONE]\n\n"))
        });
        let stream = translated.chain(done);

        let mut response = Response::new(Body::from_stream(stream));
        *response.status_mut() = StatusCode::OK;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            "text/event-stream".parse().expect("static header"),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, "no-cache".parse().expect("static"));
        return Ok(response);
    }

    // Unary: translate the JSON response back to OpenAI shape, surfacing a
    // Claude 5-era `stop_reason: "refusal"` as a loud error.
    let upstream = state
        .http
        .post(&url)
        .header("x-api-key", &state.config.upstream_api_key)
        .header("anthropic-version", "2023-06-01")
        .header(header::CONTENT_TYPE, "application/json")
        .json(&anth_body)
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(%url, error = %e, "anthropic request failed");
            GatewayError::Unavailable
        })?;

    let status = upstream.status();
    let text = upstream
        .text()
        .await
        .map_err(|_| GatewayError::Unavailable)?;
    if !status.is_success() {
        tracing::warn!(%url, %status, body = %text, "anthropic returned error");
        return Err(GatewayError::Upstream(text));
    }
    let raw: Value = serde_json::from_str(&text)
        .map_err(|e| GatewayError::Upstream(format!("anthropic decode: {e}")))?;
    check_refusal(&raw)?;
    let openai_resp = anthropic_body_to_openai(&raw, &anth_body);
    let bytes = serde_json::to_vec(&openai_resp)
        .map_err(|e| GatewayError::Upstream(format!("encode: {e}")))?;

    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/json".parse().expect("static header"),
    );
    Ok(response)
}

/// Relay an upstream OpenAI-shaped response (streaming or unary) back to the
/// client without buffering the whole body.
async fn relay_response(upstream: reqwest::Response, url: &str) -> Result<Response, GatewayError> {
    let status = upstream.status();
    let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();

    if !status.is_success() {
        let message = upstream.text().await.unwrap_or_else(|_| status.to_string());
        tracing::warn!(%url, %status, body = %message, "upstream returned error");
        return Err(GatewayError::Upstream(message));
    }

    let is_stream = content_type
        .as_ref()
        .and_then(|v| v.to_str().ok())
        .map(|v| v.contains("text/event-stream"))
        .unwrap_or(false);

    if is_stream {
        let stream = upstream
            .bytes_stream()
            .map(|chunk| chunk.map_err(|e| std::io::Error::other(e.to_string())));
        let mut response = Response::new(Body::from_stream(stream));
        *response.status_mut() = status;
        if let Some(ct) = content_type {
            response.headers_mut().insert(header::CONTENT_TYPE, ct);
        }
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, "no-cache".parse().expect("static"));
        return Ok(response);
    }

    let bytes = upstream
        .bytes()
        .await
        .map_err(|_| GatewayError::Unavailable)?;
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    if let Some(ct) = content_type {
        response.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    Ok(response)
}

fn accept_header(headers: &HeaderMap) -> String {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string()
}

fn authorize_client(state: &GatewayState, headers: &HeaderMap) -> Result<(), GatewayError> {
    let Some(expected) = state.config.gateway_api_key.as_deref() else {
        return Ok(());
    };
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if presented == expected {
        Ok(())
    } else {
        Err(GatewayError::Unauthorized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(gateway_api_key: Option<String>) -> GatewayConfig {
        GatewayConfig {
            upstream_base_url: "https://api.x.ai/v1".into(),
            provider: Provider::OpenAiCompat,
            upstream_api_key: "secret".into(),
            gateway_api_key,
            cors_origins: vec![],
            connect_timeout: std::time::Duration::from_secs(1),
            read_timeout: std::time::Duration::from_secs(1),
        }
    }

    #[test]
    fn authorize_allows_when_gateway_key_unset() {
        let state = GatewayState {
            config: config_with(None),
            http: Client::new(),
        };
        assert!(authorize_client(&state, &HeaderMap::new()).is_ok());
    }

    #[test]
    fn authorize_rejects_wrong_bearer() {
        let state = GatewayState {
            config: config_with(Some("expected".into())),
            http: Client::new(),
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer wrong".parse().unwrap());
        assert!(authorize_client(&state, &headers).is_err());
    }
}
