//! The projects experience — a two-level launcher built on `tokito_ui`.
//!
//! [`ProjectsView::Home`] lists recent projects; clicking one enters
//! [`ProjectsView::Designs`], that project's designs. A design opens the
//! studio. Ported from the locked Figma design lock.

use crate::app::{App, ProjectsSort, ProjectsView};
use tokito::models::{CreateProject, Design, PatchDesign, PatchProject, Project};
use tokito_ui::components as c;
use tokito_ui::{icons, Tokens};

/// Outcome posted by a background Companion sync job. Network and database
/// work never runs inside the egui frame loop.
pub(crate) enum CompanionSyncEvent {
    Shared {
        proposals: usize,
    },
    Decisions {
        project_id: uuid::Uuid,
        proposals: Vec<tokito::services::companion_sync::CompanionProposal>,
    },
    Error(String),
}

/// Max width of the centred content column.
const COLUMN_MAX: f32 = 1040.0;
/// Project / design card footprint.
const CARD_H: f32 = 130.0;
/// Gap between grid cards.
const GRID_GAP: f32 = 16.0;

impl App {
    pub(crate) fn ui_projects(&mut self, ctx: &egui::Context) {
        let theme = crate::theme::effective_theme(&self.settings_file.general.theme);
        let t = Tokens::from_name(&theme);

        // ---- top bar -------------------------------------------------------
        egui::TopBottomPanel::top("projects_topbar")
            .exact_height(50.0)
            .frame(
                egui::Frame::none()
                    .fill(t.bg_chrome)
                    .inner_margin(egui::Margin::symmetric(18.0, 0.0)),
            )
            .show(ctx, |ui| {
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    ui.max_rect().bottom(),
                    egui::Stroke::new(1.0, t.border_soft),
                );
                ui.horizontal_centered(|ui| {
                    render_brand(ui, &t);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if c::icon_button(ui, &t, icons::ph::GEAR, 40.0, t.text)
                            .on_hover_text("Settings")
                            .clicked()
                        {
                            self.open_settings();
                        }
                    });
                });
            });

        // ---- content -------------------------------------------------------
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(t.bg))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail = ui.available_width();
                        let pad = ((avail - COLUMN_MAX) / 2.0).max(28.0);
                        let col_w = (avail - pad * 2.0).max(280.0);
                        ui.horizontal(|ui| {
                            ui.add_space(pad);
                            ui.allocate_ui_with_layout(
                                egui::vec2(col_w, 0.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.add_space(34.0);
                                    match self.projects_view {
                                        ProjectsView::Home => {
                                            self.render_projects_home(ui, &t, col_w)
                                        }
                                        ProjectsView::Designs => {
                                            self.render_designs_view(ui, &t, col_w)
                                        }
                                    }
                                    ui.add_space(60.0);
                                },
                            );
                        });
                    });
            });

        // Overlays: create-project / create-design modals.
        if self.new_project_form_open {
            let mut open = true;
            c::modal(ctx, &t, &mut open, "New project", 420.0, |ui| {
                self.new_project_modal_body(ui, &t);
            });
            if !open {
                self.new_project_form_open = false;
            }
        }
        if self.new_design_form_open {
            let mut open = true;
            c::modal(ctx, &t, &mut open, "New design", 420.0, |ui| {
                self.new_design_modal_body(ui, &t);
            });
            if !open {
                self.new_design_form_open = false;
            }
        }
        if let Some(pid) = self.renaming_project_id {
            let mut open = true;
            c::modal(ctx, &t, &mut open, "Rename project", 380.0, |ui| {
                self.rename_modal_body(ui, &t, RenameTarget::Project(pid));
            });
            if !open {
                self.renaming_project_id = None;
            }
        }
        if let Some(did) = self.renaming_design_id {
            let mut open = true;
            c::modal(ctx, &t, &mut open, "Rename design", 380.0, |ui| {
                self.rename_modal_body(ui, &t, RenameTarget::Design(did));
            });
            if !open {
                self.renaming_design_id = None;
            }
        }
        self.show_management_delete_modals(ctx);
        // The ⌘K quick switcher is driven from `impl_eframe` (key handling +
        // `show_projects_palette`), so it is not rendered again here.
    }

    // =======================================================================
    // Projects home
    // =======================================================================

    fn render_projects_home(&mut self, ui: &mut egui::Ui, t: &Tokens, col_w: f32) {
        c::page_header(
            ui,
            t,
            "Projects",
            "Open a recent project, or create a new one.",
        );
        ui.add_space(28.0);

        // 3-up grid: a new-project tile, then project cards.
        let card_w = ((col_w - GRID_GAP * 2.0) / 3.0).floor();
        let projects = self.projects.clone();
        let mut act: Option<(uuid::Uuid, ProjectAction)> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(GRID_GAP, GRID_GAP);

            if c::new_tile(ui, t, "New project", None, egui::vec2(card_w, CARD_H)).clicked() {
                self.new_project_form_open = true;
                self.new_project_name.clear();
            }

            for p in &projects {
                let count = self.project_design_counts.get(&p.id).copied().unwrap_or(0);
                let can_delete = p.id != tokito::store::projects::default_project_id();
                let a = project_card(ui, t, p, count, card_w, can_delete);
                if !matches!(a, ProjectAction::None) {
                    act = Some((p.id, a));
                }
            }
        });

        if let Some((pid, action)) = act {
            match action {
                ProjectAction::Enter => {
                    self.active_project_id = Some(pid);
                    self.projects_view = ProjectsView::Designs;
                    self.projects_search.clear();
                    self.reload_projects();
                    ui.ctx().request_repaint();
                }
                ProjectAction::Rename => {
                    self.project_rename_name = projects
                        .iter()
                        .find(|p| p.id == pid)
                        .map(|p| p.name.clone())
                        .unwrap_or_default();
                    self.renaming_project_id = Some(pid);
                }
                ProjectAction::Export => self.export_active_project_zip(pid),
                ProjectAction::Delete => self.deleting_project_id = Some(pid),
                ProjectAction::None => {}
            }
        }
    }

    // =======================================================================
    // Designs view (one project)
    // =======================================================================

    fn render_designs_view(&mut self, ui: &mut egui::Ui, t: &Tokens, col_w: f32) {
        // back to the projects launcher
        let back = ui.add(
            egui::Label::new(icons::icon_text(
                icons::ph::ARROW_LEFT,
                15.0,
                "Projects",
                13.0,
                t.text_2,
            ))
            .sense(egui::Sense::click()),
        );
        if back.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if back.clicked() {
            self.projects_view = ProjectsView::Home;
            self.projects_list_dirty = true;
            self.refresh_projects();
            ui.ctx().request_repaint();
            return;
        }
        ui.add_space(14.0);

        let project_name = self
            .active_project_id
            .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Project".to_string());
        let count = self.designs.len();
        let badge_text = format!("{} design{}", count, if count == 1 { "" } else { "s" });
        // Title + count badge on one line.
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(&project_name)
                    .text_style(egui::TextStyle::Heading)
                    .strong()
                    .color(t.text),
            );
            ui.add_space(10.0);
            c::badge(ui, t, &badge_text);
        });
        ui.add_space(26.0);

        // section header row: "Designs" + search + sort
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Designs")
                    .text_style(egui::TextStyle::Name("h2".into()))
                    .strong()
                    .color(t.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.render_projects_sort_combo(ui);
                ui.add_space(8.0);
                let _ = c::search_field(
                    ui,
                    t,
                    "designs_search",
                    &mut self.projects_search,
                    "Search designs",
                    230.0,
                );
            });
        });
        ui.add_space(16.0);

        let rows = self.filtered_project_designs();
        let pinned = self.projects_pinned.clone();
        let card_w = ((col_w - GRID_GAP * 2.0) / 3.0).floor();
        let mut act: Option<(uuid::Uuid, DesignAction)> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(GRID_GAP, GRID_GAP);

            if c::new_tile(
                ui,
                t,
                "New design",
                Some("blank · or AI-drafted"),
                egui::vec2(card_w, CARD_H),
            )
            .clicked()
            {
                // Always reset the form when opening. The previous
                // "only reset when name is empty" guard let a stale
                // draft survive accidental click-outside / X closes —
                // reopen showed the abandoned name pre-filled, which
                // reads as "modal acting weird" (the bug Joel hit).
                self.new_design_form_open = true;
                self.new_design_name = "New design".to_string();
                self.new_design_desc.clear();
            }

            for d in &rows {
                let a = design_card(ui, t, d, card_w, pinned.contains(&d.id));
                if !matches!(a, DesignAction::None) {
                    act = Some((d.id, a));
                }
            }
        });

        if rows.is_empty() && self.designs.is_empty() && !self.new_design_form_open {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("No designs yet — create one above.")
                    .size(13.0)
                    .color(t.text_3),
            );
        }

        if let Some((did, action)) = act {
            match action {
                DesignAction::Open => self.open_design(did),
                DesignAction::Rename => {
                    self.design_rename_name = rows
                        .iter()
                        .find(|d| d.id == did)
                        .map(|d| d.name.clone())
                        .unwrap_or_default();
                    self.renaming_design_id = Some(did);
                }
                DesignAction::TogglePin => {
                    if !self.projects_pinned.remove(&did) {
                        self.projects_pinned.insert(did);
                    }
                }
                DesignAction::Delete => self.deleting_design_id = Some(did),
                DesignAction::None => {}
            }
        }
    }

    // =======================================================================
    // Inline forms
    // =======================================================================

    fn new_project_modal_body(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let w = ui.available_width();
        field_label(ui, t, "Name");
        c::text_input(
            ui,
            t,
            "new_project_name",
            &mut self.new_project_name,
            "Untitled project",
            w,
        );
        ui.add_space(14.0);
        c::toggle(
            ui,
            t,
            &mut self.new_project_embedded_db,
            "Isolated database",
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new("Stores this project's data in its own local database.")
                .size(12.0)
                .color(t.text_3),
        );
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            if c::text_button(ui, t, c::ButtonKind::Primary, "Create project", 34.0).clicked() {
                self.create_project();
                ui.ctx().request_repaint();
            }
            ui.add_space(8.0);
            if c::text_button(ui, t, c::ButtonKind::Secondary, "Cancel", 34.0).clicked() {
                self.new_project_form_open = false;
            }
        });
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Already have a project archive?")
                    .size(12.0)
                    .color(t.text_3),
            );
            ui.add_space(6.0);
            if c::text_button(ui, t, c::ButtonKind::Secondary, "Import .zip", 30.0).clicked() {
                self.new_project_form_open = false;
                self.import_project_zip();
            }
        });
    }

    fn new_design_modal_body(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        let w = ui.available_width();
        field_label(ui, t, "Name");
        c::text_input(
            ui,
            t,
            "new_design_name",
            &mut self.new_design_name,
            "New design",
            w,
        );
        ui.add_space(12.0);
        field_label(ui, t, "Description");
        c::text_input(
            ui,
            t,
            "new_design_desc",
            &mut self.new_design_desc,
            "Optional",
            w,
        );
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            if c::text_button(ui, t, c::ButtonKind::Primary, "Create design", 34.0).clicked() {
                self.create_design();
            }
            ui.add_space(8.0);
            if c::text_button(ui, t, c::ButtonKind::Secondary, "Cancel", 34.0).clicked() {
                self.new_design_form_open = false;
            }
        });
    }

    fn rename_modal_body(&mut self, ui: &mut egui::Ui, t: &Tokens, target: RenameTarget) {
        let w = ui.available_width();
        field_label(ui, t, "Name");
        match target {
            RenameTarget::Project(_) => {
                c::text_input(
                    ui,
                    t,
                    "project_rename",
                    &mut self.project_rename_name,
                    "Project name",
                    w,
                );
            }
            RenameTarget::Design(_) => {
                c::text_input(
                    ui,
                    t,
                    "design_rename",
                    &mut self.design_rename_name,
                    "Design name",
                    w,
                );
            }
        }
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            if c::text_button(ui, t, c::ButtonKind::Primary, "Save", 34.0).clicked() {
                match target {
                    RenameTarget::Project(pid) => self.rename_active_project(pid),
                    RenameTarget::Design(did) => self.rename_design_from_projects(did),
                }
            }
            ui.add_space(8.0);
            if c::text_button(ui, t, c::ButtonKind::Secondary, "Cancel", 34.0).clicked() {
                match target {
                    RenameTarget::Project(_) => self.renaming_project_id = None,
                    RenameTarget::Design(_) => self.renaming_design_id = None,
                }
            }
        });
    }

    pub(crate) fn show_management_delete_modals(&mut self, ctx: &egui::Context) {
        let theme = crate::theme::effective_theme(&self.settings_file.general.theme);
        let t = Tokens::from_name(&theme);

        if let Some(project_id) = self.deleting_project_id {
            let project = self
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .cloned()
                .or_else(|| {
                    self.rt
                        .block_on(tokito::store::projects::get(&self.global_pool, project_id))
                        .ok()
                });
            let Some(project) = project else {
                self.deleting_project_id = None;
                return;
            };
            let design_count = self
                .project_design_counts
                .get(&project_id)
                .copied()
                .unwrap_or(0);
            let mut open = true;
            let mut modal_action = None;
            c::modal(ctx, &t, &mut open, "Delete project", 440.0, |ui| {
                modal_action = delete_project_modal_body(ui, &t, &project, design_count);
            });
            if !open {
                self.deleting_project_id = None;
            }
            if let Some(action) = modal_action {
                self.deleting_project_id = None;
                if matches!(action, DeleteModalAction::Confirm) {
                    self.delete_project_confirmed(project_id);
                }
            }
        }

        if let Some(design_id) = self.deleting_design_id {
            let design = self
                .designs
                .iter()
                .find(|d| d.id == design_id)
                .cloned()
                .or_else(|| self.design.as_ref().filter(|d| d.id == design_id).cloned())
                .or_else(|| {
                    self.rt
                        .block_on(tokito::store::designs::assert_visible(
                            &self.pool,
                            design_id,
                            self.user_id,
                        ))
                        .ok()
                });
            let Some(design) = design else {
                self.deleting_design_id = None;
                return;
            };
            let mut open = true;
            let mut modal_action = None;
            c::modal(ctx, &t, &mut open, "Delete design", 420.0, |ui| {
                modal_action = delete_design_modal_body(ui, &t, &design);
            });
            if !open {
                self.deleting_design_id = None;
            }
            if let Some(action) = modal_action {
                self.deleting_design_id = None;
                if matches!(action, DeleteModalAction::Confirm) {
                    self.delete_design_confirmed(design_id);
                }
            }
        }
    }

    // =======================================================================
    // Data operations (UI-agnostic)
    // =======================================================================

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        let resolved = crate::theme::effective_theme(&self.settings_file.general.theme);
        let next = if resolved == "dark" { "light" } else { "dark" };
        self.settings_file.general.theme = next.to_string();
        self.ui_tokens = crate::theme::tokens_for(next);
        crate::theme::apply_with_theme(ctx, next);
        let _ = tokito::settings::save_file(&self.settings_file);
    }

    fn create_project(&mut self) {
        let name = self.new_project_name.trim().to_string();
        if name.is_empty() {
            self.set_err("Project name is required");
            return;
        }
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.rt.block_on(async {
                tokito::store::projects::create(&self.global_pool, CreateProject { name }).await
            })
        }));
        match res {
            Ok(Ok(p)) => {
                self.new_project_name.clear();
                if self.new_project_embedded_db {
                    let ws = std::path::PathBuf::from(&p.workspace_path);
                    let mut meta = tokito::project_toml::read(&ws).unwrap_or_default();
                    meta.id = Some(p.id);
                    meta.name = p.name.clone();
                    meta.slug = p.slug.clone();
                    meta.database.mode = "embedded".into();
                    let _ = tokito::project_toml::write(&ws, &meta);
                }
                self.active_project_id = Some(p.id);
                self.projects_list_dirty = true;
                self.new_project_form_open = false;
                self.refresh_projects();
                self.reload_projects();
                self.toast_ok("Project created");
            }
            Ok(Err(e)) => self.set_err(e.to_string()),
            Err(_) => self.set_err("Project creation failed unexpectedly"),
        }
    }

    fn create_design(&mut self) {
        let name = self.new_design_name.trim().to_string();
        if name.is_empty() {
            self.set_err("Design name is required");
            return;
        }
        let desc = self.new_design_desc.trim().to_string();
        let project_id = self.active_project_id;
        if let Some(pid) = project_id {
            self.connect_project_db_for_project(pid);
        }
        let res = self.rt.block_on(async {
            tokito::store::designs::create(
                &self.pool,
                tokito::models::CreateDesign {
                    name,
                    description: if desc.is_empty() { None } else { Some(desc) },
                    project_id,
                },
                self.user_id,
            )
            .await
        });
        match res {
            Ok(d) => {
                self.new_design_name = "New design".to_string();
                self.new_design_desc.clear();
                self.new_design_form_open = false;
                self.open_design(d.id);
            }
            Err(e) => self.set_err(e),
        }
    }

    fn render_projects_sort_combo(&mut self, ui: &mut egui::Ui) {
        egui::ComboBox::from_id_salt("projects_sort")
            .width(150.0)
            .selected_text(match self.projects_sort {
                ProjectsSort::UpdatedDesc => "Updated desc",
                ProjectsSort::UpdatedAsc => "Updated asc",
                ProjectsSort::NameAsc => "Name A-Z",
                ProjectsSort::NameDesc => "Name Z-A",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut self.projects_sort,
                    ProjectsSort::UpdatedDesc,
                    "Updated desc",
                );
                ui.selectable_value(
                    &mut self.projects_sort,
                    ProjectsSort::UpdatedAsc,
                    "Updated asc",
                );
                ui.selectable_value(&mut self.projects_sort, ProjectsSort::NameAsc, "Name A-Z");
                ui.selectable_value(&mut self.projects_sort, ProjectsSort::NameDesc, "Name Z-A");
            });
    }

    fn filtered_project_designs(&self) -> Vec<Design> {
        let q = self.projects_search.trim().to_lowercase();
        let mut rows: Vec<_> = self
            .designs
            .iter()
            .filter(|d| {
                q.is_empty()
                    || d.name.to_lowercase().contains(&q)
                    || d.description
                        .as_ref()
                        .map(|s| s.to_lowercase().contains(&q))
                        .unwrap_or(false)
            })
            .cloned()
            .collect();
        match self.projects_sort {
            ProjectsSort::NameAsc => rows.sort_by(|a, b| a.name.cmp(&b.name)),
            ProjectsSort::NameDesc => rows.sort_by(|a, b| b.name.cmp(&a.name)),
            ProjectsSort::UpdatedAsc => rows.sort_by_key(|a| a.updated_at),
            ProjectsSort::UpdatedDesc => rows.sort_by_key(|r| std::cmp::Reverse(r.updated_at)),
        }
        // Pinned designs float to the top, keeping the chosen sort within each
        // group (`partition` preserves order).
        let (mut pinned, mut rest): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|d| self.projects_pinned.contains(&d.id));
        pinned.append(&mut rest);
        pinned
    }

    fn rename_active_project(&mut self, project_id: uuid::Uuid) {
        let name = self.project_rename_name.trim().to_string();
        if name.is_empty() {
            self.set_err("Project name is required");
            return;
        }
        let res = self.rt.block_on(async {
            tokito::store::projects::patch(
                &self.global_pool,
                project_id,
                PatchProject { name: Some(name) },
            )
            .await
        });
        match res {
            Ok(project) => {
                if let Some(existing) = self.projects.iter_mut().find(|p| p.id == project_id) {
                    *existing = project.clone();
                }
                if self.project_db_project_id == Some(project_id) {
                    let _ = self.rt.block_on(async {
                        tokito::store::projects::upsert_existing(&self.pool, &project).await
                    });
                }
                self.renaming_project_id = None;
                self.project_rename_name.clear();
                self.projects_list_dirty = true;
                self.refresh_projects();
                self.toast_ok("Project renamed");
            }
            Err(e) => self.set_err(e.to_string()),
        }
    }

    fn rename_design_from_projects(&mut self, design_id: uuid::Uuid) {
        let name = self.design_rename_name.trim().to_string();
        if name.is_empty() {
            self.set_err("Design name is required");
            return;
        }
        let res = self.rt.block_on(async {
            tokito::store::designs::patch(
                &self.pool,
                design_id,
                PatchDesign {
                    name: Some(name),
                    description: None,
                    notes: None,
                },
            )
            .await
        });
        match res {
            Ok(row) => {
                if let Some(existing) = self.designs.iter_mut().find(|d| d.id == design_id) {
                    *existing = row.clone();
                }
                self.renaming_design_id = None;
                self.design_rename_name.clear();
                self.toast_ok("Design renamed");
            }
            Err(e) => self.set_err(e.to_string()),
        }
    }

    pub(crate) fn request_delete_active_design(&mut self, design_id: uuid::Uuid) {
        self.deleting_design_id = Some(design_id);
    }

    pub(crate) fn delete_design_confirmed(&mut self, design_id: uuid::Uuid) {
        let was_open =
            matches!(self.route, crate::app::Route::Studio { design_id: id } if id == design_id);
        let res = self.rt.block_on(tokito::store::designs::delete(
            &self.pool,
            design_id,
            self.user_id,
        ));
        match res {
            Ok(row) => {
                self.projects_pinned.remove(&design_id);
                self.recent_design_ids.retain(|id| *id != design_id);
                self.designs.retain(|d| d.id != design_id);
                self.project_design_counts.clear();
                self.projects_list_dirty = true;

                if was_open {
                    let project_id = row.project_id.or(self.active_project_id);
                    self.return_to_projects();
                    self.active_project_id = project_id;
                    self.projects_view = ProjectsView::Designs;
                    self.reload_projects();
                } else {
                    self.refresh_projects();
                    self.reload_projects();
                }
                self.toast_ok("Design deleted");
            }
            Err(e) => self.set_err(e.to_string()),
        }
    }

    pub(crate) fn delete_project_confirmed(&mut self, project_id: uuid::Uuid) {
        if project_id == tokito::store::projects::default_project_id() {
            self.set_err("The default project cannot be deleted.");
            return;
        }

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
        let workspace = std::path::PathBuf::from(&project.workspace_path);
        let uses_embedded =
            tokito::store::projects::read_toml_for_workspace(&workspace).uses_embedded_db();
        let deleted_design_ids: std::collections::HashSet<_> = self
            .designs
            .iter()
            .filter(|design| design.project_id == Some(project_id))
            .map(|design| design.id)
            .collect();
        let mut deleted_designs = 0_i64;

        if uses_embedded {
            self.connect_project_db_for_project(project_id);
            if self.project_db_project_id != Some(project_id) {
                self.set_err("Project database could not be opened for deletion.");
                return;
            }
            match self
                .rt
                .block_on(tokito::store::projects::delete_with_designs(
                    &self.pool, project_id,
                )) {
                Ok(result) => deleted_designs += result.design_count,
                Err(e) => {
                    self.set_err(e.to_string());
                    return;
                }
            }
            self.disconnect_project_db();
        }

        match self
            .rt
            .block_on(tokito::store::projects::delete_with_designs(
                &self.global_pool,
                project_id,
            )) {
            Ok(result) => deleted_designs += result.design_count,
            Err(e) => {
                self.set_err(e.to_string());
                return;
            }
        }

        match remove_project_workspace_if_safe(&project) {
            Ok(RemovedWorkspace::Removed) => {}
            Ok(RemovedWorkspace::Missing) => {
                self.log_console("Project workspace was already missing.");
            }
            Ok(RemovedWorkspace::SkippedOutsideRoot) => {
                self.log_console("Project row deleted; workspace kept because it is outside the Tokito projects folder.");
            }
            Err(e) => self.set_err(e),
        }

        self.projects.retain(|p| p.id != project_id);
        self.project_design_counts.remove(&project_id);
        self.projects_pinned
            .retain(|id| !deleted_design_ids.contains(id));
        if self.active_project_id == Some(project_id) {
            self.active_project_id = Some(tokito::store::projects::default_project_id());
            self.projects_view = ProjectsView::Home;
            self.designs.clear();
            self.disconnect_project_db();
        }
        self.projects_list_dirty = true;
        self.refresh_projects();
        self.toast_ok(format!(
            "Project deleted{}",
            if deleted_designs > 0 {
                format!(
                    " with {deleted_designs} design{}",
                    if deleted_designs == 1 { "" } else { "s" }
                )
            } else {
                String::new()
            }
        ));
    }

    fn export_active_project_zip(&mut self, pid: uuid::Uuid) {
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name("project.zip")
            .save_file()
        {
            // Connect to the target project's database so the export reads the
            // right cluster (the card may not be the active project).
            self.connect_project_db_for_project(pid);
            let uid = self.user_id;
            let db_url = self.db_url.clone();
            let pg_ver = self.settings_file.database.pg_embed_version;
            let res = self
                .rt
                .block_on(tokito::services::project_archive::export_project_zip(
                    &self.pool,
                    pid,
                    uid,
                    &path,
                    Some(&db_url),
                    pg_ver,
                ));
            match res {
                Ok(()) => self.toast_ok("Project exported"),
                Err(e) => self.set_err(e.to_string()),
            }
        }
    }

    /// Start an end-to-end project share without blocking the egui frame loop.
    fn share_project_to_companion(&mut self, pid: uuid::Uuid, ctx: &egui::Context) {
        if !self.settings_file.cloud.is_signed_in() {
            self.set_err("Sign in to Tokito Cloud (Settings) before sharing to Companion");
            return;
        }
        if self.companion_sync_rx.is_some() {
            self.set_err("A Companion sync is already in progress");
            return;
        }
        self.connect_project_db_for_project(pid);
        let pending = match self.pending_companion_proposals() {
            Ok(pending) => pending,
            Err(error) => {
                self.set_err(error);
                return;
            }
        };
        let token = self.settings_file.cloud.cloud_token.clone();
        let base = self.settings_file.cloud.base_url.clone();
        let uid = self.user_id;
        let pool = self.pool.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.companion_sync_rx = Some(rx);
        let repaint = ctx.clone();
        self.rt.spawn(async move {
            let result = async {
                tokito::services::companion_sync::share_project(&pool, pid, uid, &base, &token)
                    .await
                    .map_err(|e| e.to_string())?;
                let design_ids = tokito::store::designs::list_for_project(&pool, pid, uid, 200)
                    .await
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|design| design.id)
                    .collect::<std::collections::HashSet<_>>();
                let mut proposals = 0usize;
                for (design_id, proposal) in pending {
                    if design_ids.contains(&design_id) {
                        tokito::services::companion_sync::post_proposal(
                            &base,
                            &token,
                            &pid.to_string(),
                            &proposal,
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                        proposals += 1;
                    }
                }
                Ok::<usize, String>(proposals)
            }
            .await;
            let event = match result {
                Ok(proposals) => CompanionSyncEvent::Shared { proposals },
                Err(error) => CompanionSyncEvent::Error(error),
            };
            let _ = tx.send(event);
            repaint.request_repaint();
        });
    }

    /// Snapshot pending suggestion cards before their async upload. `ChatState`
    /// is UI-owned, so only serialization runs on the UI thread.
    fn pending_companion_proposals(
        &self,
    ) -> Result<
        Vec<(
            uuid::Uuid,
            tokito::services::companion_sync::CompanionProposal,
        )>,
        String,
    > {
        use crate::app::studio::chat::{ChatEntry, SuggestionStatus};
        use tokito::services::companion_sync::{CompanionApplyPayload, CompanionProposal};
        use tokito::services::runner::SuggestionPayload;

        let mut proposals = Vec::new();
        for (design_id, threads) in &self.chat.per_design {
            for thread in threads {
                for entry in &thread.entries {
                    let ChatEntry::SuggestionCard {
                        id,
                        payload,
                        status,
                        card_state,
                        ..
                    } = entry
                    else {
                        continue;
                    };
                    if *status != SuggestionStatus::Pending {
                        continue;
                    }
                    let (kind, title, summary) = match payload {
                        SuggestionPayload::Schematic(batch) => (
                            "schematic_edit".to_string(),
                            format!("Schematic edits ({})", batch.ops.len()),
                            format!("{} schematic operation(s) pending review", batch.ops.len()),
                        ),
                        SuggestionPayload::Bom(batch) => (
                            "bom_edit".to_string(),
                            format!("BOM edits ({})", batch.ops.len()),
                            format!("{} BOM operation(s) pending review", batch.ops.len()),
                        ),
                    };
                    let suggestion = serde_json::to_value(payload).map_err(|e| e.to_string())?;
                    let apply = CompanionApplyPayload {
                        design_id: design_id.to_string(),
                        thread_id: thread.id.to_string(),
                        entry_id: id.to_string(),
                        op_selected: card_state.op_selected.clone(),
                        suggestion,
                    };
                    proposals.push((
                        *design_id,
                        CompanionProposal {
                            id: id.to_string(),
                            kind,
                            title,
                            summary,
                            created_at: std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs().to_string())
                                .unwrap_or_else(|_| "0".into()),
                            payload: serde_json::to_value(&apply).map_err(|e| e.to_string())?,
                            status: "pending".into(),
                            decision: None,
                            note: None,
                        },
                    ));
                }
            }
        }
        Ok(proposals)
    }

    /// Pull decided companion proposals and apply approvals / discard rejects.
    /// Fetch Companion decisions in the background; applying them stays on the
    /// UI thread because it mutates the single-owner chat and schematic state.
    fn pull_companion_decisions(&mut self, pid: uuid::Uuid, ctx: &egui::Context) {
        if !self.settings_file.cloud.is_signed_in() {
            self.set_err("Sign in to Tokito Cloud before pulling Companion decisions");
            return;
        }
        if self.companion_sync_rx.is_some() {
            self.set_err("A Companion sync is already in progress");
            return;
        }
        let token = self.settings_file.cloud.cloud_token.clone();
        let base = self.settings_file.cloud.base_url.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.companion_sync_rx = Some(rx);
        let repaint = ctx.clone();
        self.rt.spawn(async move {
            let event = match tokito::services::companion_sync::list_proposals(
                &base,
                &token,
                &pid.to_string(),
                Some("decided"),
            )
            .await
            {
                Ok(proposals) => CompanionSyncEvent::Decisions {
                    project_id: pid,
                    proposals,
                },
                Err(error) => CompanionSyncEvent::Error(error.to_string()),
            };
            let _ = tx.send(event);
            repaint.request_repaint();
        });
    }

    /// Drain the one-shot Companion outcome on the egui thread.
    pub(crate) fn poll_companion_sync(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = self.companion_sync_rx.as_ref() else {
            return;
        };
        let event = match rx.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.companion_sync_rx = None;
                self.set_err("Companion sync stopped before completing");
                return;
            }
        };
        self.companion_sync_rx = None;
        match event {
            CompanionSyncEvent::Shared { proposals: 0 } => self.toast_ok("Shared to Companion"),
            CompanionSyncEvent::Shared { proposals } => self.toast_ok(format!(
                "Shared to Companion · {proposals} proposal(s) queued"
            )),
            CompanionSyncEvent::Decisions {
                project_id,
                proposals,
            } => {
                self.apply_companion_decisions(project_id, proposals, ctx);
            }
            CompanionSyncEvent::Error(error) => self.set_err(error),
        }
        ctx.request_repaint();
    }

    fn apply_companion_decisions(
        &mut self,
        _project_id: uuid::Uuid,
        decided: Vec<tokito::services::companion_sync::CompanionProposal>,
        ctx: &egui::Context,
    ) {
        let mut applied = 0usize;
        let mut discarded = 0usize;
        let mut skipped = 0usize;
        for proposal in decided {
            if self.companion_applied_ids.contains(&proposal.id) {
                skipped += 1;
                continue;
            }
            let decision = proposal.decision.as_deref().unwrap_or("");
            let apply: Option<tokito::services::companion_sync::CompanionApplyPayload> =
                serde_json::from_value(proposal.payload.clone()).ok();
            let Some(apply) = apply else {
                skipped += 1;
                continue;
            };
            let (Ok(design_id), Ok(thread_id), Ok(entry_id)) = (
                uuid::Uuid::parse_str(&apply.design_id),
                uuid::Uuid::parse_str(&apply.thread_id),
                uuid::Uuid::parse_str(&apply.entry_id),
            ) else {
                skipped += 1;
                continue;
            };
            match decision {
                "approve" => {
                    let op_selected = if apply.op_selected.is_empty() {
                        match serde_json::from_value::<tokito::services::runner::SuggestionPayload>(
                            apply.suggestion.clone(),
                        ) {
                            Ok(tokito::services::runner::SuggestionPayload::Schematic(batch)) => {
                                vec![true; batch.ops.len()]
                            }
                            Ok(tokito::services::runner::SuggestionPayload::Bom(batch)) => {
                                vec![true; batch.ops.len()]
                            }
                            Err(_) => vec![],
                        }
                    } else {
                        apply.op_selected.clone()
                    };
                    self.apply_chat_suggestion(design_id, thread_id, entry_id, &op_selected, ctx);
                    self.companion_applied_ids.insert(proposal.id);
                    applied += 1;
                }
                "reject" => {
                    use crate::app::studio::chat::{ChatEntry, SuggestionStatus};
                    if let Some(thread) = self.chat.thread_mut(design_id, thread_id) {
                        for entry in &mut thread.entries {
                            if let ChatEntry::SuggestionCard { id, status, .. } = entry {
                                if *id == entry_id {
                                    *status = SuggestionStatus::Discarded;
                                }
                            }
                        }
                    }
                    self.companion_applied_ids.insert(proposal.id);
                    discarded += 1;
                }
                _ => skipped += 1,
            }
        }
        self.toast_ok(format!(
            "Companion decisions: {applied} applied, {discarded} discarded, {skipped} skipped"
        ));
    }

    fn import_project_zip(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Zip", &["zip"])
            .pick_file()
        {
            let uid = self.user_id;
            let res = self
                .rt
                .block_on(tokito::services::project_archive::import_project_zip(
                    &self.global_pool,
                    &path,
                    uid,
                ));
            match res {
                Ok(id) => {
                    self.active_project_id = Some(id);
                    self.refresh_projects();
                    self.reload_projects();
                    self.toast_ok("Project imported");
                }
                Err(e) => self.set_err(e.to_string()),
            }
        }
    }
}

