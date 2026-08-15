//! Egui application state and Tokito integration (DB, AI build, schematic ops).

use anyhow::Context;
use eframe::egui;
use egui::Pos2;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::time::Instant;
use tokito::models::{
    ErcViolation, PartSearchParams, ReplaceSchematic, SchematicDocument, SchematicEditBatch,
};
use tokito::router::AppState;
use tokito::store::intent;
use uuid::Uuid;

use crate::bootstrap::ensure_local_user;
use crate::canvas::{snap_symbol_pins_to_grid, snap_world_pos, PinEndpoint, Sym};
use crate::editor::PlaceSymbolRequest;
use crate::editor::{document, CanvasTool, SchematicEditor};
use crate::util::{guess_prefix, next_refdes};

type SchematicGenerationRx = Receiver<
    Result<
        (
            ReplaceSchematic,
            Vec<ErcViolation>,
            SchematicEditBatch,
            Vec<String>,
        ),
        String,
    >,
>;

#[derive(Default)]
pub(crate) struct ApplyEditBatchOutcome {
    pub applied: Vec<usize>,
    pub rejected: Vec<usize>,
}

pub mod studio_dock;

mod studio;

use studio_dock::StudioTab;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ProjectsSort {
    #[default]
    UpdatedDesc,
    UpdatedAsc,
    NameAsc,
    NameDesc,
}

#[derive(Clone)]
pub struct PartRow {
    pub id: Uuid,
    pub mpn: String,
    pub description: Option<String>,
    pub package_name: Option<String>,
}

pub(crate) struct ChatRunStatus {
    pub design_id: Uuid,
    pub thread_id: Uuid,
    pub started_at: Instant,
    pub activity: ChatRunActivity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatRunActivity {
    Thinking,
    Applying,
}

#[derive(Clone, Copy)]
pub enum Route {
    Projects,
    Studio { design_id: Uuid },
}

/// Sub-view within [`Route::Projects`]: the projects launcher vs. one
/// project's designs. See `projects.rs`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProjectsView {
    /// The launcher — recent projects.
    Home,
    /// One project's designs (the project is `active_project_id`).
    Designs,
}

pub struct App {
    _embedded_db: tokito::db::EmbeddedPostgres,
    _project_embedded: Option<tokito::db::EmbeddedPostgres>,
    project_db_project_id: Option<Uuid>,
    db_url: String,
    global_pool: sqlx::PgPool,
    rt: tokio::runtime::Runtime,
    pool: sqlx::PgPool,
    state: AppState,
    db_status: tokito::db::DatabaseStatus,

    user_id: Uuid,

    route: Route,

    designs: Vec<tokito::models::Design>,
    new_design_name: String,
    new_design_desc: String,

    design: Option<tokito::models::Design>,
    /// Unified place-browser query (symbols + parts catalog).
    place_query: String,
    place_scope: studio::PlaceScope,
    /// Full multi-sheet document cache while in studio.
    studio_document: Option<SchematicDocument>,
    studio_dirty: bool,
    parts_hits: Vec<PartRow>,
    /// Cached symbol search results (`lib:name`) from the last submitted Place
    /// query. The remote symbol search is `block_on` (#149 Slice 5), so it runs
    /// on submit only — never per frame — and the panel renders from this.
    symbol_hits: Vec<String>,
    /// egui time (s) the Place query last changed, for debounced auto-search.
    /// `Some(t)` means a search fires ~300 ms after `t` (search-as-you-type
    /// without a network call per keystroke); cleared once it fires.
    symbol_search_dirty_at: Option<f64>,
    part_cache: HashMap<Uuid, String>, // part_id -> mpn
    offer_cache: HashMap<Uuid, tokito::models::PartOffer>,

    editor: SchematicEditor,

    /// Refresh project list when switching back from Studio (and once on startup).
    projects_need_refresh: bool,

    /// Dockable studio panels (`egui_dock`).
    dock_state: egui_dock::DockState<StudioTab>,

    /// Ring buffer of console / status lines for the Console tab.
    console_lines: Vec<String>,

    /// BOM cache for the BOM tab.
    bom_lines: Vec<tokito::models::BomLine>,
    bom_loaded_for: Option<Uuid>,
    bom_dirty: bool,
    /// Last pricing refresh warnings (cleared on the next successful refresh attempt).
    bom_pricing_warnings: Vec<String>,

    /// Focus mode hides dock chrome and gives the schematic canvas the workspace.
    canvas_focus_mode: bool,
    properties_panel_open: bool,

    /// Projects launcher.
    projects_search: String,
    projects_sort: ProjectsSort,
    projects_pinned: HashSet<Uuid>,
    recent_design_ids: Vec<Uuid>,

    base_symbols: Option<crate::base_symbols::BaseSymbolLibrary>,
    symbol_fetch_sync_pending: bool,

    /// ERC violations for Messages panel + navigation.
    erc_violations: Vec<ErcViolation>,

    /// Pending AI build edits awaiting user approval before they land on the canvas.
    pending_edit_batch: Option<SchematicEditBatch>,
    pending_edit_selected: Vec<bool>,

    command_palette_open: bool,
    command_palette_query: String,
    /// Projects-screen quick switcher (⌘K) — jump to a project or design.
    projects_palette_open: bool,
    projects_palette_query: String,
    /// Type-to-filter text inside the project dropdown menu.
    project_menu_filter: String,

    /// Symbol import path typed in Place panel.
    symbol_import_path: String,

    /// Place panel "Add by MPN" affordance (HACKATHON_SLICE.md §3.4).
    /// Resolves the identity through the hosted MCP catalog, adds the
    /// symbol to the warm cache, and arms placement — the same code path
    /// as picking a symbol from a search result.
    pub(crate) add_mpn_manufacturer: String,
    pub(crate) add_mpn_mpn: String,
    pub(crate) add_mpn_package: String,
    /// One-shot status line under the Add-by-MPN row (empty = idle).
    pub(crate) add_mpn_status: String,
    /// Background exact-identity resolution. Results are applied on the egui
    /// thread and rejected if the active design changed while it was running.
    add_mpn_rx: Option<Receiver<studio::AddMpnEvent>>,
    dsvire_jobs: HashMap<String, tokito::services::dsvire::Job>,
    dsvire_rx: Option<Receiver<studio::DsvireEvent>>,

    mcad_viewer: crate::mcad_viewer::McadViewer,

    settings_file: tokito::settings::SettingsFile,
    ui_tokens: tokito_ui::Tokens,

    design_edit_name: String,
    design_edit_desc: String,
    design_edit_notes: String,
    sheet_new_name: String,
    sheet_page_edit_sheet_id: String,
    sheet_custom_width_mm: String,
    sheet_custom_height_mm: String,
    deleting_sheet_id: Option<String>,

    toasts: tokito_ui::components::ToastStack,
    last_backup_label: String,
    bom_sort: tokito_ui::components::SortState,
    erc_sort: tokito_ui::components::SortState,

    projects: Vec<tokito::models::Project>,
    active_project_id: Option<Uuid>,
    new_project_name: String,
    new_project_embedded_db: bool,
    new_design_form_open: bool,
    new_project_form_open: bool,
    projects_view: ProjectsView,
    renaming_project_id: Option<Uuid>,
    project_rename_name: String,
    renaming_design_id: Option<Uuid>,
    design_rename_name: String,
    deleting_project_id: Option<Uuid>,
    deleting_design_id: Option<Uuid>,
    projects_list_dirty: bool,

    design_save_debounce: f32,

    /// Settings modal (replaces the old Settings dock tab) — see `studio/settings.rs`.
    show_settings: bool,
    /// Export modal opened from the studio top bar; Export is not a workspace page.
    show_export: bool,
    settings_section: studio::SettingsSection,
    /// Set by a settings control on change; drives an auto-save this frame.
    settings_dirty: bool,
    /// Edit buffers for the numeric DB fields (parsed back into `settings_file`).
    db_port_buf: String,
    db_pgver_buf: String,

    /// Visible-design count per project, for the launcher cards.
    project_design_counts: HashMap<Uuid, i64>,

    /// Companion proposal IDs already applied/discarded after a Pull.
    companion_applied_ids: HashSet<String>,
    /// One in-flight Companion share or pull job. Its HTTP and database work
    /// runs on the Tokio runtime; the egui thread only drains its outcome.
    companion_sync_rx: Option<Receiver<studio::CompanionSyncEvent>>,
    /// Always-on two-way Companion session. Network workers own no UI state;
    /// their ordered events are applied from `poll_async_jobs`.
    companion_realtime: Option<studio::realtime::RealtimeHandle>,
    companion_realtime_rx: Option<Receiver<studio::realtime::DesktopSyncEvent>>,
    companion_realtime_status: tokito::services::realtime_sync::SyncStatus,
    companion_conflicts: Vec<studio::realtime::DesktopConflict>,
    companion_live_replayed_for: Option<Uuid>,

    // ---------------------------------------------------------------------
    // Chat-first studio shell (new  — `app/studio/chat.rs`,
    // `app/studio/nav.rs`).
    // ---------------------------------------------------------------------
    /// Top-tab + rail + header-edit state for the new studio shell.
    pub(crate) nav: studio::nav::NavState,
    /// In-memory chat threads. Per-design + a global Workshop thread.
    pub(crate) chat: studio::chat::ChatState,
    /// `RunEvent` → [`studio::chat::ChatEvent`] receiver, drained from
    /// `poll_async_jobs` per `memory/architecture.md` *Network calls must
    /// never block the egui thread*. The sender lives on the forwarder
    /// task; `None` means no in-flight run.
    pub(crate) chat_events_rx: Option<std::sync::mpsc::Receiver<studio::chat::ChatEvent>>,
    /// Cancellation flag the composer's Stop button flips on. Shared with
    /// the in-flight `services::runner::run` via `RunInput.cancel`.
    pub(crate) chat_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// In-flight assistant text bubble per `(thread_id, agent_name)` —
    /// `RunEvent::AssistantTextDelta` appends to it, `AssistantTextDone`
    /// flushes it. Keyed by the destination thread so a backgrounded run
    /// resolving after a thread switch still finds its entry.
    pub(crate) chat_in_flight_text: HashMap<(Uuid, String), Uuid>,
    /// Active chat run destination + start time. Used only for transient UI
    /// status copy while a run is alive and the chat surface needs filler.
    pub(crate) chat_run_status: Option<ChatRunStatus>,
    /// Pending chat persistence work — every mutation marks `(thread_id,
    /// entry_id)` dirty, and `flush_chat_persistence` spawns the upserts.
    /// See `chat::persist` for the wire format.
    pub(crate) chat_dirty: studio::chat::persist::ChatPersistDirty,
    /// Designs we've already hydrated chat threads for this session, so the
    /// hydration call is idempotent per session start.
    pub(crate) chat_hydrated: std::collections::HashSet<Uuid>,
    /// Per-thread counter for the staleness auto-retry (docs/AI_ROADMAP.md
    /// §C). Bumped each time `handle_stale_chat_suggestion` re-fires the
    /// planner; resets when the retry succeeds or the user re-asks.
    pub(crate) chat_stale_retries: HashMap<Uuid, u32>,
    /// Rename modal state for design-scoped chat conversations.
    chat_renaming_thread_id: Option<Uuid>,
    chat_thread_rename_name: String,

    /// Tokito Cloud sign-in state (Account section + sign-in dialog + the
    /// async job channel). See `app/studio/cloud.rs`.
    pub(crate) cloud_auth: studio::CloudAuth,
    /// One-shot: fire the opportunistic `/v1/auth/me` refresh on the first
    /// frame after startup (needs an `egui::Context` for the repaint hook).
    cloud_refresh_pending: bool,
}

