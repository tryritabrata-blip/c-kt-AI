//! In-memory chat state for the chat-first studio.
//!
//! Pre-V2 used a flat (role, body) shape with a 400 ms canned reply timer; the V2 harness
//! replaced it with a typed [`ChatEntry`] event log per
//! `docs/CHAT_SCHEMATIC_CONTROL.md` §Chat transcript shape. The Runner emits
//! `RunEvent`s; the chat surface (`surface.rs`) translates them into
//! `ChatEntry`s and pushes them onto the active thread.
//!
//! In-memory only — DB persistence stays deferred per the harness spec.

use std::collections::HashMap;
use uuid::Uuid;

// Re-export the canonical Runner types so the chat code never defines its
// own copies. Per `memory/ai-harness.md` §Reference resolution is hybrid
// these are the single source of truth.
pub use tokito::services::runner::{EntityRef, Selection, SuggestionPayload};

/// Typed entry in a chat thread. Replaces the slice-1 `Message { role, body }`
/// shape end-to-end. Variants correspond 1:1 with the spec's enum in
/// `docs/CHAT_SCHEMATIC_CONTROL.md` §Chat transcript shape.
#[derive(Clone, Debug)]
pub enum ChatEntry {
    /// User-authored composer message + any references parsed out at submit
    /// time + a snapshot of the canvas / BOM selection from that frame.
    UserMessage {
        id: Uuid,
        body: String,
        references: Vec<EntityRef>,
        selection: Box<Option<Selection>>,
    },
    /// Assistant free-text response, possibly mid-stream. `streaming = true`
    /// when `RunEvent::AssistantTextDelta`s are still appending to `body`;
    /// flipped to `false` on `RunEvent::AssistantTextDone`.
    AssistantText {
        id: Uuid,
        body: String,
        streaming: bool,
        /// Which agent emitted the text — `"planner"`,
        /// `"schematic_editor"`, `"bom_editor"`, etc.
        agent_name: String,
    },
    /// Inline one-liner for a `RunEvent::ToolCall` / `ToolResult` pair. The
    /// chat surface collapses these into expandable rows.
    ToolCallNote {
        id: Uuid,
        agent_name: String,
        tool_name: String,
        /// Human-readable summary, e.g. "Searched parts catalog → 4 results".
        brief: String,
    },
    /// A buffered `SchematicEditBatch` / `BomEditBatch` the agent emitted via
    /// `commit_batch`. Renders as a suggestion card; per-op accept/reject is
    /// a UI concern. swaps the placeholder card for the real
    /// `tokito_ui::suggestion_card` primitive (gated on an upstream PR).
    SuggestionCard {
        id: Uuid,
        turn_id: Uuid,
        payload: SuggestionPayload,
        status: SuggestionStatus,
        /// Per-op selection + last-hover state for the `tokito_ui` primitive.
        /// Initialised via `SuggestionCardState::all_selected(n_ops)` on entry
        /// creation; mutated in place by the primitive each frame.
        card_state: tokito_ui::components::SuggestionCardState,
    },
    /// Result of an Apply / Discard interaction on a SuggestionCard. The
    /// agent sees this on its *next* turn so iterative refinement has
    /// context per `memory/ai-harness.md` §EditProvenance::ChatTurn.
    AppliedNote {
        id: Uuid,
        turn_id: Uuid,
        applied_op_indices: Vec<usize>,
        rejected_op_indices: Vec<usize>,
    },
    /// Catch-all for handoff notes, run summaries, errors, and any other
    /// out-of-band system commentary the surface wants to thread inline.
    SystemNote { id: Uuid, body: String },
}

impl ChatEntry {
    pub fn id(&self) -> Uuid {
        match self {
            ChatEntry::UserMessage { id, .. }
            | ChatEntry::AssistantText { id, .. }
            | ChatEntry::ToolCallNote { id, .. }
            | ChatEntry::SuggestionCard { id, .. }
            | ChatEntry::AppliedNote { id, .. }
            | ChatEntry::SystemNote { id, .. } => *id,
        }
    }
}

/// State of a suggestion card from the user's perspective.
///
/// `AppliedPartial` carries both the applied indices AND the original op
/// count so the badge can render "Applied 2 / 3" honestly — the pre-fix-up
/// shape stored only the indices and the chat-surface rendering inferred
/// `total = applied.len()`, which silently rendered "Applied N / N" even
/// when the user had unticked rows (red-team finding #15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuggestionStatus {
    Pending,
    AppliedAll,
    AppliedPartial { applied: Vec<usize>, total: usize },
    Discarded,
    StaleRejected,
}