// ===========================================================================
// Free-function widgets (compose tokito_ui primitives into domain cards)
// ===========================================================================

fn render_brand(ui: &mut egui::Ui, _t: &Tokens) {
    ui.horizontal_centered(|ui| {
        tokito_ui::brand_tile(ui, 34.0);
    });
}

/// A small uppercase field label inside a form.
fn field_label(ui: &mut egui::Ui, t: &Tokens, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .text_style(egui::TextStyle::Name("h3".into()))
            .color(t.text_2),
    );
    ui.add_space(5.0);
}

/// A small rounded icon chip — the folder / schematic glyph on a card.
#[derive(Clone, Copy)]
enum DeleteModalAction {
    Cancel,
    Confirm,
}

fn delete_project_modal_body(
    ui: &mut egui::Ui,
    t: &Tokens,
    project: &Project,
    design_count: i64,
) -> Option<DeleteModalAction> {
    let mut action = None;
    ui.label(
        egui::RichText::new("This permanently removes the project from Tokito.")
            .size(13.0)
            .color(t.text_2),
    );
    ui.add_space(10.0);
    c::content_card(ui, t, |ui| {
        c::inspector_row(ui, t, "Project", &project.name);
        c::inspector_row(
            ui,
            t,
            "Designs",
            format!(
                "{design_count} design{}",
                if design_count == 1 { "" } else { "s" }
            ),
        );
        c::inspector_row(ui, t, "Workspace", &project.workspace_path);
    });
    ui.add_space(10.0);
    ui.label(
        egui::RichText::new(
            "The project row, its designs, and its Tokito-managed workspace folder will be removed. This cannot be undone.",
        )
        .size(12.0)
        .color(t.text_3),
    );
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        if c::text_button(ui, t, c::ButtonKind::Secondary, "Cancel", 34.0).clicked() {
            action = Some(DeleteModalAction::Cancel);
        }
        ui.add_space(8.0);
        if c::text_button(ui, t, c::ButtonKind::Primary, "Delete project", 34.0).clicked() {
            action = Some(DeleteModalAction::Confirm);
        }
    });
    action
}

