# AI harness — architecture map

The V2 AI harness shipped under epic [#68](https://github.com/TokitoAI/tokito/issues/68). This doc is the entry point — it sketches the shape and points at the per-module references below it. Detail docs are intentionally short: the rationale narrative lives in git history (commits + merged PR descriptions). Deferred work + follow-ups live in [docs/AI_ROADMAP.md](AI_ROADMAP.md).

The app talks to a **single endpoint** — the tokito-ai gateway (OpenAI
chat-completions + SSE shaped, default `https://api.tokito.dev/v1`) — through
the one OpenAI-compatible client built by `src/services/llm/build_provider`.
The gateway does all upstream provider translation server-side, so there is no
bring-your-own-provider selection, per-provider key, or in-app wire-adapter
matrix. Auth is the Tokito Cloud JWT when signed in, or unauthenticated when
signed out (the gateway does not require auth yet). `llm_base_url` /
`TOKITO_LLM_BASE_URL` overrides the gateway base URL (e.g. a local gateway);
`llm_api_key` / `TOKITO_LLM_API_KEY` overrides the bearer. Default model
served by the gateway: `claude-opus-5`.

---

## The shape

```
                              Chat composer
                                          │
                                          ▼
                       ┌─────────── services::runner ───────────┐
                       │   Runner::run → mpsc::Receiver<RunEvent>│
                       │   • iteration / token / wall-clock cap  │
                       │   • AtomicBool cancellation             │
                       │   • provider SSE streaming (when supported) │
                       │   • per-tool budget (catalog / MCP)     │
                       │   • <untrusted> envelope on tool data   │
                       └────────┬───────────────────┬────────────┘
                                │ handoff           │ tool dispatch
                                ▼                   ▼
              services::planner_agent       services::editor_agent
              (free text + reads +          schematic_editor / bom_editor
               catalog tools)               (propose_* + commit_batch)
                                │                   │
                                ▼                   ▼
               services::structured_out       services::{schematic,bom}_validate
               (per-provider JSON schema      (projected-doc validators —
                for plan-emission callers)    catches cross-op conflicts)
                                │                   │
                                ▼                   ▼
                        services::llm        SchematicEditBatch / BomEditBatch
                        (provider-specific   emitted as RunEvent::Suggestion
                         metered + streamed)
                                                    │
                                                    ▼
                                       tokito_ui::components::suggestion_card
                                       (per-op + bulk accept/reject in Chat)

           ┌─── tokito-catalog ───┐
AppState ──│  CatalogGrounding    │  Arc<dyn CatalogGrounding>
.catalog   │  ├─ McpClient        │  (streamable-HTTP MCP)
           │  └─ NullCatalog      │  (tests / no-network harnesses)
           └──────────────────────┘
```

## Per-module reference

| Module | Purpose | Detail doc |
|---|---|---|
| `src/services/runner.rs` | Single agent-loop entrypoint; `Runner::run` → `mpsc::Receiver<RunEvent>`. Owns iteration / budget / cancellation / dispatch / SSE streaming. | [docs/RUNNER.md](RUNNER.md) |
| `src/services/editor_agent.rs` | `schematic_editor` + `bom_editor` `Agent` configs. `propose_*` tools + `commit_batch`. Validators run at the Runner's dispatch boundary against a projected doc. | [docs/CHAT_SCHEMATIC_CONTROL.md](CHAT_SCHEMATIC_CONTROL.md) + [docs/CHAT_BOM_CONTROL.md](CHAT_BOM_CONTROL.md) |
| `src/services/planner_agent.rs` | `planner` `Agent` config. Free-text + read tools (`get_schematic_summary`, `get_selection`, `search_parts`, `search_symbols`, …) + handoffs to the editors. | [docs/RUNNER.md](RUNNER.md) |
| `src/services/structured_out.rs` | OpenAI `response_format: json_schema` helper reserved for plan-emission callers. Editor agents use `propose_*` tools instead — strictly better at the boundary. | [docs/AI_HARNESS.md §Structured Outputs](#structured-outputs) |
| `src/services/llm/` | The gateway client. `build_provider` returns the single OpenAI-compatible client (`openai_compat.rs`) pointed at the tokito-ai gateway base URL. The gateway handles all upstream provider translation server-side. | — |
| `src/services/{schematic,bom}_validate.rs` | Per-op validators that take a projected doc. Catches cross-op conflicts at the second `propose_*` call. | — |
| `src/models/edit_ops.rs` | `SchematicEditOp` / `BomEditOp` enums + `SchematicEditBatch` / `BomEditBatch` envelopes. `DocRevision = [u8; 16]` for snapshot identity. | [docs/CHAT_SCHEMATIC_CONTROL.md](CHAT_SCHEMATIC_CONTROL.md) |
| [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog) | Hosted MCP catalog client + `CatalogGrounding` trait + hosted-symbol conversion into the canonical canvas symbol model. | [docs/MCP_CLIENT.md](MCP_CLIENT.md) |
| `native/src/app/studio/chat/` | Chat surface: composer with `@`-mention parser, typed `ChatEntry` transcript, runner driver, suggestion-card rendering. | [docs/CHAT_SCHEMATIC_CONTROL.md](CHAT_SCHEMATIC_CONTROL.md) |

## Cross-cutting rules

These bind every module above. Memory: [memory/ai-harness.md](../memory/ai-harness.md) is the AI-session-loaded version of the same rules.

- **"AI proposes, you approve" is enforced at the type system.** No agent tool writes to the DB directly — every mutation goes through a `SchematicEditBatch` / `BomEditBatch` the user reviews via the `suggestion_card` primitive.
- **Validators run against a projected doc** — snapshot + virtual-apply of buffered ops. Cross-op conflicts (e.g. two `AddInstance` with the same `ref_des`) caught at the second `propose_*` call, not at apply time.
- **`<untrusted>...</untrusted>` envelopes wrap every externally-sourced string** that reaches the model — tool results, user references, selection blocks. The editor's system prompt treats envelope contents as data, not instructions.
- **Tool-result content capped at 32 KB** with a `…[truncated]` marker. Attacker-controllable responses such as MCP `resources/read` can't balloon context cost or request-body memory.
- **`part_offer_query` is contract-filtered before provider dispatch.** Only its published procurement-hint fields survive; strings and arrays are individually bounded, the serialized result is capped at 8 KB, and the sanitized JSON is re-wrapped with the shared `<untrusted>` convention.
- **Native web search is provider-shaped.** OpenAI Responses uses `filters.allowed_domains` / `filters.blocked_domains` (up to 100); xAI Responses uses `filters.allowed_domains` / `filters.excluded_domains` (up to 5). Both official Responses adapters stream; OpenAI-compatible proxies keep Chat Completions SSE and do not advertise native search.
- **Client-side web research (Firecrawl).** Providers without native search (Azure default included) fall back to function tools: `runner::run` appends `web_search` + `scrape_url` (`src/services/firecrawl.rs`) to agents with `web_search_enabled` when a Firecrawl key is configured (`TOKITO_FIRECRAWL_API_KEY` / `ai.firecrawl_api_key` / keychain). Both count toward `ToolBudget::max_scrapes`; results are `<untrusted>`-wrapped like every tool result. BOM pricing uses the same client via `bom_pricing::firecrawl_research_context` (search restricted to distributor domains via `includeDomains`, top-2 pages scraped, extraction via structured output).
- **Cancellation is iteration-boundary** via `Arc<AtomicBool>`. The in-flight LLM / HTTP call completes (or hits its own timeout) before the loop notices.
- **Sub-agent topology is flat-sequential** — handoffs as tool calls (`transfer_to_<name>`), single-destination, no tree. When the planner hands off, any sibling tool_calls in the same assistant turn get synthetic tool_result entries so message-history coherence holds.

## Structured Outputs

The editor agents use `propose_*` tools, not structured outputs — ACI validation at the boundary + self-correction beats whole-batch-refusal on any validate failure. The structured-output helper remains available for future plan-emission callers and tests, but the chat-to-schematic/BOM path does not use it.

| Provider | Mechanism |
|---|---|
| OpenAI / xAI / Kimi | `response_format: { type: "json_schema", json_schema: { name, schema, strict: true } }` |
| Anthropic | tool-as-output: single tool whose `parameters` is the schema + pinned `tool_choice` |
| Gemini | `_tokito_structured_schema` hint lifted into `generationConfig.responseSchema` |

`enforce_structured_output(provider, body, schema, name)` stamps the request; `extract_structured_response(provider, resp)` parses the response per provider family. On parse failure, it falls back to the defensive `structured_out::extract_llm_json_object` extractor with a `tracing::warn!`.

## What's deferred

Tracked in [docs/AI_ROADMAP.md](AI_ROADMAP.md). Highlights:

- In-flight HTTP cancellation (currently iteration-boundary only)
- Ghost-preview rendering on the canvas (currently highlight-on-hover only)
- Auto-retry on staleness (currently reject + re-ask)
- Persistent chat threads (currently in-memory)
- AI threat model + hardening — full tool-name allowlists, Resource-body sanitisation, capability scopes
- Multimodal input
- Provider-fidelity matrix testing
- EDA-specific precedent gap (Flux.ai / JITX / Quilter / KiCad-AI / Hardian) — design is openly extrapolated from general structured-document editors
