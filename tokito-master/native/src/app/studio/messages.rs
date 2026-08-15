//! Messages / ERC panel with navigable violations.

use crate::app::studio::chrome::TabChrome;
use crate::app::App;
use tokito::models::ErcSeverity;

impl App {
    pub(crate) fn render_studio_messages_tab(&mut self, ui: &mut egui::Ui) {
        let tokens = self.ui_tokens;
        let chrome = TabChrome::begin(ui, &tokens);
        chrome.header(
            ui,
            "ERC / Messages",
            Some("Electrical rule check. Click a row to jump on the schematic"),
        );

        ui.horizontal(|ui| {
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
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Suggest fixes",
                34.0,
            )
            .clicked()
            {
                self.suggest_erc_fixes();
            }
            if tokito_ui::components::text_button(
                ui,
                chrome.tokens,
                tokito_ui::components::ButtonKind::Secondary,
                "Clear",
                34.0,
            )
            .clicked()
            {
                self.erc_violations.clear();
                self.editor.erc_markers.clear();
                self.editor.erc_marker_index = None;
            }
            let n = self.erc_violations.len();
            ui.label(
                egui::RichText::new(if n == 0 {
                    "No issues".into()
                } else {
                    format!("{n} issue(s)")
                })
                .small()
                .weak()
                .color(chrome.tokens.text_3),
            );
        });
        ui.add_space(8.0);

        if self.erc_violations.is_empty() {
            chrome.empty(
                ui,
                "No ERC messages. Save the design or run ERC to analyze.",
            );
            return;
        }

        ui.horizontal(|ui| {
            tokito_ui::components::sortable_header(
                ui,
                chrome.tokens,
                "Code",
                0,
                &mut self.erc_sort,
            );
            tokito_ui::components::sortable_header(
                ui,
                chrome.tokens,
                "Message",
                1,
                &mut self.erc_sort,
            );
            tokito_ui::components::sortable_header(
                ui,
                chrome.tokens,
                "Severity",
                2,
                &mut self.erc_sort,
            );
        });
        ui.add_space(4.0);

        let mut indexed: Vec<(usize, tokito::models::ErcViolation)> = self
            .erc_violations
            .clone()
            .into_iter()
            .enumerate()
            .collect();
        indexed.sort_by(|a, b| {
            if self.erc_sort.dir == tokito_ui::components::SortDir::None {
                return a.0.cmp(&b.0);
            }
            let ord = match self.erc_sort.column {
                0 => a.1.code.cmp(&b.1.code),
                1 => a.1.message.cmp(&b.1.message),
                2 => format!("{:?}", a.1.severity).cmp(&format!("{:?}", b.1.severity)),
                _ => std::cmp::Ordering::Equal,
            };
            let ord = match self.erc_sort.dir {
                tokito_ui::components::SortDir::Asc => ord,
                tokito_ui::components::SortDir::Desc => ord.reverse(),
                tokito_ui::components::SortDir::None => std::cmp::Ordering::Equal,
            };
            ord.then(a.0.cmp(&b.0))
        });

