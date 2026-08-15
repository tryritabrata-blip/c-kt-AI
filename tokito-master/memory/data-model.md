# Data model

Embedded Postgres, schema built from `migrations/` (timestamped SQL files, shared by both crates). Core tables:

- **Catalog**: `manufacturers`, `parts` (unique on `(manufacturer_id, mpn)`, JSONB `attributes` + GIN), `part_offers` (per distributor SKU).
- **Designs**: `designs` (with `owner_user_id`, `project_id`), `schematic_instances` (refdes unique per design), `schematic_nets`, `schematic_pins`, `bom_lines` (qty > 0 check).
- **Editor doc**: `design_schematic_documents` (per-design JSON blob — the editor-grade document the canvas reads/writes; the normalized graph is derived from it), plus `design_schematic_document_backups` (original JSON retained before an automatic schema upgrade).
- **AI / notes**: `design_intents` (goal_text ≤ 100k chars + JSONB constraints), `design_research_artifacts` (internal/legacy grounding artifacts and notes; current visible UI does not expose Research/Artifacts pages), `design_notes`, research annotations.
- **Auth / quotas / audit**: `users` (bcrypt hash, monthly LLM token quota, daily scrape quota), `api_keys`, `usage_daily`, `agent_runs` (status, iterations, token totals, log JSONB).
- **Projects**: `projects` (slug-unique, `workspace_path`) — a default project UUID `00000000-0000-4000-8000-000000000001` is seeded by the projects migration for backfill.

Triggers: `trg_touch_updated_at` on `parts`/`designs`/`bom_lines`; `trg_touch_design_from_child` bumps `designs.updated_at` when intent or research artifacts change.

Automatic document upgrades are recovery-safe: `store::schematic_document::get` validates the upgraded v2 document, then inserts the original JSON backup and publishes the upgraded document in one SQL transaction. The row retains the original `schema_version`, reason, and timestamp. Because the main document is current after commit, a second read does not create another backup. These rows are deleted with their design and are distinct from workspace backup folders.

**How to apply:** new tables go in a new timestamped migration (don't edit shipped ones — they'll be on user disks). New `kind` values for research artifacts must update the CHECK constraint; the current allowed set still includes legacy `firecrawl_scrape` / `firecrawl_search` plus `manual_note` / `annotation`, but new catalog/research grounding should route through the MCP-backed agent path rather than reviving direct third-party integrations.

## BOM sync and schematic-only symbols

**Why:** `bom_lines.part_id` is a required FK to `parts`, but valid schematic symbols may come from the MCP/library path with only `symbol_id` + `value` and no concrete catalog part row yet. Counting only existing `part_id`s makes Sync from schematic look empty for AI/library-generated designs.

**How to apply:** Keep the FK invariant. `services::bom_sync::descriptor_for_document_symbol` skips linked parts and auxiliary labels, then derives a stable part identity from explicit MPN fields when present, otherwise from `symbol_id` / Value / footprint under manufacturer `Tokito Schematic`. The native Sync from schematic flow creates/looks up those `parts`, writes the generated `part_id`s back onto live editor symbols and the saved schematic document, then calls `bom::replace_validated`. Do not make BOM rows point directly at symbols or optional part IDs.

## BOM pricing for schematic-only parts

**Why:** Schematic-only BOM rows use stable synthetic labels like `Device:R 330 [R_0603]`; these are not manufacturer part numbers. Sending them to web search as exact MPNs produces empty pricing and misleading "no offer" results.

**How to apply:** `services::bom_pricing` must first classify each BOM part as an exact MPN or a generic component requirement. Exact MPNs stay exact. Synthetic KiCad/MCP labels become procurement queries such as `330 resistor, 0603 package` before the LLM web-search gateway looks up distributor offers. The tokito-mcp `part_offer_query` tool/REST endpoint is the catalog-side source for this procurement hint once the hosted service advertises it; live stock/price lookup still belongs to BOM pricing.

## Known migration checksum bridge

**Why:** Early local/dev builds may have applied migration version `20240507120000` before the public repo stabilized the file contents, and Windows checkouts before `migrations/*.sql text eol=lf` could apply `20260624120000` with CRLF bytes. The Windows production-readiness build immediately before v0.0.5 also applied `20260710000000` from CRLF bytes (SHA-384 `133ec14eabc69badb9f1226ae75cf17d7c6e429b1f2dcdc90289c5ef6eaafd8cb2518d7255de7ecdd8f91f72a19e3e80`), while the committed/release migration uses LF bytes (SHA-384 `32027f271bbd3f7cbf3afbc3d0a6cfa690d4eed8bef7c7becade7a68408b3906d0fcec278d7528c0890c2d81439250e4`). SQLx correctly rejects those as `VersionMismatch`, but for Tokito-managed local desktop clusters the actual schema may still match the app's expectations.

**How to apply:** `src/db/mod.rs` has a narrow compatibility bridge for known checksum drift only: on `VersionMismatch(20240507120000)` or `VersionMismatch(20260624120000)`, it verifies the tables/columns for that migration exist, rewrites that row's `_sqlx_migrations.checksum` to the bundled checksum, and reruns normal migrations. For `20260710000000`, it additionally requires the exact allowlisted CRLF checksum and verifies the full `design_schematic_document_backups` column, primary-key, cascading foreign-key, and ordered-index shape before repair; unknown checksums or schema drift remain fatal. Do not broaden this to arbitrary migrations; future schema changes still require new timestamped migration files.
