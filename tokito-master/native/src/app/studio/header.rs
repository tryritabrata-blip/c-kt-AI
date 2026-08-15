//! Studio app header (back · brand · project name · settings).

use crate::app::App;

pub fn render(app: &mut App, ui: &mut egui::Ui) {
    let tokens = app.ui_tokens;
    let sync_status = match app.companion_realtime_status {
        tokito::services::realtime_sync::SyncStatus::Live => Some(("Sync live", true)),
        tokito::services::realtime_sync::SyncStatus::Connecting => Some(("Sync connecting", false)),
        tokito::services::realtime_sync::SyncStatus::Reconnecting => {
            Some(("Sync reconnecting", false))
        }
        tokito::services::realtime_sync::SyncStatus::Stopped => None,
    };

    // The header owns the live edit buffer; sync from the design when not
    // currently editing.
    if !app.nav.header_editing {
        if let Some(d) = &app.design {
            if app.nav.header_name_buffer != d.name {
                app.nav.header_name_buffer = d.name.clone();
            }
        }
    }

    let actions = tokito_ui::components::app_header(
        ui,
        &tokens,
        &mut app.nav.header_name_buffer,
        &mut app.nav.header_editing,
        sync_status,
    );

    if actions.back {
        app.return_to_projects();
    }
    if actions.settings {
        app.open_settings();
    }
    if actions.renamed {
        let new_name = app.nav.header_name_buffer.trim().to_string();
        if !new_name.is_empty() {
            app.rename_active_design(new_name);
        }
    }
}
