//! Minimal Anthropic Messages API client for vision + structured output.
//!
//! **Why a hand-rolled client:** there is no official Anthropic SDK for Rust, and
//! the extractor needs exactly one endpoint (`POST /v1/messages`) with two
//! features — base64 image blocks and `output_config.format` structured outputs.
//! Wrapping an OpenAI-compatible shim around it would be worse than a small
//! typed request struct: the Messages API is not OpenAI-shaped, and the
//! `output_config` schema contract is the whole point of this call.
//!
//! **Why no `temperature`:** sampling parameters are rejected with a 400 on the
//! current Opus/Sonnet models this extractor targets, so there is no
//! temperature-0 knob to set. Determinism is therefore *not* claimed at the model
//! boundary — it is enforced downstream by two independent readings plus
//! reconciliation (this crate) and the byte-identical compiler gate
//! (`tokito-catalog`). See `docs/SYMBOL_PIPELINE.md`.

use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::crops::LoadedCrop;

/// The `anthropic-version` header value this client is written against.
pub const API_VERSION: &str = "2023-06-01";

/// Default model for extraction.
///
/// Sonnet tier per the slice plan (reconciliation quality matters, so not
/// Haiku), and `claude-sonnet-5` specifically because structured outputs —
/// which the whole `SymbolSpec` contract rests on — is not available on
/// Sonnet 4.6.
pub const DEFAULT_MODEL: &str = "claude-sonnet-5";

/// Default output ceiling. Non-streaming, so this stays well inside the SDK/HTTP
/// timeout envelope; a spec that needs more is a truncation error, not a partial
/// symbol.
pub const DEFAULT_MAX_TOKENS: u32 = 16_000;

#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub max_tokens: u32,
    pub timeout: Duration,
}

impl AnthropicConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: "https://api.anthropic.com".into(),
            model: DEFAULT_MODEL.into(),
            max_tokens: DEFAULT_MAX_TOKENS,
            timeout: Duration::from_secs(300),
        }
    }
}

/// Failure modes of one Messages call.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("could not build the HTTP client: {0}")]
    Client(reqwest::Error),

    #[error("request to {url} failed: {source}")]
    Transport { url: String, source: reqwest::Error },

    #[error("Anthropic returned {status}: {body}")]
    Status { status: u16, body: String },

    #[error("could not decode the Anthropic response: {0}")]
    Decode(String),

    #[error(
        "the model stopped at max_tokens after {output_tokens} output tokens — the \
         reading is truncated, so it is discarded rather than parsed. Raise \
         --max-tokens and retry"
    )]
    Truncated { output_tokens: u32 },

    #[error("the model declined the request ({category}): {explanation}")]
    Refused {
        category: String,
        explanation: String,
    },

    #[error("the response carried no text block to parse")]
    NoTextBlock,
}

/// One structured-output Messages call.
pub struct AnthropicClient {
    http: reqwest::Client,
    config: AnthropicConfig,
}

impl AnthropicClient {
    pub fn new(config: AnthropicConfig) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .user_agent(concat!(
                "tokito-ai-symbol-extractor/",
                env!("CARGO_PKG_VERSION")
            ))
            .timeout(config.timeout)
            .build()
            .map_err(ApiError::Client)?;
        Ok(Self { http, config })
    }

    pub fn model(&self) -> &str {
        &self.config.model
    }

    /// Send one pass: images first, then the instruction, constrained to `schema`.
    ///
    /// Images lead the content array because the instruction refers to them; the
    /// Messages API preserves block order, and a trailing instruction reads as
    /// "given the above, do this".
    pub async fn read_structured(
        &self,
        system: &str,
        crops: &[LoadedCrop],
        instruction: &str,
        schema: &serde_json::Value,
        traceparent: Option<&str>,
    ) -> Result<String, ApiError> {
        let mut content: Vec<ContentBlock> = Vec::with_capacity(crops.len() * 2 + 1);
        for crop in crops {
            // Label each image so the model can cite the right region id.
            content.push(ContentBlock::Text {
                text: format!("Evidence region {}:", crop.region_id),
            });
            content.push(ContentBlock::Image {
                source: ImageSource {
                    kind: "base64",
                    media_type: crop.media_type,
                    data: base64::engine::general_purpose::STANDARD.encode(&crop.bytes),
                },
            });
        }
        content.push(ContentBlock::Text {
            text: instruction.to_string(),
        });

        let url = format!("{}/v1/messages", self.config.base_url.trim_end_matches('/'));
        let request = MessagesRequest {
            model: &self.config.model,
            max_tokens: self.config.max_tokens,
            system,
            messages: vec![Message {
                role: "user",
                content,
            }],
            output_config: OutputConfig {
                format: OutputFormat {
                    kind: "json_schema",
                    schema,
                },
            },
        };

        let mut outbound = self
            .http
            .post(&url)
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", API_VERSION)
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        if let Some(traceparent) = traceparent {
            outbound = outbound.header("traceparent", traceparent);
        }
        let response =
            outbound
                .json(&request)
                .send()
                .await
                .map_err(|source| ApiError::Transport {
                    url: url.clone(),
                    source,
                })?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|source| ApiError::Transport {
                url: url.clone(),
                source,
            })?;

        if !status.is_success() {
            return Err(ApiError::Status {
                status: status.as_u16(),
                body,
            });
        }

        let decoded: MessagesResponse =
            serde_json::from_str(&body).map_err(|e| ApiError::Decode(e.to_string()))?;
        decoded.into_text()
    }
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct MessagesRequest<'a> {
    model: &'a str,
    max_tokens: u32,
    system: &'a str,
    messages: Vec<Message<'a>>,
    output_config: OutputConfig<'a>,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'a str,
    content: Vec<ContentBlock>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ContentBlock {
    Text { text: String },
    Image { source: ImageSource },
}

