//! Shared chrome for dock tabs (title, spacing, actions).

use egui::{RichText, Ui};
use tokito_ui::components as c;
use tokito_ui::Tokens;

pub struct TabChrome<'a> {
    pub tokens: &'a Tokens,
}

impl<'a> TabChrome<'a> {
    pub fn begin(ui: &mut Ui, tokens: &'a Tokens) -> Self {
        // Standard padding for dock tab interiors.
        ui.set_min_width(240.0);
        ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
        Self { tokens }
    }

    /// Top-of-panel title + optional subtitle.
    ///
    /// `tokito_ui::components::section_header` carries an "action" slot
    /// (a right-aligned link) which the tab chrome doesn't surface — pass
    /// `None`. The subtitle, when present, paints as a muted small label
    /// directly below.
    pub fn header(&self, ui: &mut Ui, title: &str, subtitle: Option<&str>) {
        let _ = c::section_header(ui, self.tokens, title, None::<&str>);
        if let Some(s) = subtitle {
            ui.add_space(2.0);
            ui.label(RichText::new(s).small().weak().color(self.tokens.text_3));
        }
        ui.add_space(self.tokens.space_2);
    }

    /// Smaller subsection heading inside a panel.
    pub fn subsection(&self, ui: &mut Ui, title: &str) {
        ui.add_space(4.0);
        ui.label(
            RichText::new(title)
                .small()
                .strong()
                .color(self.tokens.text_2),
        );
        ui.add_space(6.0);
    }

    /// Centred "nothing here" placeholder.
    pub fn empty(&self, ui: &mut Ui, message: &str) {
        c::empty_state(ui, self.tokens, message);
    }

    /// A row of secondary buttons used as toolbar actions. `labels` is
    /// `(label, enabled)`; returns the index of the clicked enabled button.
    pub fn actions(&self, ui: &mut Ui, labels: &[(&str, bool)]) -> Option<usize> {
        let mut clicked = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (i, (label, enabled)) in labels.iter().enumerate() {
                let r = c::text_button(ui, self.tokens, c::ButtonKind::Secondary, label, 34.0);
                if r.clicked() && *enabled {
                    clicked = Some(i);
                }
            }
        });
        clicked
    }
}
