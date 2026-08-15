//! Place panel: symbols, parts, and power primitives.

use crate::app::{App, PartRow};
use crate::editor::CanvasTool;
use crate::symbols_draw::CompKind;

pub(crate) enum AddMpnEvent {
    Resolved {
        design_id: uuid::Uuid,
        symbol: std::sync::Arc<tokito_catalog::ResolvedSymbol>,
        part_id: uuid::Uuid,
        part_mpn: String,
    },
    NotFound {
        design_id: uuid::Uuid,
        identity: String,
    },
    Error {
        design_id: uuid::Uuid,
        message: String,
    },
}

pub(crate) enum DsvireEvent {
    Job(Box<tokito::services::dsvire::Job>),
    Reconciled(Vec<tokito::services::dsvire::Job>),
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlaceScope {
    All,
    Symbols,
    #[default]
    Parts,
    Power,
}

impl PlaceScope {
    const LABELS: &'static [(&'static str, PlaceScope)] = &[
        ("All", PlaceScope::All),
        ("Symbols", PlaceScope::Symbols),
        ("Parts", PlaceScope::Parts),
        ("Power", PlaceScope::Power),
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            PlaceScope::All => "All",
            PlaceScope::Symbols => "Symbols",
            PlaceScope::Parts => "Parts",
            PlaceScope::Power => "Power",
        }
    }
}

