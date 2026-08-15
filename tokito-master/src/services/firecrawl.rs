//! Firecrawl v2 client backing the client-side `web_search` / `scrape_url`
//! agent tools (docs.firecrawl.dev). Replaces the server-side web_search we
//! had on xAI Responses — Azure-hosted models have no native search, so the
//! model calls these as ordinary function tools and the runner executes
//! them here.
//!
//! Search: `POST {root}/v2/search` — snippets only (no per-result scrape),
//! with `excludeDomains` carrying the same competitor-domain exclusions the
//! xAI `web_search` filter used.
//! Scrape: `POST {root}/v2/scrape` — markdown, main content only.

use crate::config::FirecrawlConfig;
use crate::error::{AppError, AppResult};
use crate::services::runner::{Agent, ToolCtx, ToolDef, ToolFn, ToolKind};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

const DEFAULT_BASE: &str = "https://api.firecrawl.dev";
/// Search results are snippets; keep the count tool-context sized.
const MAX_SEARCH_RESULTS: u64 = 10;
/// Cap scraped markdown before it enters model context. Datasheet pages
/// can be megabytes of tables; the tail is cut, not summarized.
const MAX_SCRAPE_BYTES: usize = 48 * 1024;

/// API root without a trailing `/v1`/`/v2` segment (legacy configs stored
/// `https://api.firecrawl.dev/v1`).
fn api_root(base_url: &str) -> String {
    let b = base_url.trim();
    let b = if b.is_empty() { DEFAULT_BASE } else { b };
    let b = b.trim_end_matches('/');
    b.strip_suffix("/v1")
        .or_else(|| b.strip_suffix("/v2"))
        .unwrap_or(b)
        .to_string()
}

async fn post(
    http: &reqwest::Client,
    cfg: &FirecrawlConfig,
    path: &str,
    body: &Value,
) -> AppResult<Value> {
    let url = format!("{}{path}", api_root(&cfg.base_url));
    let res = http
        .post(&url)
        .bearer_auth(&cfg.api_key)
        .json(body)
        .send()
        .await
        .map_err(|e| AppError::Upstream(format!("Firecrawl request failed: {e}")))?;
    let status = res.status();
    let bytes = res
        .bytes()
        .await
        .map_err(|e| AppError::Upstream(format!("Firecrawl response read failed: {e}")))?;
    if !status.is_success() {
        return Err(AppError::Upstream(format!(
            "Firecrawl {status}: {}",
            String::from_utf8_lossy(&bytes)
        )));
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| AppError::Upstream(format!("Firecrawl decode failed: {e}")))
}

/// Search filters. `include_domains` and `exclude_domains` are mutually
/// exclusive on Firecrawl's side — when both are set, include wins.
#[derive(Debug, Clone, Default)]
pub struct SearchOpts {
    pub limit: Option<u64>,
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
}

