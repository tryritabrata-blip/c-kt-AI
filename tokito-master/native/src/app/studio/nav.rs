//! Top-level tab strip and nav state for the chat-first studio.

/// The flat top-tab set, in display order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StudioTopTab {
    #[default]
    Chat,
    Schematic,
    Pcb,
    Bom,
}

impl StudioTopTab {
    pub const ORDERED: [StudioTopTab; 4] = [
        StudioTopTab::Chat,
        StudioTopTab::Schematic,
        StudioTopTab::Pcb,
        StudioTopTab::Bom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StudioTopTab::Chat => "Chat",
            StudioTopTab::Schematic => "Schematic",
            StudioTopTab::Pcb => "PCB",
            StudioTopTab::Bom => "BOM",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            StudioTopTab::Chat => tokito_ui::icons::ph::CHAT_CIRCLE,
            StudioTopTab::Schematic => tokito_ui::icons::ph::TREE_STRUCTURE,
            StudioTopTab::Pcb => tokito_ui::icons::ph::CPU,
            StudioTopTab::Bom => tokito_ui::icons::ph::SHOPPING_CART,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioTopAction {
    Select(StudioTopTab),
    Export,
}

/// Top-level navigation + chrome state owned by `App`.
pub struct NavState {
    pub top_tab: StudioTopTab,
    pub chat_sidebar_open: bool,
    pub header_editing: bool,
    pub header_name_buffer: String,
}

impl Default for NavState {
    fn default() -> Self {
        Self {
            top_tab: StudioTopTab::default(),
            chat_sidebar_open: true,
            header_editing: false,
            header_name_buffer: String::new(),
        }
    }
}

/// Render the flat top-tab strip; returns the navigation action clicked this frame.
pub fn render_tab_bar(
    ui: &mut egui::Ui,
    tokens: &tokito_ui::Tokens,
    selected: StudioTopTab,
) -> Option<StudioTopAction> {
    use tokito_ui::components::TabItem;

    // Vertical divider separates the AI conversation from engineering
    // surfaces. Export is an action, not a page.
    let mut items: Vec<TabItem> = Vec::with_capacity(StudioTopTab::ORDERED.len() + 2);
    for (i, tab) in StudioTopTab::ORDERED.iter().enumerate() {
        items.push(TabItem::Tab {
            icon: tab.icon(),
            label: tab.label(),
        });
        if i == 0 {
            items.push(TabItem::Divider);
        }
    }
    items.push(TabItem::Tab {
        icon: tokito_ui::icons::ph::DOWNLOAD_SIMPLE,
        label: "Export",
    });
    let export_idx = items.len() - 1;

    let selected_idx = StudioTopTab::ORDERED
        .iter()
        .position(|t| *t == selected)
        .map(|i| if i >= 1 { i + 1 } else { i })
        .unwrap_or(0);

    let clicked = tokito_ui::components::tab_bar(ui, tokens, &items, selected_idx)?;
    if clicked == export_idx {
        return Some(StudioTopAction::Export);
    }
    if clicked == 1 {
        return None;
    }
    let mut effective = clicked;
    if clicked > 1 {
        effective -= 1; // skip the Divider sentinel
    }
    StudioTopTab::ORDERED
        .get(effective)
        .copied()
        .map(StudioTopAction::Select)
}
