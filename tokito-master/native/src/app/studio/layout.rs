use egui_dock::{DockArea, Style as DockStyle};
use uuid::Uuid;

use crate::app::{studio_dock, App};
use crate::editor::CanvasTool;

/// Standard panel chrome — fill + symmetric padding + soft border.
///
/// Used by the side panels (Place, Properties) so they read distinctly from
/// the central dock without the dock's own frame work fighting it.
fn panel_frame(tokens: &tokito_ui::Tokens) -> egui::Frame {
    egui::Frame::none()
        .fill(tokens.bg_chrome)
        .inner_margin(egui::Margin::symmetric(tokens.space_4, tokens.space_3))
        .stroke(egui::Stroke::new(1.0, tokens.border))
}

fn cad_toolbar_metrics(available_height: f32) -> (f32, f32) {
    const BUTTONS: f32 = 15.0;
    const GAPS: f32 = 15.0;
    const FIXED_CHROME: f32 = 30.0;
    const MIN_SIDE: f32 = 22.0;
    const MAX_SIDE: f32 = 28.0;

    let roomy_side =
        ((available_height - FIXED_CHROME - GAPS * 2.0) / BUTTONS).clamp(MIN_SIDE, MAX_SIDE);
    let gap = if roomy_side < 24.0 { 1.0 } else { 2.0 };
    let side = ((available_height - FIXED_CHROME - GAPS * gap) / BUTTONS).clamp(MIN_SIDE, MAX_SIDE);
    (side, gap)
}