fn delete_design_modal_body(
    ui: &mut egui::Ui,
    t: &Tokens,
    design: &Design,
) -> Option<DeleteModalAction> {
    let mut action = None;
    ui.label(
        egui::RichText::new("This permanently removes the design and its schematic data.")
            .size(13.0)
            .color(t.text_2),
    );
    ui.add_space(10.0);
    c::content_card(ui, t, |ui| {
        c::inspector_row(ui, t, "Design", &design.name);
        if let Some(desc) = design.description.as_ref().filter(|s| !s.trim().is_empty()) {
            c::inspector_row(ui, t, "Description", desc);
        }
        c::inspector_row(
            ui,
            t,
            "Updated",
            relative_time(design.updated_at.timestamp()),
        );
    });
    ui.add_space(10.0);
    ui.label(
        egui::RichText::new(
            "Instances, nets, BOM lines, saved schematic documents, and design chat threads cascade with the delete.",
        )
        .size(12.0)
        .color(t.text_3),
    );
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        if c::text_button(ui, t, c::ButtonKind::Secondary, "Cancel", 34.0).clicked() {
            action = Some(DeleteModalAction::Cancel);
        }
        ui.add_space(8.0);
        if c::text_button(ui, t, c::ButtonKind::Primary, "Delete design", 34.0).clicked() {
            action = Some(DeleteModalAction::Confirm);
        }
    });
    action
}

