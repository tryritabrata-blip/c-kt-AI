# tokito-mcp client

Tokito's desktop calls the hosted `tokito-mcp` service for symbol/catalog grounding. Release builds do not carry a bundled symbol database and do not have a local catalog fallback: product runtime constructs an MCP client at startup and returns a startup error if the MCP client cannot be configured. `NullCatalog` is retained only for tests and explicit no-network harnesses.

Architecture map: [docs/AI_HARNESS.md](AI_HARNESS.md).

## Why a separate crate

`tokito-catalog` is shared by the root `tokito` crate and `tokito-native`. It owns:

- the hosted MCP client,
- the `CatalogGrounding` trait consumed through `AppState.catalog`,
- pure hosted-catalog wire DTOs,
- `convert_symbol`, which converts hosted symbol geometry into the canonical `symbol_format::Symbol` canvas model.

There is no local SQLite reader in the workspace crate. Runtime symbol search/rendering is MCP-only.

## Surface

```rust
#[async_trait]
pub trait CatalogGrounding: Send + Sync {
    async fn search_symbols(&self, query: &str, limit: u32, lib_filter: Option<&str>) -> Result<Vec<SymbolRef>, CatalogError>;
    async fn get_symbol(&self, lib: &str, name: &str) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError>;
    async fn list_libraries(&self) -> Result<Vec<LibInfo>, CatalogError>;
    async fn find_compatible(&self, mpn_or_id: &str, criteria: &Value) -> Result<Vec<SymbolRef>, CatalogError>;
    fn backend_kind(&self) -> Backend;  // Remote | Empty, diagnostic only
    async fn tools_call(&self, name: &str, args: Value) -> Result<Value, CatalogError>;
}
```

Runtime implementation: `McpClient`.

Test/no-network implementation: `NullCatalog`, which returns empty result sets and `Backend::Empty`.

## Transport

MCP streamable HTTP (2025-03-26 spec). Single endpoint, POST JSON-RPC bodies at `/mcp`. The hand-rolled `reqwest` client lives in [`tokito-catalog/src/mcp_client.rs`](https://github.com/TokitoAI/tokito-catalog/blob/master/src/mcp_client.rs). tokito-mcp returns SSE-shaped response envelopes for normal request/response calls, and the client parses the first JSON `data:` event.

Methods used by the hosted catalog path: `initialize`, `notifications/initialized`, `tools/list` (cached), and `tools/call`.

`search_symbols` uses the hosted FTS5 catalog. It returns metadata only (`lib`, `name`, `ref_des`, description/keywords, `pin_count`, score), not pin names. The desktop client retries rejected punctuation-heavy queries with FTS-safe spacing (`USB-C receptacle` -> `USB C receptacle`) because the hosted catalog currently rejects some raw FTS syntax. After choosing a hit, callers must fetch `get_symbol(lib, name)` for the resolved body and pinout.

`part_offer_query` is available through the generic `tools_call` path on tokito-mcp builds that include the procurement-hint endpoint. It converts a catalog symbol plus value/package/market hints into a distributor-search query and catalog metadata; it does **not** return live stock or prices. Server-side schema and BOM flow: [`tokito-mcp/docs/BOM_OFFERS.md`](https://github.com/TokitoAI/tokito-mcp/blob/main/docs/BOM_OFFERS.md). The LLM request boundary treats its response as untrusted: unknown fields are discarded, expected strings/arrays and total bytes are capped, and the result is re-wrapped in `<untrusted>`. Live offer lookup remains the BOM pricing service's job.

## Tools vs Resources

The MCP spec separates **Tools** (model-driven; the model decides when to call) from **Resources** (application-driven; the host decides what to surface). The current hosted `tokito-mcp` deployment is tools-only:

Newer tokito-mcp builds also advertise `part_offer_query`; it is a catalog procurement hint, not a live pricing API.

- **Tools** — `search_symbols`, `find_compatible`, `get_symbol`, `list_libraries` exposed to the planner. Routed via `state.catalog.<method>` so the agent never sees the network shape.
- **Resources** — the client has generic `resources/list` / `resources/read` support for future servers, and the runner treats failures as "no resources attached". `tokito-mcp` does not currently advertise Resources.

## Runtime policy

- Product runtime uses `McpClient` only.
- No REST transport selector exists in app config.
- No local SQLite catalog code exists in the crate.
- No production fallback to `NullCatalog` exists. If MCP configuration is invalid, startup fails loudly so packaged builds cannot hide a broken catalog.
- Tests and harnesses that must avoid the network construct `AppState::test`, which injects `NullCatalog`.

## Security baseline

- **TLS mandatory** — `McpClient::new` rejects non-`https://` URLs except `localhost` / `127.0.0.1` / `[::1]`.
- **Default `mcp_url` hardcoded** to `https://mcp.tokito.dev/mcp`. Chat agents cannot change it via tool calls. The user-facing Settings modal does not expose MCP routing or endpoint controls. Existing settings that contain the host root are normalized to `/mcp` by `McpClient`.
- **Tool-name namespacing** — server-advertised tools surface as `mcp:<server-id>:<tool>` so they cannot shadow built-ins like `propose_*` or `commit_batch`. Runner's `ToolKind::Mcp` dispatch parses the namespace back at call time.
- **Bearer tokens** via OS keychain (`src/secrets::get_mcp_bearer_token`). Never in `settings.toml` directly, never logged. Inert until tokito-mcp ships auth.
- **`<untrusted>` envelope** on tool-result strings — see `runner::push_tool_result`. MCP `resources/read` responses can be attacker-controllable.

Deeper hardening (tool-name allowlists per server, Resource-body sanitisation, capability scopes, data-flow audit UI) is a follow-up epic per [docs/AI_ROADMAP.md §M](AI_ROADMAP.md).

## Internal settings (`[mcp]` block in `settings.toml`)

```toml
[mcp]
url = "https://mcp.tokito.dev/mcp"
bearer_token_keychain_ref = ""           # OS keychain entry name; inert until auth lands
timeout_ms = 8000
context_attachment_priority_min = 0.5    # Resources below this priority do not enter model context
max_context_tokens = 4000                # Resource-attachment cap; surfaces as ToolBudget::max_mcp_context_tokens
```

Surfaces in `src/settings.rs::McpSettings` and `src/config.rs::McpConfig`. These keys are intentionally not visible in Studio Settings; see [docs/SETTINGS.md](SETTINGS.md).