        egui::ScrollArea::vertical()
            .id_salt("erc_messages")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, v) in indexed {
                    let color = match v.severity {
                        ErcSeverity::Error => chrome.tokens.danger,
                        ErcSeverity::Warning => chrome.tokens.warning,
                        ErcSeverity::Info => chrome.tokens.text_3,
                    };
                    let selected = self.editor.erc_marker_index == Some(i);
                    tokito_ui::components::content_card(ui, chrome.tokens, |ui| {
                        let label = format!("[{}] {}", v.code, v.message);
                        if ui
                            .selectable_label(
                                selected,
                                egui::RichText::new(label).small().color(color),
                            )
                            .clicked()
                        {
                            self.navigate_erc_violation(i);
                        }
                        if let Some(d) = &v.detail {
                            ui.label(egui::RichText::new(d).small().weak());
                        }
                    });
                    ui.add_space(4.0);
                }
            });
    }

    pub(crate) fn run_erc_on_editor(&mut self) {
        self.editor.refresh_wire_connectivity();
        let doc = self.graph_to_document();
        let (body, _) = doc.to_replace_schematic();
        self.erc_violations = tokito::services::schematic_validate::erc_full_with_options(
            &body,
            &doc,
            self.erc_strict(),
        );
        self.set_erc_note_from_slice(&self.erc_violations.clone());
        // Same filter as live_erc — keep MISSING_PART_ID out of canvas
        // markers; the Messages panel still tallies them.
        self.editor.erc_markers = self
            .erc_violations
            .iter()
            .filter(|v| v.code != "ERC_MISSING_PART_ID")
            .map(|v| crate::editor::live_erc::violation_to_canvas_marker(v, &self.editor))
            .collect();
        self.append_hierarchy_erc();
        self.log_console(format!("ERC: {} issue(s).", self.erc_violations.len()));
    }

    /// P4: surface the core connectivity snapshot's hierarchy diagnostics in the
    /// messages panel and, for objects on the active sheet, as canvas markers.
    /// Both derive from the single `hierarchy_erc_entries` source of truth.
    pub(crate) fn append_hierarchy_erc(&mut self) {
        use tokito::models::{ErcSeverity, ErcViolation};

        for entry in crate::editor::live_erc::hierarchy_erc_entries(&self.editor) {
            self.erc_violations.push(ErcViolation {
                code: entry.code.to_string(),
                severity: ErcSeverity::Warning,
                message: entry.message.clone(),
                detail: None,
                instance_ref: None,
                net_name: entry.name.clone(),
                pin_name: None,
            });
            if let Some(position) = entry.position {
                self.editor
                    .erc_markers
                    .push(crate::editor::ErcMarkerOnCanvas {
                        code: entry.code.to_string(),
                        message: entry.message,
                        severity: "warning".to_string(),
                        position,
                        instance_ref: None,
                        net_name: entry.name,
                    });
            }
        }
    }

    /// P4 (m2): the sheet an ERC violation's offender lives on, when off the
    /// active sheet (so navigate can switch to it first).
    fn hierarchy_offender_sheet(&self, v: &tokito::models::ErcViolation) -> Option<String> {
        if !matches!(
            v.code.as_str(),
            "ERC_UNBOUND_SHEET_PIN"
                | "ERC_UNBOUND_HIER_PORT"
                | "ERC_MULTIPLE_SHEET_INSTANCES"
                | "ERC_BUS_ENTRY_MEMBER_NOT_IN_BUS"
                | "ERC_BUS_THROUGH_HIERARCHY_UNSUPPORTED"
        ) {
            return None;
        }
        crate::editor::live_erc::hierarchy_erc_entries(&self.editor)
            .into_iter()
            .find(|e| e.code == v.code && e.name == v.net_name)
            .and_then(|e| e.sheet)
            .filter(|sheet| sheet != &self.editor.active_sheet_id)
    }

    pub(crate) fn navigate_erc_violation(&mut self, index: usize) {
        let Some(v) = self.erc_violations.get(index).cloned() else {
            return;
        };
        // P4 (m2): a hierarchy offender may live on another sheet — descend to it
        // first so the frame/selection below can bind to the projected object.
        if let Some(sheet) = self.hierarchy_offender_sheet(&v) {
            self.switch_active_sheet(sheet);
        }
        self.editor.erc_marker_index = Some(index);
        self.editor.clear_selection();
        if let Some(refdes) = &v.instance_ref {
            self.editor.selected_syms.insert(refdes.clone());
            self.editor.selected_sym = Some(refdes.clone());
        }
        if let Some(net) = &v.net_name {
            let indices = crate::editor::connectivity::segment_indices_for_net(
                net,
                &self.editor.wire_segments,
                &self.editor.net_labels,
            );
            for i in indices {
                if let Some(segment) = self.editor.wire_segments.get(i) {
                    self.editor.selected_segments.insert(segment.id);
                }
            }
            if let Some(&first) = self.editor.selected_segments.iter().next() {
                self.editor.selected_segment = Some(first);
            }
        }
        // Frame the offending symbol / net / marker rather than zoom-to-fit the
        // whole sheet (plan §7 P3). Selection is unchanged above — only the
        // camera target differs. Fall back to fit if we cannot bound the item.
        match self.erc_violation_frame_rect(index) {
            Some(rect) => self.editor.request_zoom_frame(rect),
            None => self.editor.request_zoom_fit(),
        }
    }

    /// The world-space bounding rect of the item an ERC violation points at: the
    /// offending symbol's body, its net's drawn copper, and the violation's
    /// canvas marker, unioned. `None` when nothing on the current sheet bounds it
    /// (e.g. a name-only net with no drawn wire and no marker).
    fn erc_violation_frame_rect(&self, index: usize) -> Option<egui::Rect> {
        use egui::Rect;

        let mut rect: Option<Rect> = None;
        let mut include = |r: Rect| {
            rect = Some(match rect {
                Some(existing) => existing.union(r),
                None => r,
            });
        };

        let v = self.erc_violations.get(index)?;

        if let Some(refdes) = &v.instance_ref {
            if let Some(sym) = self.editor.symbols.iter().find(|s| &s.ref_des == refdes) {
                let (hx, hy) = crate::canvas::symbol_hit_half_extents(sym);
                include(Rect::from_center_size(
                    sym.pos,
                    egui::vec2(hx * 2.0, hy * 2.0),
                ));
            }
        }

        // P4: frame the offending sheet symbol / hierarchical port by name.
        if matches!(
            v.code.as_str(),
            "ERC_UNBOUND_SHEET_PIN" | "ERC_UNBOUND_HIER_PORT" | "ERC_MULTIPLE_SHEET_INSTANCES"
        ) {
            if let Some(name) = &v.net_name {
                for ss in &self.editor.sheet_symbols {
                    if ss.pins.iter().any(|p| &p.name == name) {
                        include(Rect::from_two_pos(
                            ss.pos + ss.body_min,
                            ss.pos + ss.body_max,
                        ));
                    }
                }
                for port in &self.editor.hier_ports {
                    if &port.name == name {
                        include(Rect::from_center_size(port.pos, egui::Vec2::splat(48.0)));
                    }
                }
            }
        }

        for segment in &self.editor.wire_segments {
            if self.editor.selected_segments.contains(&segment.id) {
                include(Rect::from_two_pos(segment.start, segment.end));
            }
        }

        if let Some(marker) = self.editor.erc_markers.get(index) {
            include(Rect::from_center_size(
                marker.position,
                egui::Vec2::splat(1.0),
            ));
        }

        rect
    }
}