enum RemovedWorkspace {
    Removed,
    Missing,
    SkippedOutsideRoot,
}

fn remove_project_workspace_if_safe(project: &Project) -> Result<RemovedWorkspace, String> {
    let workspace = std::path::PathBuf::from(&project.workspace_path);
    if !workspace.exists() {
        return Ok(RemovedWorkspace::Missing);
    }

    let root = tokito::paths::projects_root();
    let root_abs = root.canonicalize().unwrap_or(root);
    let workspace_abs = workspace.canonicalize().unwrap_or(workspace);
    if !workspace_abs.starts_with(&root_abs) || workspace_abs == root_abs {
        return Ok(RemovedWorkspace::SkippedOutsideRoot);
    }

    std::fs::remove_dir_all(&workspace_abs).map_err(|e| {
        format!(
            "Project deleted, but workspace removal failed for {}: {e}",
            workspace_abs.display()
        )
    })?;
    Ok(RemovedWorkspace::Removed)
}

fn icon_chip(ui: &mut egui::Ui, t: &Tokens, glyph: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, t.rounding_sm(), t.bg);
    ui.painter().rect_stroke(
        rect.shrink(0.5),
        t.rounding_sm(),
        egui::Stroke::new(1.0, t.border),
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        icons::font(16.0),
        t.text_2,
    );
}

