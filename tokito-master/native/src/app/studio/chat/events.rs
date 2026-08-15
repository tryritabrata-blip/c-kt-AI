//! Bridge from the async [`tokito::services::runner`] `RunEvent` stream into
//! the egui frame loop.
//!
//! Per `memory/architecture.md` *Network calls must never block the egui
//! thread* the chat surface uses the same shape as other background
//! `poll_async_jobs`: spawn a tokio task that drains the Runner's
//! `tokio::sync::mpsc::Receiver<RunEvent>` and forwards typed [`ChatEvent`]s
//! into a `std::sync::mpsc::Sender<ChatEvent>` the App polls each frame.
//!
//! The actual spawn is in [`super::run`]; this module owns the wire-shape
//! `ChatEvent`/`ChatEventKind` enums. Internal tool/provider telemetry is
//! intentionally dropped before it reaches the chat transcript.

use tokito::services::runner::SuggestionPayload;
use uuid::Uuid;

/// One UI-facing event in the chat poller's stream. `(design_id, thread_id)`
/// routes the event to a specific transcript so a thread switch mid-flight
/// doesn't dump events into the wrong thread.
#[derive(Debug)]
pub struct ChatEvent {
    pub design_id: Uuid,
    pub thread_id: Uuid,
    pub kind: ChatEventKind,
}

/// Translated `RunEvent` payload. Sticks close to the wire shape but groups
/// `AssistantTextDelta` + `AssistantTextDone` into mutations the surface can
/// apply against the in-progress [`super::ChatEntry::AssistantText`] entry.
#[derive(Debug)]
pub enum ChatEventKind {
    /// Append a token to (or create) the in-flight assistant entry for this
    /// `agent_name`.
    AssistantDelta { agent_name: String, token: String },
    /// Mark the in-flight assistant entry for `agent_name` as no longer
    /// streaming. The accumulated body is `body`.
    AssistantDone { agent_name: String, body: String },
    /// A buffered batch the editor agent committed. renders these
    /// via the real `tokito_ui::suggestion_card`; pre-V1 used
    /// `content_card` as a placeholder.
    Suggestion {
        agent_name: String,
        turn_id: Uuid,
        payload: SuggestionPayload,
    },
    /// Terminal note + clear the composer's `streaming` flag.
    Done { summary: String, cancelled: bool },
    /// Live tool-call indicator. Surfaces every function tool the runner
    /// dispatches so the user sees what the model is doing while it
    /// chains searches / web_search / submit_design_plan, instead of
    /// staring at a static "Thinking" badge for 60+ seconds.
    ToolCall {
        agent_name: String,
        tool_name: String,
        /// Human-readable one-liner like "Searched symbols: USB-C receptacle"
        /// or "Looking up MPN for 5.1k Yageo".
        brief: String,
    },
    /// Surfaced as an inline system note.
    Error { agent_name: String, message: String },
    /// Provider-cited source URL emitted by the planner agent's
    /// `web_search` tool. Renders inline under the assistant message
    /// so the user can audit where the AI got its data.
    Citation { agent_name: String, url: String },
}