/// A single conversation thread, design-scoped or the global Workshop.
#[derive(Clone, Debug)]
pub struct Thread {
    pub id: Uuid,
    pub title: String,
    pub entries: Vec<ChatEntry>,
}

impl Thread {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            title: title.into(),
            entries: Vec::new(),
        }
    }

    /// One-line preview for the sidebar row. Picks the last user / assistant
    /// text entry, then returns its first non-blank line capped at
    /// `PREVIEW_MAX_CHARS`. Multi-line bodies (typical when the planner
    /// emits a PARTS:/NETS: topology block) used to spill out of the
    /// 56 pt sidebar row and overlap the title; clamping keeps the row
    /// one logical line tall.
    ///
    /// Skips tool-call notes and cards — those look confusing as a
    /// standalone preview.
    pub fn last_preview(&self) -> String {
        const PREVIEW_MAX_CHARS: usize = 80;
        for entry in self.entries.iter().rev() {
            match entry {
                ChatEntry::UserMessage { body, .. } | ChatEntry::AssistantText { body, .. } => {
                    if let Some(preview) = sidebar_preview_line(body) {
                        if preview.chars().count() <= PREVIEW_MAX_CHARS {
                            return preview;
                        }
                        let keep = PREVIEW_MAX_CHARS.saturating_sub(1);
                        let mut out: String = preview.chars().take(keep).collect();
                        out.push('…');
                        return out;
                    }
                }
                _ => continue,
            }
        }
        "No messages yet".into()
    }

    fn accepts_auto_title(&self) -> bool {
        let title = self.title.trim();
        title.is_empty() || title == "Main" || title.starts_with("Untitled")
    }
}

fn sidebar_preview_line(body: &str) -> Option<String> {
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("```") {
            continue;
        }
        let compact = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !compact.is_empty() {
            return Some(compact);
        }
    }
    None
}

/// The pinned Workshop thread's stable id — same across all designs so the
/// rest of the chat code can address it without a special case.
pub fn workshop_thread_id() -> Uuid {
    Uuid::nil()
}

/// In-memory chat state. Lives on `App`; addressed by `design_id`.
#[derive(Default)]
pub struct ChatState {
    /// Threads keyed by `design_id`. The first thread per design is
    /// auto-created on first visit and titled "Main".
    pub per_design: HashMap<Uuid, Vec<Thread>>,
    /// Global Workshop thread, shared across designs.
    pub workshop: Option<Thread>,
    /// Active thread per design (`design_id` → `thread_id`).
    pub active: HashMap<Uuid, Uuid>,
    /// Composer state for the main Chat tab.
    pub composer: tokito_ui::components::ChatComposerState,
}

impl ChatState {
    /// Ensure the design has at least one thread and an active selection.
    /// Returns the active thread id.
    pub fn ensure_active(&mut self, design_id: Uuid) -> Uuid {
        let _ = self.ensure_active_persisted(design_id);
        self.active[&design_id]
    }

    /// Same as [`Self::ensure_active`] but returns `Some(thread_id)` when a
    /// brand-new thread was created on this call. Callers that drive
    /// persistence use the return value to enqueue an upsert for the new
    /// row.
    pub fn ensure_active_persisted(&mut self, design_id: Uuid) -> Option<Uuid> {
        let threads = self.per_design.entry(design_id).or_default();
        let created = if threads.is_empty() {
            let t = Thread::new("Main");
            let id = t.id;
            threads.push(t);
            Some(id)
        } else {
            None
        };
        if !self
            .active
            .get(&design_id)
            .is_some_and(|id| *id == workshop_thread_id() || threads.iter().any(|t| t.id == *id))
        {
            let first = threads[0].id;
            self.active.insert(design_id, first);
        }
        created
    }

    /// The Workshop thread, lazily created on first access.
    pub fn workshop_mut(&mut self) -> &mut Thread {
        if self.workshop.is_none() {
            let mut t = Thread::new("Workshop");
            t.id = workshop_thread_id();
            self.workshop = Some(t);
        }
        self.workshop.as_mut().unwrap()
    }

    /// Resolve the currently-active thread for `design_id`. Returns the
    /// Workshop thread if `active` points at [`workshop_thread_id()`].
    pub fn active_thread_mut(&mut self, design_id: Uuid) -> &mut Thread {
        let active = self.ensure_active(design_id);
        if active == workshop_thread_id() {
            return self.workshop_mut();
        }
        let threads = self
            .per_design
            .get_mut(&design_id)
            .expect("ensure_active seeds per-design threads");
        let idx = threads
            .iter()
            .position(|t| t.id == active)
            .unwrap_or_else(|| {
                tracing::error!(
                    design_id = %design_id,
                    active_id = %active,
                    "active chat thread missing after ensure_active; using first thread"
                );
                0
            });
        &mut threads[idx]
    }