impl App {
    pub fn try_new() -> anyhow::Result<Self> {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "tokito=info,tower_http=warn".into()),
            )
            .init();

        let settings_file = tokito::config_provider::load_settings_merged();
        let cfg = settings_file.to_config()?;
        let ui_tokens = crate::theme::tokens_for(&settings_file.general.theme);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .context("tokio runtime")?;
        let settings_migrated = settings_file.general.settings_migrated_from_env;
        let (pool, embedded) = rt.block_on(tokito::db::connect(&cfg)).context("database")?;
        let db_url = embedded.database_url();
        let global_pool = pool.clone();
        rt.block_on(tokito::store::projects::ensure_default_workspace(&pool))?;

        let state = AppState::try_new(pool.clone(), &cfg)?;

        let user_id = rt.block_on(async { ensure_local_user(&pool).await })?;

        // Render/search symbols stream from the hosted catalog (#149) through
        // an ephemeral in-memory LRU store — no bundled 26 MB SQLite. Reuses
        // the same `AppState.catalog` backend the AI grounding path uses.
        let symbol_store = tokito_catalog::RemoteSymbolStore::new(
            state.catalog.clone(),
            rt.handle().clone(),
            tokito_catalog::DEFAULT_CAPACITY,
        );
        let base_symbols = crate::base_symbols::BaseSymbolLibrary::open(Some(symbol_store)).ok();

        let mut app = Self {
            _embedded_db: embedded,
            _project_embedded: None,
            project_db_project_id: None,
            db_url,
            global_pool,
            rt,
            pool,
            state,
            db_status: tokito::db::DatabaseStatus::Ready,
            user_id,
            route: Route::Projects,
            designs: vec![],
            new_design_name: "New design".to_string(),
            new_design_desc: "".to_string(),
            design: None,
            place_query: String::new(),
            place_scope: studio::PlaceScope::default(),
            studio_document: None,
            studio_dirty: false,
            parts_hits: vec![],
            symbol_hits: vec![],
            symbol_search_dirty_at: None,
            part_cache: HashMap::new(),
            offer_cache: HashMap::new(),
            editor: SchematicEditor::default(),
            projects_need_refresh: true,
            dock_state: studio_dock::default_studio_dock(),
            console_lines: vec![],
            bom_lines: vec![],
            bom_loaded_for: None,
            bom_dirty: true,
            bom_pricing_warnings: vec![],
            canvas_focus_mode: false,
            properties_panel_open: false,
            projects_search: String::new(),
            projects_sort: ProjectsSort::default(),
            projects_pinned: HashSet::new(),
            recent_design_ids: vec![],
            base_symbols,
            symbol_fetch_sync_pending: false,
            erc_violations: vec![],
            pending_edit_batch: None,
            pending_edit_selected: vec![],
            command_palette_open: false,
            command_palette_query: String::new(),
            projects_palette_open: false,
            projects_palette_query: String::new(),
            project_menu_filter: String::new(),
            symbol_import_path: String::new(),
            add_mpn_manufacturer: String::new(),
            add_mpn_mpn: String::new(),
            add_mpn_package: String::new(),
            add_mpn_status: String::new(),
            add_mpn_rx: None,
            dsvire_jobs: HashMap::new(),
            dsvire_rx: None,
            mcad_viewer: crate::mcad_viewer::McadViewer::default(),
            settings_file,
            ui_tokens,
            design_edit_name: String::new(),
            design_edit_desc: String::new(),
            design_edit_notes: String::new(),
            sheet_new_name: "Sheet 2".into(),
            sheet_page_edit_sheet_id: String::new(),
            sheet_custom_width_mm: String::new(),
            sheet_custom_height_mm: String::new(),
            deleting_sheet_id: None,
            toasts: tokito_ui::components::ToastStack::default(),
            last_backup_label: "never".into(),
            bom_sort: tokito_ui::components::SortState::default(),
            erc_sort: tokito_ui::components::SortState::default(),
            projects: vec![],
            active_project_id: Some(tokito::store::projects::default_project_id()),
            new_project_name: String::new(),
            new_project_embedded_db: false,
            new_design_form_open: false,
            new_project_form_open: false,
            projects_view: ProjectsView::Home,
            renaming_project_id: None,
            project_rename_name: String::new(),
            renaming_design_id: None,
            design_rename_name: String::new(),
            deleting_project_id: None,
            deleting_design_id: None,
            projects_list_dirty: true,
            design_save_debounce: 0.0,
            show_settings: false,
            show_export: false,
            settings_section: studio::SettingsSection::default(),
            settings_dirty: false,
            db_port_buf: String::new(),
            db_pgver_buf: String::new(),
            project_design_counts: HashMap::new(),
            companion_applied_ids: HashSet::new(),
            companion_sync_rx: None,
            companion_realtime: None,
            companion_realtime_rx: None,
            companion_realtime_status: tokito::services::realtime_sync::SyncStatus::Stopped,
            companion_conflicts: Vec::new(),
            companion_live_replayed_for: None,
            nav: studio::nav::NavState::default(),
            chat: studio::chat::ChatState::default(),
            chat_events_rx: None,
            chat_cancel: None,
            chat_in_flight_text: HashMap::new(),
            chat_run_status: None,
            chat_dirty: studio::chat::persist::ChatPersistDirty::default(),
            chat_hydrated: std::collections::HashSet::new(),
            chat_stale_retries: HashMap::new(),
            chat_renaming_thread_id: None,
            chat_thread_rename_name: String::new(),
            cloud_auth: studio::CloudAuth::default(),
            cloud_refresh_pending: true,
        };
        if settings_migrated {
            app.toasts.push(
                "Imported legacy settings into settings.toml",
                tokito_ui::components::ToastKind::Info,
            );
        }
        Ok(app)
    }

    /// Open the settings modal, syncing the numeric edit buffers from disk state.
    pub(crate) fn open_settings(&mut self) {
        self.db_port_buf = self.settings_file.database.embedded_port.to_string();
        self.db_pgver_buf = self.settings_file.database.pg_embed_version.to_string();
        self.show_settings = true;
    }

    pub(crate) fn open_export_modal(&mut self) {
        self.show_export = true;
    }

    pub(crate) fn autosave_design_info(&mut self, design_id: Uuid) {
        let Some(design) = self.design.clone() else {
            return;
        };
        if design.id != design_id {
            return;
        }
        let name = self.design_edit_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let desc = self.design_edit_desc.trim().to_string();
        let notes = self.design_edit_notes.trim().to_string();
        let patch = tokito::models::PatchDesign {
            name: Some(name),
            description: if desc.is_empty() { None } else { Some(desc) },
            notes: if notes.is_empty() { None } else { Some(notes) },
        };
        match self
            .rt
            .block_on(async { tokito::store::designs::patch(&self.pool, design_id, patch).await })
        {
            Ok(row) => {
                self.design = Some(row);
                self.publish_design_resources(design_id);
            }
            Err(e) => self.set_err(e.to_string()),
        }
    }

    pub(crate) fn shutdown_database(&mut self) {
        self.rt.block_on(self._embedded_db.graceful_stop());
        if let Some(ref mut emb) = self._project_embedded {
            self.rt.block_on(emb.graceful_stop());
        }
    }

    fn disconnect_project_db(&mut self) {
        if let Some(mut emb) = self._project_embedded.take() {
            self.rt.block_on(emb.graceful_stop());
        }
        self.project_db_project_id = None;
        self.pool = self.global_pool.clone();
        self.db_url = self._embedded_db.database_url();
        if let Ok(cfg) = self.settings_file.to_config() {
            if let Ok(st) = AppState::try_new(self.pool.clone(), &cfg) {
                self.state = st;
            }
        }
    }

    /// Tear down studio state and route back to the projects launcher.
    /// Wired into the new studio header's back chevron.
    pub(crate) fn return_to_projects(&mut self) {
        self.editor.clear_history();
        self.toasts.clear_keyed(ERC_TOAST_KEY);
        self.editor.screen_rect = None;
        self.route = Route::Projects;
        self.design = None;
        self.disconnect_project_db();
        self.projects_need_refresh = true;
    }

    /// Persist a new name for the active design via the existing debounced
    /// autosave path. Called from the studio header's inline-rename commit.
    pub(crate) fn rename_active_design(&mut self, new_name: String) {
        self.design_edit_name = new_name;
        self.design_save_debounce = 0.4;
    }

    fn connect_project_db_for_project(&mut self, project_id: Uuid) {
        if self.project_db_project_id == Some(project_id) {
            return;
        }
        self.disconnect_project_db();
        let project = match self
            .rt
            .block_on(tokito::store::projects::get(&self.global_pool, project_id))
        {
            Ok(project) => project,
            Err(e) => {
                self.set_err(e.to_string());
                return;
            }
        };
        let ws = std::path::PathBuf::from(&project.workspace_path);
        let meta = tokito::store::projects::read_toml_for_workspace(&ws);
        if !meta.uses_embedded_db() {
            return;
        }
        let cfg = match self.settings_file.to_config() {
            Ok(c) => c,
            Err(e) => {
                self.set_err(e.to_string());
                return;
            }
        };
        let res = self
            .rt
            .block_on(tokito::db::connect_project_embedded(&ws, &cfg));
        match res {
            Ok((pool, emb)) => {
                let seed = self.rt.block_on(async {
                    let user =
                        tokito::store::account::find_user_by_id(&self.global_pool, self.user_id)
                            .await?
                            .ok_or_else(|| {
                                tokito::error::AppError::Unauthorized("local user not found".into())
                            })?;
                    tokito::store::account::upsert_user_seed(&pool, &user).await?;
                    tokito::store::projects::upsert_existing(&pool, &project).await
                });
                if let Err(e) = seed {
                    self.set_err(e.to_string());
                    return;
                }
                self.db_url = emb.database_url();
                self._project_embedded = Some(emb);
                self.project_db_project_id = Some(project_id);
                self.pool = pool.clone();
                if let Ok(st) = AppState::try_new(pool, &cfg) {
                    self.state = st;
                }
                self.db_status = tokito::db::DatabaseStatus::Ready;
                self.log_console(format!(
                    "Using per-project database at {}",
                    tokito::project_toml::ProjectToml::embedded_data_dir(&ws).display()
                ));
            }
            Err(e) => {
                self.db_status = tokito::db::DatabaseStatus::Error;
                self.set_err(format!("Project database failed: {e}"));
            }
        }
    }

    fn connect_project_db_for_design(&mut self, design_id: Uuid) {
        self.disconnect_project_db();
        let ws = self.rt.block_on(async {
            tokito::store::projects::workspace_path_for_design(&self.global_pool, design_id).await
        });
        let Ok(ws) = ws else { return };
        let meta = tokito::store::projects::read_toml_for_workspace(&ws);
        if !meta.uses_embedded_db() {
            return;
        }
        let cfg = match self.settings_file.to_config() {
            Ok(c) => c,
            Err(e) => {
                self.set_err(e.to_string());
                return;
            }
        };
        let res = self
            .rt
            .block_on(tokito::db::connect_project_embedded(&ws, &cfg));
        match res {
            Ok((pool, emb)) => {
                self._project_embedded = Some(emb);
                self.pool = pool.clone();
                if let Ok(st) = AppState::try_new(pool, &cfg) {
                    self.state = st;
                }
                self.db_status = tokito::db::DatabaseStatus::Ready;
                self.log_console(format!(
                    "Using per-project database at {}",
                    tokito::project_toml::ProjectToml::embedded_data_dir(&ws).display()
                ));
            }
            Err(e) => {
                self.db_status = tokito::db::DatabaseStatus::Error;
                self.set_err(format!("Project database failed: {e}"));
            }
        }
    }

    pub(crate) fn toast_ok(&mut self, msg: impl Into<String>) {
        self.toasts
            .push(msg, tokito_ui::components::ToastKind::Success);
    }

    pub(crate) fn refresh_projects(&mut self) {
        let res = self
            .rt
            .block_on(tokito::store::projects::list(&self.global_pool, 64));
        match res {
            Ok(rows) => {
                self.projects = rows;
                self.projects_list_dirty = false;
            }
            Err(e) => self.set_err(e.to_string()),
        }
        let user_id = self.user_id;
        if let Ok(counts) = self.rt.block_on(tokito::store::designs::count_by_project(
            &self.global_pool,
            user_id,
        )) {
            self.project_design_counts = counts;
        }
    }

    pub(crate) fn erc_strict(&self) -> bool {
        true
    }

    pub(crate) fn export_blocked_by_erc(&self) -> bool {
        self.erc_strict()
            && tokito::services::schematic_validate::has_blocking_erc(&self.erc_violations)
    }

    pub(crate) fn backup_current_design(&mut self, design_id: Uuid) {
        let name = self
            .design
            .as_ref()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "design".into());
        let document = match self.graph_to_export_document() {
            Ok(doc) => doc,
            Err(missing) => {
                self.set_missing_export_symbols_error("Backup", missing);
                return;
            }
        };
        let (replace, _) = document.to_replace_schematic();
        let view = tokito::models::SchematicView::from_replace(design_id, &replace);
        let ws = self
            .rt
            .block_on(tokito::store::projects::workspace_path_for_design(
                &self.pool, design_id,
            ))
            .unwrap_or_else(|_| tokito::paths::project_dir("default"));
        let csv = self
            .rt
            .block_on(async { tokito::store::bom::csv_export(&self.pool, design_id).await })
            .unwrap_or_default();
        let pg_ver = self.settings_file.database.pg_embed_version;
        match self
            .rt
            .block_on(tokito::services::backup::write_design_backup_with_db_async(
                &ws,
                &name,
                &document,
                &view,
                &csv,
                Some(&self.db_url),
                pg_ver,
            )) {
            Ok(dir) => {
                self.last_backup_label = time_format_now();
                self.log_console(format!("Backup saved to {}", dir.display()));
                self.toast_ok("Design backup saved");
            }
            Err(e) => self.set_err(e.to_string()),
        }
    }

    pub(crate) fn export_dir_for_design(&self, design_id: Uuid) -> std::path::PathBuf {
        let ws = self
            .rt
            .block_on(tokito::store::projects::workspace_path_for_design(
                &self.pool, design_id,
            ))
            .unwrap_or_else(|_| tokito::paths::project_dir("default"));
        tokito::paths::project_exports_dir(&ws)
    }

    fn export_file_stem(&self) -> String {
        let name = self
            .design
            .as_ref()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "schematic".to_string());
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if safe.is_empty() {
            "schematic".to_string()
        } else {
            safe
        }
    }

    /// Write a self-contained KiCad schematic into the design's exports folder.
    pub(crate) fn export_kicad_schematic(&mut self, design_id: Uuid) {
        let doc = match self.graph_to_export_document() {
            Ok(doc) => doc,
            Err(missing) => {
                self.set_missing_export_symbols_error("KiCad schematic export", missing);
                return;
            }
        };
        let text = crate::editor::kicad_export::document_to_kicad_sch(&doc);
        let dir = self.export_dir_for_design(design_id);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{}.kicad_sch", self.export_file_stem()));
        match std::fs::write(&path, text) {
            Ok(()) => {
                self.toast_ok("Exported .kicad_sch");
                self.log_console(format!("Exported {}", path.display()));
            }
            Err(e) => self.set_err(format!("kicad_sch export failed: {e}")),
        }
    }

    /// Write a KiCad S-expression netlist into the design's exports folder.
    pub(crate) fn export_kicad_netlist(&mut self, design_id: Uuid) {
        let doc = match self.graph_to_export_document() {
            Ok(doc) => doc,
            Err(missing) => {
                self.set_missing_export_symbols_error("KiCad netlist export", missing);
                return;
            }
        };
        let (body, _) = doc.to_replace_schematic();
        let text = crate::editor::kicad_export::schematic_to_kicad_netlist(&body, &doc);
        let dir = self.export_dir_for_design(design_id);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{}.net", self.export_file_stem()));
        match std::fs::write(&path, text) {
            Ok(()) => {
                self.toast_ok("Exported KiCad netlist");
                self.log_console(format!("Exported {}", path.display()));
            }
            Err(e) => self.set_err(format!("Netlist export failed: {e}")),
        }
    }

    pub(crate) fn open_path_after_export(&self, path: &std::path::Path) {
        let _ = open::that(path);
    }

    pub(crate) fn bom_sync_status(&mut self, _design_id: Uuid) -> String {
        let doc = self.graph_to_document();
        let has_linkable_symbols = doc
            .symbols
            .iter()
            .any(|s| tokito::services::bom_sync::descriptor_for_document_symbol(s).is_some());
        let (replace, _) = doc.to_replace_schematic();
        let proposed = tokito::services::bom_sync::propose_from_schematic(&replace);
        if proposed.is_empty() && has_linkable_symbols {
            return "Sync needed".into();
        }
        if proposed.is_empty() && self.bom_lines.is_empty() {
            return "No BOM".into();
        }
        let current_qty: f64 = self.bom_lines.iter().map(|l| l.quantity).sum();
        let proposed_qty: f64 = proposed.iter().map(|l| l.quantity).sum();
        if (current_qty - proposed_qty).abs() < 0.01 && self.bom_lines.len() == proposed.len() {
            "In sync".into()
        } else {
            format!(
                "{} line(s) differ from schematic",
                proposed.len().abs_diff(self.bom_lines.len()).max(1)
            )
        }
    }

    pub(crate) fn add_empty_bom_line(&mut self, design_id: Uuid) {
        let res = self.rt.block_on(async {
            let parts = tokito::store::parts::search(
                &self.pool,
                tokito::models::PartSearchParams {
                    q: Some("generic".into()),
                    limit: Some(1),
                },
            )
            .await?;
            let part_id = parts
                .first()
                .map(|p| p.id)
                .ok_or_else(|| tokito::error::AppError::BadRequest("no parts in catalog".into()))?;
            tokito::store::bom::append_lines(
                &self.pool,
                design_id,
                &[tokito::models::BomLineInput {
                    part_id,
                    quantity: 1.0,
                    sort_order: 0,
                    notes: None,
                }],
            )
            .await
        });
        match res {
            Ok(_) => {
                self.bom_dirty = true;
                self.toast_ok("BOM line added");
                if let Some(project_id) = self.active_project_id {
                    self.publish_bom_resource(project_id, design_id);
                }
            }
            Err(e) => self.set_err(e.to_string()),
        }
    }

    pub(crate) fn sync_bom_from_schematic(&mut self, design_id: Uuid) {
        let mut doc = self.graph_to_document();
        let linked_missing_parts =
            match self.materialize_symbol_only_parts_for_bom(design_id, &mut doc, true) {
                Ok(n) => n,
                Err(e) => {
                    self.set_err(e);
                    return;
                }
            };
        let (replace, _) = doc.to_replace_schematic();
        let proposed = tokito::services::bom_sync::propose_from_schematic(&replace);
        if proposed.is_empty() {
            self.set_err("No schematic components could be linked to BOM parts");
            return;
        }
        let inputs = tokito::services::bom_sync::to_bom_inputs(&proposed);
        let body = tokito::models::ReplaceBom { lines: inputs };
        let res = self.rt.block_on(async {
            tokito::store::bom::replace_validated(&self.pool, design_id, body).await
        });
        match res {
            Ok(_) => {
                self.bom_dirty = true;
                if let Some(project_id) = self.active_project_id {
                    self.publish_bom_resource(project_id, design_id);
                }
                if linked_missing_parts > 0 {
                    self.log_console(format!(
                        "BOM synced from schematic; linked {linked_missing_parts} symbol-only part(s)."
                    ));
                } else {
                    self.log_console("BOM synced from schematic.");
                }
            }
            Err(e) => self.set_err(e),
        }
    }

    pub(crate) fn refresh_bom_pricing(&mut self, design_id: Uuid) {
        if self.bom_dirty || self.bom_loaded_for != Some(design_id) {
            self.refresh_bom(design_id);
        }
        if self.bom_lines.is_empty() {
            self.bom_pricing_warnings.clear();
            self.set_err("Sync or add BOM lines before refreshing pricing");
            return;
        }
        self.bom_pricing_warnings.clear();
        let state = self.state.clone();
        let res = self.rt.block_on(async {
            tokito::services::bom_pricing::refresh_design_bom_offers(&state, design_id).await
        });
        match res {
            Ok(summary) => {
                self.bom_pricing_warnings = summary.warnings.clone();
                self.bom_dirty = true;
                self.refresh_bom(design_id);
                let warn = if summary.warnings.is_empty() {
                    String::new()
                } else {
                    format!("; {} warning(s)", summary.warnings.len())
                };
                self.log_console(format!(
                    "Updated {} BOM offer(s) for {} part(s) in {} / {}{}.",
                    summary.offers_upserted,
                    summary.parts_considered,
                    summary.country_code,
                    summary.currency,
                    warn
                ));
            }
            Err(e) => {
                self.bom_pricing_warnings.clear();
                self.set_err(e)
            }
        }
    }

    fn materialize_symbol_only_parts_for_bom(
        &mut self,
        design_id: Uuid,
        doc: &mut tokito::models::SchematicDocument,
        report_errors: bool,
    ) -> Result<usize, String> {
        let res = self.rt.block_on(async {
            tokito::services::bom_sync::materialize_symbol_only_parts(&self.pool, doc).await
        });
        match res {
            Ok(symbol_to_part) => {
                if symbol_to_part.is_empty() {
                    return Ok(0);
                }
                for sym in &mut self.editor.symbols {
                    if let Some(part_id) = symbol_to_part.get(&sym.uid).copied() {
                        sym.part_id = Some(part_id);
                    }
                }
                for part_id in symbol_to_part.values().copied() {
                    let _ = self.ensure_part_cache_entry(part_id);
                }
                self.editor.commit_projection();
                self.studio_dirty = true;
                if !self.persist_schematic(design_id, false) {
                    return Err(
                        "BOM sync linked schematic parts but could not save the schematic.".into(),
                    );
                }
                if report_errors {
                    self.log_console(format!(
                        "Linked {} schematic symbol(s) to BOM parts.",
                        symbol_to_part.len()
                    ));
                }
                Ok(symbol_to_part.len())
            }
            Err(e) => {
                if report_errors {
                    self.set_err(e.to_string());
                } else {
                    tracing::warn!(%e, "could not materialize schematic-only parts for BOM status");
                }
                Err(e.to_string())
            }
        }
    }

    pub(crate) fn suggest_erc_fixes(&mut self) {
        let doc = self.graph_to_document();
        let batch = tokito::services::erc_fixes::propose_fixes(&doc, &self.erc_violations);
        if batch.ops.is_empty() {
            self.log_console("No automatic ERC fixes available.".to_string());
            return;
        }
        let n = batch.ops.len();
        self.pending_edit_batch = Some(batch);
        self.pending_edit_selected = vec![true; n];
        self.log_console("ERC fix suggestions ready in Chat; review and apply.".to_string());
    }

    pub(crate) fn import_symbol_library_folder(&mut self) {
        let path = self.symbol_import_path.trim();
        if path.is_empty() {
            self.set_err("Enter a folder path containing .tokito_sym or .kicad_sym files.");
            return;
        }
        match crate::symbol_library::import_folder(std::path::Path::new(path)) {
            Ok(n) => {
                let symbol_store = tokito_catalog::RemoteSymbolStore::new(
                    self.state.catalog.clone(),
                    self.rt.handle().clone(),
                    tokito_catalog::DEFAULT_CAPACITY,
                );
                self.base_symbols =
                    crate::base_symbols::BaseSymbolLibrary::open(Some(symbol_store)).ok();
                self.log_console(format!(
                    "Imported {n} symbols; restart search or reload Place panel."
                ));
            }
            Err(e) => self.set_err(format!("Import failed: {e}")),
        }
    }

    fn before_canvas_edit(&mut self) {
        self.editor.before_edit();
        self.studio_dirty = true;
        self.mcad_viewer.invalidate();
    }

    pub(crate) fn flush_studio_document(&mut self) {
        if !self.editor.commit_projection() {
            self.log_console(
                "[document] active editor projection was rejected by the schematic core"
                    .to_string(),
            );
        }
        let mut doc = self
            .studio_document
            .take()
            .unwrap_or_else(SchematicDocument::empty);
        document::export_document(&self.editor, &self.part_cache, &mut doc);
        self.embed_symbol_cache(&mut doc);
        self.apply_pin_electrical_types(&mut doc);
        if let Err(error) = self.editor.core.publish_derived_v2(&doc) {
            self.log_console(format!(
                "[document] canonical persistence projection rejected: {error}"
            ));
        }
        self.studio_document = Some(doc);
    }

    /// Stamp real pin electrical types (from the symbol library) onto the
    /// document pins so ERC can run KiCad's pin-conflict matrix.
    fn apply_pin_electrical_types(&self, doc: &mut SchematicDocument) {
        let Some(lib) = self.base_symbols.as_ref() else {
            return;
        };
        for sym in &mut doc.symbols {
            let Some(lib_sym) = sym.symbol_id.as_deref().and_then(|id| lib.symbol(id)) else {
                continue;
            };
            for pin in &mut sym.pins {
                let key = pin.number.as_deref().unwrap_or(&pin.name);
                if let Some(lp) = lib_sym.pins.iter().find(|p| p.key() == key) {
                    pin.electrical_type = map_pin_electrical(lp.electrical);
                }
            }
        }
    }

    /// Copy every used library symbol into the document cache (KiCad-style
    /// `lib_symbols`): the schematic survives library changes/removal.
    fn embed_symbol_cache(&self, doc: &mut SchematicDocument) {
        // Placeholders have no catalog symbol BY DEFINITION — that is what
        // makes them placeholders — and `tokito:generic` is a synthetic id no
        // catalog can serve. Looking either up guarantees a "missing symbols"
        // failure, which blocked KiCad export, netlist export and Backup
        // outright for any design containing one, behind a misleading "check
        // the MCP catalog connection" message (tokito#329).
        let used: std::collections::BTreeSet<String> = doc
            .symbols
            .iter()
            .filter(|s| !s.fields.contains_key(MISSING_SYMBOL_FIELD))
            .filter_map(|s| s.symbol_id.clone())
            .filter(|id| id != crate::editor::sheets::SYNTHETIC_GENERIC_SYMBOL_ID)
            .collect();
        // Drop cache entries for symbols no longer on any sheet.
        doc.lib_symbols.retain(|k, _| used.contains(k));
        let Some(lib) = self.base_symbols.as_ref() else {
            return;
        };
        for id in used {
            if let Some(text) = lib.symbol_text(&id) {
                doc.lib_symbols.insert(id, text);
            }
            // Library miss: keep the previously cached text, if any.
        }
    }

    fn embedded_symbol_cache_valid(text: &str) -> bool {
        crate::symbol_format::SymbolLibFile::parse(text)
            .ok()
            .and_then(|parsed| parsed.symbols().first().cloned())
            .is_some_and(|sym| !sym.graphics.is_empty() || !sym.pins.is_empty())
    }

    /// Export/save artifacts cannot depend on the render-path cache warming in
    /// the background. Resolve each used symbol synchronously and fail loudly
    /// instead of silently producing placeholder rectangles.
    fn embed_symbol_cache_blocking(&self, doc: &mut SchematicDocument) -> Vec<String> {
        let used: std::collections::BTreeSet<String> = doc
            .symbols
            .iter()
            .filter_map(|s| s.symbol_id.clone())
            .collect();
        doc.lib_symbols.retain(|k, _| used.contains(k));
        let Some(lib) = self.base_symbols.as_ref() else {
            return used.into_iter().collect();
        };

        let mut missing = Vec::new();
        for id in used {
            if doc
                .lib_symbols
                .get(&id)
                .is_some_and(|text| Self::embedded_symbol_cache_valid(text))
            {
                continue;
            }
            match lib.symbol_blocking(&id) {
                Some(sym) if !sym.graphics.is_empty() || !sym.pins.is_empty() => {
                    let text = lib
                        .symbol_text(&id)
                        .unwrap_or_else(|| crate::symbol_format::symbol_to_library_text(&sym));
                    doc.lib_symbols.insert(id, text);
                }
                _ => missing.push(id),
            }
        }
        missing
    }

    fn set_missing_export_symbols_error(&mut self, action: &str, missing: Vec<String>) {
        let shown = missing
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let extra = missing.len().saturating_sub(8);
        let suffix = if extra > 0 {
            format!(" (+{extra} more)")
        } else {
            String::new()
        };
        self.set_err(format!(
            "{action} blocked: symbol geometry unavailable for {shown}{suffix}. Check the MCP catalog connection and retry."
        ));
    }

    /// Register document-cached symbols the installed library doesn't have,
    /// so old designs render and keep their pinout after library changes.
    fn restore_symbol_cache(&mut self, doc: &SchematicDocument) {
        let Some(lib) = self.base_symbols.as_mut() else {
            return;
        };
        let mut restored = 0usize;
        for (id, text) in &doc.lib_symbols {
            if lib.contains(id) {
                continue;
            }
            if let Ok(parsed) = crate::symbol_format::SymbolLibFile::parse(text) {
                if let Some(sym) = parsed.symbols().first() {
                    lib.insert_cached_symbol_text(id, sym.clone(), text);
                    restored += 1;
                }
            }
        }
        if restored > 0 {
            self.log_console(format!(
                "Restored {restored} symbol(s) from the document cache (missing from library)."
            ));
        }
    }

    pub(crate) fn switch_active_sheet(&mut self, sheet_id: String) {
        if self.editor.active_sheet_id == sheet_id {
            return;
        }
        self.flush_studio_document();
        self.editor.active_sheet_id = sheet_id.clone();
        if let Some(doc) = self.studio_document.clone() {
            crate::editor::sheets::hydrate_projection_from_v2(&mut self.editor, &doc, &sheet_id);
            self.enrich_symbols_from_library();
        }
        self.studio_dirty = true;
    }

    fn graph_to_document(&mut self) -> SchematicDocument {
        self.flush_studio_document();
        self.studio_document
            .clone()
            .unwrap_or_else(SchematicDocument::empty)
    }

    fn graph_to_export_document(&mut self) -> Result<SchematicDocument, Vec<String>> {
        let mut doc = self.graph_to_document();
        let missing = self.embed_symbol_cache_blocking(&mut doc);
        self.apply_pin_electrical_types(&mut doc);
        self.studio_document = Some(doc.clone());
        if missing.is_empty() {
            Ok(doc)
        } else {
            Err(missing)
        }
    }

    fn undo_canvas(&mut self) {
        let before = self.editor.snapshot();
        self.editor.undo();
        if !self.editor.snapshot().content_eq(&before) {
            self.after_core_history_change();
        }
    }

    fn redo_canvas(&mut self) {
        let before = self.editor.snapshot();
        self.editor.redo();
        if !self.editor.snapshot().content_eq(&before) {
            self.after_core_history_change();
        }
    }

    fn clear_canvas_selection(&mut self) {
        self.editor.clear_selection();
    }

    /// Load a stored document onto the canvas. Returns `false` when the
    /// document could not be made canonical — the caller must NOT show the
    /// design in that case (see `open_design`): an empty canvas the user can
    /// edit and save is a slow overwrite of a design we failed to read.
    fn apply_document_to_canvas(&mut self, mut doc: SchematicDocument) -> bool {
        // P4: auto-migrate the legacy fake-hierarchy convention (hierarchical
        // "child/net" labels) into real sheet symbols + hierarchical ports before
        // anything downstream sees the document. Idempotent, so safe every load.
        tokito::models::migrate_legacy_hierarchy_v2(&mut doc);
        // P5: upgrade legacy fixed-length bus stubs into real routed buses, and
        // surface what happened so the user can fix defaulted/skipped stubs.
        self.surface_bus_migration(tokito::models::migrate_legacy_bus_stubs_v2(&mut doc));
        self.restore_symbol_cache(&doc);
        self.studio_document = Some(doc.clone());
        if let Err(error) = document::load_document(&mut self.editor, doc) {
            // Leave NOTHING behind: no stale projection, no cached document a
            // later save could write back from state we never actually loaded
            // (tokito#327).
            self.editor.reset_for_design_open();
            self.studio_document = None;
            self.studio_dirty = false;
            self.toasts.push_error(format!(
                "Could not open this schematic: {error}. The saved design was left \
                 untouched — nothing was loaded, so nothing can overwrite it."
            ));
            self.log_console(format!("Schematic load failed: {error}"));
            return false;
        }
        self.enrich_symbols_from_library();
        self.studio_dirty = false;
        true
    }

    /// Surface a P5 legacy bus-stub migration to the user: how many stubs were
    /// upgraded, how many were defaulted to a one-member group (needing real
    /// member semantics), and how many were skipped (left in the legacy list for
    /// the user to fix). Silent when nothing happened.
    fn surface_bus_migration(&mut self, report: tokito_schematic_core::BusMigrationReport) {
        if report.migrated.is_empty() && report.skipped.is_empty() {
            return;
        }
        let defaulted = report
            .migrated
            .iter()
            .filter(|bus| bus.single_member_group)
            .count();
        let migrated = report.migrated.len();
        if migrated > 0 {
            let mut message = format!(
                "Upgraded {migrated} legacy bus{} to routed buses.",
                if migrated == 1 { "" } else { "es" }
            );
            if defaulted > 0 {
                message.push_str(&format!(
                    " {defaulted} had no member info and were defaulted to single-member \
                     groups — give them real member names in the inspector."
                ));
            }
            self.toasts.push_success(message);
        }
        if !report.skipped.is_empty() {
            let skipped = report.skipped.len();
            self.toasts.push_warning(format!(
                "Skipped {skipped} legacy bus{} (unnamed, malformed, zero-length, or \
                 non-orthogonal) — they remain as legacy stubs to reconcile.",
                if skipped == 1 { "" } else { "es" }
            ));
        }
    }

    fn load_prompt_after_open(&mut self, design_id: Uuid) {
        self.editor.clear_history();
        let pool = self.pool.clone();
        // Intent rows used to seed `App::prompt` for the legacy Build flow.
        // The Build flow is gone; we still read the row so an `Err` surfaces
        // (DB unreachable, schema mismatch) but otherwise discard the body.
        match self
            .rt
            .block_on(async move { intent::get(&pool, design_id).await })
        {
            Ok(_) => {}
            Err(e) => self.set_err(e),
        }
    }

    fn log_console(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.console_lines.push(msg);
        const MAX: usize = 250;
        if self.console_lines.len() > MAX {
            let drain = self.console_lines.len() - MAX;
            self.console_lines.drain(0..drain);
        }
    }

    fn set_err(&mut self, e: impl std::fmt::Display) {
        let s = e.to_string();
        self.log_console(format!("[error] {s}"));
        // Errors surface as a sticky, dismissible error toast (tokito_ui
        // notification system) — no ad-hoc notice strip.
        self.toasts.push_error(s);
    }

    fn push_recent_design(&mut self, id: Uuid) {
        self.recent_design_ids.retain(|x| *x != id);
        self.recent_design_ids.insert(0, id);
        self.recent_design_ids.truncate(24);
    }

    fn refresh_bom(&mut self, design_id: Uuid) {
        let res = self
            .rt
            .block_on(async { tokito::store::bom::list_for_design(&self.pool, design_id).await });
        match res {
            Ok(lines) => {
                let missing: Vec<Uuid> = lines
                    .iter()
                    .map(|l| l.part_id)
                    .filter(|id| !self.part_cache.contains_key(id))
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                if !missing.is_empty() {
                    let map_res = self.rt.block_on(async {
                        tokito::store::parts::get_by_ids(&self.pool, &missing).await
                    });
                    if let Ok(map) = map_res {
                        for (id, p) in map {
                            self.part_cache.insert(id, p.mpn);
                        }
                    }
                }
                let part_ids: Vec<Uuid> = lines
                    .iter()
                    .map(|line| line.part_id)
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                let offers_res = self.rt.block_on(async {
                    tokito::store::offers::best_for_parts(&self.pool, &part_ids).await
                });
                if let Ok(offers) = offers_res {
                    self.offer_cache = offers;
                }
                self.bom_lines = lines;
                self.bom_loaded_for = Some(design_id);
                self.bom_dirty = false;
            }
            Err(e) => self.set_err(e),
        }
    }

    fn set_erc_note_from_slice(&mut self, w: &[tokito::models::ErcViolation]) {
        // ERC advisories are a live status, not a discrete event: route them
        // through a single keyed warning toast that updates in place (or
        // clears when the schematic is clean) rather than stacking duplicates.
        //
        // `ERC_MISSING_PART_ID` fires whenever an instance has no catalog
        // `part_id` — which is the normal state right after a chat-driven
        // design lands (the planner only emits topology; MPN / catalog
        // linkage is a separate user-triggered fill-in flow). Surfacing
        // those during the design phase is pure noise, so they're
        // filtered out here. They'll come back once the BOM-resolution
        // flow lands and stamps catalog UUIDs.
        let filtered: Vec<&tokito::models::ErcViolation> = w
            .iter()
            .filter(|v| v.code != "ERC_MISSING_PART_ID")
            .collect();
        if filtered.is_empty() {
            self.toasts.clear_keyed(ERC_TOAST_KEY);
            return;
        }
        let head: Vec<String> = filtered
            .iter()
            .take(4)
            .map(|v| format!("{}: {}", v.code, v.message))
            .collect();
        let mut s = format!("ERC advisory ({}): {}", filtered.len(), head.join(" | "));
        if filtered.len() > 4 {
            s.push_str(&format!(" (+{} more)", filtered.len() - 4));
        }
        self.toasts
            .set_keyed(ERC_TOAST_KEY, s, tokito_ui::components::ToastKind::Warning);
    }

    fn reload_projects(&mut self) {
        if self.projects_list_dirty {
            self.refresh_projects();
        }
        if let Some(pid) = self.active_project_id {
            self.connect_project_db_for_project(pid);
            self.apply_cached_companion_project(pid);
        } else {
            self.disconnect_project_db();
        }
        let user_id = self.user_id;
        let res = self.rt.block_on(async {
            if let Some(pid) = self.active_project_id {
                tokito::store::designs::list_for_project(&self.pool, pid, user_id, 100).await
            } else {
                tokito::store::designs::list_for_user(&self.pool, user_id, 100).await
            }
        });
        match res {
            Ok(rows) => {
                self.designs = rows;
                if self.companion_realtime_status
                    == tokito::services::realtime_sync::SyncStatus::Live
                {
                    self.publish_project_catalog();
                }
            }
            Err(e) => self.set_err(e),
        }
    }

    pub(crate) fn hovered_net_name(&self, ctx: &egui::Context) -> Option<String> {
        self.editor.hovered_net_at_pointer(ctx)
    }

    fn open_design(&mut self, design_id: Uuid) {
        if let Some(pid) = self.active_project_id {
            self.connect_project_db_for_project(pid);
        } else {
            self.connect_project_db_for_design(design_id);
        }
        let user_id = self.user_id;
        let res = self.rt.block_on(async {
            tokito::store::designs::assert_visible(&self.pool, design_id, user_id).await
        });
        let design = match res {
            Ok(d) => d,
            Err(e) => {
                self.set_err(e);
                return;
            }
        };

        let sch = self
            .rt
            .block_on(async { tokito::store::schematic::get_view(&self.pool, design_id).await });
        let stored_doc = self
            .rt
            .block_on(async { tokito::store::schematic_document::get(&self.pool, design_id).await })
            .ok()
            .flatten();

        match sch {
            Ok(sch) => {
                self.design_edit_name = design.name.clone();
                self.design_edit_desc = design.description.clone().unwrap_or_default();
                self.design_edit_notes = design.notes.clone().unwrap_or_default();
                self.design = Some(design);
                // Drop the outgoing design's state — canonical core included —
                // before either branch populates the canvas. Without this the
                // legacy branch below leaves the previous design's core
                // document in place and `commit_projection` writes it into
                // this design (tokito#327).
                self.editor.reset_for_design_open();
                self.studio_document = None;
                self.studio_dirty = false;
                if let Some(doc) = stored_doc {
                    if !self.apply_document_to_canvas(doc) {
                        // Refuse to open rather than show an editable empty
                        // canvas over a design we could not read: the user
                        // stays where they were, the design keeps its data.
                        self.design = None;
                        return;
                    }
                } else {
                    self.studio_document = None;
                    self.editor.net_labels.clear();
                    self.editor.junctions.clear();
                    self.editor.no_connects.clear();
                    self.editor.power_symbols.clear();
                    self.editor.text_items.clear();
                    self.editor.bus_paths.clear();
                    self.editor.bus_entries.clear();
                    self.editor.symbols = sch
                        .instances
                        .iter()
                        .map(|i| Sym {
                            uid: i.id,
                            ref_des: i.ref_des.clone(),
                            part_id: i.part_id,
                            pos: snap_world_pos(Pos2::new(
                                i.pos_x.unwrap_or(120.0) as f32,
                                i.pos_y.unwrap_or(120.0) as f32,
                            )),
                            rotation_deg: i.rotation as f32,
                            mirror: tokito::models::MirrorMode::None,
                            pins: vec!["1".to_string(), "2".to_string()],
                            footprint_ref: None,
                            symbol_id: None,
                            pin_layout: vec![],
                            pin_electrical: Default::default(),
                            value: String::new(),
                            fields: Default::default(),
                        })
                        .collect();

                    self.editor.wire_segments.clear();
                    self.editor.net_labels.clear();
                    self.editor.junctions.clear();
                    self.editor.no_connects.clear();
                    self.enrich_symbols_from_library();
                    for sym in &mut self.editor.symbols {
                        snap_symbol_pins_to_grid(sym);
                    }

                    let net_id_to_name: HashMap<Uuid, String> =
                        sch.nets.iter().map(|n| (n.id, n.name.clone())).collect();
                    let inst_id_to_ref: HashMap<Uuid, String> = sch
                        .instances
                        .iter()
                        .map(|i| (i.id, i.ref_des.clone()))
                        .collect();
                    let mut by_net: HashMap<Uuid, Vec<(Uuid, String)>> = HashMap::new();
                    for p in sch.pins {
                        by_net
                            .entry(p.net_id)
                            .or_default()
                            .push((p.instance_id, p.pin_name));
                    }
                    for (net_id, inst_pins) in by_net {
                        let net = net_id_to_name
                            .get(&net_id)
                            .cloned()
                            .unwrap_or_else(|| "NET".into());
                        let mut uniq: Vec<(Uuid, String)> = vec![];
                        for pair in inst_pins {
                            if !uniq.contains(&pair) {
                                uniq.push(pair);
                            }
                        }
                        let refs_pins = uniq.into_iter().filter_map(|(inst_id, pin_name)| {
                            inst_id_to_ref
                                .get(&inst_id)
                                .map(|ref_des| (ref_des.clone(), pin_name))
                        });
                        self.push_generated_net_from_refs(net, refs_pins);
                    }
                    self.editor.refresh_wire_connectivity();
                    if !self.editor.commit_projection() {
                        // Same rule as a failed document load: leave nothing
                        // half-built on the canvas and do not enter the design
                        // (tokito#327).
                        self.editor.reset_for_design_open();
                        self.studio_document = None;
                        self.studio_dirty = false;
                        self.design = None;
                        self.set_err(
                            "Could not migrate normalized schematic into the canonical core.",
                        );
                        return;
                    }
                    let mut doc = SchematicDocument::empty();
                    crate::editor::sheets::flush_active_sheet(
                        &self.editor,
                        &mut doc,
                        &self.part_cache,
                    );
                    self.embed_symbol_cache(&mut doc);
                    self.apply_pin_electrical_types(&mut doc);
                    self.studio_document = Some(doc);
                    self.studio_dirty = false;
                }

                self.clear_canvas_selection();
                self.editor.reset_view();
                self.load_prompt_after_open(design_id);
                self.push_recent_design(design_id);
                self.bom_dirty = true;
                self.log_console(format!(
                    "Opened schematic | {}",
                    self.design
                        .as_ref()
                        .map(|d| d.name.as_str())
                        .unwrap_or("design")
                ));
                self.route = Route::Studio { design_id };
                if !self.companion_has_design_resource(design_id) {
                    self.publish_design_resources(design_id);
                }
            }
            Err(e) => self.set_err(e),
        }
    }

    pub(crate) fn export_schematic_file(&mut self, kind: &str) {
        if self.export_blocked_by_erc() {
            self.set_err(
                "Export blocked: fix ERC errors before exporting (ERC strict mode is on).",
            );
            return;
        }
        let safe_name = self
            .design
            .as_ref()
            .map(|d| d.name.as_str())
            .unwrap_or("design")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>();
        let document = match self.graph_to_export_document() {
            Ok(doc) => doc,
            Err(missing) => {
                self.set_missing_export_symbols_error("Export", missing);
                return;
            }
        };
        let design_id = match self.route {
            Route::Studio { design_id } => design_id,
            _ => return,
        };
        let design_title = self
            .design
            .as_ref()
            .map(|d| d.name.as_str())
            .unwrap_or(&safe_name);
        let export_dir = self.export_dir_for_design(design_id);
        let _ = std::fs::create_dir_all(&export_dir);
        let ext = match kind {
            "svg" => "svg",
            "netlist" => "txt",
            "sexp_netlist" => "net",
            "pdf" => "pdf",
            "pdf_pack" => "pdf",
            "bom_csv" => "csv",
            "mcad" => "json",
            "bundle" => "zip",
            _ => "bin",
        };
        let dated = tokito::services::export_service::dated_filename(&safe_name, ext);
        let picked = rfd::FileDialog::new()
            .set_directory(&export_dir)
            .set_file_name(&dated)
            .save_file();
        let Some(target) = picked else {
            self.log_console("Export canceled.");
            return;
        };
        let result = match kind {
            "svg" => {
                let svg =
                    tokito::services::svg_export::document_to_svg_titled(&document, design_title);
                std::fs::write(&target, svg).map(|_| target)
            }
            "netlist" | "sexp_netlist" => {
                let (replace, _) = document.to_replace_schematic();
                let view = tokito::models::SchematicView::from_replace(design_id, &replace);
                let text = if kind == "sexp_netlist" {
                    tokito::services::sexp_netlist::export(&view)
                } else {
                    tokito::services::netlist::connectivity_text(&view)
                };
                std::fs::write(&target, text).map(|_| target)
            }
            "pdf" => {
                let pdf =
                    tokito::services::pdf_export::document_to_pdf_titled(&document, design_title);
                std::fs::write(&target, pdf).map(|_| target)
            }
            "pdf_pack" => {
                let csv = self.rt.block_on(async {
                    tokito::store::bom::csv_export(&self.pool, design_id).await
                });
                let erc = self.erc_violations.clone();
                match csv {
                    Ok(bom_csv) => {
                        let pdf = tokito::services::pdf_export::document_to_pdf_pack(
                            &document,
                            design_title,
                            &bom_csv,
                            &erc,
                        );
                        std::fs::write(&target, pdf).map(|_| target)
                    }
                    Err(e) => Err(std::io::Error::other(e.to_string())),
                }
            }
            "bom_csv" => {
                let csv = self.rt.block_on(async {
                    tokito::store::bom::csv_export(&self.pool, design_id).await
                });
                match csv {
                    Ok(text) => std::fs::write(&target, text).map(|_| target),
                    Err(e) => Err(std::io::Error::other(e.to_string())),
                }
            }
            "bundle" => {
                let (replace, _) = document.to_replace_schematic();
                let view = tokito::models::SchematicView::from_replace(design_id, &replace);
                match self
                    .rt
                    .block_on(async { tokito::store::bom::csv_export(&self.pool, design_id).await })
                {
                    Ok(csv) => {
                        let mcad = tokito::services::mcad_export::document_handoff_json(
                            &document,
                            design_title,
                        );
                        match tokito::services::export_bundle::write_design_exports_zip(
                            &export_dir,
                            &safe_name,
                            &document,
                            &view,
                            &csv,
                            Some(&mcad),
                        ) {
                            Ok(w) => {
                                let zip_path = w.zip_path.unwrap_or_else(|| {
                                    export_dir.join(format!("{safe_name}_bundle.zip"))
                                });
                                if zip_path == target {
                                    Ok(zip_path)
                                } else {
                                    std::fs::copy(&zip_path, &target).map(|_| target)
                                }
                            }
                            Err(e) => Err(std::io::Error::other(e.to_string())),
                        }
                    }
                    Err(e) => Err(std::io::Error::other(e.to_string())),
                }
            }
            "mcad" => {
                let json =
                    tokito::services::mcad_export::document_handoff_json(&document, design_title);
                std::fs::write(&target, json).map(|_| target)
            }
            _ => return,
        };
        match result {
            Ok(path) => {
                self.log_console(format!("Exported {}", path.display()));
                self.toast_ok(format!(
                    "Exported {}",
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("file")
                ));
                self.open_path_after_export(path.as_path());
                crate::util::reveal_in_folder(path.as_path());
            }
            Err(e) => self.set_err(format!("Export failed: {e}")),
        }
    }

    fn save_schematic(&mut self, design_id: Uuid) {
        self.persist_schematic(design_id, true);
    }

    fn autosave_schematic(&mut self, design_id: Uuid, reason: &str) {
        if !self.studio_dirty {
            return;
        }
        if self.persist_schematic(design_id, false) {
            self.log_console(format!("Autosaved schematic ({reason})."));
        }
    }

    fn persist_schematic(&mut self, design_id: Uuid, log_success: bool) -> bool {
        let mut document = self.graph_to_document();
        let (body, document_diagnostics) = document.to_replace_schematic();
        let warns = tokito::services::schematic_validate::erc_full_with_options(
            &body,
            &document,
            self.erc_strict(),
        );
        self.erc_violations = warns.clone();
        // Strip MISSING_PART_ID before generating canvas markers — keep
        // it out of the dots on the schematic. The full list still lives
        // in self.erc_violations for the Messages panel + tally.
        let visible_warns: Vec<tokito::models::ErcViolation> = warns
            .iter()
            .filter(|v| v.code != "ERC_MISSING_PART_ID")
            .cloned()
            .collect();
        document.erc_markers = tokito::services::schematic_validate::violations_to_erc_markers(
            &visible_warns,
            tokito::models::DEFAULT_SHEET_ID,
            (120.0, 80.0),
        );
        self.editor.erc_markers = document
            .erc_markers
            .iter()
            .map(|m| crate::editor::ErcMarkerOnCanvas {
                code: m.code.clone(),
                message: m.message.clone(),
                severity: m.severity.clone(),
                position: Pos2::new(m.position.x as f32, m.position.y as f32),
                instance_ref: m.instance_ref.clone(),
                net_name: m.net_name.clone(),
            })
            .collect();
        if let Err(error) = self.editor.core.publish_derived_v2(&document) {
            self.studio_dirty = true;
            self.set_err(format!("Could not publish validated schematic: {error}"));
            return false;
        }
        let res = self.rt.block_on(async {
            tokito::store::schematic::replace_with_document(&self.pool, design_id, body, &document)
                .await
        });
        match res {
            Ok(()) => {
                self.studio_dirty = false;
                if let Some(project_id) = self.active_project_id {
                    if let Ok(payload) = serde_json::to_value(&document) {
                        self.queue_sync_resource(project_id, Some(design_id), "schematic", payload);
                    }
                }
                self.set_erc_note_from_slice(&warns);
                for diagnostic in document_diagnostics {
                    self.log_console(format!(
                        "[document] {}: {}",
                        diagnostic.code, diagnostic.message
                    ));
                }
                if log_success {
                    self.log_console("Saved schematic to board.".to_string());
                }
                true
            }
            Err(e) => {
                self.studio_dirty = true;
                self.toasts.clear_keyed(ERC_TOAST_KEY);
                self.set_err(e);
                false
            }
        }
    }

    pub(crate) fn poll_async_jobs(&mut self, ctx: &egui::Context) {
        // While symbol geometry is streaming in from the hosted catalog
        // (#149), keep repainting so lazily-resolved symbols appear as they
        // land — the store's `on_ready` hook is a no-op (no egui Context at
        // construction), so we poll its in-flight count here instead.
        let pending_symbol_fetches = self
            .base_symbols
            .as_ref()
            .map(|lib| lib.pending_fetches())
            .unwrap_or(0);
        if pending_symbol_fetches > 0 {
            self.symbol_fetch_sync_pending = true;
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        } else if self.symbol_fetch_sync_pending {
            self.symbol_fetch_sync_pending = false;
            self.enrich_symbols_from_library();
            ctx.request_repaint();
        }

        // Chat poller — drains Runner events posted by the spawn helper in
        // `app/studio/chat/run.rs`. Must run on the egui thread; mutation
        // of `ChatState` is single-owner.
        self.poll_chat_events(ctx);

        // Exact Add-by-MPN resolution performs catalog and database I/O on the
        // Tokio runtime, then hands the resolved geometry back to egui here.
        self.poll_add_mpn_resolution(ctx);
        self.poll_dsvire();

        // Opportunistic Tokito Cloud session refresh, once on the first frame
        // (fire-and-forget; a 401 clears the session).
        if self.cloud_refresh_pending {
            self.cloud_refresh_pending = false;
            self.cloud_refresh_session(ctx);
        }
        self.poll_cloud_auth(ctx);
        self.poll_companion_sync(ctx);
        self.ensure_companion_realtime(ctx);
        self.poll_companion_realtime(ctx);
    }

    pub(crate) fn apply_pending_edit_batch(&mut self) -> ApplyEditBatchOutcome {
        let Some(batch) = self.pending_edit_batch.take() else {
            return ApplyEditBatchOutcome::default();
        };
        let selected = self.pending_edit_selected.clone();
        let selected_indices: Vec<usize> = selected
            .iter()
            .enumerate()
            .filter_map(|(idx, on)| (*on && idx < batch.ops.len()).then_some(idx))
            .collect();
        if selected_indices.is_empty() {
            self.pending_edit_selected.clear();
            self.log_console("No schematic edits selected.".to_string());
            return ApplyEditBatchOutcome::default();
        }
        if let Some(reason) = self.selected_schematic_batch_connectivity_error(&batch, &selected) {
            self.pending_edit_batch = Some(batch);
            self.pending_edit_selected = selected;
            self.set_err(reason);
            return ApplyEditBatchOutcome {
                applied: Vec::new(),
                rejected: selected_indices,
            };
        }
        let was_dirty = self.studio_dirty;
        let batch_before = self.editor.snapshot();
        self.before_canvas_edit();
        let mut layout_movable_refs: HashSet<String> = HashSet::new();
        let mut outcome = ApplyEditBatchOutcome {
            applied: Vec::new(),
            rejected: selected_indices.clone(),
        };
        // Wire drawing waits until symbols sit at their final laid-out
        // positions. Drawing first and relaxing the layout after dragged the
        // pin-anchored endpoints of the fresh (not-yet-in-core, so never
        // rerouted) segments diagonal, and core rejected the whole projection
        // (NonOrthogonalEdge) — the "Apply selected did not change the
        // schematic" bug.
        let mut deferred_connects: Vec<(usize, String, Vec<(String, String)>)> = Vec::new();
        // Pin names this batch actually wires, per refdes. When a requested
        // part cannot be resolved we build the placeholder from THESE names
        // instead of a generic 2-pin part, so every net still binds to a
        // distinct pin (tokito#323).
        let mut referenced_pins: HashMap<String, Vec<String>> = HashMap::new();
        for (idx, op) in batch.ops.iter().enumerate() {
            if !selected.get(idx).copied().unwrap_or(false) {
                continue;
            }
            if let tokito::models::SchematicEditOp::ConnectPins { pins, .. } = op {
                for (ref_des, pin_name) in pins {
                    let entry = referenced_pins.entry(ref_des.clone()).or_default();
                    if !entry.contains(pin_name) {
                        entry.push(pin_name.clone());
                    }
                }
            }
        }
        // Parts the planner asked for that the catalog could not supply —
        // reported once, at the end, naming each part (tokito#323).
        let mut unresolved_parts: Vec<(String, String)> = Vec::new();
        let mut placeholder_fields: HashMap<String, String> = HashMap::new();
        for (idx, op) in batch.ops.into_iter().enumerate() {
            if !selected.get(idx).copied().unwrap_or(false) {
                continue;
            }
            if let tokito::models::SchematicEditOp::ConnectPins { net_name, pins, .. } = op {
                deferred_connects.push((idx, net_name, pins));
                continue;
            }
            let op_before = self.editor.snapshot();
            match op {
                tokito::models::SchematicEditOp::AddInstance {
                    ref_des,
                    part_id,
                    symbol_id,
                    value,
                    position,
                    rotation,
                    ..
                } => {
                    let prefix: String = ref_des
                        .chars()
                        .take_while(|c| c.is_ascii_alphabetic())
                        .collect();
                    let prefix = if prefix.is_empty() {
                        "U".to_string()
                    } else {
                        prefix
                    };
                    if let Some(id) = part_id {
                        self.ensure_part_cache_entry(id);
                    }
                    let resolved =
                        self.resolve_placement_for_instance(part_id, &prefix, symbol_id.as_deref());
                    let (symbol_id, mut pin_layout) = (resolved.symbol_id, resolved.pin_layout);
                    if let Some(requested) = resolved.unresolved_request {
                        // The catalog could not supply the requested part.
                        // Build a placeholder carrying the pins this batch
                        // wires to `ref_des` so the netlist still comes out
                        // right, instead of substituting a different part and
                        // silently dropping every connection (tokito#323).
                        let wanted = referenced_pins.get(&ref_des).cloned().unwrap_or_default();
                        let names = if wanted.is_empty() {
                            vec!["1".to_string(), "2".to_string()]
                        } else {
                            wanted
                        };
                        pin_layout = crate::canvas::placeholder_pin_layout(&names);
                        unresolved_parts.push((ref_des.clone(), requested.clone()));
                        placeholder_fields.insert(ref_des.clone(), requested);
                    }
                    let pins: Vec<String> = if pin_layout.is_empty() {
                        vec!["1".into(), "2".into()]
                    } else {
                        pin_layout.iter().map(|(n, _, _)| n.clone()).collect()
                    };
                    let value = value.unwrap_or_else(|| {
                        self.placement_value_for(
                            symbol_id.as_deref(),
                            &prefix,
                            part_id.and_then(|id| self.part_cache.get(&id).map(String::as_str)),
                        )
                    });
                    // Look up per-pin electrical type from the catalog so
                    // ERC can classify single-pin nets correctly (passive /
                    // no_connect / unspecified pins aren't floating stubs).
                    // Empty map when the symbol_id isn't in the warm cache
                    // — ERC defaults to Unspecified.
                    let pin_electrical: std::collections::HashMap<
                        String,
                        tokito::models::ElectricalPinType,
                    > = symbol_id
                        .as_deref()
                        .and_then(|id| {
                            self.base_symbols
                                .as_ref()
                                .map(|lib| lib.pin_electrical_for(id).into_iter().collect())
                        })
                        .unwrap_or_default();
                    let mut sym = Sym {
                        uid: Uuid::new_v4(),
                        ref_des: ref_des.clone(),
                        part_id,
                        pos: snap_world_pos(Pos2::new(position.x as f32, position.y as f32)),
                        rotation_deg: rotation as f32,
                        mirror: tokito::models::MirrorMode::None,
                        pins,
                        footprint_ref: None,
                        symbol_id,
                        pin_layout,
                        pin_electrical,
                        value,
                        fields: Default::default(),
                    };
                    // Mark a placeholder so library enrichment leaves its
                    // synthesized pins alone — re-resolving by prefix would
                    // hand back a generic and destroy the pins the nets bind
                    // to, reintroducing tokito#323 on the next pass.
                    if let Some(requested) = placeholder_fields.get(&ref_des) {
                        sym.fields
                            .insert(MISSING_SYMBOL_FIELD.to_string(), requested.clone());
                    }
                    snap_symbol_pins_to_grid(&mut sym);
                    layout_movable_refs.insert(ref_des.clone());
                    self.editor.symbols.push(sym);
                }
                tokito::models::SchematicEditOp::RemoveInstance { ref_des, .. } => {
                    self.editor.remove_symbol_by_refdes(&ref_des);
                }
                // ConnectPins is intercepted before the match and deferred
                // until after layout; unreachable here but kept exhaustive.
                tokito::models::SchematicEditOp::ConnectPins { net_name, pins, .. } => {
                    self.push_generated_net_from_refs(net_name, pins);
                }
                tokito::models::SchematicEditOp::SetInstanceField {
                    ref_des,
                    field,
                    value,
                    ..
                } => {
                    if let Some(sym) = self
                        .editor
                        .symbols
                        .iter_mut()
                        .find(|s| s.ref_des == ref_des)
                    {
                        if field.eq_ignore_ascii_case("footprint") {
                            sym.footprint_ref = Some(value);
                        } else if field.eq_ignore_ascii_case("value") {
                            sym.value = value;
                        }
                    }
                }
                tokito::models::SchematicEditOp::MoveInstance {
                    ref_des, dx, dy, ..
                } => {
                    if self
                        .editor
                        .move_symbol_by_delta(&ref_des, egui::vec2(dx as f32, dy as f32))
                    {
                        layout_movable_refs.insert(ref_des);
                    }
                }
                tokito::models::SchematicEditOp::RotateInstance {
                    ref_des, degrees, ..
                } => {
                    if self.editor.rotate_symbol_by_delta(&ref_des, degrees as f32) {
                        layout_movable_refs.insert(ref_des);
                    }
                }
                tokito::models::SchematicEditOp::DisconnectPin {
                    ref_des, pin_name, ..
                } => {
                    self.editor.disconnect_pin(&ref_des, &pin_name);
                }
                tokito::models::SchematicEditOp::RenameNet { from, to, .. } => {
                    self.editor.rename_net_in_place(&from, &to);
                }
                tokito::models::SchematicEditOp::RenameInstance {
                    from_ref_des,
                    to_ref_des,
                    ..
                } => {
                    if self
                        .editor
                        .rename_symbol_in_place(&from_ref_des, &to_ref_des)
                    {
                        layout_movable_refs.insert(to_ref_des);
                    }
                }
                tokito::models::SchematicEditOp::SwapPart {
                    ref_des,
                    new_part_id,
                    ..
                } => {
                    if self.apply_part_swap_to_symbol(&ref_des, new_part_id) {
                        layout_movable_refs.insert(ref_des);
                    }
                }
            }
            if !self.editor.snapshot().content_eq(&op_before) {
                outcome.applied.push(idx);
            }
        }
        if !layout_movable_refs.is_empty() {
            self.cleanup_generated_symbol_layout(Some(&layout_movable_refs));
        }
        // Intent-vs-outcome gate: a connect op names (refdes, pin). If the
        // placed symbol has no such pin the connection cannot bind — the label
        // lands on a fallback offset instead, which is how unrelated nets ended
        // up stacked on one coordinate. Widen a placeholder to carry the pin;
        // for a real part, record the miss so the op is reported as NOT applied
        // rather than counted as success (tokito#323).
        let mut unbound_pins: Vec<(String, String)> = Vec::new();
        let mut repaired_pins: Vec<(String, String, String)> = Vec::new();
        for (idx, net_name, pins) in deferred_connects {
            let mut pins = pins;
            for (ref_des, pin_name) in pins.iter_mut() {
                let Some(sym) = self.editor.symbols.iter().find(|s| s.ref_des == *ref_des) else {
                    continue;
                };
                if sym.pins.iter().any(|p| p == pin_name) {
                    continue;
                }
                // The pin does not exist under that exact string. Before
                // treating it as a failure, resolve the intent: the planner
                // may have written a pin's function name, or `Pin_1` for `1`.
                let canonical = sym.symbol_id.as_deref().and_then(|id| {
                    self.base_symbols
                        .as_ref()
                        .and_then(|lib| lib.canonical_pin_key(id, pin_name))
                });
                if let Some(key) = canonical.filter(|k| sym.pins.iter().any(|p| p == k)) {
                    repaired_pins.push((ref_des.clone(), pin_name.clone(), key.clone()));
                    *pin_name = key;
                    continue;
                }
                let is_placeholder = sym.fields.contains_key(MISSING_SYMBOL_FIELD);
                if is_placeholder {
                    // Our own placeholder exists to carry whatever the design
                    // wires, so grow it rather than drop the net.
                    if let Some(sym) = self
                        .editor
                        .symbols
                        .iter_mut()
                        .find(|s| s.ref_des == *ref_des)
                    {
                        sym.pins.push(pin_name.clone());
                        sym.pin_layout = crate::canvas::placeholder_pin_layout(&sym.pins);
                    }
                } else {
                    unbound_pins.push((ref_des.clone(), pin_name.clone()));
                }
            }
            let op_before = self.editor.snapshot();
            self.push_generated_net_from_refs(net_name, pins);
            if !self.editor.snapshot().content_eq(&op_before) {
                outcome.applied.push(idx);
            }
        }
        outcome.applied.sort_unstable();
        if self.editor.snapshot().content_eq(&batch_before) {
            self.editor.discard_last_undo_snapshot_if(&batch_before);
            outcome.applied.clear();
            outcome.rejected = selected_indices;
            self.pending_edit_selected.clear();
            self.studio_dirty = was_dirty;
            self.log_console("Selected schematic edits did not change the canvas.".to_string());
            return outcome;
        }
        outcome
            .rejected
            .retain(|idx| !outcome.applied.contains(idx));
        self.pending_edit_selected.clear();
        self.after_canvas_geometry_change();
        if let Route::Studio { design_id } = self.route {
            self.autosave_schematic(design_id, "chat apply");
        }
        // Never let a missing part pass as a successful placement: name each
        // one, so "the catalog doesn't have this" can't masquerade as a
        // finished design (tokito#323).
        // Pins the plan asked to wire that do not exist on the placed part —
        // the "we asked for X and got Y" case that used to vanish into a
        // collapsed label stack. Name them; never let this pass as success.
        if !repaired_pins.is_empty() {
            let detail = repaired_pins
                .iter()
                .map(|(ref_des, from, to)| format!("{ref_des}.{from}→{to}"))
                .collect::<Vec<_>>()
                .join(", ");
            self.log_console(format!("Matched pin names to the symbol: {detail}"));
        }
        if !unbound_pins.is_empty() {
            let detail = unbound_pins
                .iter()
                .map(|(ref_des, pin)| format!("{ref_des}.{pin}"))
                .collect::<Vec<_>>()
                .join(", ");
            self.toasts.push_error(format!(
                "{} connection(s) could not be made — no such pin on the placed part: {detail}. \
                 The net names are right; the pin names do not match this symbol.",
                unbound_pins.len()
            ));
            self.log_console(format!("Unbound pins (no such pin on symbol): {detail}"));
        }
        if !unresolved_parts.is_empty() {
            let detail = unresolved_parts
                .iter()
                .map(|(ref_des, part)| format!("{ref_des} ({part})"))
                .collect::<Vec<_>>()
                .join(", ");
            self.toasts.push_warning(format!(
                "{} part(s) are not in the catalog: {detail}. Placeholders were placed with the \
                 pins your nets use — the connections are correct, the symbols are not.",
                unresolved_parts.len()
            ));
            self.log_console(format!("Unresolved catalog parts: {detail}"));
        }
        self.log_console(format!(
            "Applied {} schematic edit(s); Undo reverts the batch.",
            outcome.applied.len()
        ));
        outcome
    }

    fn ensure_part_cache_entry(&mut self, part_id: Uuid) -> Option<String> {
        if let Some(mpn) = self.part_cache.get(&part_id) {
            return Some(mpn.clone());
        }
        let part = self
            .rt
            .block_on(tokito::store::parts::get_by_id(&self.pool, part_id))
            .ok()?;
        self.part_cache.insert(part.id, part.mpn.clone());
        Some(part.mpn)
    }

    fn apply_part_swap_to_symbol(&mut self, ref_des: &str, new_part_id: Uuid) -> bool {
        let Some(idx) = self
            .editor
            .symbols
            .iter()
            .position(|s| s.ref_des == ref_des)
        else {
            return false;
        };
        let Some(mpn) = self.ensure_part_cache_entry(new_part_id) else {
            return false;
        };
        let prefix: String = self.editor.symbols[idx]
            .ref_des
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        let prefix = if prefix.is_empty() {
            "U".to_string()
        } else {
            prefix
        };
        let (symbol_id, pin_layout) =
            self.resolve_symbol_for_instance(Some(new_part_id), &prefix, None);
        let value = self.placement_value_for(symbol_id.as_deref(), &prefix, Some(mpn.as_str()));
        let pins: Vec<String> = if pin_layout.is_empty() {
            self.editor.symbols[idx].pins.clone()
        } else {
            pin_layout.iter().map(|(n, _, _)| n.clone()).collect()
        };
        let moved_refs = HashSet::from([ref_des.to_string()]);
        self.editor.prepare_wires_for_symbol_move(&moved_refs);
        let sym = &mut self.editor.symbols[idx];
        sym.part_id = Some(new_part_id);
        if symbol_id.is_some() {
            sym.symbol_id = symbol_id;
        }
        if !pin_layout.is_empty() {
            sym.pin_layout = pin_layout;
            sym.pins = pins;
            snap_symbol_pins_to_grid(sym);
        }
        sym.value = value;
        self.editor.sync_wires_after_symbol_move();
        self.editor.finish_symbol_move();
        true
    }

    fn resolve_symbol_for_instance(
        &self,
        part_id: Option<Uuid>,
        prefix: &str,
        meta_symbol_id: Option<&str>,
    ) -> (Option<String>, Vec<(String, f32, f32)>) {
        let resolved = self.resolve_placement_for_instance(part_id, prefix, meta_symbol_id);
        (resolved.symbol_id, resolved.pin_layout)
    }

    /// As [`Self::resolve_symbol_for_instance`], but also reports a specific
    /// part that was requested and is unavailable (tokito#323).
    fn resolve_placement_for_instance(
        &self,
        part_id: Option<Uuid>,
        prefix: &str,
        meta_symbol_id: Option<&str>,
    ) -> crate::base_symbols::ResolvedPlacement {
        let mpn = part_id.and_then(|id| self.part_cache.get(&id).map(String::as_str));
        let Some(lib) = self.base_symbols.as_ref() else {
            return Default::default();
        };
        lib.resolve_placement(meta_symbol_id, mpn, prefix)
    }

    /// Attach library graphics and pin layouts to symbols missing metadata (e.g. after AI build).
    fn enrich_symbols_from_library(&mut self) {
        let Some(lib) = self.base_symbols.as_ref() else {
            return;
        };
        let moved_refs: HashSet<String> = self
            .editor
            .symbols
            .iter()
            .map(|sym| sym.ref_des.clone())
            .collect();
        self.editor.prepare_wires_for_symbol_move(&moved_refs);
        let mut recovered_parts: Vec<(String, String)> = Vec::new();
        for sym in &mut self.editor.symbols {
            // A placeholder's pins were synthesized from the nets that bind to
            // it. Re-resolving by PREFIX would return a generic and overwrite
            // them, silently dropping those connections again (tokito#323) —
            // so a placeholder is never enriched that way. But the part it
            // stands in for may simply have been unreachable at the time, and
            // without this retry the flag never cleared: one transient blip
            // baked a permanent placeholder into the design (tokito#330).
            if let Some(requested) = sym.fields.get(MISSING_SYMBOL_FIELD).cloned() {
                let recovered = lib.resolve_placement(Some(&requested), None, "");
                match (recovered.symbol_id, recovered.pin_layout) {
                    (Some(id), layout) if !layout.is_empty() => {
                        sym.symbol_id = Some(id);
                        sym.pin_layout = layout;
                        sym.pins = sym.pin_layout.iter().map(|(n, _, _)| n.clone()).collect();
                        sym.fields.remove(MISSING_SYMBOL_FIELD);
                        recovered_parts.push((sym.ref_des.clone(), requested));
                    }
                    _ => {}
                }
                continue;
            }
            let prefix: String = sym
                .ref_des
                .chars()
                .take_while(|c| c.is_ascii_alphabetic())
                .collect();
            let prefix = if prefix.is_empty() {
                "U".to_string()
            } else {
                prefix
            };
            let mpn = sym
                .part_id
                .and_then(|id| self.part_cache.get(&id).map(|s| s.as_str()));
            let (symbol_id, pin_layout) =
                lib.resolve_for_placement(sym.symbol_id.as_deref(), mpn, &prefix);
            if sym.symbol_id.is_none() {
                sym.symbol_id = symbol_id;
            }
            let layout_tiny = sym.pin_layout.is_empty()
                || sym
                    .pin_layout
                    .iter()
                    .map(|(_, x, y)| x.abs().max(y.abs()))
                    .fold(0.0_f32, f32::max)
                    < 20.0;
            // NEVER replace real geometry with nothing. A failed resolve now
            // yields an EMPTY layout (it no longer substitutes a generic), and
            // enrichment runs on every load — so without this guard, opening an
            // existing design while the catalog is unreachable wipes its pin
            // geometry and the autosave that follows writes the damage back
            // (tokito#323).
            if !pin_layout.is_empty() && (sym.symbol_id.is_some() || layout_tiny) {
                sym.pin_layout = pin_layout.clone();
            }
            if sym.pins.is_empty() && !sym.pin_layout.is_empty() {
                sym.pins = sym.pin_layout.iter().map(|(n, _, _)| n.clone()).collect();
            }
        }
        let lib = self.base_symbols.as_ref();
        for sym in &mut self.editor.symbols {
            if sym.value.is_empty() {
                let prefix: String = sym
                    .ref_des
                    .chars()
                    .take_while(|c| c.is_ascii_alphabetic())
                    .collect();
                let prefix = if prefix.is_empty() {
                    "U".to_string()
                } else {
                    prefix
                };
                let mpn = sym
                    .part_id
                    .and_then(|id| self.part_cache.get(&id).map(|s| s.as_str()));
                sym.value =
                    placement_value_for_symbols(lib, sym.symbol_id.as_deref(), &prefix, mpn);
            }
        }
        // A symbol left without a resolved layout falls back to synthetic pin
        // positions (canvas::symbol_pin_local_offset) — legal, but the user
        // A placeholder that recovered its real part is worth saying out loud:
        // the user was told it was a placeholder, so they must be told when it
        // stops being one (tokito#330).
        if !recovered_parts.is_empty() {
            let detail = recovered_parts
                .iter()
                .map(|(ref_des, part)| format!("{ref_des} ({part})"))
                .collect::<Vec<_>>()
                .join(", ");
            self.toasts.push_success(format!(
                "{} placeholder(s) resolved to the real part: {detail}.",
                recovered_parts.len()
            ));
            self.log_console(format!("Placeholders recovered: {detail}"));
        }
        // must know their part didn't resolve rather than silently getting
        // guessed pin geometry (tokito#319).
        let unresolved: Vec<String> = self
            .editor
            .symbols
            .iter()
            .filter(|sym| sym.pin_layout.is_empty())
            .map(|sym| sym.ref_des.clone())
            .collect();
        if !unresolved.is_empty() {
            let list = unresolved.join(", ");
            self.toasts.push_warning(format!(
                "No symbol geometry resolved for {list} — pins are placeholders."
            ));
            self.log_console(format!(
                "Catalog could not resolve pin layouts for: {list}."
            ));
        }
        // Layouts may have been re-projected from the library: re-derive
        // anchored wire endpoints and the net graph from the new geometry.
        self.editor.sync_wires_after_symbol_move();
        self.editor.finish_symbol_move();
        self.editor.commit_projection();
    }

    fn cleanup_generated_symbol_layout(&mut self, movable_refs: Option<&HashSet<String>>) -> bool {
        let moved_refs: HashSet<String> = movable_refs.cloned().unwrap_or_else(|| {
            self.editor
                .symbols
                .iter()
                .map(|sym| sym.ref_des.clone())
                .collect()
        });
        self.editor.prepare_wires_for_symbol_move(&moved_refs);
        let moved = crate::editor::layout_cleanup::relax_symbol_layout(
            &mut self.editor.symbols,
            movable_refs,
        );
        if moved {
            self.editor.sync_wires_after_symbol_move();
            self.editor.finish_symbol_move();
            self.editor.request_zoom_fit();
        } else {
            self.editor.finish_symbol_move();
        }
        moved
    }

    fn placement_value_for(
        &self,
        symbol_id: Option<&str>,
        prefix: &str,
        part_mpn: Option<&str>,
    ) -> String {
        placement_value_for_symbols(self.base_symbols.as_ref(), symbol_id, prefix, part_mpn)
    }

    fn selected_schematic_batch_connectivity_error(
        &self,
        batch: &SchematicEditBatch,
        selected: &[bool],
    ) -> Option<String> {
        let mut added_instances = 0usize;
        let mut connect_ops = 0usize;
        for (op, on) in batch.ops.iter().zip(selected.iter()) {
            if !*on {
                continue;
            }
            match op {
                tokito::models::SchematicEditOp::AddInstance { .. } => {
                    added_instances += 1;
                }
                tokito::models::SchematicEditOp::ConnectPins { pins, .. }
                    if pins
                        .iter()
                        .map(|(ref_des, _)| ref_des)
                        .collect::<HashSet<_>>()
                        .len()
                        >= 2 =>
                {
                    connect_ops += 1;
                }
                _ => {}
            }
        }
        if self.editor.symbols.is_empty() && added_instances > 1 && connect_ops == 0 {
            Some(unwired_generated_schematic_message())
        } else {
            None
        }
    }

    pub(crate) fn cut_selection(&mut self) {
        if self.editor.copy_selection() && self.editor.delete_selected() {
            self.after_canvas_geometry_change();
        }
    }

    pub(crate) fn paste_selection(&mut self) {
        let n = self.editor.paste_clipboard();
        self.surface_ripper_skips();
        if n > 0 {
            self.after_canvas_geometry_change();
            self.log_console(format!("Pasted {n} item(s)."));
        }
    }

    /// Toast rippers dropped by paste/duplicate because their bus wasn't part
    /// of the copied selection — the drop is correct (a ripper can't exist
    /// without its bus) but must never be silent.
    fn surface_ripper_skips(&mut self) {
        let skipped = self.editor.take_paste_ripper_skips();
        if skipped > 0 {
            let (plural, poss) = if skipped == 1 {
                ("", "its")
            } else {
                ("s", "their")
            };
            self.toasts.push_warning(format!(
                "{skipped} ripper{plural} skipped: {poss} bus was not part of the selection."
            ));
        }
    }

    pub(crate) fn duplicate_selection(&mut self) {
        if self.editor.selected_syms.is_empty() {
            if let Some(rd) = self.editor.selected_sym.clone() {
                self.editor.selected_syms.insert(rd);
            }
        }
        if !self.editor.has_selection() {
            return;
        }
        self.before_canvas_edit();
        let n = self
            .editor
            .duplicate_selected_symbols(egui::Vec2::new(crate::canvas::GRID_PX * 2.0, 0.0));
        self.surface_ripper_skips();
        if n > 0 {
            self.after_canvas_geometry_change();
            self.log_console(format!("Duplicated {n} symbol(s)."));
        }
    }

    pub(crate) fn place_generic_symbol(&mut self, prefix: &str) {
        let (symbol_id, pin_layout) = self
            .base_symbols
            .as_ref()
            .and_then(|lib| lib.default_for_prefix(prefix))
            .map(|(id, pins)| (Some(id), pins))
            .unwrap_or((None, vec![]));
        let default_value = symbol_id
            .as_deref()
            .and_then(|id| {
                self.base_symbols
                    .as_ref()
                    .map(|lib| lib.default_value_for(id))
            })
            .unwrap_or_else(|| crate::component_value::default_value_for_library_id(prefix));
        let pin_electrical = symbol_id
            .as_deref()
            .and_then(|id| {
                self.base_symbols
                    .as_ref()
                    .map(|lib| lib.pin_electrical_for(id))
            })
            .unwrap_or_default();
        self.editor.place_request = Some(PlaceSymbolRequest {
            prefix: prefix.to_string(),
            part_id: None,
            symbol_id,
            pin_layout,
            pin_electrical,
            default_value,
            footprint_ref: None,
            fields: Default::default(),
        });
        self.editor.tool = CanvasTool::PlaceSymbol;
    }

    pub(crate) fn discard_pending_edit_batch(&mut self) {
        self.pending_edit_batch = None;
        self.pending_edit_selected.clear();
        self.log_console("Discarded proposed build edits.");
    }

    /// Look up the active chat thread for a design, returning `None` if the
    /// design has no chat state yet. Single source of truth for the
    /// workshop-vs-per-design branch; three pre-fix-up callsites duplicated
    /// the same six lines of pattern matching (red-team #3).
    pub(crate) fn active_chat_thread_mut(
        &mut self,
        design_id: uuid::Uuid,
    ) -> Option<&mut crate::app::studio::chat::Thread> {
        let active = self.chat.ensure_active(design_id);
        if active == crate::app::studio::chat::workshop_thread_id() {
            Some(self.chat.workshop_mut())
        } else {
            self.chat
                .per_design
                .get_mut(&design_id)
                .and_then(|threads| threads.iter_mut().find(|t| t.id == active))
        }
    }

    /// Apply a chat-suggested edit batch by routing it through the shared
    /// pending-edit apply path. The card status reflects actual schematic
    /// mutation, not just which checkboxes were selected.
    pub(crate) fn apply_chat_suggestion(
        &mut self,
        design_id: uuid::Uuid,
        thread_id: uuid::Uuid,
        entry_id: uuid::Uuid,
        op_selected: &[bool],
        ctx: &egui::Context,
    ) {
        use crate::app::studio::chat::{ChatEntry, SuggestionStatus};
        use tokito::services::runner::SuggestionPayload;

        // Locate the exact thread that rendered the card. Subchats are
        // independently routable, so Apply must not depend on whatever is
        // active by the time this frame's post-render mutations run.
        let Some(thread) = self.chat.thread_mut(design_id, thread_id) else {
            return;
        };
        let Some(entry_idx) = thread.entries.iter().position(|e| e.id() == entry_id) else {
            return;
        };
        let (payload_clone, turn_id) = match &thread.entries[entry_idx] {
            ChatEntry::SuggestionCard {
                payload, turn_id, ..
            } => (payload.clone(), *turn_id),
            _ => return,
        };

        // Staleness check (docs/AI_ROADMAP.md §C). Compare the batch's
        // base_document_revision with the live document's revision. If it
        // moved and `retry_on_content_modified` is on, re-run the planner
        // against the new state; otherwise mark the card StaleRejected.
        if !self.chat_suggestion_revision_matches(design_id, &payload_clone) {
            self.handle_stale_chat_suggestion(design_id, thread_id, entry_id, ctx);
            return;
        }

        let op_count = match &payload_clone {
            SuggestionPayload::Schematic(batch) => batch.ops.len(),
            SuggestionPayload::Bom(batch) => batch.ops.len(),
        };

        let (applied, rejected, no_change_note) = match payload_clone {
            SuggestionPayload::Schematic(batch) => {
                // Route through the shared pending-edit apply path. This sets
                // App.pending_edit_batch + .pending_edit_selected and calls
                // apply_pending_edit_batch which does the canvas mutation
                // + undo recording.
                self.pending_edit_batch = Some(batch);
                self.pending_edit_selected = op_selected.to_vec();
                let outcome = self.apply_pending_edit_batch();
                let applied = outcome.applied;
                let applied_set: HashSet<usize> = applied.iter().copied().collect();
                let rejected_set: HashSet<usize> = outcome.rejected.iter().copied().collect();
                let rejected = (0..op_count)
                    .filter(|idx| rejected_set.contains(idx) || !applied_set.contains(idx))
                    .collect::<Vec<_>>();
                let note = if applied.is_empty() {
                    Some(if op_selected.iter().any(|on| *on) {
                        "Selected edits did not change the schematic. Adjust the selection or ask Tokito to regenerate the suggestion."
                    } else {
                        "No schematic edits were selected. Select at least one operation before applying."
                    })
                } else {
                    None
                };
                (applied, rejected, note)
            }
            SuggestionPayload::Bom(batch) => {
                self.apply_bom_suggestion_batch(design_id, batch, op_selected, op_count)
            }
        };

        if let Some(body) = no_change_note {
            let note_id = uuid::Uuid::new_v4();
            if let Some(thread) = self.chat.thread_mut(design_id, thread_id) {
                thread.entries.push(ChatEntry::SystemNote {
                    id: note_id,
                    body: body.into(),
                });
            }
            self.mark_chat_entry_dirty(thread_id, entry_id);
            self.mark_chat_entry_dirty(thread_id, note_id);
            let active_design_id = match self.route {
                Route::Studio { design_id } => Some(design_id),
                _ => None,
            };
            self.flush_chat_persistence(active_design_id);
            return;
        }

        // Re-borrow to update the entry status + push AppliedNote (the
        // apply_pending_edit_batch call above may have mutated chat
        // indirectly, but the entry itself is stable). Same helper as the
        // initial lookup; one source of truth for the workshop / per-design
        // branch.
        let Some(thread) = self.chat.thread_mut(design_id, thread_id) else {
            tracing::warn!(
                design_id = %design_id,
                thread_id = %thread_id,
                "chat thread vanished mid-apply; skipping status update"
            );
            return;
        };
        if let Some(ChatEntry::SuggestionCard { status, .. }) =
            thread.entries.iter_mut().find(|e| e.id() == entry_id)
        {
            *status = if rejected.is_empty() {
                SuggestionStatus::AppliedAll
            } else {
                SuggestionStatus::AppliedPartial {
                    applied: applied.clone(),
                    total: op_selected.len(),
                }
            };
        }
        let applied_note_id = uuid::Uuid::new_v4();
        thread.entries.push(ChatEntry::AppliedNote {
            id: applied_note_id,
            turn_id,
            applied_op_indices: applied,
            rejected_op_indices: rejected,
        });
        self.mark_chat_entry_dirty(thread_id, entry_id);
        self.mark_chat_entry_dirty(thread_id, applied_note_id);
        let active_design_id = match self.route {
            Route::Studio { design_id } => Some(design_id),
            _ => None,
        };
        self.flush_chat_persistence(active_design_id);
    }

    fn apply_bom_suggestion_batch(
        &mut self,
        design_id: uuid::Uuid,
        batch: tokito::models::BomEditBatch,
        op_selected: &[bool],
        op_count: usize,
    ) -> (Vec<usize>, Vec<usize>, Option<&'static str>) {
        let pool = self.pool.clone();
        let current = self
            .rt
            .block_on(async { tokito::store::bom::list_for_design(&pool, design_id).await });
        let mut projected = match current {
            Ok(rows) => rows,
            Err(e) => {
                self.set_err(e);
                return (
                    Vec::new(),
                    (0..op_count).collect(),
                    Some("The BOM could not be loaded before applying this suggestion."),
                );
            }
        };

        let mut applied = Vec::new();
        let mut rejected = Vec::new();
        for (idx, op) in batch.ops.iter().enumerate() {
            if !op_selected.get(idx).copied().unwrap_or(false) {
                rejected.push(idx);
                continue;
            }
            match tokito::services::bom_validate::validate_op(op, &projected) {
                Ok(()) => {
                    tokito::services::bom_validate::apply_op_to_projected(&mut projected, op);
                    applied.push(idx);
                }
                Err(e) => {
                    tracing::warn!(%e, idx, "rejected chat BOM op");
                    rejected.push(idx);
                }
            }
        }

        if applied.is_empty() {
            return (
                applied,
                rejected,
                Some(if op_selected.iter().any(|on| *on) {
                    "Selected BOM edits did not change the BOM. Ask Tokito to regenerate the suggestion."
                } else {
                    "No BOM edits were selected. Select at least one operation before applying."
                }),
            );
        }

        let lines = projected
            .iter()
            .enumerate()
            .map(|(idx, line)| tokito::models::BomLineInput {
                part_id: line.part_id,
                quantity: line.quantity,
                sort_order: idx as i32,
                notes: line.notes.clone(),
            })
            .collect();
        let res = self.rt.block_on(async {
            tokito::store::bom::replace_validated(
                &pool,
                design_id,
                tokito::models::ReplaceBom { lines },
            )
            .await
        });
        match res {
            Ok(_) => {
                self.bom_dirty = true;
                self.log_console("Applied BOM suggestion.");
                if let Some(project_id) = self.active_project_id {
                    self.publish_bom_resource(project_id, design_id);
                }
                (applied, rejected, None)
            }
            Err(e) => {
                self.set_err(e);
                (
                    Vec::new(),
                    (0..op_count).collect(),
                    Some("The BOM suggestion could not be saved."),
                )
            }
        }
    }

    /// True when the suggestion was built against a document revision that
    /// still matches the persisted document. Returns true unconditionally
    /// for the zero sentinel (pre-V2 batches) so we never spuriously mark
    /// pre-existing entries as stale.
    ///
    /// CRITICAL: hashes the **DB-persisted** SchematicDocument, not the
    /// live editor's `graph_to_document` output. The runner stamps the
    /// suggestion's `base_document_revision` from `schematic_document::get`
    /// at run start; mismatching that here against the live-editor doc
    /// (which has `embed_symbol_cache` + `apply_pin_electrical_types`
    /// derived fields the DB doesn't) makes every chat batch read as stale
    /// at apply time even when the user hasn't touched the canvas. The
    /// trade-off: unsaved local edits in the editor don't count toward
    /// staleness until `persist_schematic` lands them — fine because the
    /// AI batch was also generated against the persisted state.
    pub(crate) fn current_schematic_revision(
        &mut self,
        design_id: uuid::Uuid,
    ) -> Result<tokito::models::DocRevision, String> {
        use tokito::models::compute_doc_revision;
        let pool = self.pool.clone();
        let doc = self
            .rt
            .block_on(async { tokito::store::schematic_document::get(&pool, design_id).await })
            .map_err(|error| format!("could not read the saved schematic revision: {error}"))?
            .unwrap_or_else(tokito::models::SchematicDocument::empty);
        let value = serde_json::to_value(&doc)
            .map_err(|error| format!("could not encode the saved schematic revision: {error}"))?;
        Ok(compute_doc_revision(&value))
    }

    fn chat_suggestion_revision_matches(
        &mut self,
        design_id: uuid::Uuid,
        payload: &tokito::services::runner::SuggestionPayload,
    ) -> bool {
        use tokito::services::runner::SuggestionPayload;
        match payload {
            SuggestionPayload::Schematic(batch) => {
                if batch.base_document_revision == [0u8; 16] {
                    return true;
                }
                match self.current_schematic_revision(design_id) {
                    Ok(current) => current == batch.base_document_revision,
                    Err(error) => {
                        self.set_err(format!("Could not verify schematic suggestion: {error}"));
                        false
                    }
                }
            }
            SuggestionPayload::Bom(batch) => {
                if batch.base_document_revision == [0u8; 16] {
                    return true;
                }
                let pool = self.state.pool.clone();
                let bom = match self
                    .rt
                    .block_on(async { tokito::store::bom::list_for_design(&pool, design_id).await })
                {
                    Ok(bom) => bom,
                    Err(error) => {
                        self.set_err(format!("Could not verify BOM suggestion: {error}"));
                        return false;
                    }
                };
                let value = match serde_json::to_value(&bom) {
                    Ok(value) => value,
                    Err(error) => {
                        self.set_err(format!("Could not encode the saved BOM revision: {error}"));
                        return false;
                    }
                };
                let current = tokito::models::compute_doc_revision(&value);
                current == batch.base_document_revision
            }
        }
    }

    /// React to a stale `SuggestionCard` apply: set status to StaleRejected.
    /// If `agent.retry_on_content_modified` is enabled and we haven't
    /// exhausted the per-thread retry counter, re-fire the planner so the
    /// agent's last turn runs against the new state.
    fn handle_stale_chat_suggestion(
        &mut self,
        design_id: uuid::Uuid,
        thread_id: uuid::Uuid,
        entry_id: uuid::Uuid,
        ctx: &egui::Context,
    ) {
        use crate::app::studio::chat::{ChatEntry, SuggestionStatus};
        if let Some(thread) = self.chat.thread_mut(design_id, thread_id) {
            if let Some(ChatEntry::SuggestionCard { status, .. }) =
                thread.entries.iter_mut().find(|e| e.id() == entry_id)
            {
                *status = SuggestionStatus::StaleRejected;
            }
        }
        self.mark_chat_entry_dirty(thread_id, entry_id);
        let active_design_id = match self.route {
            Route::Studio { design_id } => Some(design_id),
            _ => None,
        };
        self.flush_chat_persistence(active_design_id);

        let retry_on = self.state.agent.retry_on_content_modified;
        let retry_cap = self.state.agent.retry_on_content_modified_max;
        if !retry_on {
            return;
        }
        let counter = self.chat_stale_retries.entry(thread_id).or_default();
        if *counter >= retry_cap {
            self.toasts.push(
                "Suggestion is stale and the retry cap was reached. Please re-ask.",
                tokito_ui::components::ToastKind::Info,
            );
            return;
        }
        *counter += 1;
        // Inject a system note telling the user what's happening, then
        // re-spawn the planner against the new state. The transcript carries
        // the prior user message — `spawn_chat_run` rebuilds the OpenAI-shaped
        // message history from it so the retry runs the "same" last turn
        // against the freshly-snapshotted document.
        if let Some(thread) = self.chat.thread_mut(design_id, thread_id) {
            let note_id = uuid::Uuid::new_v4();
            thread.entries.push(ChatEntry::SystemNote {
                id: note_id,
                body: "Document changed during review — retrying.".into(),
            });
            self.mark_chat_entry_dirty(thread_id, note_id);
        }
        self.flush_chat_persistence(active_design_id);
        self.chat.composer.streaming = true;
        self.spawn_chat_run(design_id, thread_id, ctx);
    }

    fn push_generated_net_from_refs<I>(&mut self, net: String, refs_pins: I) -> usize
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut endpoints = Vec::new();
        for (ref_des, pin_name) in refs_pins {
            let Some(sym) = self.editor.symbols.iter().find(|s| s.ref_des == ref_des) else {
                continue;
            };
            let endpoint = PinEndpoint::of(sym, pin_name);
            if !endpoints.iter().any(|seen| seen == &endpoint) {
                endpoints.push(endpoint);
            }
        }
        self.editor.push_generated_net(endpoints, net)
    }

    pub(crate) fn search_parts_catalog(&mut self) {
        let q = self.place_query.trim().to_string();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.rt.block_on(async {
                tokito::store::parts::search(
                    &self.pool,
                    PartSearchParams {
                        q: if q.is_empty() { None } else { Some(q) },
                        limit: Some(50),
                    },
                )
                .await
            })
        }));
        match res {
            Ok(Ok(rows)) => {
                self.parts_hits = rows
                    .into_iter()
                    .map(|p| PartRow {
                        id: p.id,
                        mpn: p.mpn,
                        description: p.description,
                        package_name: p.package_name,
                    })
                    .collect();
            }
            Ok(Err(e)) => self.set_err(e),
            Err(_) => self.set_err("Component search failed unexpectedly"),
        }
    }

    fn drop_part_as_symbol(&mut self, part: &PartRow) {
        self.before_canvas_edit();
        let prefix = guess_prefix(&part.mpn);
        let ref_des = next_refdes(&self.editor.symbols, prefix);
        self.part_cache.insert(part.id, part.mpn.clone());
        let pos = self
            .editor
            .screen_center_world()
            .unwrap_or_else(|| self.editor.snap_world(Pos2::new(240.0, 240.0)));
        let (symbol_id, pin_layout) = self.resolve_symbol_for_instance(Some(part.id), prefix, None);
        let pins: Vec<String> = if pin_layout.is_empty() {
            vec!["1".to_string(), "2".to_string()]
        } else {
            pin_layout.iter().map(|(n, _, _)| n.clone()).collect()
        };
        let footprint_ref = part
            .package_name
            .as_ref()
            .map(|p| tokito::services::footprint_map::hint_from_package(p));
        let value = self.placement_value_for(symbol_id.as_deref(), prefix, Some(part.mpn.as_str()));
        let pin_electrical: std::collections::HashMap<String, tokito::models::ElectricalPinType> =
            symbol_id
                .as_deref()
                .and_then(|id| {
                    self.base_symbols
                        .as_ref()
                        .map(|lib| lib.pin_electrical_for(id).into_iter().collect())
                })
                .unwrap_or_default();
        self.editor.symbols.push(Sym {
            uid: Uuid::new_v4(),
            ref_des,
            part_id: Some(part.id),
            pos,
            rotation_deg: 0.0,
            mirror: tokito::models::MirrorMode::None,
            pins,
            footprint_ref,
            symbol_id,
            pin_layout,
            pin_electrical,
            value,
            fields: Default::default(),
        });
        self.after_canvas_geometry_change();
    }

    fn delete_selected(&mut self) {
        let deleted = self.editor.delete_selected();
        if let Some(refusal) = self.editor.take_bus_delete_refusal() {
            self.toasts.push_warning(refusal);
        }
        if deleted {
            self.after_canvas_geometry_change();
        }
    }

    fn after_canvas_geometry_change(&mut self) {
        if !self.editor.commit_projection() {
            let reason = self
                .editor
                .last_core_error()
                .unwrap_or("the edit violated canonical schematic invariants");
            self.set_err(format!("The schematic edit was rejected: {reason}"));
            return;
        }
        self.editor.selected_erc_markers.clear();
        self.editor.selected_erc_marker = None;
        self.editor.erc_marker_index = None;
        self.erc_violations.clear();
        self.toasts.clear_keyed(ERC_TOAST_KEY);
        self.studio_dirty = true;
        self.mcad_viewer.invalidate();
    }

    fn after_core_history_change(&mut self) {
        self.editor.selected_erc_markers.clear();
        self.editor.selected_erc_marker = None;
        self.editor.erc_marker_index = None;
        self.erc_violations.clear();
        self.toasts.clear_keyed(ERC_TOAST_KEY);
        self.studio_dirty = true;
        self.mcad_viewer.invalidate();
    }
}