impl App {
    /// Top-level studio dispatch. Switches on `nav.top_tab` to paint the
    /// active tab's body.
    pub(crate) fn ui_studio(&mut self, ctx: &egui::Context, design_id: Uuid) {
        use crate::app::studio::nav::StudioTopTab;
        use crate::app::studio::stub;

        let tokens = self.ui_tokens;

        match self.nav.top_tab {
            StudioTopTab::Schematic => self.render_schematic_tab(ctx, design_id),
            StudioTopTab::Chat => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(tokens.bg))
                    .show(ctx, |ui| {
                        self.render_chat_tab(ui, design_id);
                    });
            }
            StudioTopTab::Bom => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::none()
                            .fill(tokens.bg)
                            .inner_margin(egui::Margin::symmetric(tokens.space_4, tokens.space_3)),
                    )
                    .show(ctx, |ui| {
                        self.render_studio_bom_tab(ui, design_id);
                    });
            }
            StudioTopTab::Pcb => {
                let tab = self.nav.top_tab;
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(tokens.bg))
                    .show(ctx, |ui| {
                        stub::render(self, ui, tab);
                    });
            }
        }
    }

    fn render_schematic_tab(&mut self, ctx: &egui::Context, design_id: Uuid) {
        let tokens = self.ui_tokens;

        // Keep the central dock wide enough; egui_dock panics on zero-width nodes.
        const CENTER_MIN: f32 = 360.0;
        const TOOLBAR_W: f32 = 44.0;
        let screen_w = ctx.screen_rect().width();
        let sides_budget = (screen_w - TOOLBAR_W - CENTER_MIN).max(0.0);
        let show_place_panel = !self.canvas_focus_mode && sides_budget >= 220.0;
        let show_properties_panel =
            show_place_panel && self.properties_panel_open && sides_budget >= 460.0;
        let side_count = usize::from(show_place_panel) + usize::from(show_properties_panel);
        let side_w = if side_count == 0 {
            0.0
        } else {
            (sides_budget / side_count as f32).clamp(220.0, 320.0)
        };

        // CAD tool rail (leftmost)
        egui::SidePanel::left("cad_toolbar")
            .resizable(false)
            .exact_width(TOOLBAR_W)
            .frame(egui::Frame::none().fill(tokens.bg_chrome))
            .show(ctx, |ui| {
                self.render_cad_toolbar(ui, &tokens);
            });

        if show_place_panel && side_w > 0.0 {
            egui::SidePanel::left("place_panel")
                .resizable(true)
                .default_width(side_w)
                .width_range(200.0..=side_w.max(220.0))
                .frame(panel_frame(&tokens))
                .show(ctx, |ui| {
                    self.render_studio_place_panel(ui);
                });
        }

        if show_properties_panel && side_w > 0.0 {
            egui::SidePanel::right("properties_panel")
                .resizable(true)
                .default_width(side_w)
                .width_range(200.0..=side_w.max(220.0))
                .frame(panel_frame(&tokens))
                .show(ctx, |ui| {
                    self.render_studio_inspector_tab(ui);
                });
        }

        let net_hover = self.hovered_net_name(ctx);

        egui::TopBottomPanel::bottom("studio_status")
            .frame(egui::Frame::none().fill(tokens.bg_chrome))
            .exact_height(26.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let compact = ui.available_width() < 900.0;
                    let cursor = self
                        .editor
                        .cursor_world
                        .map(|p| format!("{:.0}, {:.0}", p.x, p.y))
                        .unwrap_or_else(|| "-, -".into());
                    let net_label = net_hover.as_deref().unwrap_or("-");
                    ui.label(
                        egui::RichText::new(format!(
                            "X/Y {}   Net {}   Zoom {:.0}%   {}",
                            cursor,
                            net_label,
                            self.editor.viewport.zoom * 100.0,
                            self.editor.tool.label(),
                        ))
                        .small()
                        .color(tokens.text_2),
                    );
                    if !compact && matches!(self.editor.tool, CanvasTool::Select) {
                        ui.label(
                            egui::RichText::new("Drag marquee | Space+drag pan | MMB pan")
                                .small()
                                .color(tokens.text_3),
                        );
                    }
                    if !compact {
                        ui.separator();
                    }
                    let sel = if self.editor.wire_chain_active() {
                        "wiring".to_string()
                    } else {
                        let n = self.editor.selection_count();
                        if n == 0 {
                            "none".into()
                        } else {
                            format!("{n} selected")
                        }
                    };
                    if !compact {
                        if ui
                            .small_button(format!(
                                "Filter: {}",
                                self.editor.selection_filter.label()
                            ))
                            .on_hover_text("Click to cycle selection filter")
                            .clicked()
                        {
                            self.editor.selection_filter = self.editor.selection_filter.cycle();
                        }
                    }
                    ui.label(
                        egui::RichText::new(format!("Selection: {sel}"))
                            .small()
                            .color(tokens.text_3),
                    );
                    if !compact {
                        ui.separator();
                        ui.label(egui::RichText::new("Net").small().color(tokens.text_3));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.editor.new_wire_net)
                                .desired_width(88.0)
                                .hint_text("NET"),
                        );
                        // P4: direction picker for the hierarchical-port tool.
                        if self.editor.tool == CanvasTool::SheetPort {
                            ui.label(egui::RichText::new("Dir").small().color(tokens.text_3));
                            let current = self.editor.port_direction;
                            if let Some(dir) = crate::app::studio::inspector::direction_picker(
                                ui,
                                &tokens,
                                "place_port_dir",
                                current,
                            ) {
                                self.editor.port_direction = dir;
                            }
                        }
                        if ui
                            .small_button("Fit")
                            .on_hover_text("Zoom to fit (Home)")
                            .clicked()
                        {
                            self.editor.request_zoom_fit();
                        }
                        ui.separator();
                        if tokito_ui::components::text_button(
                            ui,
                            &tokens,
                            tokito_ui::components::ButtonKind::Secondary,
                            "Sheet setup",
                            22.0,
                        )
                        .on_hover_text("Edit sheet title block, paper size, and pages")
                        .clicked()
                        {
                            studio_dock::ensure_tab_visible(
                                &mut self.dock_state,
                                studio_dock::StudioTab::DesignManager,
                            );
                        }
                    } else if ui
                        .small_button("Fit")
                        .on_hover_text("Zoom to fit (Home)")
                        .clicked()
                    {
                        self.editor.request_zoom_fit();
                    }
                    if self.studio_dirty {
                        ui.label(
                            egui::RichText::new("Modified")
                                .small()
                                .color(tokens.warning),
                        );
                    }
                });
            });

        // Floating ERC summary card — overlays the schematic canvas in
        // the top-right when there are non-trivial advisories. Filters
        // out `ERC_MISSING_PART_ID` (those are noise during design;
        // MPN fill-in is a separate flow per Joel). Tap the count or
        // a row to jump to the Messages panel for the full table.
        self.render_erc_card_overlay(ctx, &tokens);

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(tokens.bg))
            .show(ctx, |ui| {
                if self.canvas_focus_mode {
                    self.render_studio_canvas_tab(ui, design_id);
                    return;
                }

                let mut style = DockStyle::from_egui(ui.style());
                style.separator.extra = 1.5;
                style.tab_bar.fill_tab_bar = true;
                style.tab_bar.bg_fill = tokens.bg_chrome;
                style.tab_bar.hline_color = egui::Stroke::new(1.0, tokens.border).color;
                style.tab.active.bg_fill = tokens.card;
                style.tab.active.outline_color = tokens.accent;
                style.tab.inactive.bg_fill = tokens.bg_chrome;
                style.tab.inactive.outline_color = egui::Stroke::new(1.0, tokens.border).color;
                style.tab.hovered.bg_fill = tokens.card_hover;
                style.tab.tab_body.stroke.width = 0.0;
                style.tab_bar.height = 26.0;
                style.tab.tab_body.inner_margin = egui::Margin::symmetric(10.0, 4.0);

                let avail = ui.available_size();
                if avail.x < 80.0 || avail.y < 48.0 {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new(
                                "Widen the window to show dock panels (schematic / console).",
                            )
                            .weak(),
                        );
                    });
                    return;
                }

                let mut viewer = studio_dock::AppDockViewer {
                    app: self as *mut App,
                    design_id,
                };

                DockArea::new(&mut self.dock_state)
                    .style(style)
                    .show_add_buttons(true)
                    .show_add_popup(true)
                    .show_inside(ui, &mut viewer);
            });

        self.render_ripper_picker(ctx);
    }

    /// P5 buses: the ripper member-picker modal — composed from `tokito_ui`
    /// `modal` + `list_row` primitives. Choosing a member places a ripper
    /// tapping it (AddBusEntry) and commits.
    fn render_ripper_picker(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.editor.pending_ripper.clone() else {
            return;
        };
        let t = self.ui_tokens;
        let mut open = true;
        let mut chosen: Option<String> = None;
        tokito_ui::components::modal(
            ctx,
            &t,
            &mut open,
            &format!("Rip a member of {}", pending.bus_name),
            300.0,
            |ui| {
                tokito_ui::components::list_section_label(ui, &t, "Members", pending.members.len());
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for member in &pending.members {
                            let mut job = egui::text::LayoutJob::default();
                            job.append(
                                member,
                                0.0,
                                egui::TextFormat {
                                    color: t.text,
                                    font_id: egui::FontId::monospace(13.0),
                                    ..Default::default()
                                },
                            );
                            if tokito_ui::components::list_row(ui, &t, job, false).clicked() {
                                chosen = Some(member.clone());
                            }
                        }
                    });
            },
        );
        if let Some(member) = chosen {
            if self.editor.place_ripper(&member) && self.editor.commit_projection() {
                self.after_canvas_geometry_change();
            } else {
                self.editor.cancel_ripper_picker();
                let reason = self
                    .editor
                    .last_core_error()
                    .unwrap_or("canonical validation failed")
                    .to_string();
                self.set_err(format!("Ripper rejected: {reason}"));
            }
        } else if !open {
            self.editor.cancel_ripper_picker();
        }
    }

    fn render_cad_toolbar(&mut self, ui: &mut egui::Ui, tokens: &tokito_ui::Tokens) {
        use crate::editor::{paint_tool_icon, ToolIcon};
        use tokito_ui::components as c;

        /// Tool-rail button that paints a hand-drawn schematic glyph.
        fn rail_button(
            ui: &mut egui::Ui,
            tokens: &tokito_ui::Tokens,
            side: f32,
            icon: ToolIcon,
            selected: bool,
            tip: &str,
        ) -> bool {
            c::cad_tool_button(ui, tokens, side, selected, tip, move |p, r, ink| {
                paint_tool_icon(p, r, icon, ink)
            })
            .clicked()
        }

        let available_height = ui.available_height();
        let (side, gap) = cad_toolbar_metrics(available_height);

        ui.vertical_centered(|ui| {
            ui.add_space(6.0);
            let mut tools: Vec<(ToolIcon, CanvasTool, &str)> = vec![
                (ToolIcon::Select, CanvasTool::Select, "Select (Q)"),
                (ToolIcon::Place, CanvasTool::PlaceSymbol, "Place (A)"),
                (ToolIcon::Wire, CanvasTool::Wire, "Wire (W)"),
                (ToolIcon::NetLabel, CanvasTool::NetLabel, "Net label (N)"),
                (ToolIcon::SheetPort, CanvasTool::SheetPort, "Sheet port (K)"),
                (ToolIcon::Power, CanvasTool::Power, "Power (P)"),
                (ToolIcon::Junction, CanvasTool::Junction, "Junction (J)"),
                (ToolIcon::NoConnect, CanvasTool::NoConnect, "No connect (X)"),
                (ToolIcon::Bus, CanvasTool::Bus, "Bus (B)"),
            ];
            tools.extend([
                (ToolIcon::Text, CanvasTool::Text, "Text (T)"),
                (ToolIcon::Pan, CanvasTool::Pan, "Pan (H)"),
            ]);
            for (icon, tool, tip) in tools {
                let selected = self.editor.tool == tool
                    || (tool == CanvasTool::PlaceSymbol
                        && matches!(self.editor.tool, CanvasTool::PlaceSymbol));
                if rail_button(ui, tokens, side, icon, selected, tip) {
                    if tool == CanvasTool::PlaceSymbol {
                        self.place_generic_symbol("U");
                    } else {
                        self.editor.select_tool(tool);
                    }
                }
                ui.add_space(gap);
            }
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            if rail_button(
                ui,
                tokens,
                side,
                ToolIcon::Focus,
                self.canvas_focus_mode,
                "Focus canvas",
            ) {
                self.canvas_focus_mode = !self.canvas_focus_mode;
            }
            ui.add_space(gap);
            if rail_button(
                ui,
                tokens,
                side,
                ToolIcon::ZoomFit,
                false,
                "Zoom to fit (Home)",
            ) {
                self.editor.request_zoom_fit();
            }
            ui.add_space(gap);
            if rail_button(
                ui,
                tokens,
                side,
                ToolIcon::Grid,
                self.editor.show_grid,
                "Grid (G)",
            ) {
                self.editor.show_grid = !self.editor.show_grid;
            }
            ui.add_space(gap);
            if rail_button(
                ui,
                tokens,
                side,
                ToolIcon::Snap,
                self.editor.snap_enabled,
                "Snap (S)",
            ) {
                self.editor.snap_enabled = !self.editor.snap_enabled;
            }
        });
    }

    /// Floating ERC summary card — overlays the schematic canvas in the
    /// top-right when there are non-trivial advisories. Filters out
    /// `ERC_MISSING_PART_ID` (those are noise during design; the BOM
    /// fill-in flow is separate). Clicking the header jumps to the
    /// Messages panel; clicking a row navigates to the violation on
    /// the canvas.
    fn render_erc_card_overlay(&mut self, ctx: &egui::Context, tokens: &tokito_ui::Tokens) {
        let visible: Vec<(usize, &tokito::models::ErcViolation)> = self
            .erc_violations
            .iter()
            .enumerate()
            .filter(|(_, v)| v.code != "ERC_MISSING_PART_ID")
            .collect();
        if visible.is_empty() {
            return;
        }
        let n = visible.len();
        let preview: Vec<(usize, tokito::models::ErcViolation)> = visible
            .iter()
            .take(4)
            .map(|(i, v)| (*i, (*v).clone()))
            .collect();

        let mut navigate_to: Option<usize> = None;
        let mut open_messages_tab = false;

        egui::Area::new(egui::Id::new("erc_card_overlay"))
            .anchor(egui::Align2::RIGHT_TOP, egui::Vec2::new(-18.0, 64.0))
            .order(egui::Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(tokens.card)
                    .stroke(egui::Stroke::new(1.0, tokens.border))
                    .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                    .rounding(egui::Rounding::same(8.0))
                    .shadow(egui::epaint::Shadow {
                        offset: egui::Vec2::new(0.0, 4.0),
                        blur: 12.0,
                        spread: 0.0,
                        color: egui::Color32::from_black_alpha(60),
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(300.0);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("⚠").color(tokens.warning).size(13.0));
                            ui.label(
                                egui::RichText::new(format!(
                                    "ERC · {n} issue{}",
                                    if n == 1 { "" } else { "s" }
                                ))
                                .strong()
                                .color(tokens.text),
                            );
                            ui.add_space(ui.available_width() - 36.0);
                            if ui
                                .small_button("All")
                                .on_hover_text("Open the Messages panel")
                                .clicked()
                            {
                                open_messages_tab = true;
                            }
                        });
                        ui.add_space(6.0);
                        for (i, v) in &preview {
                            let color = match v.severity {
                                tokito::models::ErcSeverity::Error => {
                                    egui::Color32::from_rgb(235, 90, 90)
                                }
                                tokito::models::ErcSeverity::Warning => tokens.warning,
                                tokito::models::ErcSeverity::Info => tokens.text_2,
                            };
                            let line = format!(
                                "{}{}",
                                v.code,
                                v.instance_ref
                                    .as_deref()
                                    .map(|r| format!(" · {r}"))
                                    .unwrap_or_default(),
                            );
                            if ui
                                .selectable_label(
                                    false,
                                    egui::RichText::new(line).small().color(color),
                                )
                                .on_hover_text(v.message.clone())
                                .clicked()
                            {
                                navigate_to = Some(*i);
                            }
                        }
                        if n > preview.len() {
                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new(format!("+{} more", n - preview.len()))
                                    .small()
                                    .italics()
                                    .color(tokens.text_3),
                            );
                        }
                    });
            });

        if let Some(idx) = navigate_to {
            self.navigate_erc_violation(idx);
        }
        if open_messages_tab {
            studio_dock::ensure_tab_visible(&mut self.dock_state, studio_dock::StudioTab::Messages);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cad_toolbar_metrics;

    #[test]
    fn cad_toolbar_compacts_for_short_windows() {
        let (side, gap) = cad_toolbar_metrics(520.0);
        assert!((22.0..=28.0).contains(&side));
        assert!(gap <= 2.0);
    }

    #[test]
    fn cad_toolbar_keeps_full_size_when_roomy() {
        let (side, gap) = cad_toolbar_metrics(720.0);
        assert_eq!(side, 28.0);
        assert_eq!(gap, 2.0);
    }
}
