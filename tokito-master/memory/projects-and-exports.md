# Projects, workspaces & exports

Projects are both DB rows and workspace folders. `projects.workspace_path` points at the folder; new projects default under `%LOCALAPPDATA%\tokito\projects\<slug>` via `src/paths.rs`, with a `project.toml` written by `src/store/projects.rs`.

`project.toml` (`src/project_toml.rs`) stores `id`, `name`, `slug`, `database.mode`, and `exports.default_format`. `database.mode = "global"` is the default. `database.mode = "embedded"` is an opt-in per-project Postgres cluster under `<workspace>/.data/postgres`; the Studio currently exposes this as text in Settings / project UI, not as a global settings toggle.

Design exports go under `<workspace>/exports` unless the user chooses another path in the save dialog. Supported native/HTTP formats are SVG, PDF plot, PDF pack, connectivity netlist `.txt`, Tokito S-expression netlist `.net`, BOM CSV, MCAD handoff JSON, and bundle ZIP.

SVG/PDF schematic plots are self-contained renderings of the saved design, not live catalog lookups. The plotter must resolve placed symbol geometry from `SchematicDocument::lib_symbols` (the KiCad-style embedded cache) and only fall back to generic boxes when the embedded cache is absent or invalid. This keeps exports stable when the hosted MCP catalog is offline or changes later.

Studio export/save/backup paths are allowed to synchronously resolve missing symbol geometry before writing artifacts (`graph_to_export_document` -> `embed_symbol_cache_blocking`). The per-frame schematic painter and normal document flush remain non-blocking and may show placeholders while the MCP cache warms, but user-triggered artifacts must either contain real embedded geometry or fail with a clear missing-symbol error.

In Studio, the top-bar `Export` item opens a settings-style modal with these export choices instead of navigating to an Export page. Keep export commands wired to the existing export services so command palette, BOM CSV, KiCad handoff, and the modal do not drift into separate pipelines.

Backups go under `<workspace>/backups/<design>_<timestamp>` and include the design export bundle plus a best-effort `database.sql` when `pg_dump` is available. `src/db/pg_backup.rs` parses the DB URL into `PGHOST`/`PGPORT`/`PGUSER`/`PGPASSWORD`/`--dbname` instead of putting the full URL on the process command line.

Automatic schematic schema-upgrade recovery is a separate mechanism: before an older stored document is upgraded, the original JSON is inserted into the database table `design_schematic_document_backups` in the same transaction that publishes the upgraded document. Those rows are not files under `<workspace>/backups` and currently have no user-facing restore browser.

Project ZIP import/export (`src/services/project_archive.rs`) writes a `project_manifest.json`, per-design folders with `schematic_document.json` and exports, optional `project.toml`, and optional `database.sql`. Import uses `ZipArchive::enclosed_name()` and caps archives at 2,000 entries / 512 MiB extracted.

Project deletion is intentionally stronger than the DB foreign key: the migration has `designs.project_id ON DELETE SET NULL`, but the desktop Delete Project flow must delete the project's designs first, then the project row, so no orphaned designs appear in the launcher. The default project is protected. Workspace folder removal is app-side and safety-gated to folders under `tokito::paths::projects_root()`; custom/external workspaces are left on disk after the DB rows are removed.

Companion lifecycle changes use stable UUIDs assigned by the originating device. `projects::create_with_id` and `designs::create_with_id` are reserved for this replicated creation path; ordinary desktop creation still assigns UUIDs locally. Replicated deletion is an explicit `deleted: true` tombstone in the versioned project/design resource so offline devices learn the deletion after reconnect. The default project remains protected on every apply path.

**How to apply:**

- Keep generated exports/backups inside the project workspace unless the user explicitly picks a different path.
- When adding import/export behavior, update both native Studio and shared `export_service` / `project_archive` paths so HTTP tests and desktop stay aligned.
- For schematic plot rendering, use the document-embedded `lib_symbols` cache before any placeholder or live-catalog behavior; add export tests when changing symbol geometry.
- Do not call non-blocking catalog lookup for user-triggered artifact writes; cold-cache exports must block for MCP symbol geometry or report the missing symbols.
- Be careful when changing project DB behavior: code may be operating on the global pool or an opt-in per-project embedded pool depending on `project.toml`.
