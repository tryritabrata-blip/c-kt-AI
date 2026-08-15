# AI roadmap — what's NOT shipped

V2 harness shipped under epic [#68](https://github.com/TokitoAI/tokito/issues/68). This doc is the punch list of work the V2 design deliberately deferred — each item becomes its own epic when prioritised. The board (https://github.com/orgs/TokitoAI/projects/1) is the authoritative tracker; this is the AI-side narrative.

Architecture overview: [docs/AI_HARNESS.md](AI_HARNESS.md).

---

## A. Durable session persistence

**Scope.** Replace the in-memory `ChatState` with a DB-backed store. New `chat_threads` table, JSONB `messages` blob (or normalised), per-design + global Workshop, resume after crash, replay-an-approved-batch flow.

**Why deferred.** V2 renders typed `ChatEntry` events from the Runner without needing persistence. Crash-resume + history-across-sessions wants real UX design before the DB schema lands.

**Shape.** 1 migration, 1 store module, 1 service, sidebar gains real titles. Couple of weeks once started.

---

## B. Canvas ghost preview

**Scope.** While a `SchematicEditBatch` card is staged, the canvas renders proposed additions as dashed/ghost glyphs, removals as strikethrough, new nets as highlighted ghost wires.

**Why deferred.** Two research passes failed to surface a verified dominant pattern for canvas-overlay ghost previews. V1 ships **highlight-affected-elements on hover** instead — cheaper, reuses the existing selection style.

**Shape.** New `native/src/editor/preview.rs` (proposed-symbol renderer), suppression of real geometry for removed instances, ghost-wire renderer for new nets. 1–2 weeks. Spawn only if user feedback says "I want to see the change on the canvas".

---

## C. Auto-retry on staleness (LSP `retryOnContentModified`) — shipped

**Scope.** When a batch is rejected as stale, the Runner auto-re-runs the agent's last turn against the new state instead of bouncing the user with "re-ask".

**Status.** Shipped — `agent.retry_on_content_modified` (default **on**), `retry_on_content_modified_max`, and `native/src/app/mod.rs::handle_stale_chat_suggestion` wire the retry loop. Disable in settings to fall back to reject + re-ask.

**Shape.** Small. A setting, a retry-counter to avoid loops, an Idle/Retrying state on the suggestion card.

---

## D. MCP Resource attachment to model context — shipped

**Scope.** When the agent runs, the host attaches high-`priority` MCP Resources (e.g. symbols for parts on the design's BOM) to the system message as grounding, gated by `[mcp] context_attachment_priority_min` and `[mcp] max_context_tokens`.

**Status.** Shipped — `services::runner::attach_mcp_resources` discovers, fetches, and injects annotated Resources into the planner/editor system prompt each turn.

**Shape.** Small — runner function that picks Resources by priority + token cap and emits them as a system-message addendum.

---

## E. Parallel sub-agents (agents-as-tools)

**Scope.** A planner agent that invokes multiple sub-agents in parallel (concurrent DRC + BOM + research cross-check on one turn) and synthesises their results.

**Why deferred.** Single-destination handoff is the dominant production pattern. No surface in V1 needs parallel sub-agents. Forward-compatible — when needed, add as the "agents-as-tools" pattern, not as topology in `Agent`.

**Shape.** Per-use-case. Likely a roadmap item, not a near-term follow-up.

---

## F. PCB layout AI

**Scope.** Chat-driven and background-agent placement / routing / copper / planes on the PCB side. Aligns with board roadmap #17 (PCB layout) and #19 (background agents for routing).

**Why deferred.** PCB layout itself is on the roadmap (not shipped). The Runner + structured-output + suggestion-card scaffolding will transfer cleanly when layout arrives.

**Shape.** Whenever board card #17 starts surfacing real geometry, this gets its own epic that consumes the V2 harness.

---

## G. Cost / lead-time aware suggestions under user policies

**Scope.** Board card #20. The agent considers part cost, lead-time, MOQ, and user-configured policies when proposing BOM lines or part swaps. Surfaced in the suggestion card as policy compliance.

**Why deferred.** Cost, lead-time, and MOQ data should come through the Tokito MCP catalog path, but the policy abstraction doesn't exist yet. V2 ships clean BOM editing; policy compliance is a layer on top.

**Shape.** Own epic. `services::part_policy` module + new `EditProvenance::PolicyMatch { policy_id }` variant + a card field showing policy compliance.

---

## H. Background agents (routing, BOM scrubbing, alternates)

**Scope.** Board card #19. Long-running background agents that periodically check for better part choices, routing improvements, or stale assumptions, surfacing proposals when they find something.

**Why deferred.** Roadmap horizon. A background agent is just `Runner::run` on a timer with a different `Agent` config — no new primitives needed.

**Shape.** Own epic. Interesting work is the scheduling + de-duping + the UX for surfacing pending proposals when the user opens the app, not the agent loop itself.

---

## I. Hosting a Tokito MCP server for external clients

**Scope.** A Tokito-hosted MCP server that exposes the user's local design to external AI clients (Claude Desktop, Cursor) — inverse of tokito-mcp catalog grounding.

**Why deferred.** "Local-first" implies user designs don't leave the machine without consent. Privacy + auth questions are bigger than the V2 epic.

**Shape.** Separate product decision before a technical one. Likely a roadmap item.

---

## J. Conversational reference resolution for non-named entities

**Scope.** The chat agent resolves "that net I added last", "the resistor near U3", "the 100 nF" through reasoning over recent state. Today it resolves `@U3` (explicit) and `get_selection` (canvas) only.

**Why deferred.** Both verified dominant patterns (Figma First Draft, Copilot Chat) cover selection + explicit reference. Spatial reasoning over the canvas is a much harder problem and is not load-bearing.

**Shape.** Probably falls out naturally as the model context includes more canvas state. Not a discrete slice.

---

## K. Provider-specific structured-output fidelity matrix

**Scope.** A per-provider compatibility test that exercises every typed-op variant against every provider's structured-output mechanism. Documented failure modes per provider.

**Why deferred.** Exhaustive matrix is a follow-up once we have real failure data. V2 ships happy-path fidelity testing for `BuildPlan` only.

**Shape.** A `tests/structured_output_matrix/` directory + a CI job on a separate cadence (this burns provider credits). Probably costs more in API spend than dev time.

---

## L. The EDA precedent gap

**Scope.** Not deferred work — an **outstanding research debt**.

Two adversarial verification passes failed to surface verifiable primary evidence on Flux.ai Copilot / JITX / Quilter / KiCad-AI / Hardian's conversational vocabulary. The V2 design is openly extrapolated from LSP + ProseMirror + jscodeshift + Figma + Copilot.

**What to do.** Trial Flux.ai's product before any large reshape of the typed-op enum. If their conversational vocabulary is meaningfully different from the LSP-shaped extrapolation, revisit.

This is the largest single risk to V2's design correctness.

---

## M. AI threat model + hardening

**Scope.** Promote the per-doc §Security stubs to a real threat model + concrete mitigations:

- Tool-name allowlists per MCP server.
- Resource-body sanitisation + content-security policy.
- Diff-summary integrity (the user's last line of defense before Apply).
- Per-tool capability scopes.
- Data-flow audit UI — show which proprietary IP gets sent to which remote provider on each chat turn.
- Indirect prompt-injection envelope hardening beyond `<untrusted>`.
- Optional: "redacted draft" mode where the editor agent sees scrubbed schematic IDs.

**Why deferred.** V1 minimums are honest and in code (TLS verification, namespaced MCP tool names, `<untrusted>` envelopes, OS-keychain bearer tokens, default `mcp_url` hardcoded). Full hardening sweep is its own focused effort once we have real threat-model data.

**Shape.** Own epic. 1–2 weeks for the V1.5 mitigations + ongoing as we learn from real usage.

---

## How to graduate an item

When one moves from "deferred" to "in flight":

1. Open a new epic on the board (`scripts/board.sh new "<title>" --type epic --owner <Joel|Afnan>`).
2. Replace the entry here with a one-liner pointing at the new epic number, or remove if fully covered.
3. Add a memory rule in `memory/` if the new epic introduces durable facts.