/// Format a timestamp as a short `YYYY-MM-DD` date.
/// A human "time ago" label — "Just now", "5 minutes ago", "Yesterday",
/// "3 days ago", "2 weeks ago", … — from a Unix epoch (seconds).
fn relative_time(epoch_secs: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(epoch_secs);
    let s = (now - epoch_secs).max(0);
    let plural = |n: i64| if n == 1 { "" } else { "s" };
    if s < 60 {
        "Just now".to_string()
    } else if s < 3_600 {
        let m = s / 60;
        format!("{m} minute{} ago", plural(m))
    } else if s < 86_400 {
        let h = s / 3_600;
        format!("{h} hour{} ago", plural(h))
    } else if s < 172_800 {
        "Yesterday".to_string()
    } else if s < 604_800 {
        format!("{} days ago", s / 86_400)
    } else if s < 2_592_000 {
        let w = s / 604_800;
        format!("{w} week{} ago", plural(w))
    } else if s < 31_536_000 {
        let mo = s / 2_592_000;
        format!("{mo} month{} ago", plural(mo))
    } else {
        let y = s / 31_536_000;
        format!("{y} year{} ago", plural(y))
    }
}

/// Which entity a rename modal is editing.
#[derive(Clone, Copy)]
enum RenameTarget {
    Project(uuid::Uuid),
    Design(uuid::Uuid),
}