impl App {
    pub(crate) fn render_studio_place_panel(&mut self, ui: &mut egui::Ui) {
        let tokens = self.ui_tokens;
        let chrome = crate::app::studio::chrome::TabChrome::begin(ui, &tokens);
        chrome.header(ui, "Place", None);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for (label, scope) in PlaceScope::LABELS {
                if tokito_ui::components::chip(ui, chrome.tokens, label, self.place_scope == *scope)
                {
                    self.place_scope = *scope;
                    if !self.place_query.trim().is_empty() {
                        self.run_place_search();
                    }
                }
            }
        });
        ui.add_space(8.0);

        // Single-line search input that submits on Enter. The editor's place
        // panel wants the Enter-to-submit semantic, which tokito_ui's
        // `search_field` doesn't surface today — built inline against egui.
        let now = ui.input(|i| i.time);
        let mut do_search = {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.place_query)
                    .hint_text("MPN, LM358, Device:R, GND…")
                    .desired_width(ui.available_width().max(0.0))
                    .margin(egui::Margin::symmetric(10.0, 7.0)),
            );
            // Search-as-you-type: arm a debounce on edit so the (block_on)
            // remote search fires once the user pauses — never per keystroke.
            if r.changed() {
                self.symbol_search_dirty_at = Some(now);
            }
            r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
        };
        // Fire the debounced search ~300 ms after the last keystroke.
        if let Some(t) = self.symbol_search_dirty_at {
            if now - t >= 0.30 {
                do_search = true;
                self.symbol_search_dirty_at = None;
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        ui.horizontal(|ui| {
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Search",
                34.0,
            )
            .clicked()
            {
                do_search = true;
                self.symbol_search_dirty_at = None;
            }
            if ui
                .button(egui::RichText::new("Clear").small().weak())
                .clicked()
            {
                self.place_query.clear();
                self.parts_hits.clear();
                self.symbol_hits.clear();
                self.symbol_search_dirty_at = None;
            }
        });
        if do_search {
            self.run_place_search();
        }
        // Idle hint. The catalog is hosted now (#149); show the total only once
        // it's known (a non-blocking 0 until a search/refresh has run), else a
        // neutral label — never block the render to fetch the count.
        if self.place_query.trim().is_empty() {
            let total = self
                .base_symbols
                .as_ref()
                .map(|lib| lib.library_size())
                .unwrap_or(0);
            let text = if total > 0 {
                format!("{total} symbols in catalog")
            } else {
                "Hosted symbol catalog — search to browse".to_string()
            };
            ui.label(
                egui::RichText::new(text)
                    .small()
                    .color(chrome.tokens.text_3),
            );
        }
        ui.add_space(6.0);
        egui::CollapsingHeader::new("Import symbol library")
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.symbol_import_path)
                            .hint_text("Folder with .tokito_sym / .kicad_sym…")
                            .desired_width((ui.available_width() - 88.0).max(96.0)),
                    );
                    if tokito_ui::components::text_button(
                        ui,
                        chrome.tokens,
                        tokito_ui::components::ButtonKind::Secondary,
                        "Import",
                        34.0,
                    )
                    .clicked()
                    {
                        self.import_symbol_library_folder();
                    }
                });
            });
        ui.add_space(6.0);
        self.render_add_by_mpn(ui, chrome.tokens);
        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .id_salt("place_panel_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| match self.place_scope {
                PlaceScope::Power => self.render_place_power(ui, chrome.tokens),
                PlaceScope::Symbols => self.render_place_symbols(ui, chrome.tokens),
                PlaceScope::Parts => self.render_place_parts(ui, chrome.tokens),
                PlaceScope::All => self.render_place_all(ui, chrome.tokens),
            });
    }

    fn run_place_search(&mut self) {
        // Symbol search is a remote `block_on` now (#149) — run it here on
        // submit, not per frame, and cache the result in `self.symbol_hits`.
        if matches!(self.place_scope, PlaceScope::Symbols | PlaceScope::All) {
            let q = self.place_query.trim().to_string();
            self.symbol_hits = if q.is_empty() {
                vec![]
            } else {
                self.base_symbols
                    .as_ref()
                    .map(|lib| lib.search(&q, 60))
                    .unwrap_or_default()
            };
        }
        match self.place_scope {
            PlaceScope::Parts | PlaceScope::All => {
                self.search_parts_catalog();
            }
            _ => {}
        }
    }

    /// Symbol rows to render. For an empty query, the curated common set
    /// (constant — no network). For a non-empty query, the cached results from
    /// the last [`Self::run_place_search`] submit (never searches per frame).
    pub(crate) fn symbol_hits(&self) -> Vec<String> {
        let q = self.place_query.trim();
        if q.is_empty() {
            return self
                .base_symbols
                .as_ref()
                .map(|lib| lib.search("", 40))
                .unwrap_or_default();
        }
        self.symbol_hits.clone()
    }

    fn render_place_all(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens) {
        let q = self.place_query.trim();
        if q.is_empty() {
            ui.label(
                egui::RichText::new("Search above, or use quick primitives and power nets below.")
                    .small()
                    .weak()
                    .color(tokens.text_3),
            );
            ui.add_space(10.0);
            self.render_place_primitives(ui, tokens);
            ui.add_space(12.0);
            self.render_place_power(ui, tokens);
            return;
        }

        let sym_hits = self.symbol_hits();
        let sym_count = sym_hits.len();
        if sym_count > 0 {
            tokito_ui::components::list_section_label(ui, tokens, "Symbols", sym_count);
            for name in sym_hits {
                self.render_symbol_row(ui, tokens, &name);
            }
        }

        if self.parts_hits.is_empty() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Press Search to query saved Tokito parts.")
                    .small()
                    .weak()
                    .color(tokens.text_3),
            );
        } else {
            let parts = self.parts_hits.clone();
            tokito_ui::components::list_section_label(ui, tokens, "Parts", parts.len());
            for p in parts {
                self.render_part_row(ui, tokens, &p);
            }
        }

        if sym_count == 0 && self.parts_hits.is_empty() {
            ui.label(
                egui::RichText::new("No matches — try another keyword or scope.")
                    .small()
                    .weak()
                    .color(tokens.text_3),
            );
        }
    }

    fn render_place_symbols(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens) {
        let hits = self.symbol_hits();
        if self.base_symbols.is_none() {
            ui.label(
                egui::RichText::new("Symbol library failed to load — restart the app.")
                    .small()
                    .weak()
                    .color(tokens.text_3),
            );
        } else if hits.is_empty() {
            ui.label(
                egui::RichText::new("No symbols match. Try Device:R, LM358, GND…")
                    .small()
                    .weak()
                    .color(tokens.text_3),
            );
        } else {
            let n = hits.len();
            ui.label(
                egui::RichText::new(format!(
                    "{n} result{} · click Place or a row, then the schematic.",
                    if n == 1 { "" } else { "s" }
                ))
                .small()
                .weak()
                .color(tokens.text_3),
            );
            ui.add_space(4.0);
            for name in hits {
                self.render_symbol_row(ui, tokens, &name);
            }
        }
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("Primitives")
                .small()
                .strong()
                .color(tokens.text_2),
        );
        ui.add_space(6.0);
        self.render_place_primitives(ui, tokens);
    }

    fn render_place_parts(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens) {
        if self.place_query.trim().is_empty() {
            ui.label(
                egui::RichText::new(
                    "Type MPN or description in the search box above (search runs automatically).",
                )
                .small()
                .weak()
                .color(tokens.text_3),
            );
            return;
        }
        if self.parts_hits.is_empty() {
            ui.label(
                egui::RichText::new("No parts found — try another keyword or check the database.")
                    .small()
                    .weak()
                    .color(tokens.text_3),
            );
            if tokito_ui::components::text_button(
                ui,
                tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Search again",
                34.0,
            )
            .clicked()
            {
                self.search_parts_catalog();
            }
            return;
        }
        ui.label(
            egui::RichText::new("Click Place or a row, then click the schematic.")
                .small()
                .weak()
                .color(tokens.text_3),
        );
        ui.add_space(4.0);
        let parts = self.parts_hits.clone();
        for p in parts {
            self.render_part_row(ui, tokens, &p);
        }
    }

    fn render_place_power(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens) {
        ui.label(
            egui::RichText::new("Power nets")
                .small()
                .strong()
                .color(tokens.text_2),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for name in ["VCC", "GND", "+3V3", "+5V", "+12V", "-5V", "VEE", "VDD"] {
                if tokito_ui::components::chip(ui, tokens, name, false) {
                    self.editor.new_wire_net = name.to_string();
                    self.editor.tool = CanvasTool::Power;
                    self.log_console(format!("Power tool: {name}"));
                }
            }
        });
    }

    fn render_place_primitives(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens) {
        let primitives = [
            (CompKind::Resistor, "R", "Resistor"),
            (CompKind::Capacitor, "C", "Capacitor"),
            (CompKind::Inductor, "L", "Inductor"),
            (CompKind::Diode, "D", "Diode"),
            (CompKind::Transistor, "Q", "Transistor"),
            (CompKind::IC, "U", "IC"),
            (CompKind::IC, "J", "Connector"),
        ];
        for (kind, prefix, label) in primitives {
            ui.horizontal(|ui| {
                ui.set_min_height(40.0);
                let rect = allocate_preview_tile(ui);
                paint_preview_primitive(ui, &tokens, self.base_symbols.as_ref(), rect, kind);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(label).size(12.0));
                    ui.label(
                        egui::RichText::new(prefix)
                            .small()
                            .weak()
                            .color(tokens.text_3),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tokito_ui::components::text_button(
                        ui,
                        tokens,
                        tokito_ui::components::ButtonKind::Secondary,
                        "Place",
                        34.0,
                    )
                    .clicked()
                    {
                        self.place_generic_symbol(prefix);
                        self.log_console(format!("Click canvas to place {label}."));
                    }
                });
            });
            ui.add_space(4.0);
        }
    }

    fn render_symbol_row(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, name: &str) {
        let short = name.rsplit(':').next().unwrap_or(name);
        let name_owned = name.to_string();
        let placed = place_list_row(ui, tokens, |ui| {
            let rect = allocate_preview_tile(ui);
            paint_preview_symbol(ui, tokens, self.base_symbols.as_ref(), rect, name);
            let multi_unit = self
                .base_symbols
                .as_ref()
                .and_then(|lib| lib.symbol(name))
                .is_some_and(|s| s.unit_count > 1);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(short).monospace().strong());
                if name.contains(':') {
                    ui.label(
                        egui::RichText::new(name)
                            .small()
                            .weak()
                            .color(tokens.text_3),
                    );
                }
                if multi_unit {
                    ui.label(
                        egui::RichText::new("multi-unit part — places unit A")
                            .small()
                            .color(tokens.warning),
                    );
                }
            });
        });
        if placed {
            self.place_symbol_from_library(&name_owned, None);
        }
        ui.add_space(4.0);
    }

    fn render_part_row(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens, p: &PartRow) {
        let part = p.clone();
        let placed = place_list_row(ui, tokens, |ui| {
            let rect = allocate_preview_tile(ui);
            let prefix = crate::util::guess_prefix(&part.mpn);
            paint_resolved_preview(
                ui,
                tokens,
                self.base_symbols.as_ref(),
                rect,
                None,
                Some(part.mpn.as_str()),
                prefix,
            );
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(&part.mpn).monospace().strong());
                if let Some(d) = &part.description {
                    ui.label(
                        egui::RichText::new(crate::util::truncate_ui_chars(d, 72))
                            .small()
                            .weak()
                            .color(tokens.text_3),
                    );
                }
            });
        });
        if placed {
            self.drop_part_as_symbol(&part);
            self.log_console(format!("Placed {}", part.mpn));
        }
        ui.add_space(4.0);
    }

    fn place_symbol_from_library(&mut self, name: &str, part_id: Option<uuid::Uuid>) {
        let label = name.to_string();
        let pre = crate::base_symbols::BaseSymbolLibrary::refdes_prefix_for_library_id(name);
        let pin_layout = self
            .base_symbols
            .as_ref()
            .map(|lib| lib.pin_layout_for(name))
            .unwrap_or_default();
        // Per-pin electrical types from the warm cache (KiCad pin types
        // parsed by tokito-catalog). Empty when the symbol isn't yet in
        // the warm cache — ERC falls back to Unspecified per pin.
        let pin_electrical = self
            .base_symbols
            .as_ref()
            .map(|lib| lib.pin_electrical_for(name))
            .unwrap_or_default();
        let default_value = self
            .base_symbols
            .as_ref()
            .map(|lib| lib.default_value_for(name))
            .unwrap_or_else(|| crate::component_value::default_value_for_library_id(name));
        let (footprint_ref, fields) = self
            .base_symbols
            .as_ref()
            .map(|lib| lib.placement_metadata_for(name))
            .unwrap_or_default();
        self.editor.place_request = Some(crate::editor::PlaceSymbolRequest {
            prefix: pre.to_string(),
            part_id,
            symbol_id: Some(label),
            pin_layout,
            pin_electrical,
            default_value,
            footprint_ref,
            fields,
        });
        self.editor.tool = CanvasTool::PlaceSymbol;
        self.log_console(format!("Place {name} on canvas."));
    }

    // ---------------------------------------------------------------------
    // DS-ViRe integration — HACKATHON_SLICE.md §3.4
    // ---------------------------------------------------------------------

    fn render_add_by_mpn(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens) {
        tokito_ui::components::collapsing(ui, tokens, "add_part_by_mpn", "Add part by MPN", |ui| {
            ui.label(
                egui::RichText::new(
                    "Resolve a generated symbol by manufacturer, exact MPN, and package.",
                )
                .small()
                .weak()
                .color(tokens.text_3),
            );
            ui.add_space(4.0);
            let field_width = ui.available_width().max(96.0);
            tokito_ui::components::text_input(
                ui,
                tokens,
                "add_mpn_manufacturer",
                &mut self.add_mpn_manufacturer,
                "Manufacturer",
                field_width,
            );
            ui.add_space(4.0);
            tokito_ui::components::text_input(
                ui,
                tokens,
                "add_mpn_part_number",
                &mut self.add_mpn_mpn,
                "Exact manufacturer part number",
                field_width,
            );
            ui.add_space(4.0);
            tokito_ui::components::text_input(
                ui,
                tokens,
                "add_mpn_package",
                &mut self.add_mpn_package,
                "Package / variant",
                field_width,
            );
            ui.add_space(4.0);
            let resolve_clicked = tokito_ui::components::text_button(
                ui,
                tokens,
                tokito_ui::components::ButtonKind::Primary,
                "Resolve & place",
                34.0,
            )
            .clicked();
            if resolve_clicked {
                self.resolve_by_mpn_and_place(ui.ctx());
            }
            let index_clicked = tokito_ui::components::text_button(
                ui,
                tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Index datasheet PDF",
                34.0,
            )
            .clicked();
            if index_clicked {
                self.start_dsvire_upload(ui.ctx());
            }
            if let crate::app::Route::Studio { design_id } = self.route {
                if let Some(job) = self
                    .dsvire_jobs
                    .values()
                    .filter(|job| job.design_id == design_id.to_string())
                    .max_by_key(|job| job.updated_at)
                {
                    ui.label(
                        egui::RichText::new(format!(
                            "Indexing: {} · {} (attempt {}/{})",
                            job.status, job.stage, job.attempt_count, job.max_attempts
                        ))
                        .small()
                        .color(tokens.text_3),
                    );
                    let cancellable = !job.is_terminal() && !job.cancel_requested;
                    let cancel_id = cancellable.then(|| job.id.clone());
                    if cancellable
                        && tokito_ui::components::text_button(
                            ui,
                            tokens,
                            tokito_ui::components::ButtonKind::Secondary,
                            "Cancel indexing",
                            30.0,
                        )
                        .clicked()
                    {
                        if let Some(id) = cancel_id {
                            self.cancel_dsvire_job(id, ui.ctx());
                        }
                    }
                }
            }
            if !self.add_mpn_status.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&self.add_mpn_status)
                        .small()
                        .color(tokens.text_3),
                );
            }
        });
    }

    /// Start exact-identity resolution without blocking the egui thread.
    fn resolve_by_mpn_and_place(&mut self, ctx: &egui::Context) {
        if self.add_mpn_rx.is_some() {
            self.add_mpn_status = "An exact-part resolution is already in progress.".into();
            return;
        }
        let manufacturer = self.add_mpn_manufacturer.trim().to_string();
        let mpn = self.add_mpn_mpn.trim().to_string();
        let package = self.add_mpn_package.trim().to_string();
        if manufacturer.is_empty() || mpn.is_empty() || package.is_empty() {
            self.add_mpn_status = "Fill manufacturer, MPN, and package.".into();
            return;
        }
        let crate::app::Route::Studio { design_id } = self.route else {
            self.add_mpn_status = "Open a design before resolving a part.".into();
            return;
        };
        if self.base_symbols.is_none() {
            self.add_mpn_status = "Symbol library is not available. Restart Tokito.".into();
            return;
        }
        let catalog = self.state.catalog.clone();
        let pool = self.pool.clone();
        let manufacturer_for_part = manufacturer.clone();
        let mpn_for_part = mpn.clone();
        let package_for_part = package.clone();
        let identity = format!("{manufacturer} / {mpn} / {package}");
        let (tx, rx) = std::sync::mpsc::channel();
        self.add_mpn_rx = Some(rx);
        self.add_mpn_status = format!("Resolving {identity}...");
        let repaint = ctx.clone();
        self.rt.spawn(async move {
            let event = match catalog.resolve_by_mpn(&manufacturer, &mpn, &package).await {
                Ok(Some(symbol)) => {
                    let part = async {
                        let maker = tokito::store::manufacturers::find_or_create_by_name(
                            &pool,
                            &manufacturer_for_part,
                        )
                        .await?;
                        tokito::store::parts::find_or_create(
                            &pool,
                            maker.id,
                            &mpn_for_part,
                            Some(symbol.description.clone()),
                            Some(package_for_part),
                        )
                        .await
                    }
                    .await;
                    match part {
                        Ok(part) => AddMpnEvent::Resolved {
                            design_id,
                            symbol,
                            part_id: part.id,
                            part_mpn: part.mpn,
                        },
                        Err(error) => AddMpnEvent::Error {
                            design_id,
                            message: format!("Part database error: {error}"),
                        },
                    }
                }
                Ok(None) => AddMpnEvent::NotFound {
                    design_id,
                    identity,
                },
                Err(error) => AddMpnEvent::Error {
                    design_id,
                    message: format!("Catalog error: {error}"),
                },
            };
            let _ = tx.send(event);
            repaint.request_repaint();
        });
    }

    /// Apply one background exact-identity outcome on the single-owner UI thread.
    pub(crate) fn poll_add_mpn_resolution(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = self.add_mpn_rx.as_ref() else {
            return;
        };
        let event = match rx.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.add_mpn_rx = None;
                self.add_mpn_status = "Part resolution stopped before completing.".into();
                return;
            }
        };
        self.add_mpn_rx = None;
        let event_design_id = match &event {
            AddMpnEvent::Resolved { design_id, .. }
            | AddMpnEvent::NotFound { design_id, .. }
            | AddMpnEvent::Error { design_id, .. } => *design_id,
        };
        if !matches!(self.route, crate::app::Route::Studio { design_id } if design_id == event_design_id)
        {
            self.add_mpn_status =
                "Part resolved after the active design changed; request it again.".into();
            return;
        }
        match event {
            AddMpnEvent::Resolved {
                symbol,
                part_id,
                part_mpn,
                ..
            } => {
                let Some(lib) = self.base_symbols.as_ref() else {
                    self.add_mpn_status =
                        "Symbol library became unavailable before resolution completed.".into();
                    return;
                };
                let Some(full_name) = lib.insert_resolved(&symbol) else {
                    self.add_mpn_status =
                        "Catalog returned an invalid generated-symbol identity.".into();
                    return;
                };
                self.part_cache.insert(part_id, part_mpn);
                self.add_mpn_status =
                    format!("Resolved {full_name}. Click the canvas to place it.");
                self.place_symbol_from_library(&full_name, Some(part_id));
                ctx.request_repaint();
            }
            AddMpnEvent::NotFound { identity, .. } => {
                self.add_mpn_status = format!("No published revision for {identity}.");
            }
            AddMpnEvent::Error { message, .. } => self.add_mpn_status = message,
        }
    }

    fn start_dsvire_upload(&mut self, ctx: &egui::Context) {
        if self.dsvire_rx.is_some() {
            self.add_mpn_status = "A datasheet request is already in progress.".into();
            return;
        }
        if !self.settings_file.cloud.is_signed_in() {
            self.add_mpn_status = "Sign in to Tokito Cloud before indexing a datasheet.".into();
            return;
        }
        let Some(project_id) = self.active_project_id else {
            self.add_mpn_status = "Open a project before indexing a datasheet.".into();
            return;
        };
        let crate::app::Route::Studio { design_id } = self.route else {
            return;
        };
        let manufacturer = self.add_mpn_manufacturer.trim().to_string();
        let mpn = self.add_mpn_mpn.trim().to_string();
        let package = self.add_mpn_package.trim().to_string();
        if manufacturer.is_empty() || mpn.is_empty() || package.is_empty() {
            self.add_mpn_status = "Fill manufacturer, MPN, and package first.".into();
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("PDF datasheet", &["pdf"])
            .pick_file()
        else {
            return;
        };
        let base = self.settings_file.cloud.base_url.clone();
        let token = self.settings_file.cloud.cloud_token.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.dsvire_rx = Some(rx);
        self.add_mpn_status = format!("Uploading {mpn} datasheet…");
        let repaint = ctx.clone();
        self.rt.spawn(async move {
            let result = tokito::services::dsvire::upload(
                &base,
                &token,
                tokito::services::dsvire::Upload {
                    project_id: &project_id.to_string(),
                    design_id: &design_id.to_string(),
                    manufacturer: &manufacturer,
                    mpn: &mpn,
                    package: &package,
                    datasheet_url: None,
                    path: &path,
                },
            )
            .await;
            let _ = tx.send(match result {
                Ok(job) => DsvireEvent::Job(Box::new(job)),
                Err(error) => DsvireEvent::Error(error.to_string()),
            });
            repaint.request_repaint();
        });
    }

    fn cancel_dsvire_job(&mut self, id: String, ctx: &egui::Context) {
        if self.dsvire_rx.is_some() {
            return;
        }
        let base = self.settings_file.cloud.base_url.clone();
        let token = self.settings_file.cloud.cloud_token.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.dsvire_rx = Some(rx);
        let repaint = ctx.clone();
        self.rt.spawn(async move {
            let result = tokito::services::dsvire::cancel(&base, &token, &id).await;
            let _ = tx.send(match result {
                Ok(job) => DsvireEvent::Job(Box::new(job)),
                Err(error) => DsvireEvent::Error(error.to_string()),
            });
            repaint.request_repaint();
        });
    }

    pub(crate) fn reconcile_dsvire_jobs(&mut self, ctx: &egui::Context) {
        if self.dsvire_rx.is_some() || !self.settings_file.cloud.is_signed_in() {
            return;
        }
        let Some(project_id) = self.active_project_id else {
            return;
        };
        let crate::app::Route::Studio { design_id } = self.route else {
            return;
        };
        let base = self.settings_file.cloud.base_url.clone();
        let token = self.settings_file.cloud.cloud_token.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.dsvire_rx = Some(rx);
        let repaint = ctx.clone();
        self.rt.spawn(async move {
            let result = tokito::services::dsvire::list(
                &base,
                &token,
                &project_id.to_string(),
                &design_id.to_string(),
            )
            .await;
            let _ = tx.send(match result {
                Ok(jobs) => DsvireEvent::Reconciled(jobs),
                Err(error) => DsvireEvent::Error(error.to_string()),
            });
            repaint.request_repaint();
        });
    }

    pub(crate) fn poll_dsvire(&mut self) {
        let Some(rx) = self.dsvire_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(DsvireEvent::Job(job)) => {
                self.add_mpn_status = format!("Datasheet job {} is {}.", job.id, job.status);
                let replace = self
                    .dsvire_jobs
                    .get(&job.id)
                    .is_none_or(|current| job.updated_at >= current.updated_at);
                if replace {
                    self.dsvire_jobs.insert(job.id.clone(), *job);
                }
                self.dsvire_rx = None;
            }
            Ok(DsvireEvent::Reconciled(jobs)) => {
                for job in jobs {
                    let replace = self
                        .dsvire_jobs
                        .get(&job.id)
                        .is_none_or(|current| job.updated_at >= current.updated_at);
                    if replace {
                        self.dsvire_jobs.insert(job.id.clone(), job);
                    }
                }
                self.dsvire_rx = None;
            }
            Ok(DsvireEvent::Error(error)) => {
                self.add_mpn_status = error;
                self.dsvire_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.add_mpn_status = "Datasheet request stopped unexpectedly.".into();
                self.dsvire_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// Row with a real **Place** button; click the row or the button to arm placement.
fn place_list_row(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let row_id = ui.auto_id_with("place_list_row");
    let mut place = false;
    let frame = egui::Frame::none()
        .fill(tokens.card)
        .stroke(egui::Stroke::new(1.0, tokens.border))
        .rounding(tokens.radius_sm)
        .inner_margin(egui::Margin::symmetric(8.0, 6.0));
    let inner = frame.show(ui, |ui| {
        ui.set_min_height(52.0);
        if ui.available_width() < 260.0 {
            ui.vertical(|ui| {
                body(ui);
                ui.add_space(6.0);
                if tokito_ui::components::text_button(
                    ui,
                    tokens,
                    tokito_ui::components::ButtonKind::Secondary,
                    "Place",
                    34.0,
                )
                .clicked()
                {
                    place = true;
                }
            });
        } else {
            ui.horizontal(|ui| {
                body(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tokito_ui::components::text_button(
                        ui,
                        tokens,
                        tokito_ui::components::ButtonKind::Secondary,
                        "Place",
                        34.0,
                    )
                    .clicked()
                    {
                        place = true;
                    }
                });
            });
        }
    });
    let row_rect = inner.response.rect;
    let row_resp = ui.interact(row_rect, row_id, egui::Sense::click());
    if row_resp.clicked() || row_resp.double_clicked() {
        place = true;
    }
    if row_resp.hovered() || inner.response.hovered() {
        ui.painter().rect_stroke(
            row_rect,
            tokens.radius_sm,
            egui::Stroke::new(1.0, tokens.accent),
        );
        row_resp.on_hover_text("Place on canvas (click row or Place, then click schematic)");
    }
    place
}

const PREVIEW_TILE: egui::Vec2 = egui::vec2(68.0, 48.0);

fn allocate_preview_tile(ui: &mut egui::Ui) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(PREVIEW_TILE, egui::Sense::hover());
    rect
}

fn paint_preview_frame(painter: &egui::Painter, tokens: &tokito_ui::Tokens, rect: egui::Rect) {
    painter.rect_filled(rect, 4.0, tokens.preview_bg);
    painter.rect_stroke(rect.shrink(0.5), 4.0, egui::Stroke::new(1.0, tokens.border));
}

fn paint_preview_symbol(
    ui: &egui::Ui,
    tokens: &tokito_ui::Tokens,
    lib: Option<&crate::base_symbols::BaseSymbolLibrary>,
    rect: egui::Rect,
    library_id: &str,
) {
    paint_resolved_preview(ui, tokens, lib, rect, Some(library_id), None, "");
}

fn paint_resolved_preview(
    ui: &egui::Ui,
    tokens: &tokito_ui::Tokens,
    lib: Option<&crate::base_symbols::BaseSymbolLibrary>,
    rect: egui::Rect,
    library_id: Option<&str>,
    mpn: Option<&str>,
    refdes_prefix: &str,
) {
    paint_preview_frame(ui.painter(), tokens, rect);
    let Some(lib) = lib else {
        return;
    };
    let ctx = crate::base_symbols::PreviewSymbolPaint::from_tokens(ui.painter(), rect, tokens);
    if let Some(id) = library_id.filter(|s| !s.is_empty()) {
        lib.paint_preview_named(&ctx, id);
    } else {
        lib.paint_preview_resolved(&ctx, None, mpn, refdes_prefix);
    }
}

fn paint_preview_primitive(
    ui: &egui::Ui,
    tokens: &tokito_ui::Tokens,
    lib: Option<&crate::base_symbols::BaseSymbolLibrary>,
    rect: egui::Rect,
    kind: CompKind,
) {
    let prefix = match kind {
        CompKind::Resistor => "R",
        CompKind::Capacitor => "C",
        CompKind::Inductor => "L",
        CompKind::Diode => "D",
        CompKind::Transistor => "Q",
        CompKind::IC | CompKind::Generic => "U",
    };
    paint_resolved_preview(ui, tokens, lib, rect, None, None, prefix);
}
