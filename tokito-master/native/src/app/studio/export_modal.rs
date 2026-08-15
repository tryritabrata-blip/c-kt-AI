//! Export choices shown as a modal action from the studio top bar.

use crate::app::App;
use tokito_ui::components as c;
use tokito_ui::{icons, Tokens};
use uuid::Uuid;

const MODAL_W_MAX: f32 = 720.0;
const BODY_H_MAX: f32 = 510.0;

#[derive(Clone, Copy)]
enum ExportModalAction {
    Svg,
    Pdf,
    PdfPack,
    Netlist,
    SexpNetlist,
    BomCsv,
    Mcad,
    Bundle,
    KicadSchematic,
    KicadNetlist,
    OpenFolder,
    Close,
}

impl App {
    pub(crate) fn show_export_modal(&mut self, ctx: &egui::Context, design_id: Uuid) {
        if !self.show_export {
            return;
        }

        let t = self.ui_tokens;
        let screen = ctx.screen_rect();
        let modal_w = (screen.width() - 220.0).clamp(420.0, MODAL_W_MAX);
        let body_h = (screen.height() - 280.0).clamp(260.0, BODY_H_MAX);
        let mut open = true;
        let mut action = None;

        c::modal(ctx, &t, &mut open, "Export", modal_w, |ui| {
            action = render_export_body(ui, &t, body_h);
        });

        if !open {
            self.show_export = false;
        }
        if let Some(action) = action {
            self.show_export = false;
            if !matches!(action, ExportModalAction::Close) {
                self.run_export_modal_action(action, design_id);
            }
        }
    }

    fn run_export_modal_action(&mut self, action: ExportModalAction, design_id: Uuid) {
        match action {
            ExportModalAction::Svg => self.export_schematic_file("svg"),
            ExportModalAction::Pdf => self.export_schematic_file("pdf"),
            ExportModalAction::PdfPack => self.export_schematic_file("pdf_pack"),
            ExportModalAction::Netlist => self.export_schematic_file("netlist"),
            ExportModalAction::SexpNetlist => self.export_schematic_file("sexp_netlist"),
            ExportModalAction::BomCsv => self.export_schematic_file("bom_csv"),
            ExportModalAction::Mcad => self.export_schematic_file("mcad"),
            ExportModalAction::Bundle => self.export_schematic_file("bundle"),
            ExportModalAction::KicadSchematic => self.export_kicad_schematic(design_id),
            ExportModalAction::KicadNetlist => self.export_kicad_netlist(design_id),
            ExportModalAction::OpenFolder => {
                let dir = self.export_dir_for_design(design_id);
                let _ = std::fs::create_dir_all(&dir);
                self.open_path_after_export(&dir);
            }
            ExportModalAction::Close => {}
        }
    }
}

fn render_export_body(ui: &mut egui::Ui, t: &Tokens, body_h: f32) -> Option<ExportModalAction> {
    let mut action = None;

    ui.label(
        egui::RichText::new("Export the active design without leaving the current workspace.")
            .size(13.0)
            .color(t.text_2),
    );
    ui.add_space(10.0);

    egui::ScrollArea::vertical()
        .max_height(body_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            group_label(ui, t, "Schematic");
            if export_option(
                ui,
                t,
                icons::ph::FILE_PDF,
                "PDF plot",
                "Single schematic plot for review or sharing.",
                "Export",
            ) {
                action = Some(ExportModalAction::Pdf);
            }
            if export_option(
                ui,
                t,
                icons::ph::FILE_SVG,
                "SVG drawing",
                "Vector schematic for documentation and design notes.",
                "Export",
            ) {
                action = Some(ExportModalAction::Svg);
            }
            if export_option(
                ui,
                t,
                icons::ph::FILE_CODE,
                "KiCad schematic",
                "Native .kicad_sch file written to the design exports folder.",
                "Export",
            ) {
                action = Some(ExportModalAction::KicadSchematic);
            }

            group_label(ui, t, "Connectivity");
            if export_option(
                ui,
                t,
                icons::ph::FILE_TEXT,
                "Connectivity netlist",
                "Plain text netlist for quick inspection.",
                "Export",
            ) {
                action = Some(ExportModalAction::Netlist);
            }
            if export_option(
                ui,
                t,
                icons::ph::BRACKETS_ROUND,
                "S-expression netlist",
                "KiCad-compatible .net connectivity output.",
                "Export",
            ) {
                action = Some(ExportModalAction::SexpNetlist);
            }
            if export_option(
                ui,
                t,
                icons::ph::FILE_CODE,
                "KiCad netlist",
                "KiCad S-expression netlist written to the exports folder.",
                "Export",
            ) {
                action = Some(ExportModalAction::KicadNetlist);
            }

            group_label(ui, t, "Manufacturing handoff");
            if export_option(
                ui,
                t,
                icons::ph::PACKAGE,
                "PDF pack",
                "Schematic, BOM, and ERC report in one review package.",
                "Export",
            ) {
                action = Some(ExportModalAction::PdfPack);
            }
            if export_option(
                ui,
                t,
                icons::ph::TABLE,
                "BOM CSV",
                "Bill of materials spreadsheet export.",
                "Export",
            ) {
                action = Some(ExportModalAction::BomCsv);
            }
            if export_option(
                ui,
                t,
                icons::ph::CUBE,
                "MCAD handoff",
                "JSON mechanical handoff for enclosure and placement workflows.",
                "Export",
            ) {
                action = Some(ExportModalAction::Mcad);
            }
            if export_option(
                ui,
                t,
                icons::ph::FILE_ZIP,
                "Design bundle",
                "ZIP bundle with schematic, BOM, netlists, PDF, SVG, and MCAD files.",
                "Export",
            ) {
                action = Some(ExportModalAction::Bundle);
            }

            group_label(ui, t, "Folder");
            if export_option(
                ui,
                t,
                icons::ph::FOLDER_OPEN,
                "Exports folder",
                "Open the active design's exports directory.",
                "Open",
            ) {
                action = Some(ExportModalAction::OpenFolder);
            }
        });

    ui.add_space(8.0);
    ui.separator();
    ui.add_space(4.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if c::text_button(ui, t, c::ButtonKind::Primary, "Done", 34.0).clicked() {
            action = Some(ExportModalAction::Close);
        }
    });

    action
}

fn group_label(ui: &mut egui::Ui, t: &Tokens, label: &str) {
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(label)
            .size(12.0)
            .strong()
            .color(t.text_2),
    );
    ui.add_space(2.0);
}

fn export_option(
    ui: &mut egui::Ui,
    t: &Tokens,
    icon: &str,
    title: &str,
    detail: &str,
    action_label: &str,
) -> bool {
    let mut clicked = false;

    c::content_card(ui, t, |ui| {
        ui.horizontal(|ui| {
            ui.label(icons::icon(icon, 19.0, t.text_2));
            ui.add_space(3.0);

            let text_w = (ui.available_width() - 112.0).max(180.0);
            ui.allocate_ui_with_layout(
                egui::vec2(text_w, 44.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(egui::RichText::new(title).size(14.0).strong().color(t.text));
                    ui.label(egui::RichText::new(detail).size(12.0).color(t.text_3));
                },
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if c::text_button(ui, t, c::ButtonKind::Secondary, action_label, 32.0).clicked() {
                    clicked = true;
                }
            });
        });
    });
    ui.add_space(6.0);

    clicked
}
