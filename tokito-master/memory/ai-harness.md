# AI harness — architecture facts

V2 harness shipped (epic #68). Read this file before touching any AI surface — `src/services/{runner,structured_out,editor_agent,planner_agent}.rs`, `src/services/llm/` (gateway module), [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog), `native/src/app/studio/chat/`, or `src/models/edit_ops.rs`.

**Provider is a universal gateway** (`src/services/llm/`). The chat runner builds an OpenAI-shaped body and hands it to `AppState.llm_provider: Arc<dyn LlmProvider>`. **Base URL is authoritative** — [`AiProvider::detect_from_base_url`](../src/config.rs) picks the adapter:

| Base URL host | Adapter | Wire API |
|---|---|---|
| exact `api.openai.com` | `xai::XaiResponsesProvider` (OpenAI flavor) | `/v1/responses` (+ native `web_search`) |
| `api.x.ai` | `xai::XaiResponsesProvider` | `/v1/responses` (+ native `web_search`) |
| `api.anthropic.com` | `anthropic::AnthropicProvider` | `/v1/messages` |
| `generativelanguage.googleapis.com` | `gemini::GeminiProvider` | `:generateContent` |
| `api.moonshot.ai`, Ollama/LiteLLM/Groq proxies, invalid/custom URLs | `openai_compat::OpenAiCompatProvider` | `/v1/chat/completions` + SSE |

Provider hosts are parsed as URLs and matched exactly; lookalikes such as `api.x.ai.attacker.example` never select an official adapter. The stored `settings.ai.provider` string syncs from `llm_base_url` on load; empty URL falls back to the explicit hint (default `xai`). `build_provider` in `services/llm/mod.rs` dispatches. Anthropic/Gemini ship unary-only today (runner falls back from stream); OpenAI Responses, OpenAI-compatible Chat Completions, and xAI Responses stream.

Architecture summaries: [docs/AI_HARNESS.md](../docs/AI_HARNESS.md). Deferred work: [docs/AI_ROADMAP.md](../docs/AI_ROADMAP.md).

---

## The single mutation surface — `SchematicEditBatch` + `BomEditBatch`

**Why.** "AI proposes, you approve" is the product principle. Every AI-initiated change to the schematic or BOM goes through a typed reviewable batch the user sees in a `tokito_ui::suggestion_card`. No agent tool writes to the DB directly.

**How to apply.**
- Define new mutation ops as variants of `SchematicEditOp` / `BomEditOp` in `src/models/edit_ops.rs`. Per-op `EditProvenance` is mandatory.
- BOM ops MUST be keyed by `bom_line_id` (not `part_id`) — `bom_lines` has no `UNIQUE (design_id, part_id)`. The disambiguation helper at `services::bom_validate::resolve_bom_line_by_part_id` handles `part_id`-shaped tool calls; the Runner dispatch skips it specifically for `propose_add_bom_line` (the row doesn't exist yet).
- Every batch carries `base_document_revision: DocRevision = [u8; 16]` (xxhash3 of canonical JSON). On Apply, drift → reject ("schematic changed; re-ask"). No server-side rebase.
- `commit_batch` flushes both buffers and emits up to two `RunEvent::Suggestion` events with a shared `turn_id`. The Runner returns; the chat surface holds cards Pending; user's accept/reject is a fresh `Runner::run`.

## Workflow + agent loop hybrid

**Why.** Anthropic's "Building Effective Agents" guidance: workflows for known shapes, agents only when step count can't be predicted. Tokito's deterministic surface lives inside the agent path now — there's only one entrypoint.

**How to apply.**
- All schematic / BOM mutation goes through `services::runner::run`. The legacy whole-doc `schematic_gen::suggest_from_prompt` / `design_pipeline::build_design_from_prompt` / `SchematicEditOp::ReplaceSchematic` path was deleted (PR #100); chat is the only path to the canvas.
- For greenfield prompts the editor calls `submit_design_plan({parts, nets, summary})` once — the runner deterministically expands it into the same `AddInstance` + `ConnectPins` ops the granular tools would have produced. This is the "workflow" half — no LLM round-trip per op.
- For incremental edits the editor calls granular `propose_*` tools one-by-one. This is the "agent" half.
- Sub-agent topology is flat sequential — handoffs as tool calls (`transfer_to_<name>`), single-destination. Don't build a tree.

## Architect / editor split via `propose_*` tools

**Why.** A single model splitting attention between reasoning and emitting byte-exact JSON underperforms vs two specialised passes (Aider's >2× format-quality finding). Tool calls give ACI validation at the boundary + self-correction; structured outputs would force whole-batch refusal on any validate failure.

**How to apply.**
- Planner agent (`services::planner_agent`): free text + read tools + handoffs.
- Editor agents (`services::editor_agent::schematic_editor` / `bom_editor`): `propose_*` tools + `commit_batch` terminal call. No `output_schema`.
- Validators (`services::schematic_validate::validate_op` / `services::bom_validate::validate_op`) run at tool-invocation time against a **projected** doc (snapshot + virtual-apply of buffered ops). Cross-op conflicts caught at the second `propose_*` call, not at apply time.

## Provider-native structured outputs — reserved helper

**Why.** The pre-V2 regex `extract_llm_json_object` was a known footgun. Editor agents use `propose_*` tools (above); the `structured_out` helper stays available for future plan-emission callers and tests but is not the active chat-to-schematic/BOM mutation path.

**How to apply.**
- `services::structured_out::enforce_structured_output(provider, body, schema, name)` stamps the request; `extract_structured_response` parses the response.
- Active provider: xAI → `response_format: { type: "json_schema" }`. The `provider` parameter is retained for future provider re-adds but is ignored today.
- On parse failure, fall back to `structured_out::extract_llm_json_object` with a `tracing::warn!`. The extractor lives in `structured_out` (it used to be in `schematic_gen`, moved when that module was deleted in PR #100) precisely for this defensive path.

## Reference resolution is hybrid — selection AND `@`-mentions

**Why.** Figma First Draft uses selection-as-anchor; Copilot Chat layers `#` references on top. Either alone leaves gaps — both is the dominant pattern.

**How to apply.**
- Composer parses `@U3`, `@VBUS`, `@MPN:...`, `@part:<uuid>`, `@bom-line:<uuid>` into `Vec<EntityRef>` on `UserMessage`.
- `get_selection` tool returns the canvas + BOM-panel snapshot plus compact Place-panel context: current query/scope, any armed placement, and the top visible symbol/part/catalog candidates. Use it to resolve "this part" / "the searched part" / "place that" before asking the user to repeat a library id or part UUID.
- Both reach the agent — selection as a system note ("Canvas selects U3"), references as a structured field on the user turn — wrapped in `<untrusted>...</untrusted>` envelopes per the security baseline.

## Security baseline — V1 minimums

**Why.** Tool-result content (scrape_url, MCP `resources/read`) is attacker-controllable in principle. The editor's system prompt treats `<untrusted>` envelope contents as data, not instructions. Without this an attacker plants instruction-like content in research / catalog responses and it reaches the typed-op surface unwrapped.

**How to apply.**
- `services::runner::push_tool_result` wraps every `role: tool` content in `<untrusted>` and truncates above `TOOL_RESULT_CONTENT_CAP = 32 KB` with a `…[truncated]` marker.
- Before provider dispatch, `LlmRequest::new` recognizes `part_offer_query` results by tool-call id, keeps only the published procurement-hint fields, caps the result at 8 KB with per-field/count limits, and re-applies `runner::wrap_untrusted`. Unknown MCP fields and malformed envelopes never reach the model.
- **BOM pricing refresh** (`services::bom_pricing`) calls `CatalogGrounding::part_offer_query` for schematic-style labels (`Device:R 330 [R_0603]`), uses the returned `procurement_query` + `distributor_domains` to seed LLM web-search offer lookup, and records per-line warnings when MCP is unsupported or search fails. The BOM panel surfaces those warnings after **Refresh pricing**; exact MPNs skip MCP and search directly.
- References + selection block similarly wrapped in `runner::render_references_and_selection`.
- MCP: `mcp_url` defaults hardcoded to `https://mcp.tokito.dev/mcp` (old root URLs are normalized by `McpClient`). TLS mandatory (no `http://` except `localhost`). Tool names namespaced `mcp:<server-id>:<tool>` so they can't shadow built-ins. Bearer tokens via OS keychain (`src/secrets.rs`), never logged. The hosted `tokito-mcp` deployment currently exposes tools only; generic Resource calls are best-effort and may return no attached context.
- Full threat-model + tool-name allowlists + Resource sanitisation: follow-up epic per [docs/AI_ROADMAP.md §M](../docs/AI_ROADMAP.md).

## ACI discipline at tool boundaries

**Why.** SWE-agent (NeurIPS 2024) attributes most of its SWE-bench gains to "Agent-Computer Interface" quality — validating tool inputs at invocation time and paginating reads — not a smarter model.

**How to apply.**
- Every mutating tool's args validated by `validate_op` before queuing into the batch; failures bounce back as fixable tool errors so the model self-corrects.
- Read tools paginate (`offset, limit`). Default page sizes: 50 (parts), 100 (BOM lines), 48 (research excerpts).
- `services::runner::tool_error(msg, fixable)` is the single helper for the `{ error, fixable }` envelope.

## Cancellation is iteration-boundary

**Why.** Real in-flight HTTP abort is a bigger refactor with marginal UX gain at V1.

**How to apply.**
- `RunInput::cancel: Arc<AtomicBool>` checked at iteration top. On set → `RunEvent::Done { cancelled: true }`.
- Current in-flight LLM / MCP call completes or hits its own timeout before the loop notices.
- Chat surface shows "Stopping… (waiting for current step)" between Stop and Done.
- In-flight HTTP abort: deferred per [docs/AI_ROADMAP.md §C](../docs/AI_ROADMAP.md).

## Streaming across providers

**Why.** The chat surface renders token-by-token; the Runner emits `RunEvent::AssistantTextDelta` when the active provider supports streaming. OpenAI/xAI Responses, Anthropic Messages, Gemini `streamGenerateContent`, and OpenAI-compat chat-completions each translate native SSE into OpenAI-shaped chunks inside `services::llm/*`.

**How to apply.**
- `LlmProvider::stream` is implemented on all production adapters. Responses hosts (`api.x.ai`, `api.openai.com`) consume typed SSE (`response.output_text.delta`, …); Anthropic/Gemini/OpenAI-compat emit OpenAI-shaped `choices[].delta` chunks so the runner reuses one parser.
- On a missing `usage` block in the response, `runner::approx_tokens` produces a conservative estimate (4 chars/token) for reconciliation + logs a warn. `services::llm::usage_tokens` accepts both OpenAI (`prompt_tokens`/`completion_tokens`) and Responses (`input_tokens`/`output_tokens`) naming so the runner stays provider-agnostic.

## Upstream throttling is absorbed in the provider, not the runner

**Why.** One run fires many chat-completions calls back-to-back, so a per-request cooldown on the configured gateway aborts the whole run mid-way — the user sees "Run stopped before making changes" with no upstream error worth showing. Free tiers of OpenAI-compatible routers enforce exactly that (LiteRouter: ~7s between messages), and they do not all use `429` — LiteRouter answers `403` with `{"error":"[LiteRouter] Rate limit exceeded for your tier …"}`.

**How to apply.**
- `OpenAiCompatProvider::send_with_retry` wraps both `complete` and `stream`: up to `MAX_ATTEMPTS` sends, honouring `Retry-After` when present and otherwise backing off `8s → 16s → …` capped at 60s.
- Retry classification is `is_retryable(status, body)` — `429` and `5xx` by status, plus a body sniff for "rate limit" / "too many requests" so non-standard statuses still retry. Auth failures (`401`) must stay non-retryable.
- The runner has no retry logic of its own; keep throttling concerns in the provider adapter.

## Server-side web_search is per-agent opt-in

**Why.** OpenAI/xAI `web_search` on `/v1/responses` is real-time, returns `citations: [url]`, and costs per search. Planner can use it only when MCP/catalog grounding cannot answer a needed public datasheet/MPN fact. Editor agents emit typed `propose_*` ops only — turning search on for them would burn budget for no benefit.

**How to apply.**
- `Agent.web_search_enabled: bool` — set true on planner constructors, false on editor constructors.
- `services::runner::call_llm_streamed` reads the field per turn and attaches `LlmRequest::with_web_search(WebSearchOpts::default())` when true.
- Domain controls are provider-specific: OpenAI uses `filters.allowed_domains` / `filters.blocked_domains` (up to 100); xAI uses `filters.allowed_domains` / `filters.excluded_domains` (up to 5).
- Citations flow through `RunEvent::Citation { agent, url }`; the product chat hides source URLs from the visible transcript.
- Greenfield part materialisation from search citations: planned hook into `submit_design_plan` (parts store `find_or_create`), tracked as task #66/#69 — see [[project-tokito-mcp-future]] for the catalog-story pivot.

## Catalog grounding lives in [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog), not `src/services/`

**Why.** The workspace dep arrow is `tokito-native → tokito` (root); the lib can't reach back into `native/src/symbol_catalog/`. The shared crate also owns hosted-symbol conversion into the canonical canvas symbol model.

**How to apply.**
- All catalog code lives in the **`tokito-catalog` git dependency** ([repo](https://github.com/TokitoAI/tokito-catalog)).
- `AppState.catalog: Arc<dyn CatalogGrounding>` is the single surface. Product runtime constructs `McpClient` (`POST /mcp`) only; `NullCatalog` is test/no-network harness support. `RestClient`, `AutoBackend`, and `LocalCatalog` are removed from `tokito-catalog`; do not reintroduce local SQLite or REST fallback paths. See [docs/MCP_CLIENT.md](../docs/MCP_CLIENT.md).
- Hosted `search_symbols` is metadata-only. It returns `lib:name` candidates and pin counts, not pin names. Planner code must call `get_symbol` on the selected exact `lib:name` before emitting NETS; use the returned `usable_pin_names` verbatim (blank-name passives use pin numbers like `1` / `2`). `McpClient` retries server-rejected punctuation-heavy FTS queries with spacing (`USB-C` -> `USB C`) before surfacing a catalog error. JSON-RPC calls also retry once on transient 5xx/connection errors.
- **De-bundle (epic #149):** the desktop no longer reads or embeds the 26 MB `symbols.sqlite` for rendering/search. The Place panel + canvas source symbols through `tokito_catalog::RemoteSymbolStore` — an **ephemeral, bounded in-memory LRU** caching the full resolved geometry (graphics + pins), cleared on shutdown (no seed, no disk). Non-blocking `get()` returns a placeholder on miss, kicks off a background fetch, and nudges repaint when geometry lands; search runs on submit only.
- `native/src/symbol_catalog/` is a thin re-export shim around `tokito_catalog::convert_symbol`.

## UI primitives live in `tokito_ui` (separate repo)

**Why.** AGENTS.md review-blocking rule — the shared design system is the single source of truth for primitives. See [memory/ui-design-language.md](ui-design-language.md).

**How to apply.**
- Suggestion cards render via `tokito_ui::components::suggestion_card`. Per-op + bulk accept/reject; `SuggestionCardState::all_selected(n_ops)`.
- New UI primitives need an upstream PR + `cargo update -p tokito_ui` before consumption.
- Chat suggestions render through `tokito_ui::components::suggestion_card` as the single apply surface.

## EDA-specific precedent is openly absent

**Why.** Two adversarial research passes failed to verify primary sources on Flux.ai Copilot / JITX / Quilter / KiCad-AI / Hardian's conversational vocabulary. The V2 design is openly extrapolated from LSP + ProseMirror + jscodeshift + Figma + Copilot.

**How to apply.**
- Don't claim "industry standard" for the chat-side design without qualifying as "extrapolated from general structured-document editors".
- If a primary source on Flux.ai's op vocabulary surfaces (founder talk, paper, open trial), revisit the typed-op enum.