    /// Resolve a specific thread by id without changing `active`. Used by
    /// the async chat-event poller, which holds onto `(design_id, thread_id)`
    /// captured at submit time so a backgrounded run that finishes after
    /// the user switched threads still lands on the right transcript.
    pub fn thread_mut(&mut self, design_id: Uuid, thread_id: Uuid) -> Option<&mut Thread> {
        if thread_id == workshop_thread_id() {
            return Some(self.workshop_mut());
        }
        self.per_design
            .get_mut(&design_id)?
            .iter_mut()
            .find(|t| t.id == thread_id)
    }

    /// Push a user message onto the active thread and return its id +
    /// `(design_id, thread_id)` routing tuple. The runner spawn is wired by
    /// the surface — `submit` only owns the in-memory transcript half.
    pub fn submit(
        &mut self,
        design_id: Uuid,
        body: String,
        references: Vec<EntityRef>,
        selection: Option<Selection>,
    ) -> (Uuid, Uuid, Uuid) {
        let thread_id = self.ensure_active(design_id);
        let id = Uuid::new_v4();
        let thread = self.active_thread_mut(design_id);
        if thread.entries.is_empty() && thread.accepts_auto_title() {
            thread.title = title_from_prompt(&body);
        }
        thread.entries.push(ChatEntry::UserMessage {
            id,
            body,
            references,
            selection: Box::new(selection),
        });
        (id, design_id, thread_id)
    }
}

fn title_from_prompt(body: &str) -> String {
    let compact = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let compact = compact
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '`')
        .trim();
    if compact.is_empty() {
        return "New chat".into();
    }

    const MAX_CHARS: usize = 48;
    if compact.chars().count() <= MAX_CHARS {
        return compact.to_string();
    }

    let keep = MAX_CHARS.saturating_sub(3);
    let mut out: String = compact.chars().take(keep).collect();
    out.push_str("...");
    out
}

