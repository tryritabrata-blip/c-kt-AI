//! Design Manager: sheets, components, nets.

use crate::app::studio::chrome::TabChrome;
use crate::app::App;
use crate::editor::connectivity;
use tokito::models::PageSize;
use tokito_ui::components as c;

impl App {
    pub(crate) fn render_studio_design_manager_tab(
        &mut self,
        ui: &mut egui::Ui,
        design_id: uuid::Uuid,
    ) {
        let tokens = self.ui_tokens;
        let chrome = TabChrome::begin(ui, &tokens);
        chrome.header(
            ui,
            "Design",
            Some("Manage design metadata, sheets, page setup, backups, and handoff files."),
        );

        if let Some(design) = self.design.clone() {
            chrome.subsection(ui, "Details");
            c::content_card(ui, chrome.tokens, |ui| {
                let field_w = ui.available_width().min(360.0);
                manager_field_label(ui, "Name");
                let name_resp = c::text_input(
                    ui,
                    chrome.tokens,
                    ("design_name", design.id),
                    &mut self.design_edit_name,
                    "Design name",
                    field_w,
                );
                ui.add_space(8.0);
                manager_field_label(ui, "Description");
                let desc_resp = c::text_input(
                    ui,
                    chrome.tokens,
                    ("design_description", design.id),
                    &mut self.design_edit_desc,
                    "Optional",
                    field_w,
                );
                ui.add_space(8.0);
                manager_field_label(ui, "Notes");
                let notes_resp = ui.add(
                    egui::TextEdit::multiline(&mut self.design_edit_notes)
                        .id_source(("design_notes", design.id))
                        .desired_width(field_w)
                        .desired_rows(4)
                        .hint_text("Requirements, bring-up notes"),
                );
                if name_resp.changed() || desc_resp.changed() || notes_resp.changed() {
                    self.design_save_debounce = 1.2;
                }

                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    if c::text_button(ui, chrome.tokens, c::ButtonKind::Primary, "Save now", 34.0)
                        .clicked()
                    {
                        self.save_design_info_from_manager(design.id);
                    }
                    if c::text_button(
                        ui,
                        chrome.tokens,
                        c::ButtonKind::Secondary,
                        "Delete design",
                        34.0,
                    )
                    .clicked()
                    {
                        self.request_delete_active_design(design_id);
                    }
                });
            });

