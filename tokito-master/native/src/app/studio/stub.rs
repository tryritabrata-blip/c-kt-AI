//! Empty-state placeholder for future tabs.
//!
//! These are stubs; future work will fill them as the corresponding
//! designs land.

use crate::app::studio::nav::StudioTopTab;
use crate::app::App;

pub fn render(app: &mut App, ui: &mut egui::Ui, tab: StudioTopTab) {
    let tokens = app.ui_tokens;
    let (title, blurb) = match tab {
        StudioTopTab::Pcb => ("PCB", "Board placement and routing. Coming soon."),
        _ => (tab.label(), "Coming soon."),
    };

    egui::CentralPanel::default()
        .frame(egui::Frame::none().fill(tokens.bg))
        .show_inside(ui, |ui| {
            let avail = ui.available_size();
            ui.allocate_ui_with_layout(
                avail,
                egui::Layout::top_down(egui::Align::Center).with_cross_justify(false),
                |ui| {
                    ui.add_space((avail.y * 0.22).max(28.0));
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(64.0, 64.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 32.0, tokens.card);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        tab.icon(),
                        tokito_ui::icons::font(28.0),
                        tokens.text_2,
                    );
                    ui.add_space(14.0);
                    ui.label(
                        egui::RichText::new(title)
                            .size(22.0)
                            .strong()
                            .color(tokens.text),
                    );
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(blurb).color(tokens.text_3));
                },
            );
        });
}
