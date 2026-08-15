//! CAD visuals + bundled fonts; light/dark themes from settings.

use egui::{FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Visuals};
use std::sync::Arc;
use tokito_ui::Tokens as UiTokens;

pub fn apply(ctx: &egui::Context) {
    let theme = tokito::settings::merge_from_env(tokito::settings::load_file())
        .general
        .theme;
    apply_with_theme(ctx, &theme);
}

pub fn apply_with_theme(ctx: &egui::Context, theme: &str) {
    setup_fonts(ctx);
    let t = tokens_for(theme);
    apply_tokens(ctx, &t, theme);
}

pub fn effective_theme(theme: &str) -> String {
    if theme == "system" {
        match dark_light::detect() {
            Ok(mode) => match mode {
                dark_light::Mode::Dark => "dark".to_string(),
                dark_light::Mode::Light | dark_light::Mode::Unspecified => "light".to_string(),
            },
            Err(_) => "light".to_string(),
        }
    } else {
        theme.to_string()
    }
}

pub fn tokens_for(theme: &str) -> UiTokens {
    let theme = effective_theme(theme);
    // The chrome + schematic palettes both come from `tokito_ui::Tokens`
    // (round 3 of the editor migration). Tokito-specific tweaks (if any)
    // would land here as field assignments after the preset.
    UiTokens::from_name(&theme)
}

fn apply_tokens(ctx: &egui::Context, t: &UiTokens, theme: &str) {
    let theme = effective_theme(theme);
    let dark = theme == "dark";
    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.override_text_color = Some(t.text);
    visuals.window_fill = t.bg_chrome;
    visuals.panel_fill = t.bg_chrome;
    // extreme_bg_color is what TextEdit and other "editable" widgets paint with;
    // make it pure white in light / elevated in dark so inputs read distinctly
    // against the panel background.
    visuals.extreme_bg_color = t.card;
    visuals.faint_bg_color = t.card;
    visuals.widgets.noninteractive.bg_fill = t.card;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text_3);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    visuals.widgets.inactive.bg_fill = t.card;
    visuals.widgets.inactive.weak_bg_fill = t.bg_chrome;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, t.text_2);
    // Visible border around inactive widgets (TextEdit, ComboBox); the border
    // is what makes a field obviously a field at a glance.
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, t.border);
    visuals.widgets.hovered.bg_fill = t.card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, t.accent);
    visuals.widgets.active.bg_fill = t.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, t.accent);
    visuals.widgets.open.bg_fill = visuals.widgets.active.bg_fill;
    visuals.widgets.open.bg_stroke = visuals.widgets.active.bg_stroke;
    visuals.selection.bg_fill = t.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, t.accent);
    visuals.widgets.noninteractive.rounding = t.rounding_sm();
    visuals.widgets.inactive.rounding = t.rounding_sm();
    visuals.widgets.hovered.rounding = t.rounding_sm();
    visuals.widgets.active.rounding = t.rounding_sm();
    visuals.widgets.open.rounding = t.rounding_sm();
    visuals.window_rounding = t.rounding_md();
    visuals.menu_rounding = t.rounding_sm();
    visuals.window_shadow = egui::epaint::Shadow::NONE;
    ctx.set_visuals(visuals);
    let mut style = (*ctx.style()).clone();
    // Named scale; call sites prefer RichText::text_style(TextStyle::Name(...)) over .size(N).
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(22.0));
    style
        .text_styles
        .insert(TextStyle::Name(Arc::from("h2")), FontId::proportional(15.0));
    style
        .text_styles
        .insert(TextStyle::Name(Arc::from("h3")), FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(12.5));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(12.5));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));
    style.spacing.item_spacing = egui::vec2(12.0, 10.0);
    style.spacing.button_padding = egui::vec2(14.0, 8.0);
    style.spacing.window_margin = egui::Margin::same(12.0);
    style.spacing.indent = 18.0;
    ctx.set_style(style);
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "inter_ui".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/InterVar.ttf")),
    );
    fonts.font_data.insert(
        "jetbrains_mono".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "inter_ui".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jetbrains_mono".to_owned());
    // Phosphor icon font — appended as a fallback (after Inter) so Latin text
    // still renders via Inter. Phosphor must NOT be first: its font covers the
    // Latin range too, so position 0 would swallow all ordinary text.
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // Also expose Phosphor as its own dedicated family. Icons rendered with
    // FontFamily::Name("phosphor") resolve purely from the icon font, so their
    // Private-Use-Area codepoints never collide with Inter Var's PUA glyphs.
    // See native/src/ui/icons.rs for the render helpers.
    fonts.families.insert(
        FontFamily::Name("phosphor".into()),
        vec!["phosphor".to_owned()],
    );
    ctx.set_fonts(fonts);
}
