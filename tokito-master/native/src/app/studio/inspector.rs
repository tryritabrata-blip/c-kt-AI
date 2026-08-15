use crate::app::studio::chrome::TabChrome;
use crate::app::App;
use crate::editor::CanvasTool;
use tokito::models::{NetLabelKind, PortDirection};
use tokito_ui::components as c;

/// P4: a hierarchy direction picker composed from tokito_ui button primitives
/// (a segmented row). Returns the newly chosen direction when it changes.
pub(crate) fn direction_picker(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    id: &str,
    current: PortDirection,
) -> Option<PortDirection> {
    let mut chosen = None;
    ui.horizontal_wrapped(|ui| {
        for (dir, label) in [
            (PortDirection::Input, "In"),
            (PortDirection::Output, "Out"),
            (PortDirection::Bidirectional, "Bi"),
            (PortDirection::Passive, "Passive"),
        ] {
            let kind = if dir == current {
                c::ButtonKind::Primary
            } else {
                c::ButtonKind::Secondary
            };
            if c::text_button(ui, tokens, kind, label, 28.0)
                .on_hover_text(format!("{dir:?}"))
                .clicked()
            {
                let _ = id;
                chosen = Some(dir);
            }
        }
    });
    chosen.filter(|d| *d != current)
}

impl App {
    pub(crate) fn render_studio_inspector_tab(&mut self, ui: &mut egui::Ui) {
        let tokens = self.ui_tokens;
        let chrome = TabChrome::begin(ui, &tokens);
        chrome.header(ui, "Properties", None);

        ui.horizontal_wrapped(|ui| {
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Delete",
                34.0,
            )
            .clicked()
            {
                self.delete_selected();
            }
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Run ERC",
                34.0,
            )
            .clicked()
            {
                self.run_erc_on_editor();
            }
        });
        ui.add_space(8.0);

        let nothing_selected =
            self.editor.selection_count() == 0 && !self.editor.wire_chain_active();

        if nothing_selected {
            chrome.subsection(ui, "Document");
            tokito_ui::components::content_card(ui, chrome.tokens, |ui| {
                tokito_ui::components::inspector_row(ui, chrome.tokens, "Type", "Schematic");
                let sheet = self
                    .editor
                    .sheets
                    .iter()
                    .find(|s| s.id == self.editor.active_sheet_id)
                    .map(|s| s.name.as_str())
                    .unwrap_or("root");
                tokito_ui::components::inspector_row(ui, chrome.tokens, "Active sheet", sheet);
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Default label scope").small().weak());
                egui::ComboBox::from_id_salt("label_kind")
                    .selected_text(format!("{:?}", self.editor.label_kind))
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.editor.label_kind,
                            NetLabelKind::Local,
                            "Local",
                        );
                        ui.selectable_value(
                            &mut self.editor.label_kind,
                            NetLabelKind::Global,
                            "Global",
                        );
                        // P4: hierarchical connectivity is real sheet symbols +
                        // hierarchical ports now, not a label kind. No Hierarchical
                        // option here — use the hierarchical-port tool (K).
                    });
            });
            return;
        }

        if let Some(id) = self.editor.selected_segment {
            let selected_index = self
                .editor
                .wire_segments
                .iter()
                .position(|segment| segment.id == id);
            let net_name = self
                .editor
                .wire_segments
                .iter()
                .find(|segment| segment.id == id)
                .map(|s| s.net.clone())
                .unwrap_or_default();
            chrome.subsection(ui, "Wire");
            let mut net = net_name.clone();
            tokito_ui::components::content_card(ui, chrome.tokens, |ui| {
                tokito_ui::components::inspector_row(ui, chrome.tokens, "Net", net_name.clone());
                ui.label(egui::RichText::new("Rename net").small().weak());
                let _ = ui.text_edit_singleline(&mut net);
            });
            if net != net_name {
                self.before_canvas_edit();
                if let Some(s) = self
                    .editor
                    .wire_segments
                    .iter_mut()
                    .find(|segment| segment.id == id)
                {
                    s.net = net;
                }
                self.after_canvas_geometry_change();
            }
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Remove segment",
                34.0,
            )
            .clicked()
            {
                self.before_canvas_edit();
                if let Some(i) = selected_index {
                    self.editor.wire_segments.remove(i);
                }
                self.editor.selected_segment = None;
                self.editor.selected_segments.clear();
                self.after_canvas_geometry_change();
            }
        } else if let Some(r) = self.editor.selected_sym.clone() {
            if let Some(idx) = self.editor.symbols.iter().position(|s| s.ref_des == r) {
                let rd = self.editor.symbols[idx].ref_des.clone();
                let prefix: String = rd.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
                let value_hint = crate::component_value::value_placeholder_for_prefix(&prefix);
                let mut value = self.editor.symbols[idx].value.clone();
                let mut pin_metadata_changed = false;
                chrome.subsection(ui, "Symbol");
                tokito_ui::components::content_card(ui, chrome.tokens, |ui| {
                    tokito_ui::components::inspector_row(ui, chrome.tokens, "RefDes", rd.clone());
                    ui.label(egui::RichText::new("Value").small().weak());
                    ui.add(
                        egui::TextEdit::singleline(&mut value)
                            .hint_text(value_hint)
                            .desired_width(ui.available_width()),
                    );
                    let pid = self.editor.symbols[idx]
                        .part_id
                        .and_then(|id| self.part_cache.get(&id).cloned())
                        .unwrap_or_else(|| "—".to_string());
                    tokito_ui::components::inspector_row(ui, chrome.tokens, "MPN", pid);
                    ui.label(egui::RichText::new("Footprint").small().weak());
                    if let Some(fp) = &mut self.editor.symbols[idx].footprint_ref {
                        ui.text_edit_singleline(fp);
                    } else {
                        let mut fp = String::new();
                        if ui.text_edit_singleline(&mut fp).changed() && !fp.is_empty() {
                            self.editor.symbols[idx].footprint_ref = Some(fp);
                        }
                    }
                    tokito_ui::components::inspector_row(
                        ui,
                        chrome.tokens,
                        "Pins",
                        crate::canvas::display_pins_for_symbol(
                            &self.editor.symbols[idx],
                            &self.editor.wire_segments,
                        )
                        .join(", "),
                    );
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("Instance pin metadata").small().weak());
                    let pin_keys: Vec<String> = self.editor.symbols[idx]
                        .pin_layout
                        .iter()
                        .map(|(key, _, _)| key.clone())
                        .collect();
                    for key in pin_keys {
                        let edit_id =
                            egui::Id::new(("pin_metadata", self.editor.symbols[idx].uid, &key));
                        let (mut number, mut name) = ui.data_mut(|data| {
                            data.get_temp::<(String, String)>(edit_id)
                                .unwrap_or_else(|| {
                                    (
                                        self.editor.symbols[idx].pin_number(&key),
                                        self.editor.symbols[idx].pin_display_name(&key),
                                    )
                                })
                        });
                        let mut apply = false;
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&key).monospace().small());
                            c::text_input(
                                ui,
                                chrome.tokens,
                                ("pin_number", self.editor.symbols[idx].uid, &key),
                                &mut number,
                                "Number",
                                86.0,
                            );
                            c::text_input(
                                ui,
                                chrome.tokens,
                                ("pin_name", self.editor.symbols[idx].uid, &key),
                                &mut name,
                                "Name",
                                132.0,
                            );
                            if c::text_button(
                                ui,
                                chrome.tokens,
                                c::ButtonKind::Secondary,
                                "Apply",
                                30.0,
                            )
                            .clicked()
                            {
                                apply = true;
                            }
                        });
                        ui.data_mut(|data| {
                            data.insert_temp(edit_id, (number.clone(), name.clone()))
                        });
                        if apply {
                            self.before_canvas_edit();
                            match self.editor.symbols[idx].set_pin_metadata(&key, &number, &name) {
                                Ok(()) => {
                                    pin_metadata_changed = true;
                                    ui.data_mut(|data| data.remove::<(String, String)>(edit_id));
                                }
                                Err(error) => {
                                    self.editor
                                        .discard_last_undo_snapshot_if(&self.editor.snapshot());
                                    self.set_err(error);
                                }
                            }
                        }
                    }
                });
                if value != self.editor.symbols[idx].value {
                    self.before_canvas_edit();
                    self.editor.symbols[idx].value = value;
                }
                if pin_metadata_changed {
                    self.after_canvas_geometry_change();
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    if tokito_ui::components::chip(ui, chrome.tokens, "Rotate 90°", false) {
                        self.editor.rotate_selected_symbols(90.0);
                        self.after_canvas_geometry_change();
                    }
                    if tokito_ui::components::chip(ui, chrome.tokens, "Mirror ↔", false) {
                        self.editor.mirror_selected_symbols_x();
                        self.after_canvas_geometry_change();
                    }
                    if tokito_ui::components::chip(ui, chrome.tokens, "Mirror ↕", false) {
                        self.editor.mirror_selected_symbols_y();
                        self.after_canvas_geometry_change();
                    }
                    if tokito_ui::components::chip(ui, chrome.tokens, "Duplicate", false) {
                        self.duplicate_selection();
                    }
                    if tokito_ui::components::chip(ui, chrome.tokens, "Wire pin 1", false) {
                        if let Some(sym) = self.editor.symbols.iter().find(|s| s.ref_des == rd) {
                            self.editor
                                .start_wire_from_pin(crate::canvas::PinEndpoint::of(sym, "1"));
                            self.editor.tool = CanvasTool::Wire;
                        }
                    }
                    if tokito_ui::components::chip(ui, chrome.tokens, "Remove", false) {
                        self.editor.selected_sym = None;
                        self.editor.selected_syms.remove(&rd);
                        self.before_canvas_edit();
                        self.editor.symbols.retain(|s| s.ref_des != rd);
                        self.after_canvas_geometry_change();
                    }
                });
            }
        } else if let Some(i) = self.editor.selected_net_label {
            if i < self.editor.net_labels.len() {
                chrome.subsection(ui, "Net label");
                tokito_ui::components::content_card(ui, chrome.tokens, |ui| {
                    ui.label(egui::RichText::new("Name").small().weak());
                    let mut name = self.editor.net_labels[i].name.clone();
                    if ui.text_edit_singleline(&mut name).changed() {
                        self.before_canvas_edit();
                        if let Some(label) = self.editor.net_labels.get_mut(i) {
                            label.name = name;
                        }
                    }
                    ui.label(egui::RichText::new("Kind").small().weak());
                    let mut kind = self.editor.net_labels[i].kind;
                    egui::ComboBox::from_id_salt("inspector_label_kind")
                        .selected_text(format!("{kind:?}"))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut kind, NetLabelKind::Local, "Local");
                            ui.selectable_value(&mut kind, NetLabelKind::Global, "Global");
                        });
                    if kind != self.editor.net_labels[i].kind {
                        self.before_canvas_edit();
                        self.editor.net_labels[i].kind = kind;
                    }
                    ui.label(egui::RichText::new("Rotation °").small().weak());
                    let mut rot = self.editor.net_labels[i].rotation_deg;
                    if ui
                        .add(egui::DragValue::new(&mut rot).range(0.0..=270.0).speed(1.0))
                        .changed()
                    {
                        self.before_canvas_edit();
                        self.editor.net_labels[i].rotation_deg = rot;
                    }
                });
            }
        } else if let Some(i) = self.editor.selected_hier_port {
            if i < self.editor.hier_ports.len() {
                chrome.subsection(ui, "Hierarchical port");
                c::content_card(ui, chrome.tokens, |ui| {
                    ui.label(egui::RichText::new("Name").small().weak());
                    let mut name = self.editor.hier_ports[i].name.clone();
                    if ui.text_edit_singleline(&mut name).changed() {
                        self.before_canvas_edit();
                        if let Some(port) = self.editor.hier_ports.get_mut(i) {
                            port.name = name;
                        }
                    }
                    ui.label(egui::RichText::new("Direction").small().weak());
                    let current = self.editor.hier_ports[i].direction;
                    if let Some(dir) = direction_picker(ui, chrome.tokens, "port_dir", current) {
                        self.before_canvas_edit();
                        if let Some(port) = self.editor.hier_ports.get_mut(i) {
                            port.direction = dir;
                        }
                    }
                });
            }
        } else if let Some(i) = self.editor.selected_sheet_symbol {
            if i < self.editor.sheet_symbols.len() {
                chrome.subsection(ui, "Sheet symbol");
                c::content_card(ui, chrome.tokens, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Child sheet: {}",
                            self.editor.sheet_symbols[i].child_name
                        ))
                        .small()
                        .weak(),
                    );
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("Sheet pins").small().weak());
                    let pin_count = self.editor.sheet_symbols[i].pins.len();
                    for p in 0..pin_count {
                        ui.horizontal(|ui| {
                            let mut name = self.editor.sheet_symbols[i].pins[p].name.clone();
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut name)
                                        .desired_width(120.0)
                                        .id_source(("sheet_pin_name", i, p)),
                                )
                                .changed()
                            {
                                self.before_canvas_edit();
                                self.editor.sheet_symbols[i].pins[p].name = name;
                            }
                            let current = self.editor.sheet_symbols[i].pins[p].direction;
                            if let Some(dir) = direction_picker(
                                ui,
                                chrome.tokens,
                                &format!("sheet_pin_dir_{i}_{p}"),
                                current,
                            ) {
                                self.before_canvas_edit();
                                self.editor.sheet_symbols[i].pins[p].direction = dir;
                            }
                        });
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(
                            "Pin names bind to child ports by name. Double-click the block to open the child sheet.",
                        )
                        .small()
                        .weak(),
                    );
                });
            }
        } else if let Some(i) = self.editor.selected_bus_path {
            if i < self.editor.bus_paths.len() {
                chrome.subsection(ui, "Bus");
                c::content_card(ui, chrome.tokens, |ui| {
                    let bus_id = self.editor.bus_paths[i].id;
                    let current = self.editor.bus_paths[i].name.clone();
                    let buf_id = egui::Id::new(("bus_rename", bus_id));
                    let mut buf =
                        ui.data_mut(|d| d.get_temp::<String>(buf_id).unwrap_or(current.clone()));
                    ui.label(egui::RichText::new("Name (BusName)").small().weak());
                    let resp = ui.text_edit_singleline(&mut buf);
                    if resp.lost_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter)) {
                        if self.editor.rename_bus(i, &buf) {
                            self.studio_dirty = true;
                            crate::editor::live_erc::refresh_live_erc_markers(&mut self.editor);
                        } else {
                            let reason = self
                                .editor
                                .last_core_error()
                                .unwrap_or("invalid bus name")
                                .to_string();
                            self.set_err(format!("Bus rename rejected: {reason}"));
                        }
                        ui.data_mut(|d| d.remove::<String>(buf_id));
                    } else {
                        ui.data_mut(|d| d.insert_temp(buf_id, buf.clone()));
                    }
                    if let Ok(name) = tokito_schematic_core::BusName::parse(&current) {
                        let members = name.member_nets();
                        c::list_section_label(ui, chrome.tokens, "Members", members.len());
                        for member in members {
                            ui.label(egui::RichText::new(member).monospace().small());
                        }
                    }
                });
            }
        } else if self.editor.wire_chain_active() {
            chrome.empty(
                ui,
                "Finish wiring: click a pin or canvas point. Esc cancels.",
            );
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Cancel wire",
                34.0,
            )
            .clicked()
            {
                self.editor.cancel_wire_tool();
            }
        } else {
            chrome.empty(
                ui,
                "Multiple objects selected. Use the canvas to refine selection.",
            );
        }
    }
}
