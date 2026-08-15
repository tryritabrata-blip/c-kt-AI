//! Chat-first studio surface (top-level Chat tab).
//!
//! shipped this as a self-contained mini-app with a 400 ms canned
//! reply. Chat composer routes the composer through `services::runner` (planner
//! agent), introduces the typed [`ChatEntry`] transcript, and adds the
//! `@`-mention parser + Selection mirror. The chat surface drains `RunEvent`s
//! through an mpsc channel that `App::poll_chat_events` ticks per frame —
//! see `native/src/app/mod.rs` `poll_async_jobs`. No DB persistence yet.

pub mod events;
mod markdown;
pub mod mentions;
mod model;
pub(crate) mod persist;
mod run;
mod sidebar;
mod surface;

// This module promotes ChatEntry + SuggestionStatus to the module's public
// surface — App needs them to wire chat-suggested batches through
// `App::apply_chat_suggestion`. EntityRef / Selection / SuggestionPayload
// stay in tokito::services::runner where they're canonically defined.
pub use events::ChatEvent;
pub use model::{workshop_thread_id, ChatEntry, ChatState, SuggestionStatus, Thread};

use crate::app::App;
use uuid::Uuid;

impl App {
    /// Render the Chat top-tab body.
    pub(crate) fn render_chat_tab(&mut self, ui: &mut egui::Ui, design_id: Uuid) {
        surface::render(self, ui, design_id);
    }
}