/// What a project card click resolved to.
enum ProjectAction {
    None,
    /// Body clicked — open this project's designs.
    Enter,
    /// Kebab → Rename.
    Rename,
    /// Kebab → Export .zip.
    Export,
    Delete,
}

/// What a design card click resolved to.
enum DesignAction {
    None,
    /// Body clicked — open the design in the studio.
    Open,
    /// Kebab → Rename.
    Rename,
    /// Kebab → Pin / Unpin.
    TogglePin,
    Delete,
}

/// A project card: folder chip + kebab (Rename / Export), name, updated date.
fn project_card(
    ui: &mut egui::Ui,
    t: &Tokens,
    project: &Project,
    design_count: i64,
    width: f32,
    can_delete: bool,
) -> ProjectAction {
    let mut action = ProjectAction::None;
    let resp = c::card(ui, t, egui::vec2(width, CARD_H), |ui| {
        // Only explicit add_space controls vertical rhythm inside the card.
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            icon_chip(ui, t, icons::ph::FOLDER);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                c::menu_button(
                    ui,
                    t,
                    ("project_kebab", project.id),
                    icons::ph::DOTS_THREE_VERTICAL,
                    26.0,
                    |ui| {
                        if c::menu_item(ui, t, icons::ph::PENCIL_SIMPLE, "Rename") {
                            action = ProjectAction::Rename;
                        }
                        if c::menu_item(ui, t, icons::ph::DOWNLOAD_SIMPLE, "Export .zip") {
                            action = ProjectAction::Export;
                        }
                        if can_delete {
                            if c::menu_item(ui, t, icons::ph::TRASH, "Delete") {
                                action = ProjectAction::Delete;
                            }
                        } else {
                            disabled_menu_item(
                                ui,
                                t,
                                icons::ph::LOCK_SIMPLE,
                                "Default project protected",
                                "The default project cannot be deleted. Create another project to use project delete.",
                            );
                        }
                    },
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!(
                        "{design_count} design{}",
                        if design_count == 1 { "" } else { "s" }
                    ))
                    .size(12.0)
                    .color(t.text_3),
                );
            });
        });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(crate::util::truncate_ui_chars(&project.name, 26))
                .size(14.5)
                .strong()
                .color(t.text),
        );
        ui.add_space(8.0);
        ui.label(icons::icon_text(
            icons::ph::CLOCK,
            13.0,
            &relative_time(project.updated_at.timestamp()),
            12.0,
            t.text_3,
        ));
    });
    if resp.clicked() && matches!(action, ProjectAction::None) {
        action = ProjectAction::Enter;
    }
    action
}