#[derive(Serialize)]
struct ImageSource {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'static str,
    data: String,
}

#[derive(Serialize)]
struct OutputConfig<'a> {
    format: OutputFormat<'a>,
}

#[derive(Serialize)]
struct OutputFormat<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    schema: &'a serde_json::Value,
}

#[derive(Deserialize)]
struct MessagesResponse {
    #[serde(default)]
    content: Vec<ResponseBlock>,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    stop_details: Option<StopDetails>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct StopDetails {
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    explanation: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    #[serde(default)]
    output_tokens: u32,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum ResponseBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(other)]
    Other,
}

impl MessagesResponse {
    /// Pull the structured-output payload out, refusing truncated or declined
    /// responses before anything tries to parse them as pins.
    fn into_text(self) -> Result<String, ApiError> {
        // Checked before `content`: a refusal is an HTTP 200 with empty or
        // partial content, so reading blocks first would look like success.
        if self.stop_reason.as_deref() == Some("refusal") {
            let details = self.stop_details.unwrap_or(StopDetails {
                category: None,
                explanation: None,
            });
            return Err(ApiError::Refused {
                category: details.category.unwrap_or_else(|| "unknown".into()),
                explanation: details
                    .explanation
                    .unwrap_or_else(|| "no explanation supplied".into()),
            });
        }
        if self.stop_reason.as_deref() == Some("max_tokens") {
            return Err(ApiError::Truncated {
                output_tokens: self.usage.map(|u| u.output_tokens).unwrap_or_default(),
            });
        }

        self.content
            .into_iter()
            .find_map(|block| match block {
                ResponseBlock::Text { text } => Some(text),
                ResponseBlock::Other => None,
            })
            .ok_or(ApiError::NoTextBlock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> Result<String, ApiError> {
        serde_json::from_str::<MessagesResponse>(body)
            .expect("valid envelope")
            .into_text()
    }

    #[test]
    fn extracts_the_first_text_block() {
        let text = parse(
            r#"{"content":[{"type":"thinking","thinking":""},{"type":"text","text":"{\"pins\":[]}"}],
                "stop_reason":"end_turn"}"#,
        )
        .unwrap();
        assert_eq!(text, "{\"pins\":[]}");
    }

    #[test]
    fn truncation_is_an_error_not_a_partial_spec() {
        let err = parse(
            r#"{"content":[{"type":"text","text":"{\"pins\":[{"}],
                "stop_reason":"max_tokens","usage":{"output_tokens":16000}}"#,
        )
        .expect_err("truncated");
        assert!(matches!(
            err,
            ApiError::Truncated {
                output_tokens: 16000
            }
        ));
    }

    #[test]
    fn refusal_is_detected_before_content() {
        let err = parse(
            r#"{"content":[],"stop_reason":"refusal",
                "stop_details":{"category":"cyber","explanation":"nope"}}"#,
        )
        .expect_err("refused");
        match err {
            ApiError::Refused {
                category,
                explanation,
            } => {
                assert_eq!(category, "cyber");
                assert_eq!(explanation, "nope");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn missing_text_block_is_an_error() {
        let err =
            parse(r#"{"content":[{"type":"thinking","thinking":""}],"stop_reason":"end_turn"}"#)
                .expect_err("no text");
        assert!(matches!(err, ApiError::NoTextBlock));
    }

    #[test]
    fn request_serializes_images_before_the_instruction() {
        let schema = serde_json::json!({"type": "object"});
        let request = MessagesRequest {
            model: "claude-sonnet-5",
            max_tokens: 1024,
            system: "sys",
            messages: vec![Message {
                role: "user",
                content: vec![
                    ContentBlock::Image {
                        source: ImageSource {
                            kind: "base64",
                            media_type: "image/webp",
                            data: "AAA".into(),
                        },
                    },
                    ContentBlock::Text {
                        text: "read it".into(),
                    },
                ],
            }],
            output_config: OutputConfig {
                format: OutputFormat {
                    kind: "json_schema",
                    schema: &schema,
                },
            },
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["messages"][0]["content"][0]["type"], "image");
        assert_eq!(
            json["messages"][0]["content"][0]["source"]["type"],
            "base64"
        );
        assert_eq!(json["messages"][0]["content"][1]["type"], "text");
        assert_eq!(json["output_config"]["format"]["type"], "json_schema");
        // No sampling parameters: they are rejected on the target models.
        assert!(json.get("temperature").is_none());
    }
}