// ───────────────────────────────────────────────────────────────────────────
// Tests
// ───────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_state_submit_builds_user_message_entry_with_refs() {
        let mut s = ChatState::default();
        let design_id = Uuid::new_v4();
        let refs = vec![
            EntityRef::Instance {
                ref_des: "U3".into(),
            },
            EntityRef::Net {
                name: "VBUS".into(),
            },
        ];
        let sel = Selection {
            schematic_ref_des: vec!["U3".into()],
            ..Default::default()
        };
        let (msg_id, did, tid) = s.submit(
            design_id,
            "Move @U3 to align with @VBUS".into(),
            refs.clone(),
            Some(sel.clone()),
        );
        assert_eq!(did, design_id);
        assert_eq!(s.ensure_active(design_id), tid);

        let thread = s.active_thread_mut(design_id);
        assert_eq!(thread.entries.len(), 1);
        match &thread.entries[0] {
            ChatEntry::UserMessage {
                id,
                body,
                references,
                selection,
            } => {
                assert_eq!(*id, msg_id);
                assert_eq!(body, "Move @U3 to align with @VBUS");
                assert_eq!(references, &refs);
                assert_eq!(selection.as_ref().as_ref(), Some(&sel));
            }
            other => panic!("expected UserMessage, got {other:?}"),
        }
    }

    #[test]
    fn ensure_active_preserves_workshop_selection() {
        let design_id = Uuid::new_v4();
        let mut state = ChatState::default();
        state.active.insert(design_id, workshop_thread_id());
        state.workshop_mut().entries.push(ChatEntry::SystemNote {
            id: Uuid::new_v4(),
            body: "workshop note".into(),
        });

        assert_eq!(state.ensure_active(design_id), workshop_thread_id());
        assert_eq!(state.workshop_mut().entries.len(), 1);
    }

    #[test]
    fn thread_last_preview_skips_non_text_entries() {
        let mut t = Thread::new("test");
        t.entries.push(ChatEntry::SystemNote {
            id: Uuid::new_v4(),
            body: "ignored".into(),
        });
        t.entries.push(ChatEntry::UserMessage {
            id: Uuid::new_v4(),
            body: "Hello!".into(),
            references: Vec::new(),
            selection: Box::new(None),
        });
        t.entries.push(ChatEntry::ToolCallNote {
            id: Uuid::new_v4(),
            agent_name: "planner".into(),
            tool_name: "search_parts".into(),
            brief: "Searched parts catalog → 4 results".into(),
        });
        // The most recent text entry wins — ToolCallNote / SystemNote are
        // skipped because they look confusing in the sidebar preview.
        assert_eq!(t.last_preview(), "Hello!");
    }

    /// A multi-line body (typical of the planner's PARTS:/NETS: topology
    /// block) used to render in full inside the 56 pt sidebar row and
    /// overlap the title. The clamp returns just the first non-blank line.
    #[test]
    fn thread_last_preview_clamps_multiline_to_first_line() {
        let mut t = Thread::new("test");
        t.entries.push(ChatEntry::AssistantText {
            id: Uuid::new_v4(),
            body: "PARTS:\nJ1 | Connector:USB_C_Receptacle\n\nNETS:\nVBUS -> (J1.VBUS)".into(),
            streaming: false,
            agent_name: "planner".into(),
        });
        assert_eq!(t.last_preview(), "PARTS:");
    }

    /// First-line bodies longer than 80 chars get truncated with an ellipsis
    /// so the sidebar row stays one logical line tall.
    #[test]
    fn thread_last_preview_truncates_long_first_line() {
        let mut t = Thread::new("test");
        let long_line = "a".repeat(120);
        t.entries.push(ChatEntry::AssistantText {
            id: Uuid::new_v4(),
            body: long_line.clone(),
            streaming: false,
            agent_name: "planner".into(),
        });
        let preview = t.last_preview();
        assert!(preview.ends_with('…'), "{preview}");
        assert!(preview.chars().count() <= 80, "{preview}");
    }

    #[test]
    fn thread_last_preview_collapses_multiline_text() {
        let mut t = Thread::new("test");
        t.entries.push(ChatEntry::AssistantText {
            id: Uuid::new_v4(),
            body: "\n\n  build me a simple LED circuit with a battery  \n\nPARTS:\nBT1 | Device:Battery | 9V\n".into(),
            streaming: false,
            agent_name: "planner".into(),
        });

        assert_eq!(
            t.last_preview(),
            "build me a simple LED circuit with a battery"
        );
    }

    #[test]
    fn submit_uses_active_subthread_for_design() {
        let mut s = ChatState::default();
        let design_id = Uuid::new_v4();
        let main_id = s.ensure_active(design_id);
        let sub = Thread::new("Subchat");
        let sub_id = sub.id;
        s.per_design.get_mut(&design_id).unwrap().push(sub);
        s.active.insert(design_id, sub_id);

        let (_msg_id, did, tid) = s.submit(design_id, "Route this variant".into(), vec![], None);

        assert_eq!(did, design_id);
        assert_eq!(tid, sub_id);
        let threads = s.per_design.get(&design_id).unwrap();
        assert!(threads
            .iter()
            .find(|t| t.id == main_id)
            .unwrap()
            .entries
            .is_empty());
        assert_eq!(
            threads
                .iter()
                .find(|t| t.id == sub_id)
                .unwrap()
                .entries
                .len(),
            1
        );
    }

    #[test]
    fn submit_auto_titles_empty_untitled_thread_from_prompt() {
        let mut s = ChatState::default();
        let design_id = Uuid::new_v4();
        s.ensure_active(design_id);
        let threads = s.per_design.get_mut(&design_id).unwrap();
        threads[0].title = "Untitled 2".into();

        s.submit(
            design_id,
            "design a battery powered sensor with lora".into(),
            vec![],
            None,
        );

        let title = &s.per_design.get(&design_id).unwrap()[0].title;
        assert_eq!(title, "design a battery powered sensor with lora");
    }

    #[test]
    fn submit_keeps_user_renamed_thread_title() {
        let mut s = ChatState::default();
        let design_id = Uuid::new_v4();
        s.ensure_active(design_id);
        let threads = s.per_design.get_mut(&design_id).unwrap();
        threads[0].title = "Power tree".into();

        s.submit(design_id, "new prompt".into(), vec![], None);

        let title = &s.per_design.get(&design_id).unwrap()[0].title;
        assert_eq!(title, "Power tree");
    }

    #[test]
    fn thread_mut_routes_to_captured_subthread_even_after_active_switch() {
        let mut s = ChatState::default();
        let design_id = Uuid::new_v4();
        let main_id = s.ensure_active(design_id);
        let sub = Thread::new("Subchat");
        let sub_id = sub.id;
        s.per_design.get_mut(&design_id).unwrap().push(sub);
        s.active.insert(design_id, sub_id);
        let (msg_id, _, captured_thread_id) =
            s.submit(design_id, "Background run".into(), vec![], None);
        s.active.insert(design_id, main_id);

        let captured = s.thread_mut(design_id, captured_thread_id).unwrap();
        assert!(captured.entries.iter().any(|entry| entry.id() == msg_id));
        assert!(s.thread_mut(design_id, main_id).unwrap().entries.is_empty());
    }
}
