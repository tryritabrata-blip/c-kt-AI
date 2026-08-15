//! Studio dock tabs (`egui_dock` TabViewer).

use egui::{Id, RichText, Ui, WidgetText};
use egui_dock::{DockState, NodeIndex, SurfaceIndex, TabViewer};
use uuid::Uuid;

use super::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StudioTab {
    Canvas,
    DesignManager,
    Bom,
    Messages,
    Viewer3d,
    Console,
}

impl StudioTab {
    pub const DOCK_TABS: [StudioTab; 6] = [
        StudioTab::Canvas,
        StudioTab::DesignManager,
        StudioTab::Bom,
        StudioTab::Messages,
        StudioTab::Viewer3d,
        StudioTab::Console,
    ];

    /// Tabs the user can add from the dock “+” menu (Schematic stays singleton via non-closable root).
    /// Settings is not a dock tab — it is a modal dialog (`App::show_settings_modal`).
    pub const ADDABLE_TABS: [StudioTab; 5] = [
        StudioTab::DesignManager,
        StudioTab::Bom,
        StudioTab::Messages,
        StudioTab::Viewer3d,
        StudioTab::Console,
    ];

    pub const fn panel_label(self) -> &'static str {
        match self {
            StudioTab::Canvas => "Schematic",
            StudioTab::DesignManager => "Design",
            StudioTab::Bom => "BOM",
            StudioTab::Messages => "Messages",
            StudioTab::Viewer3d => "Preview",
            StudioTab::Console => "Console",
        }
    }
}

/// Default layout: parts sidebar is outside the dock; AI work starts in Chat.
pub fn default_studio_dock() -> DockState<StudioTab> {
    DockState::new(vec![StudioTab::Canvas])
}

/// Focus an existing tab or insert it into the currently focused dock leaf if the user closed it.
pub fn ensure_tab_visible(dock: &mut DockState<StudioTab>, tab: StudioTab) {
    if let Some((surface, node, tab_idx)) = dock.find_tab(&tab) {
        dock.set_active_tab((surface, node, tab_idx));
        dock.set_focused_node_and_surface((surface, node));
    } else if dock.main_surface().num_tabs() == 0 {
        *dock = default_studio_dock();
        ensure_tab_visible(dock, tab);
    } else {
        dock.push_to_focused_leaf(tab);
    }
}

pub struct AppDockViewer {
    pub app: *mut App,
    pub design_id: Uuid,
}

impl TabViewer for AppDockViewer {
    type Tab = StudioTab;

    fn title(&mut self, tab: &mut Self::Tab) -> WidgetText {
        tab.panel_label().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
        let ctx = ui.ctx().clone();
        // SAFETY: `app` points at the `App` in `eframe::App::update`, which is mutably borrowed
        // for the duration of `DockArea::show_inside` and not moved.
        let app = unsafe { &mut *self.app };
        match tab {
            StudioTab::Canvas => app.render_studio_canvas_tab(ui, self.design_id),
            StudioTab::DesignManager => app.render_studio_design_manager_tab(ui, self.design_id),
            StudioTab::Bom => app.render_studio_bom_tab(ui, self.design_id),
            StudioTab::Messages => app.render_studio_messages_tab(ui),
            StudioTab::Viewer3d => app.render_studio_viewer3d_tab(ui, &ctx),
            StudioTab::Console => app.render_studio_console_tab(ui),
        }
    }

    fn id(&mut self, tab: &mut Self::Tab) -> Id {
        Id::new(("tokito_studio_tab", format!("{tab:?}")))
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        !matches!(tab, StudioTab::Canvas)
    }

    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        match tab {
            StudioTab::Canvas => [false, false],
            _ => [true, true],
        }
    }

    fn add_popup(&mut self, ui: &mut Ui, surface: SurfaceIndex, node: NodeIndex) {
        ui.label(RichText::new("Add panel to this tab group").small().weak());
        ui.separator();
        let app = unsafe { &mut *self.app };
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                for kind in StudioTab::ADDABLE_TABS {
                    let label = kind.panel_label();
                    let already = app.dock_state.find_tab(&kind).is_some();
                    if already {
                        ui.add_enabled(false, egui::Button::new(format!("{label} (already open)")));
                    } else if ui.button(label).clicked() {
                        app.dock_state[surface][node].append_tab(kind);
                    }
                }
            });
    }
}