fn disabled_menu_item(ui: &mut egui::Ui, t: &Tokens, glyph: &str, label: &str, tooltip: &str) {
    let height = 32.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let job = icons::icon_text(glyph, 14.0, label, 12.5, t.text_3);
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let pos = egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0);
    ui.painter()
        .with_clip_rect(rect)
        .galley(pos, galley, t.text_3);
    response.on_hover_text(tooltip);
}

/// A design card: schematic chip + kebab (Rename / Pin), name, updated date.
fn design_card(
    ui: &mut egui::Ui,
    t: &Tokens,
    d: &Design,
    width: f32,
    is_pinned: bool,
) -> DesignAction {
    let mut action = DesignAction::None;
    let resp = c::card(ui, t, egui::vec2(width, CARD_H), |ui| {
        // Only explicit add_space controls vertical rhythm inside the card.
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            icon_chip(ui, t, icons::ph::TREE_STRUCTURE);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                c::menu_button(
                    ui,
                    t,
                    ("design_kebab", d.id),
                    icons::ph::DOTS_THREE_VERTICAL,
                    26.0,
                    |ui| {
                        if c::menu_item(ui, t, icons::ph::PENCIL_SIMPLE, "Rename") {
                            action = DesignAction::Rename;
                        }
                        let pin_label = if is_pinned { "Unpin" } else { "Pin" };
                        if c::menu_item(ui, t, icons::ph::PUSH_PIN, pin_label) {
                            action = DesignAction::TogglePin;
                        }
                        if c::menu_item(ui, t, icons::ph::TRASH, "Delete") {
                            action = DesignAction::Delete;
                        }
                    },
                );
                if is_pinned {
                    ui.add_space(3.0);
                    ui.label(icons::icon(icons::ph::PUSH_PIN, 13.0, t.accent));
                }
            });
        });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(crate::util::truncate_ui_chars(&d.name, 26))
                .size(14.5)
                .strong()
                .color(t.text),
        );
        ui.add_space(8.0);
        ui.label(icons::icon_text(
            icons::ph::CLOCK,
            13.0,
            &relative_time(d.updated_at.timestamp()),
            12.0,
            t.text_3,
        ));
    });
    if resp.clicked() && matches!(action, DesignAction::None) {
        action = DesignAction::Open;
    }
    action
}