fn map_pin_electrical(e: crate::symbol_format::PinElectrical) -> tokito::models::ElectricalPinType {
    use crate::symbol_format::PinElectrical as P;
    use tokito::models::ElectricalPinType as T;
    match e {
        P::Input => T::Input,
        P::Output => T::Output,
        P::Bidirectional => T::Bidirectional,
        P::TriState => T::TriState,
        P::Passive => T::Passive,
        P::PowerIn => T::PowerIn,
        P::PowerOut => T::PowerOut,
        P::OpenCollector => T::OpenCollector,
        P::OpenEmitter => T::OpenEmitter,
        P::NoConnect => T::NoConnect,
        P::Free | P::Unspecified => T::Unspecified,
    }
}

fn placement_value_for_symbols(
    base_symbols: Option<&crate::base_symbols::BaseSymbolLibrary>,
    symbol_id: Option<&str>,
    prefix: &str,
    part_mpn: Option<&str>,
) -> String {
    let from_lib = symbol_id.and_then(|id| base_symbols.map(|lib| lib.default_value_for(id)));
    match prefix {
        "R" | "C" | "L" | "D" => from_lib.unwrap_or_else(|| {
            crate::component_value::default_value_for_library_id(symbol_id.unwrap_or("Device:R"))
        }),
        _ => part_mpn
            .map(|s| s.to_string())
            .or(from_lib)
            .unwrap_or_else(|| {
                crate::component_value::default_value_for_library_id(symbol_id.unwrap_or(""))
            }),
    }
}

/// Dedupe key for the single live ERC-advisory toast (see
/// `set_erc_note_from_slice`).
const ERC_TOAST_KEY: &str = "erc";

/// Schematic field stamped on a placeholder symbol, holding the library id the
/// catalog could not supply. Its presence means "these pins were synthesized
/// from the nets, not read from a real part" — library enrichment must not
/// re-resolve such a symbol, and the inspector can show what is missing
/// (tokito#323).
pub(crate) const MISSING_SYMBOL_FIELD: &str = "MissingSymbol";

fn unwired_generated_schematic_message() -> String {
    "AI draft contained placed symbols but no pin-to-pin wiring. Ask Tokito to regenerate with explicit shared nets before applying.".into()
}

fn time_format_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("t{secs}")
}

include!("impl_eframe.rs");