/// Web search. Returns a compact `[{title, url, description}]` array —
/// exactly what goes into the tool result, nothing else from the wire
/// response survives.
pub async fn search(
    http: &reqwest::Client,
    cfg: &FirecrawlConfig,
    query: &str,
    opts: &SearchOpts,
) -> AppResult<Value> {
    let query = query.trim();
    if query.is_empty() {
        return Err(AppError::BadRequest(
            "search query must not be empty".into(),
        ));
    }
    let mut body = json!({
        "query": query,
        "limit": opts.limit.unwrap_or(5).clamp(1, MAX_SEARCH_RESULTS),
        "sources": ["web"],
    });
    if !opts.include_domains.is_empty() {
        body["includeDomains"] = json!(opts.include_domains);
    } else if !opts.exclude_domains.is_empty() {
        body["excludeDomains"] = json!(opts.exclude_domains);
    }
    let resp = post(http, cfg, "/v2/search", &body).await?;
    let results: Vec<Value> = resp
        .pointer("/data/web")
        .and_then(Value::as_array)
        .map(|hits| {
            hits.iter()
                .map(|hit| {
                    json!({
                        "title": hit.get("title").and_then(Value::as_str).unwrap_or(""),
                        "url": hit.get("url").and_then(Value::as_str).unwrap_or(""),
                        "description": hit.get("description").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Value::Array(results))
}

/// Fetch one page as markdown (main content only), capped at
/// [`MAX_SCRAPE_BYTES`] with an explicit truncation marker.
pub async fn scrape_markdown(
    http: &reqwest::Client,
    cfg: &FirecrawlConfig,
    url: &str,
) -> AppResult<String> {
    let url = url.trim();
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(AppError::BadRequest(
            "scrape url must be an absolute http(s) URL".into(),
        ));
    }
    let body = json!({
        "url": url,
        "formats": ["markdown"],
        "onlyMainContent": true,
    });
    let resp = post(http, cfg, "/v2/scrape", &body).await?;
    let markdown = resp
        .pointer("/data/markdown")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if markdown.is_empty() {
        return Err(AppError::Upstream(
            "Firecrawl returned no markdown for this URL".into(),
        ));
    }
    let mut out = truncate_utf8(markdown, MAX_SCRAPE_BYTES);
    if out.len() < markdown.len() {
        out.push_str("\n\n[content truncated]");
    }
    Ok(out)
}

fn truncate_utf8(value: &str, cap: usize) -> String {
    if value.len() <= cap {
        return value.to_string();
    }
    let mut end = cap;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

// ───────────────────────────────────────────────────────────────────────────
// Agent tools — client-side replacement for the server-side web_search we
// had on xAI Responses. Registered per-run by
// [`augment_agent_with_web_research`], never statically, so agents on a
// native-search provider (api.x.ai direct) keep the cheaper built-in path
// and unconfigured installs don't offer tools that can only fail.
// ───────────────────────────────────────────────────────────────────────────

/// Append `web_search` + `scrape_url` to `agent.tools` when (a) the agent
/// opted into web research, (b) the active provider has no native search,
/// and (c) Firecrawl is configured.
pub fn augment_agent_with_web_research(state: &crate::router::AppState, agent: &mut Agent) {
    if !agent.web_search_enabled
        || state.llm_provider.caps().native_web_search
        || state.firecrawl.is_none()
    {
        return;
    }
    agent.tools.push(web_search_tool());
    agent.tools.push(scrape_url_tool());
}

fn firecrawl_cfg(ctx: &ToolCtx<'_>) -> AppResult<FirecrawlConfig> {
    ctx.state.firecrawl.clone().ok_or_else(|| {
        AppError::Unavailable("web research is not configured (missing Firecrawl API key)".into())
    })
}

struct WebSearchHandler;
impl ToolFn for WebSearchHandler {
    fn call<'a>(
        &'a self,
        ctx: &'a ToolCtx<'a>,
        args: Value,
    ) -> Pin<Box<dyn Future<Output = AppResult<Value>> + Send + 'a>> {
        Box::pin(async move {
            let cfg = firecrawl_cfg(ctx)?;
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let opts = SearchOpts {
                limit: args.get("limit").and_then(Value::as_u64),
                ..SearchOpts::default()
            };
            let results = search(&ctx.state.http, &cfg, &query, &opts).await?;
            Ok(json!({ "query": query, "results": results }))
        })
    }
}

fn web_search_tool() -> ToolDef {
    ToolDef {
        name: "web_search".into(),
        description: "Search the web. Returns up to `limit` (default 5, max 10) results as \
                      { title, url, description }. Use for datasheet, MPN, pinout, or \
                      availability research; follow up with scrape_url to read a result page."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search query." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 10 }
            },
            "required": ["query"],
            "additionalProperties": false
        }),
        kind: ToolKind::Function {
            handler: Arc::new(WebSearchHandler),
        },
    }
}

struct ScrapeUrlHandler;
impl ToolFn for ScrapeUrlHandler {
    fn call<'a>(
        &'a self,
        ctx: &'a ToolCtx<'a>,
        args: Value,
    ) -> Pin<Box<dyn Future<Output = AppResult<Value>> + Send + 'a>> {
        Box::pin(async move {
            let cfg = firecrawl_cfg(ctx)?;
            let url = args
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let markdown = scrape_markdown(&ctx.state.http, &cfg, &url).await?;
            Ok(json!({ "url": url, "markdown": markdown }))
        })
    }
}

fn scrape_url_tool() -> ToolDef {
    ToolDef {
        name: "scrape_url".into(),
        description: "Fetch one web page and return its readable content as markdown \
                      (truncated past 48 KB). Use after web_search to read a specific \
                      result — typically a datasheet or product page."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Absolute http(s) URL to fetch." }
            },
            "required": ["url"],
            "additionalProperties": false
        }),
        kind: ToolKind::Function {
            handler: Arc::new(ScrapeUrlHandler),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_root_normalizes_legacy_versioned_bases() {
        assert_eq!(api_root(""), "https://api.firecrawl.dev");
        assert_eq!(
            api_root("https://api.firecrawl.dev/v1"),
            "https://api.firecrawl.dev"
        );
        assert_eq!(
            api_root("https://api.firecrawl.dev/v2/"),
            "https://api.firecrawl.dev"
        );
        assert_eq!(api_root("https://proxy.example"), "https://proxy.example");
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        let s = "aé".repeat(100);
        let t = truncate_utf8(&s, 7);
        assert!(t.len() <= 7);
        assert!(s.starts_with(&t));
    }
}
