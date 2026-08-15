# Runner

Single agent-loop entrypoint for the studio Chat surface. Lives in `src/services/runner.rs`. Architecture map: [docs/AI_HARNESS.md](AI_HARNESS.md).

## Public API

```rust
pub async fn run(
    state: &AppState,
    auth: AuthUser,
    agent: &Agent,
    input: RunInput,
) -> AppResult<mpsc::Receiver<RunEvent>>;
```

`Runner::run` spawns a tokio task that drives the loop and returns a receiver. The Chat surface drains events live. `RunEvent::Done` always fires last.

## Types

| Type | Role |
|---|---|
| `Agent` | Declarative config: `name`, `system_prompt`, `tools: Vec<ToolDef>`, `handoffs`, `output_schema`, `model_override`, `temperature`, `max_iterations`. |
| `HandoffTarget { agent, trigger_tool_name, trigger_description }` | Sub-agent the model can transfer to via a tool call named `transfer_to_<name>`. |
| `ToolDef { name, description, input_schema, kind }` | One tool. `ToolKind::Function` (in-process handler) or `ToolKind::Mcp { server_id, upstream_name }` (routed via `AppState.catalog.tools_call`). |
| `ToolFn` | Trait. Implementors take `&ToolCtx` + `Value` args and return `AppResult<Value>`. |
| `ToolCtx<'a>` | `state`, `auth`, `design_id`, `references`, `selection` — what tools need to resolve. |
| `RunInput` | `messages`, `design_id`, `references`, `selection`, `budget: ToolBudget`, `cancel: Arc<AtomicBool>`, `preferred_model`. |
| `ToolBudget` | `max_iterations`, `max_llm_tokens`, `max_scrapes`, `max_catalog_reads`, `max_wall_clock_ms`, `max_mcp_context_tokens`. Iteration / wall-clock are checked at iteration top. `max_llm_tokens <= 0` means no product-side token ceiling; positive values remain a test/server harness cap. Per-tool caps surface as fixable tool errors (loop continues). |
| `RunEvent` | `AssistantTextDelta` / `AssistantTextDone` / `ToolCall` / `ToolResult` / `Handoff` / `Suggestion` / `Done` / `Error`. |
| `SuggestionPayload` | `Schematic(SchematicEditBatch)` \| `Bom(BomEditBatch)`. Up to two per run, shared `turn_id`. |

## Loop shape

```
loop {
  1. check cancel + budget at iteration top → emit Done on bust
  2. build LLM request from messages + active agent's tools + handoff triggers
  3. call `services::llm` (streaming when `ProviderCaps::streaming`; emits `AssistantTextDelta`)
  4. for each tool_call in the response:
       handoff trigger?      → emit Handoff; synth tool_result for siblings; swap active agent; restart loop
       commit_batch?         → flush both buffers as ≤ 2 Suggestion events; emit Done
       propose_*?            → validate against projected doc; on ok, virtual-apply + push to buffer
       budget bust?          → emit fixable tool_error; loop continues
       generic ToolDef?      → dispatch via ToolKind; emit ToolResult
  5. no tool_calls            → emit Done
}
```

## Three canonical agents

- **`planner`** (`services::planner_agent::planner_agent`). Strong tier, temp 0.3, max 8 iterations. Reads + research + catalog tools. Handoffs to `schematic_editor` + `bom_editor`.
- **`schematic_editor`** (`services::editor_agent::schematic_editor`). Cheaper tier, temp 0.0, max 12 iterations. `propose_add_instance` / `_remove_instance` / `_move` / `_rotate` / `_connect` / `_disconnect` / `_set_field` / `_swap_part` / `_rename_net` / `_rename_instance` + `commit_batch`.
- **`bom_editor`** (`services::editor_agent::bom_editor`). Same shape. `propose_add_bom_line` / `_remove_bom_line` / `_set_bom_quantity` / `_set_bom_notes` / `_swap_bom_part` + `commit_batch`.

## Key invariants

- **Editor uses `propose_*` tools, not `output_schema`.** ACI validation at the boundary + self-correction beats whole-batch-refusal. Structured outputs are for `llm_plan`-style callers — see [docs/AI_HARNESS.md §Structured outputs](AI_HARNESS.md#structured-outputs-for-plan-emission-callers-only).
- **`commit_batch` ends the run** (not a pause). Runner emits Suggestion(s) + Done and returns. Chat surface holds cards Pending; user's accept/reject starts a fresh `Runner::run`.
- **Handoff is single-destination, sequential**, one-way. Siblings in the same assistant turn get synthetic tool_result entries (`synthesize_sibling_tool_results`) so message-history coherence holds.
- **Projected doc loaded per-run** from `schematic_documents` + `bom_lines`. Validators run against snapshot + virtual-apply of buffered ops — cross-op conflicts caught at the second `propose_*` call.
- **Tool errors are JSON `{ error, fixable }`** built via `tool_error(msg, fixable)`. Fixable → model self-corrects within `max_iterations`; non-fixable → surfaced to user.
- **`push_tool_result` wraps in `<untrusted>` + truncates above 32 KB** (`TOOL_RESULT_CONTENT_CAP`). Tool-result content is attacker-controllable in principle.
- **Cancellation is iteration-boundary** via `RunInput::cancel: Arc<AtomicBool>`. In-flight HTTP completes or times out first.
- **Streaming-token reconcile defends against missing `usage` chunk** via `approx_tokens(content, tool_calls)` (4 chars/token conservative) + `tracing::warn!`. Pre-fix-up code refunded the full reservation — billing leak.

## Provider routing

Model is picked from (in order): `Agent.model_override` → `RunInput.preferred_model` → `state.agent.default_model`.

There is a single transport: the app always talks to the tokito-ai gateway
(OpenAI chat-completions + SSE shaped) through the one OpenAI-compatible client
in `services/llm::build_provider`. The gateway does all upstream provider
translation server-side, so there is no in-app provider selection or wire
adapter matrix anymore. `llm_base_url` only overrides the gateway base URL (so
devs can point at a local gateway); `llm_api_key` overrides the bearer.

The gateway client always streams (`ProviderCaps::streaming = true`) and never
advertises native server-side web search (`ProviderCaps::native_web_search =
false`), so the client-side Firecrawl `web_search` / `scrape_url` tools keep
auto-attaching for opted-in agents (see `src/services/firecrawl.rs`).

## What this replaced

PR #100 deleted the legacy AI surfaces entirely; the Runner is now the only path to the canvas / BOM:

- `services::agent::run` + `/v1/agent/run` — removed.
- `services::schematic_gen::suggest_from_prompt` + `services::design_pipeline::build_design_from_prompt` + `SchematicEditOp::ReplaceSchematic` — removed. Greenfield prompts now go through the editor agent's `submit_design_plan` tool, which deterministically expands a `{parts, nets}` payload into `AddInstance` + `ConnectPins` ops the runner pushes through the same validate-and-buffer pipeline as the granular `propose_*` tools.
- The old Build panel/review UI — Chat is now the single visible AI entry point, and proposal cards render through `tokito_ui::components::suggestion_card`.