            chrome.subsection(ui, "Backups & handoff");
            c::content_card(ui, chrome.tokens, |ui| {
                c::inspector_row(ui, chrome.tokens, "Last backup", &self.last_backup_label);
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    if c::text_button(
                        ui,
                        chrome.tokens,
                        c::ButtonKind::Secondary,
                        "Backup design",
                        34.0,
                    )
                    .clicked()
                    {
                        self.backup_current_design(design_id);
                    }
                    if c::text_button(
                        ui,
                        chrome.tokens,
                        c::ButtonKind::Secondary,
                        "Open exports",
                        34.0,
                    )
                    .clicked()
                    {
                        let dir = self.export_dir_for_design(design_id);
                        let _ = std::fs::create_dir_all(&dir);
                        let _ = open::that(dir);
                    }
                    if c::text_button(
                        ui,
                        chrome.tokens,
                        c::ButtonKind::Secondary,
                        "Export .kicad_sch",
                        34.0,
                    )
                    .clicked()
                    {
                        self.export_kicad_schematic(design_id);
                    }
                    if c::text_button(
                        ui,
                        chrome.tokens,
                        c::ButtonKind::Secondary,
                        "Export netlist",
                        34.0,
                    )
                    .clicked()
                    {
                        self.export_kicad_netlist(design_id);
                    }
                });
            });

            let ws = self.rt.block_on(async {
                tokito::store::projects::workspace_path_for_design(&self.pool, design_id).await
            });
            if let Ok(ws) = ws {
                let backups = tokito::services::backup::list_backups(&ws);
                if !backups.is_empty() {
                    ui.add_space(8.0);
                    chrome.subsection(ui, "Recent backups");
                    c::content_card(ui, chrome.tokens, |ui| {
                        for path in backups.into_iter().take(5) {
                            let label = path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("backup");
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(label).small().monospace());
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if c::text_button(
                                            ui,
                                            chrome.tokens,
                                            c::ButtonKind::Secondary,
                                            "Open",
                                            28.0,
                                        )
                                        .clicked()
                                        {
                                            let _ = open::that(&path);
                                        }
                                    },
                                );
                            });
                        }
                    });
                }
                ui.add_space(8.0);
                c::content_card(ui, chrome.tokens, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                        if c::text_button(
                            ui,
                            chrome.tokens,
                            c::ButtonKind::Secondary,
                            "Open backups",
                            34.0,
                        )
                        .clicked()
                        {
                            let dir = tokito::services::backup::open_backups_folder(&ws);
                            let _ = open::that(dir);
                        }
                        if c::text_button(
                            ui,
                            chrome.tokens,
                            c::ButtonKind::Secondary,
                            "Restore from zip",
                            34.0,
                        )
                        .clicked()
                        {
                            if let Some(zip) = rfd::FileDialog::new()
                                .add_filter("Zip", &["zip"])
                                .pick_file()
                            {
                                let pid = design
                                    .project_id
                                    .unwrap_or_else(tokito::store::projects::default_project_id);
                                let res = self.rt.block_on(
                                    tokito::services::project_archive::restore_design_archive(
                                        &self.pool,
                                        &zip,
                                        pid,
                                        self.user_id,
                                    ),
                                );
                                match res {
                                    Ok(new_id) => {
                                        self.toast_ok("Design restored from archive");
                                        self.open_design(new_id);
                                    }
                                    Err(e) => self.set_err(e.to_string()),
                                }
                            }
                        }
                    });
                });
            }
        }

        chrome.subsection(ui, "Sheets");
        self.sync_sheet_page_edit_buffers();
        let mut place_child: Option<String> = None;
        let mut delete_sheet: Option<String> = None;
        c::content_card(ui, chrome.tokens, |ui| {
            for sheet in &self.editor.sheets.clone() {
                let active = sheet.id == self.editor.active_sheet_id;
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            active,
                            egui::RichText::new(format!("{}  |  {}", sheet.name, sheet.id))
                                .size(12.0),
                        )
                        .clicked()
                    {
                        self.switch_active_sheet(sheet.id.clone());
                    }
                    // P4: place this sheet as a sheet symbol on the active sheet
                    // (a sheet cannot instantiate itself).
                    if !active
                        && c::text_button(
                            ui,
                            chrome.tokens,
                            c::ButtonKind::Secondary,
                            "Place as sheet symbol",
                            28.0,
                        )
                        .clicked()
                    {
                        place_child = Some(sheet.id.clone());
                    }
                    if self.editor.sheets.len() > 1
                        && c::text_button(
                            ui,
                            chrome.tokens,
                            c::ButtonKind::Secondary,
                            "Delete",
                            28.0,
                        )
                        .clicked()
                    {
                        delete_sheet = Some(sheet.id.clone());
                    }
                });
            }
        });
        if let Some(sheet_id) = delete_sheet {
            self.deleting_sheet_id = Some(sheet_id);
        }
        if let Some(child) = place_child {
            self.editor.place_sheet_symbol_child = Some(child);
            self.editor.select_tool(crate::editor::CanvasTool::Select);
            self.log_console("Click on the canvas to place the sheet symbol.");
        }

        if let Some(active) = self.editor.active_sheet().cloned() {
            chrome.subsection(ui, "Active sheet");
            c::content_card(ui, chrome.tokens, |ui| {
                manager_field_label(ui, "Sheet name");
                let mut name = active.name.clone();
                if c::text_input(
                    ui,
                    chrome.tokens,
                    ("active_sheet_name", active.id.clone()),
                    &mut name,
                    "Sheet name",
                    ui.available_width().min(320.0),
                )
                .changed()
                {
                    let name = name.trim().to_string();
                    if !name.is_empty() {
                        self.editor.set_active_sheet_name(name);
                        self.studio_dirty = true;
                    }
                }
                ui.add_space(8.0);

                for (label, key, hint) in [
                    ("Title", "title", "Title block title"),
                    ("Company", "company", "Company"),
                    ("Revision", "rev", "Rev"),
                    ("Date", "date", "YYYY-MM-DD"),
                ] {
                    manager_field_label(ui, label);
                    let mut value = active.title_block.get(key).cloned().unwrap_or_default();
                    if c::text_input(
                        ui,
                        chrome.tokens,
                        ("title_block", active.id.clone(), key),
                        &mut value,
                        hint,
                        ui.available_width().min(320.0),
                    )
                    .changed()
                    {
                        self.editor
                            .set_active_title_block_field(key, value.trim().to_string());
                        self.studio_dirty = true;
                    }
                }
            });
        }

        chrome.subsection(ui, "Page setup");
        c::content_card(ui, chrome.tokens, |ui| {
            if let Some(active) = self.editor.active_sheet() {
                let (w_mm, h_mm) = active.page_size.to_mm();
                ui.label(
                    egui::RichText::new(format!("Paper: {:.0} x {:.0} mm", w_mm, h_mm))
                        .small()
                        .weak(),
                );
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for (label, page) in paper_presets() {
                    let active = page_size_matches(&self.editor.active_page_size(), &page);
                    if c::chip(ui, chrome.tokens, label, active) {
                        self.set_active_sheet_page_size_from_ui(page);
                    }
                }
                let portrait = {
                    let mut page = self.editor.active_page_size();
                    std::mem::swap(&mut page.width, &mut page.height);
                    page
                };
                if c::chip(ui, chrome.tokens, "Rotate paper", false) {
                    self.set_active_sheet_page_size_from_ui(portrait);
                }
            });
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 90.0).max(160.0) / 2.0;
                c::text_input(
                    ui,
                    chrome.tokens,
                    ("custom_page_width", self.editor.active_sheet_id.clone()),
                    &mut self.sheet_custom_width_mm,
                    "Width mm",
                    width,
                );
                c::text_input(
                    ui,
                    chrome.tokens,
                    ("custom_page_height", self.editor.active_sheet_id.clone()),
                    &mut self.sheet_custom_height_mm,
                    "Height mm",
                    width,
                );
                if c::text_button(ui, chrome.tokens, c::ButtonKind::Secondary, "Apply", 34.0)
                    .clicked()
                {
                    self.apply_custom_sheet_page_size();
                }
            });
        });

        chrome.subsection(ui, "Create sheet");
        c::content_card(ui, chrome.tokens, |ui| {
            manager_field_label(ui, "New sheet name");
            ui.horizontal(|ui| {
                let field_width = (ui.available_width() - 100.0).max(160.0);
                c::text_input(
                    ui,
                    chrome.tokens,
                    "new_sheet_name",
                    &mut self.sheet_new_name,
                    "New sheet name",
                    field_width,
                );
                if c::text_button(
                    ui,
                    chrome.tokens,
                    c::ButtonKind::Secondary,
                    "Add sheet",
                    34.0,
                )
                .clicked()
                {
                    self.create_named_sheet_from_ui();
                }
            });
        });

        chrome.subsection(ui, "Components");
        egui::ScrollArea::vertical()
            .id_salt("design_mgr_components")
            .max_height(200.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let rows = connectivity::components_summary(&self.editor.symbols, &self.part_cache);
                if rows.is_empty() {
                    chrome.empty(
                        ui,
                        "No symbols yet. Describe the board in Chat, or use Place.",
                    );
                } else {
                    tokito_ui::components::content_card(ui, chrome.tokens, |ui| {
                        for (refdes, mpn) in &rows {
                            let selected = self.editor.selected_syms.contains(refdes);
                            if ui
                                .selectable_label(
                                    selected,
                                    egui::RichText::new(format!("{refdes}  |  {mpn}"))
                                        .monospace()
                                        .size(12.0),
                                )
                                .clicked()
                            {
                                self.editor.clear_selection();
                                self.editor.selected_syms.insert(refdes.clone());
                                self.editor.selected_sym = Some(refdes.clone());
                            }
                        }
                    });
                }
            });

        chrome.subsection(ui, "Nets");
        let nets = connectivity::all_net_names(&self.editor.wire_segments, &self.editor.net_labels);
        egui::ScrollArea::vertical()
            .id_salt("design_mgr_nets")
            .max_height(160.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if nets.is_empty() {
                    chrome.empty(ui, "No nets yet. Wire symbols or add net labels.");
                } else {
                    tokito_ui::components::content_card(ui, chrome.tokens, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                            for net in &nets {
                                let seg_count = self
                                    .editor
                                    .wire_segments
                                    .iter()
                                    .filter(|s| s.net.trim() == net.as_str())
                                    .count();
                                if tokito_ui::components::chip(
                                    ui,
                                    chrome.tokens,
                                    &format!("{net} ({seg_count})"),
                                    false,
                                ) {
                                    self.editor.clear_selection();
                                    if let Some(i) = self
                                        .editor
                                        .wire_segments
                                        .iter()
                                        .position(|s| s.net.trim() == net.as_str())
                                    {
                                        let id = self.editor.wire_segments[i].id;
                                        self.editor.selected_segments.insert(id);
                                        self.editor.selected_segment = Some(id);
                                    }
                                }
                            }
                        });
                    });
                }
            });
    }

    pub(crate) fn show_sheet_delete_modal(&mut self, ctx: &egui::Context) {
        let Some(sheet_id) = self.deleting_sheet_id.clone() else {
            return;
        };
        let Some(sheet) = self
            .editor
            .sheets
            .iter()
            .find(|sheet| sheet.id == sheet_id)
            .cloned()
        else {
            self.deleting_sheet_id = None;
            return;
        };
        let tokens = self.ui_tokens;
        let reference_count = self
            .editor
            .core
            .document()
            .sheets
            .values()
            .flat_map(|parent| parent.sheet_symbols.values())
            .filter(|symbol| symbol.child.0 == sheet_id)
            .count();
        let mut open = true;
        let mut action = None;
        c::modal(ctx, &tokens, &mut open, "Delete sheet", 440.0, |ui| {
            ui.label(
                egui::RichText::new("This removes the sheet and its schematic contents.")
                    .size(13.0)
                    .color(tokens.text_2),
            );
            ui.add_space(10.0);
            c::content_card(ui, &tokens, |ui| {
                c::inspector_row(ui, &tokens, "Sheet", &sheet.name);
                c::inspector_row(ui, &tokens, "ID", &sheet.id);
                c::inspector_row(
                    ui,
                    &tokens,
                    "Parent references",
                    reference_count.to_string(),
                );
            });
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(
                    "Parent sheet symbols that reference this sheet, including wires anchored to their pins, are removed in the same undoable edit.",
                )
                .size(12.0)
                .color(tokens.text_3),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if c::text_button(ui, &tokens, c::ButtonKind::Secondary, "Cancel", 34.0).clicked() {
                    action = Some(false);
                }
                ui.add_space(8.0);
                if c::text_button(ui, &tokens, c::ButtonKind::Primary, "Delete sheet", 34.0)
                    .clicked()
                {
                    action = Some(true);
                }
            });
        });
        if action == Some(true) {
            match self.editor.delete_sheet(&sheet_id) {
                Ok(_) => {
                    self.studio_document = self.editor.core.export_v2().ok();
                    self.studio_dirty = true;
                    self.toast_ok(format!("Deleted sheet {}", sheet.name));
                }
                Err(error) => self.set_err(error),
            }
        }
        if !open || action.is_some() {
            self.deleting_sheet_id = None;
        }
    }

    fn save_design_info_from_manager(&mut self, design_id: uuid::Uuid) {
        let name = self.design_edit_name.trim().to_string();
        let desc = self.design_edit_desc.trim().to_string();
        let notes = self.design_edit_notes.trim().to_string();
        if name.is_empty() {
            self.set_err("Design name required");
            return;
        }

        let patch = tokito::models::PatchDesign {
            name: Some(name),
            description: if desc.is_empty() { None } else { Some(desc) },
            notes: if notes.is_empty() { None } else { Some(notes) },
        };
        let res = self
            .rt
            .block_on(async { tokito::store::designs::patch(&self.pool, design_id, patch).await });
        match res {
            Ok(row) => {
                self.design = Some(row);
                self.design_save_debounce = 0.0;
                self.log_console("Design info saved.");
                self.toast_ok("Design info saved");
            }
            Err(e) => self.set_err(e.to_string()),
        }
    }

    fn sync_sheet_page_edit_buffers(&mut self) {
        if self.sheet_new_name.trim().is_empty() {
            self.sheet_new_name = self.suggested_sheet_name();
        }
        let active_id = self.editor.active_sheet_id.clone();
        if self.sheet_page_edit_sheet_id == active_id {
            return;
        }
        self.sheet_page_edit_sheet_id = active_id;
        self.refresh_sheet_page_edit_buffers();
    }

    fn refresh_sheet_page_edit_buffers(&mut self) {
        let (w_mm, h_mm) = self.editor.active_page_size().to_mm();
        self.sheet_custom_width_mm = format_mm_input(w_mm);
        self.sheet_custom_height_mm = format_mm_input(h_mm);
    }

    fn set_active_sheet_page_size_from_ui(&mut self, page: PageSize) {
        self.editor.set_active_page_size(page);
        self.refresh_sheet_page_edit_buffers();
        self.studio_dirty = true;
    }

    fn apply_custom_sheet_page_size(&mut self) {
        let width = parse_mm_input(&self.sheet_custom_width_mm);
        let height = parse_mm_input(&self.sheet_custom_height_mm);
        let (Some(width), Some(height)) = (width, height) else {
            self.set_err("Enter valid positive paper dimensions in millimetres.");
            return;
        };
        if !(50.0..=2000.0).contains(&width) || !(50.0..=2000.0).contains(&height) {
            self.set_err("Paper dimensions must be between 50 mm and 2000 mm.");
            return;
        }
        self.set_active_sheet_page_size_from_ui(PageSize::from_mm(width, height));
    }

    fn create_named_sheet_from_ui(&mut self) {
        let name = self.sheet_new_name.trim().to_string();
        if name.is_empty() {
            self.set_err("Sheet name required");
            return;
        }
        let id = self.editor.unique_sheet_id();
        let page_size = self.editor.active_page_size();
        let mut title_block = self
            .editor
            .active_sheet()
            .map(|sheet| sheet.title_block.clone())
            .unwrap_or_default();
        title_block.insert("title".into(), name.clone());
        self.editor.sheets.push(
            crate::editor::SheetInfo::new_named(id.clone(), name, page_size)
                .with_title_block(title_block),
        );
        self.sheet_new_name = self.suggested_sheet_name();
        self.switch_active_sheet(id);
    }

    fn suggested_sheet_name(&self) -> String {
        let mut n = self.editor.sheets.len() + 1;
        loop {
            let name = format!("Sheet {n}");
            if self.editor.sheets.iter().all(|sheet| sheet.name != name) {
                return name;
            }
            n += 1;
        }
    }
}

fn page_size_matches(a: &tokito::models::PageSize, b: &tokito::models::PageSize) -> bool {
    (a.width - b.width).abs() <= 1.0 && (a.height - b.height).abs() <= 1.0
}

fn manager_field_label(ui: &mut egui::Ui, label: &str) {
    ui.label(egui::RichText::new(label).small().weak());
}

fn paper_presets() -> [(&'static str, PageSize); 7] {
    [
        ("A5", PageSize::a5_landscape()),
        ("A4", PageSize::a4_landscape()),
        ("A3", PageSize::a3_landscape()),
        ("A2", PageSize::a2_landscape()),
        ("Letter", PageSize::letter_landscape()),
        ("Legal", PageSize::legal_landscape()),
        ("Ledger", PageSize::ledger_landscape()),
    ]
}

fn format_mm_input(mm: f64) -> String {
    let s = format!("{mm:.1}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn parse_mm_input(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}
