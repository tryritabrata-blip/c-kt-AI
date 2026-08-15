# Schematic Editor Interaction + Geometry Rewrite

**Epic:** [TokitoAI/tokito#293](https://github.com/TokitoAI/tokito/issues/293)
**Status:** Design settled (Joel, decision gateway). Pre-release — no backward-compat constraints.
**Scope:** Rewrite the interaction + geometry layer. `tokito-schematic-core` becomes the SOLE geometry authority. Rendering stays read-only behind a projection boundary.

This document is the contract every child PR is checked against. §2 (invariants) and §7 (phases + gates) are normative; a PR that violates §2 or skips its gate does not merge.

---

## 1. Problem + evidence

The native schematic editor keeps the canonical schematic in `tokito-schematic-core`, but the **interaction + geometry layer** (`native/src/editor/state.rs`, 6394 lines, plus `wire_push.rs`, `wire_snap.rs`, `wire_reroute.rs`, `layout_cleanup.rs`) still owns wire geometry during and after gestures. That layer has been patched eleven times between **June 24 and July 15** and has never converged.

### The convergent failure pattern

Every attempt reached for a **global pass over all wires** — `materialize-topology`, `sanitize`, MST-prune, cycle-prune — to "clean up" geometry after a gesture. Each global pass was correct for the case that motivated it and wrong for the next one, so each grew an exception, then an exception-on-exception. The terminal form is `repair_routes_after_symbol_drag` (`state.rs:3857`), a **ten-step ordered repair pipeline**: wipe hop pin stubs → orphan-cull rubber-band debris → push with snapshot `net_id` → net-aware pin re-attach → broken-peer repair → restore untouched neighbors → sanitize → force-rebuild → `break_through_body_and_restore_peers` (`state.rs:3907`) → final force-rebuild. The order is load-bearing and undocumented outside the code; every new bug perturbs it.

The regression that named the disease is **[#269](https://github.com/TokitoAI/tokito/issues/269)** (commit `7945387`): during a symbol drag, rubber-band L-bends momentarily form a right-angle path that *looks* like a cycle; a mid-gesture pruner "sees" the false cycle and deletes the real chain. The fix was another exception in the ordering. Separately, the core's own point-to-point router shipped **July 10** and was never called from a single site — the strangler died from coexistence, and the 723-line `wire_reroute.rs` it was meant to replace still compiles today.

> The full eleven-attempt table (dates, symptom, patch, regression introduced) lives in the recon post-mortem [Report A]. It is not reproduced here because the *pattern* — not any individual patch — is the finding.

### Why patching cannot converge

The layer decides **topology from geometry**: it infers what is connected by looking at where copper currently overlaps, mid-gesture, while that copper is a transient rubber-band preview. Overlap during a drag is noise. Any global cleanup that trusts it will destroy real structure to satisfy transient structure, and no amount of ordering fixes a wrong input signal. The rewrite removes the signal: **connectivity comes only from anchors + `ConnectivitySnapshot`; geometry never votes.**

---

## 2. Non-negotiable invariants

Stated as MUST / NEVER so any PR is checkable against them. Sourced from the post-mortem's hard lessons [Report A].

1. **MUST delete the legacy counterpart in the same PR that replaces it.** No "ship the new path, wire it up later." The July strangler died because the core router shipped with zero call sites while the old path kept compiling. Every phase in §7 names the files it deletes; the phase is not done until they are gone.
2. **NEVER run sanitize / prune / MST / materialize-topology mid-gesture.** During a drag there is *no* topology mutation at all — only a preview projection. Global cleanup, if it exists, runs exactly once, at commit, inside core. (This is the direct fix for #269.)
3. **NEVER wipe wires by `net_id` wholesale.** `retain(net_id != x)` is banned. Any removal is **pin-anchor-scoped**: it touches only edges incident to the specific moved pin anchors, never a whole net.
4. **Geometry MUST NEVER decide topology.** Connectivity is derived only from stable anchors and `ConnectivitySnapshot`. Overlap-inference, "near-miss" snapping, and "discover route ownership from current overlap" are all banned.
5. **MUST write the canonical repro as a fixture BEFORE the engine code that satisfies it.** The canonical repro is *three parallel resistors → rotate / shuffle / drag one into series* (§6). Fixture-first, red-then-green.
6. **NEVER ship a screenshot-driven same-day patch.** The failure cadence was "see a broken screenshot, patch the ordering, ship." Every change is gated by a named fixture (§6), not by a visual.
7. **The preview path MUST NOT call `CommandStack::execute`.** `execute` clones the whole document per call (`commands.rs:203`, `CommittedTransaction` holds `before`+`after`). Preview must use a cheap `&doc`-borrowing projection, never the command engine.
8. **Connectivity is not always drawn.** AI-generated nets may connect **by name** with no drawn copper (`state.rs` local-label cross-link note near `:2712`). The new layer must not assume every connection has a wire.

---

## 3. Target architecture

### Layers

```
┌──────────────────────────────────────────────────────────────────┐
│ native gesture layer  (per-tool GestureController)                 │
│   • owns pointer state, snap, hit-test, selection                  │
│   • emits core preview calls during a gesture (no mutation)        │
│   • emits ONE core Command::Batch at release (the only mutation)   │
└───────────────┬──────────────────────────────────┬────────────────┘
                │ preview (borrow &doc)             │ commit (Command)
                ▼                                    ▼
┌──────────────────────────────────────────────────────────────────┐
│ tokito-schematic-core   — SOLE geometry authority                  │
│   preview_move(&doc,…) → PreviewState   (cheap, no clone)          │
│   CommandStack::execute(Command::Batch) (validates, undo/redo)     │
│   router route() + simplify + infer_junctions + reroute_net        │
│   ConnectivitySnapshot::build(&doc)     (whole-doc BFS, read-only) │
└───────────────┬──────────────────────────────────────────────────┘
                │ projection (read-only)
                ▼
┌──────────────────────────────────────────────────────────────────┐
│ render / projection boundary                                       │
│   render.rs · tool_icons.rs · symbols_draw.rs  (VERIFIED read-only)│
│   consume canonical geometry + PreviewState; never mutate either   │
└──────────────────────────────────────────────────────────────────┘
```

The projection boundary is a hard rule: rendering reads `CoreDocument` geometry and, during a gesture, overlays `PreviewState`. It writes nothing. `render.rs`, `tool_icons.rs`, and `symbols_draw.rs` were audited read-only [Report C] and stay that way.

### Preview-vs-commit lifecycle (every gesture class)

```
pointer-down ─► GestureController starts, snapshots the anchor set it will touch
   (pin anchors, junctions, labels, power terminals on the affected symbols)
pointer-move ─► core preview_move / preview_route → PreviewState
   • cheap orthogonality maintenance (rubber-band, KiCad-style)
   • ZERO topology mutation; render overlays PreviewState
pointer-up   ─► core computes FINAL geometry once:
   route() (per affected multi-pin net via reroute_net)
   → simplify_wire_paths → infer_junctions
   ─► packaged as ONE Command::Batch → CommandStack::execute
   ─► ConnectivitySnapshot::build(&doc) as read-only derived state
   ─► re-project canonical geometry; preserve selection
```

The **settle-jump** (preview rubber-band ≠ final routed path) is accepted and intentional (see §8 risk). Preview optimizes for cheapness and legibility during motion; commit optimizes for canonical correctness. They are allowed to differ.

### Data flow per gesture class

- **Draw wire** — controller collects click-to-click points with pin-exit standoff; preview shows the in-progress polyline. At finish, core routes/normalizes the path, splits any traversed segment (adding a junction), and commits `PutWirePath` (+ `SplitEdge`/`AddJunction`) in one batch.
- **Drag symbol(s)** — controller snapshots affected pin anchors; `preview_move(&doc, moves, &index)` rubber-bands attached wires. At release, `reroute_net` re-routes each affected multi-pin net over `route()`, `simplify_wire_paths` collapses redundant bends, `infer_junctions` adds T-junctions; one `Command::Batch` (`MoveSymbols` + wire puts + junctions). Co-selected multi-drag is a single batched `MoveSymbols`, never per-symbol moves (avoids bend-rebend degradation).
- **Rotate / mirror** — same as drag: preview transforms pins + rubber-bands; commit is `RotateSymbol`/`MirrorSymbol` + reroute + junctions in one batch.
- **Segment nudge** — dragging a wire edge previews via `PreviewState.routes`; commit is `MoveWireEdge` (new command) + local simplify, pin-anchor-scoped, no net-wide touch.
- **Annotation ops** (labels, power, junctions, no-connects, cut/copy/paste) — operate as explicit commands on typed items; never geometry-inferred. Clipboard carries the full typed set (§7 P3).

`ConnectivitySnapshot` sits **after** commit as immutable derived state, never mid-gesture. It feeds ERC and net naming; it never feeds a mutation.

---

## 4. Core API additions

All in `tokito-schematic-core` (currently `v0.1.0`, git-tagged). Each addition lists semantics + its test obligation. Existing pieces we build on, unchanged: `route(RouteRequest, &SpatialIndex) -> Result<Vec<Point>, RouteError>` (`routing.rs:220`, stateless, already returns `normalize`d points), `CommandStack::execute` (`commands.rs:203`, full-doc clone — keep off the hot path), `ConnectivitySnapshot::build(&doc)` (`connectivity.rs:79`, whole-doc BFS), `PreviewState { symbol_positions, routes }` (`commands.rs:271`, bare projection).

**Known gaps this closes** [Report B]: core cannot derive its own obstacles (no body rects in the model); `transform_symbol` (`commands.rs:421`) only *adds* bends and never merges, so geometry degrades over repeated moves; there is no batched multi-move, no segment-edit command, no junction inference, no post-mutation simplify, no multi-pin net orchestration.

1. **Symbol body rects in the model.** Add body-rectangle geometry to the symbol instance so core can build its own obstacle set. *Test:* a placed symbol yields body-rect obstacles that `route()` avoids without native supplying them.
2. **`preview_move(&doc, moves: &[(SymbolId, Point)], index: &SpatialIndex) -> PreviewState`.** Cheap, borrowing, no clone, no validation, no mutation. Rubber-bands attached wire endpoints and maintains orthogonality for the preview only. *Test:* returns a `PreviewState` for a 30-symbol sheet in the preview envelope (§8) and never mutates `doc`.
3. **`Command::MoveSymbols(Vec<(SymbolId, Point)>)`** (batched multi-move). Replaces N separate `MoveSymbol`s so a co-selected drag transforms once. Fixes bend-rebend from sequential single moves. *Test:* moving three co-selected symbols in one batch yields identical geometry to moving them together by hand; repeated batches do not accumulate bends.
4. **`Command::MoveWireEdge { sheet, path, edge, to }`** — segment nudge. Moves one edge, pin-anchor-scoped, without touching the rest of the net. *Test:* nudging a middle segment preserves both endpoints' anchors and the net's other edges.
5. **`infer_junctions(&doc, sheet) -> Vec<Command>`.** Emits `AddJunction` only where a wire endpoint lands on another wire's interior (T). Pure `+` crossings get none. *Test:* T yields exactly one junction; `+` crossing yields zero (matches existing, already-correct junction spec [Report C]).
6. **`simplify_wire_paths(&doc, sheet) -> Vec<Command>`** — post-mutation pass reusing `routing.rs`'s private `normalize()` (promote/expose as needed). Collapses colinear/redundant bends after a commit. Runs **only at commit**, never mid-gesture. *Test:* a path with a redundant dogleg simplifies; a legitimate corner survives.
7. **`reroute_net(&doc, net: NetId) -> Vec<Command>`** — multi-pin orchestration over the stateless `route()`. Routes a net's pins as pairwise MST hops (never a median trunk through bodies). *Test:* the parallel→series canonical fixture (§6) rebuilds without a body-crossing trunk.
8. **`affected_wire_paths(&doc, symbol: SymbolId) -> Vec<WirePathId>`** — the exact set a symbol move touches, so reroute/simplify stay scoped. *Test:* returns only paths anchored to the symbol's pins.
9. **Perf fixes:** skip the expanded-index rebuild when `clearance == 0`; incremental `SpatialIndex` sync per moved symbol (insert/remove that symbol's rect, not a full rebuild). *Test:* per-symbol move does O(1) index ops; a clearance-0 route does no expanded-index work.

`route()` runs in tens-to-hundreds of µs at 30-symbol scale, so commit-time routing is trivially affordable; the constraint is entirely on the **preview** path (item 2), which must avoid `execute`'s clone (invariant §2.7).

---

## 5. Native layer

### What replaces `state.rs`'s mutation soup

Today `state.rs` (6394 lines) owns wire geometry, the repair pipeline, snapping, and clipboard. It is replaced by **thin per-tool `GestureController`s**. A `GestureController`:

- owns transient pointer/selection/snap state only;
- during a gesture, calls core `preview_*` and stores the returned `PreviewState`;
- at release, assembles one `Command::Batch` and calls `CommandStack::execute` **once**;
- never mutates wire geometry itself and never runs a global cleanup.

Render feeds from the projection (canonical geometry + active `PreviewState`). `core_runtime::EditorCore` (`core_runtime.rs`) remains the owner of the core document and the commit/undo/re-project cycle; the controllers are stateless-ish drivers in front of it. The KiCad-style tools/gestures/selection/snap/junction/undo behavior inventory [Report C] is the UX spec and is **kept as-is** — only its *implementation* moves behind core.

### What gets deleted, at which phase

| File / code | Lines | Deleted in |
|---|---|---|
| `repair_routes_after_symbol_drag` + `break_through_body_and_restore_peers` pipeline (`state.rs:3857`+) | ~300 | P1 |
| `wire_push.rs` | 64 | P1 |
| `wire_reroute.rs` (incl. `reroute_pin_connected_chains`) | 723 | P1 |
| `layout_cleanup.rs` move-repair paths | (of 544) | P1 |
| `wire_snap.rs` legacy snap paths | 350 | P2 |
| clipboard soup (`copy_selection`/`paste_clipboard`, `state.rs:1333`) | ~95 | P3 |

Each deletion happens **in the same PR** as its replacement (invariant §2.1).

---

## 6. Fixture strategy

**The canonical repro is fixture #1, written before any engine code (invariant §2.5):** three parallel resistors, then rotate / shuffle / drag one into series with the next. It asserts: no body-crossing trunk, correct final junction set, stable net identity across the transform, and idempotent repeated drags.

### The 13 kept true-spec fixtures [Report C]

`stable_symbol_identity...`, `wire_chain_cancel...`, `dense_symbol_drag...`, `t_connection...`, `rotate_and_mirror...`, `partial_delete...`, `endpoint_and_bend_drags...`, `undo_redo_restores...`, `non_empty_document_json...`, `pin_to_pin_wires_do_not_auto_chain...`, `pin_to_pin_route_commit...`, `human_and_ai_batches...`, and the `no-dangling-endpoints` class. These encode real UX contracts and port forward unchanged.

### The 6–8 canonical property tests

The 13 drag-repro fixtures collapse into these property tests (name → assertion):

1. **`prop_parallel_to_series_reroute`** — the canonical repro; drag any of N parallel two-pin parts into series ⇒ correct junctions, no body-crossing trunk, stable net ids.
2. **`prop_drag_is_idempotent`** — dragging a symbol out and back to its origin yields byte-identical geometry (kills `transform_symbol` bend accumulation).
3. **`prop_preview_never_mutates`** — for any move sequence, `preview_move` leaves `doc` bit-identical (enforces §2.2 / §2.7).
4. **`prop_commit_equals_replayed_batch`** — the committed geometry equals re-executing the emitted `Command::Batch` on a fresh doc (commit is pure, order-free).
5. **`prop_no_wholesale_net_wipe`** — moving one pin of an N-pin net leaves every non-incident edge of that net untouched (enforces §2.3).
6. **`prop_topology_independent_of_overlap`** — two layouts with identical anchors but different transient overlap produce the same `ConnectivitySnapshot` (enforces §2.4).
7. **`prop_multidrag_equals_single`** — co-selected multi-drag ≡ the same symbols moved individually to the same spots, with no extra bends (enforces `MoveSymbols`).
8. **`prop_junction_T_not_plus`** — T-landing yields one junction, `+` crossing yields none (locks the already-correct rule).

### Non-goals made structurally impossible [Report C]

Four legacy fixtures encoded pipeline-ordering bugs, not spec: `agent_live_r1_drag_dumps_wire_state`, `merged_signal_nets_before_r1_drag...`, `second_force_rebuild...`, and the `through_wire` / `sw_r_only_loop` pair. They are **deleted**, and documented here as non-goals: they described states only reachable through mid-gesture global cleanup, which the new architecture cannot produce. `prop_topology_independent_of_overlap` and `prop_preview_never_mutates` make them unrepresentable.

---

## 7. Phases + acceptance gates

Each phase is a child issue of #293. Each phase **deletes its legacy counterpart in-PR** (§2.1) and is gated by named fixtures (§2.6). P4/P5 are trailing and MUST NOT block the P1 topology fix.

| Phase | Deliverable | Deletes | Acceptance gate |
|---|---|---|---|
| **P0** | Core geometry engine: body rects, `preview_move`, `MoveSymbols`, `MoveWireEdge`, `infer_junctions`, `simplify_wire_paths`, `reroute_net`, `affected_wire_paths`, perf fixes (§4) | — | Canonical fixture + all 8 property tests green **in core**; preview path proven clone-free |
| **P1** | Symbol move / rotate / mirror / multi-drag on the engine; `GestureController` for transforms | repair pipeline (`state.rs:3857`+), `wire_push.rs`, `wire_reroute.rs`, `layout_cleanup.rs` move-repair | Canonical repro + `dense_symbol_drag`, `rotate_and_mirror`, `endpoint_and_bend_drags`, `undo_redo_restores`, `stable_symbol_identity` green in the app; #269 repro cannot recur |
| **P2** | Wire tool + segment editing on the engine | `wire_snap.rs` legacy paths | `t_connection`, `pin_to_pin_*`, `wire_chain_cancel`, `no-dangling-endpoints` green |
| **P3** | Clipboard rewrite (full typed copy/paste: labels, power, junctions, no-connects, annotations) + ERC-navigate framing fix | clipboard soup (`state.rs:1333`) | copy/paste round-trips every annotation type; ERC-navigate frames the offending item correctly |
| **P4** *(trailing)* | Real hierarchical sheets: sheet symbols + typed ports replacing the fake name-prefix ports | fake-prefix port paths | typed-port fixture; cross-sheet net by port, not by name-prefix |
| **P5** *(trailing)* | Real bus semantics: members, rippers, vectors | — | bus member/ripper/vector fixtures |
| **P6** | Final legacy sweep + memory/docs reconciliation | any residual legacy geometry code | zero legacy geometry files remain; `memory/architecture.md` legacy paragraphs removed |

---

## 8. Risks + mitigations

- **Route settle-jump on release** (preview rubber-band ≠ final routed path). *Accepted by design* (§3). Mitigation: keep preview orthogonality close to the router's bend preference so the jump is small; the settle is instantaneous and canonical. Not a bug.
- **Projection perf** on large sheets. Mitigation: the whole reason `preview_move` borrows and never clones (§2.7); incremental `SpatialIndex` sync (§4.9); `route()` is µs-scale so commit-time work is free. Gate P0 on the 30-symbol preview envelope.
- **Sheet-hierarchy model churn** (P4). Real ports change the model and the adapter. Mitigation: P4 is trailing and isolated; it must not touch P1–P3 topology code. Land the topology fix first; the model change rides behind it.
- **v1.0 timeline.** P0–P3 are the reliability core and target v1.0. **P4 (hierarchical sheets) and P5 (bus semantics) may slip past v1.0 — Joel's call.** They are explicitly sequenced last so v1.0 does not wait on them.

---

## 9. Open questions for the decision gateway

Genuine, unsettled, and blocking a specific phase:

1. **Core versioning cadence.** The rewrite adds ~9 APIs to `tokito-schematic-core`, consumed as a git **tag** (`v0.1.0`). Do we cut a tag per phase (P0 = `v0.2.0`, etc.) so native pins a stable core, or track a moving branch during the rewrite and tag once at P6? Affects how P1–P3 pin their dependency.
2. **`normalize()` exposure.** `simplify_wire_paths` (§4.6) wants `routing.rs`'s private `normalize()`. Promote it to `pub`, or duplicate the logic in a new simplify module? (Prefer promote; confirm no API-stability objection.)
3. **Preview fidelity target.** How close must the rubber-band preview match the final route — "orthogonal and legible" (cheap) or "within one bend of final" (more preview compute)? Sets the acceptance bar for the settle-jump risk (§8) and the P0 preview envelope.
4. **Segment-nudge net semantics.** When a `MoveWireEdge` (§4.4) drags a segment onto a foreign net's copper, is that a *connect* (auto-junction) or a *no-op crossing*? The junction rule says T connects and `+` does not — but a deliberate drag-onto is neither. Needs a UX ruling before P2.
5. **P4 typed-port migration.** Existing designs use fake name-prefix ports. Do we auto-migrate them to typed ports on load, or require an explicit convert step? Affects whether P4 can land without a document-format bump.

---

*Evidence base: Report A (post-mortem of 11 attempts, Jun 24–Jul 15), Report B (core gap analysis), Report C (behavior inventory). Cited inline as [Report A/B/C].*

## Appendix A — the 11 attempts (evidence for §1/§2)

Full forensic detail lives in epic #293's recon; this is the condensed record.

| # | Date | Refs | Strategy | Why it died |
|---|------|------|----------|-------------|
| 1 | Jun 24 | #90 | Foundational gesture-time geometry layer (wire_push/snap/reroute) | Became the permanent legacy substrate everything else patched |
| 2 | Jun 26 | #160–163 | Net-realism: by-name power links, spine routing, derived junctions | Fixed generation-time layout only; drag path untouched |
| 3 | Jun 30 | #194–198 | Draggable annotations as terminals w/ live reroute | Narrow slice (annotations only, not symbols) |
| 4 | Jul 1 | #199→#200 | Pre-move topology materialization (KiCad-style snapshot) | Over-materialized: junction-dot + hub-and-spoke explosion (#201) |
| 5 | Jul 1 | #201→#202 | Constrain materialization; orthogonalize moved leg only | Route lattice still exploded (#203) |
| 6 | Jul 1 | #203→#204 | "From scratch": snapshot rubber-band transforms, 884-line state.rs rewrite | Left stale detours/loops behind (#205) |
| 7 | Jul 1 | #205→#206 | Post-hoc same-net cycle prune | Too coarse for simple pin-terminal routes (#207) |
| 8 | Jul 1 | #207→#208 | KiCad-style pin-exit cleanup w/ branch-route exceptions | Exception-on-exception; the 10-step pipeline calcifies here |
| 9 | Jul 9–10 | #213–221 | Strangler: tokito-schematic-core + A* router, core = truth | Migration never finished; router got zero call sites |
| 10 | Jul 11 | #255→#256 | +1000 lines legacy hardening (anchors, spur cull) post-core | Patched old system in parallel with unused new one |
| 11 | Jul 15 | #265→#269 | Root-cause fix: mid-drag sanitize/MST-prune deleting real chains | Correct diagnosis, still additive on a legacy layer; team stopped, opened #293 |

Pattern: global pass → regression → exception → new global pass. Eight of eleven attempts happened inside 17 days; five PRs merged on Jul 1 alone. The invariants in §2 exist so no future PR can restart this loop.
