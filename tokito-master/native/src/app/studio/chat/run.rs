//! Glue between `App` and the chat planner Runner.
//!
//! Owns:
//!
//! - **Selection snapshotting** — `App::current_selection` reads the canvas
//!   editor (and, , the BOM panel) into a typed
//!   [`tokito::services::runner::Selection`].
//! - **Run spawn** — `App::spawn_chat_run` builds the planner agent,
//!   constructs a [`tokito::services::runner::RunInput`], spawns the
//!   forwarder via [`super::events::forward_run_events`].
//! - **Event drain** — `App::poll_chat_events` is called once per frame by
//!   `App::poll_async_jobs` and applies each [`super::ChatEvent`] to the
//!   relevant thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

use serde_json::json;
use tokito::services::editor_agent::schematic_editor;
use tokito::services::planner_agent::planner_agent;
use tokito::services::runner::{
    self, EntityRef, PlaceCandidate, PlaceContext, RunInput, Selection, ToolBudget,
};

use crate::app::App;

use super::events::{ChatEvent, ChatEventKind};
use super::model::{ChatEntry, SuggestionStatus};
use super::workshop_thread_id;

impl App {
    /// Snapshot the user's current canvas + BOM selection, plus compact
    /// Place-panel context. Mirrors the schematic side (refdes via
    /// `editor.selected_syms`, selected net via `editor.selected_net_label`
    /// resolved to its net name); the BOM panel has no native row-selection
    /// yet, so `bom_line_ids` is always empty.
    pub(crate) fn current_selection(&self) -> Selection {
        let mut sel = Selection::default();

        // Schematic symbols: the editor maintains the set of selected
        // refdes strings; deterministic order so tests + the rendered
        // system message line are stable.
        let mut refdes: Vec<String> = self.editor.selected_syms.iter().cloned().collect();
        refdes.sort();
        sel.schematic_ref_des = refdes;

        // Schematic nets: the active net-label index resolves to a net
        // name, which is what the agent's `get_selection` should see.
        if let Some(idx) = self.editor.selected_net_label {
            if let Some(label) = self.editor.net_labels.get(idx) {
                sel.schematic_nets.push(label.name.clone());
            }
        }

        let place = self.current_place_context();
        if !place.is_empty() {
            sel.place_context = Some(place);
        }

        sel
    }

    fn current_place_context(&self) -> PlaceContext {
        const LIMIT: usize = 5;

        let query = {
            let q = self.place_query.trim();
            if q.is_empty() {
                None
            } else {
                Some(q.to_string())
            }
        };
        let mut ctx = PlaceContext {
            query,
            scope: Some(self.place_scope.label().to_string()),
            ..Default::default()
        };

        ctx.armed = self.editor.place_request.as_ref().map(|req| {
            let mpn = req.part_id.and_then(|id| self.part_cache.get(&id).cloned());
            PlaceCandidate {
                source: "armed".into(),
                label: req
                    .symbol_id
                    .clone()
                    .or_else(|| mpn.clone())
                    .unwrap_or_else(|| req.prefix.clone()),
                part_id: req.part_id,
                symbol_id: req.symbol_id.clone(),
                mpn,
                refdes_prefix: Some(req.prefix.clone()),
                package_name: None,
                footprint_hint: None,
                description: Some(format!("Default value: {}", req.default_value)),
                // The armed part's real pins: this is the part the user is
                // about to place, so the planner should wire it by name.
                pins: req
                    .symbol_id
                    .as_deref()
                    .and_then(|id| self.base_symbols.as_ref().map(|lib| lib.pin_keys_for(id)))
                    .unwrap_or_default(),
            }
        });

        ctx.symbol_hits = self
            .symbol_hits()
            .into_iter()
            .take(LIMIT)
            .map(|name| PlaceCandidate {
                source: "symbols".into(),
                label: name.clone(),
                part_id: None,
                symbol_id: Some(name.clone()),
                mpn: None,
                refdes_prefix: Some(
                    crate::base_symbols::BaseSymbolLibrary::refdes_prefix_for_library_id(&name)
                        .to_string(),
                ),
                package_name: None,
                footprint_hint: None,
                description: None,
                // Real wiring keys, so connect ops can name a pin that exists.
                pins: self
                    .base_symbols
                    .as_ref()
                    .map(|lib| lib.pin_keys_for(&name))
                    .unwrap_or_default(),
            })
            .collect();

        ctx.part_hits = self
            .parts_hits
            .iter()
            .take(LIMIT)
            .map(|part| {
                let prefix = crate::util::guess_prefix(&part.mpn).to_string();
                let symbol_id = self.base_symbols.as_ref().and_then(|lib| {
                    lib.resolve_for_placement(None, Some(part.mpn.as_str()), &prefix)
                        .0
                });
                let pins = symbol_id
                    .as_deref()
                    .and_then(|id| self.base_symbols.as_ref().map(|lib| lib.pin_keys_for(id)))
                    .unwrap_or_default();
                PlaceCandidate {
                    source: "parts".into(),
                    label: part.mpn.clone(),
                    part_id: Some(part.id),
                    symbol_id,
                    mpn: Some(part.mpn.clone()),
                    refdes_prefix: Some(prefix),
                    package_name: part.package_name.clone(),
                    footprint_hint: part
                        .package_name
                        .as_ref()
                        .map(|p| tokito::services::footprint_map::hint_from_package(p)),
                    description: part
                        .description
                        .as_ref()
                        .map(|d| crate::util::truncate_ui_chars(d, 160)),
                    pins,
                }
            })
            .collect();

        ctx
    }

    /// Spawn a planner-led `services::runner::run` for the active thread.
    /// Pushes an in-flight assistant text bubble into the transcript and
    /// returns immediately — `poll_chat_events` drains the rest.
    pub(crate) fn spawn_chat_run(&mut self, design_id: Uuid, thread_id: Uuid, ctx: &egui::Context) {
        if self.chat_events_rx.is_some() {
            // A run is already in flight; ignore.
            return;
        }

        // Flush any live editor edits (manual adds, deletes, moves) to
        // the DB before the runner reads the schematic for its
        // canvas-state snapshot. Without this the runner would feed the
        // planner a stale snapshot — e.g. the user clears the canvas in
        // the editor and the planner is still told "you have J1, R1, R2".
        // Same source-alignment issue the stale-suggestion check fixed
        // on the apply path. Returns false on failure; the chat still
        // runs because the DB version is the conservative source.
        self.persist_schematic(design_id, false);

        // Build the OpenAI-shaped message history from the transcript.
        // Per the spec, ToolCallNotes are UI-only and skipped here.
        let messages = transcript_to_messages(self, design_id, thread_id);

        // Snapshot references + selection from the most recent UserMessage
        // (it owns its references; the canvas selection mirror also lives
        // there per `memory/ai-harness.md` §Reference resolution is hybrid).
        let (references, selection) = last_user_refs_and_selection(self, design_id, thread_id);

        let cancel = Arc::new(AtomicBool::new(false));
        self.chat_cancel = Some(cancel.clone());

        let (tx, rx) = std::sync::mpsc::channel::<ChatEvent>();
        self.chat_events_rx = Some(rx);
        self.chat_run_status = Some(crate::app::ChatRunStatus {
            design_id,
            thread_id,
            started_at: Instant::now(),
            activity: crate::app::ChatRunActivity::Thinking,
        });

        let agent = planner_agent(true, true);
        let state = self.state.clone();
        let user_id = self.user_id;
        let repaint = ctx.clone();

        let cancel_for_run = cancel.clone();
        self.rt.spawn(async move {
            let auth = tokito::auth::AuthUser {
                user_id,
                email: "native@local".into(),
            };
            let input = RunInput {
                messages,
                design_id: Some(design_id),
                references,
                selection,
                budget: ToolBudget::default(),
                cancel: cancel_for_run,
                preferred_model: None,
            };
            match runner::run(&state, auth, &agent, input).await {
                Ok(rx_run) => {
                    // The forwarder drains rx_run until Done. Spawned inside
                    // the same task — keeps the lifetime simple.
                    let mut rx_run = rx_run;
                    while let Some(ev) = rx_run.recv().await {
                        // Translate one event in line; the dedicated
                        // forwarder fn does the translation centrally so
                        // the surface stays small.
                        let kind_opt = translate(ev);
                        let Some(kind) = kind_opt else { continue };
                        if tx
                            .send(ChatEvent {
                                design_id,
                                thread_id,
                                kind,
                            })
                            .is_err()
                        {
                            break;
                        }
                        repaint.request_repaint();
                    }
                }
                Err(e) => {
                    let _ = tx.send(ChatEvent {
                        design_id,
                        thread_id,
                        kind: ChatEventKind::Error {
                            agent_name: "planner".into(),
                            message: e.to_string(),
                        },
                    });
                    let _ = tx.send(ChatEvent {
                        design_id,
                        thread_id,
                        kind: ChatEventKind::Done {
                            summary: "Runner failed to start".into(),
                            cancelled: false,
                        },
                    });
                    repaint.request_repaint();
                }
            }
        });
    }

    /// User clicked Apply on the planner's plan card. Re-runs the
    /// transcript under the schematic_editor agent — it sees the
    /// planner's last assistant message (PARTS:/NETS:), calls
    /// `submit_design_plan`, and emits a SuggestionCard for the schematic
    /// ops. The planner is bypassed entirely.
    pub(crate) fn spawn_apply_plan_run(
        &mut self,
        design_id: Uuid,
        thread_id: Uuid,
        ctx: &egui::Context,
    ) {
        if self.chat_events_rx.is_some() {
            return;
        }

        self.persist_schematic(design_id, false);

        let messages = transcript_to_messages(self, design_id, thread_id);
        let (references, selection) = last_user_refs_and_selection(self, design_id, thread_id);

        let cancel = Arc::new(AtomicBool::new(false));
        self.chat_cancel = Some(cancel.clone());

        let (tx, rx) = std::sync::mpsc::channel::<ChatEvent>();
        self.chat_events_rx = Some(rx);
        self.chat_run_status = Some(crate::app::ChatRunStatus {
            design_id,
            thread_id,
            started_at: Instant::now(),
            activity: crate::app::ChatRunActivity::Applying,
        });

        let agent = schematic_editor();
        let state = self.state.clone();
        let user_id = self.user_id;
        let repaint = ctx.clone();
        let cancel_for_run = cancel.clone();

        self.rt.spawn(async move {
            let auth = tokito::auth::AuthUser {
                user_id,
                email: "native@local".into(),
            };
            let input = RunInput {
                messages,
                design_id: Some(design_id),
                references,
                selection,
                budget: ToolBudget::default(),
                cancel: cancel_for_run,
                preferred_model: None,
            };
            match runner::run(&state, auth, &agent, input).await {
                Ok(mut rx_run) => {
                    while let Some(ev) = rx_run.recv().await {
                        let Some(kind) = translate(ev) else { continue };
                        if tx
                            .send(ChatEvent {
                                design_id,
                                thread_id,
                                kind,
                            })
                            .is_err()
                        {
                            break;
                        }
                        repaint.request_repaint();
                    }
                }
                Err(e) => {
                    let _ = tx.send(ChatEvent {
                        design_id,
                        thread_id,
                        kind: ChatEventKind::Error {
                            agent_name: "schematic_editor".into(),
                            message: e.to_string(),
                        },
                    });
                    let _ = tx.send(ChatEvent {
                        design_id,
                        thread_id,
                        kind: ChatEventKind::Done {
                            summary: "Editor failed to start".into(),
                            cancelled: false,
                        },
                    });
                    repaint.request_repaint();
                }
            }
        });
    }

    /// Drain any pending [`ChatEvent`]s and apply them to the relevant
    /// thread. Called from `App::poll_async_jobs` per frame. Returns true
    /// when a Done event was processed (so the caller can clear composer
    /// streaming state in one place).
    pub(crate) fn poll_chat_events(&mut self, ctx: &egui::Context) -> bool {
        let Some(rx) = self.chat_events_rx.as_ref() else {
            return false;
        };
        let mut saw_done = false;
        let mut events: Vec<ChatEvent> = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(ev) => events.push(ev),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    // Sender dropped without a Done — treat as terminal.
                    saw_done = true;
                    self.chat_events_rx = None;
                    break;
                }
            }
        }
        for ev in events {
            if matches!(ev.kind, ChatEventKind::Done { .. }) {
                saw_done = true;
            }
            self.apply_chat_event(ev);
        }
        if saw_done {
            self.chat_events_rx = None;
            self.chat_cancel = None;
            self.chat.composer.streaming = false;
            self.chat_in_flight_text.clear();
            self.chat_run_status = None;
        }
        // Drain any dirty entries the apply_chat_event loop marked so they
        // land in the DB before the next frame paints.
        let active_design_id = match self.route {
            crate::app::Route::Studio { design_id } => Some(design_id),
            _ => None,
        };
        self.flush_chat_persistence(active_design_id);
        // Repaint while a run is in flight so streamed tokens animate.
        if self.chat_events_rx.is_some() {
            ctx.request_repaint();
        }
        saw_done
    }

    fn apply_chat_event(&mut self, ev: ChatEvent) {
        let ChatEvent {
            design_id,
            thread_id,
            kind,
        } = ev;
        let mut dirty_entry: Option<Uuid> = None;
        match kind {
            ChatEventKind::AssistantDelta { agent_name, token } => {
                let key = (thread_id, agent_name.clone());
                let entry_id = if let Some(id) = self.chat_in_flight_text.get(&key).copied() {
                    id
                } else {
                    let id = Uuid::new_v4();
                    self.chat_in_flight_text.insert(key, id);
                    if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                        t.entries.push(ChatEntry::AssistantText {
                            id,
                            body: String::new(),
                            streaming: true,
                            agent_name,
                        });
                    }
                    id
                };
                if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                    if let Some(ChatEntry::AssistantText { body, .. }) =
                        t.entries.iter_mut().find(|e| e.id() == entry_id)
                    {
                        body.push_str(&token);
                    }
                }
                dirty_entry = Some(entry_id);
            }
            ChatEventKind::AssistantDone { agent_name, body } => {
                let key = (thread_id, agent_name.clone());
                let entry_id = self.chat_in_flight_text.remove(&key);
                if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                    if let Some(id) = entry_id {
                        if let Some(ChatEntry::AssistantText {
                            body: b, streaming, ..
                        }) = t.entries.iter_mut().find(|e| e.id() == id)
                        {
                            // For OpenAI-compat streaming the Delta path
                            // already populated `body`; only overwrite when
                            // the synthesized streaming body diverges.
                            if b.is_empty() {
                                *b = body;
                            }
                            *streaming = false;
                        }
                        dirty_entry = Some(id);
                    } else if !body.is_empty() {
                        // Non-streaming providers (Anthropic / Gemini) jump
                        // straight to Done without any Deltas.
                        let id = Uuid::new_v4();
                        t.entries.push(ChatEntry::AssistantText {
                            id,
                            body,
                            streaming: false,
                            agent_name,
                        });
                        dirty_entry = Some(id);
                    }
                }
            }
            ChatEventKind::Suggestion {
                turn_id, payload, ..
            } => {
                let id = Uuid::new_v4();
                if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                    let n_ops = match &payload {
                        tokito::services::runner::SuggestionPayload::Schematic(b) => b.ops.len(),
                        tokito::services::runner::SuggestionPayload::Bom(b) => b.ops.len(),
                    };
                    t.entries.push(ChatEntry::SuggestionCard {
                        id,
                        turn_id,
                        payload,
                        status: SuggestionStatus::Pending,
                        card_state: tokito_ui::components::SuggestionCardState::all_selected(n_ops),
                    });
                }
                dirty_entry = Some(id);
            }
            ChatEventKind::Done { summary, cancelled } => {
                let id = Uuid::new_v4();
                if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                    let body = done_note_body(&summary, cancelled);
                    t.entries.push(ChatEntry::SystemNote { id, body });
                }
                dirty_entry = Some(id);
            }
            ChatEventKind::Error {
                agent_name,
                message,
            } => {
                // Always log the raw upstream error — sanitizer below
                // strips it for the chat surface, but we need the full
                // text in the log to debug API-shape regressions.
                tracing::error!(
                    target: "tokito::chat",
                    agent = %agent_name,
                    error = %message,
                    "agent run failed; raw upstream message follows the sanitiser"
                );
                let id = Uuid::new_v4();
                if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                    t.entries.push(ChatEntry::SystemNote {
                        id,
                        body: format!("Something went wrong: {}", sanitize_error_message(&message)),
                    });
                }
                dirty_entry = Some(id);
            }
            ChatEventKind::ToolCall {
                agent_name,
                tool_name,
                brief,
            } => {
                // Live progress chip — surfaces what the model is doing
                // during long tool-call chains (web_search loops, etc.)
                // so the user isn't staring at a static "Thinking" badge.
                let id = Uuid::new_v4();
                if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                    t.entries.push(ChatEntry::ToolCallNote {
                        id,
                        agent_name,
                        tool_name,
                        brief,
                    });
                }
                dirty_entry = Some(id);
            }
            ChatEventKind::Citation { agent_name: _, url } => {
                // Citations from xAI's web_search tool. Rendered as a
                // SystemNote line under the assistant turn so the user
                // can audit where the AI sourced its data. Multiple
                // citations from one turn coalesce visually (one entry
                // per URL, kept in arrival order).
                let id = Uuid::new_v4();
                if let Some(t) = self.chat.thread_mut(design_id, thread_id) {
                    t.entries.push(ChatEntry::SystemNote {
                        id,
                        body: format!("Source: {url}"),
                    });
                }
                dirty_entry = Some(id);
            }
        }
        if let Some(entry_id) = dirty_entry {
            self.mark_chat_entry_dirty(thread_id, entry_id);
        }
    }

    /// Set the cancel flag for the in-flight run (if any). Composer Stop
    /// button hits this.
    pub(crate) fn cancel_chat_run(&self) {
        if let Some(c) = self.chat_cancel.as_ref() {
            c.store(true, Ordering::Relaxed);
        }
    }
}

/// Serialise the in-memory transcript into the OpenAI-shaped message array
/// the Runner accepts. ToolCallNote / SuggestionCard / AppliedNote /
/// SystemNote entries are UI-only and skipped per the runbook.
fn transcript_to_messages(
    app: &mut App,
    design_id: Uuid,
    thread_id: Uuid,
) -> Vec<serde_json::Value> {
    let Some(t) = thread_ref(app, design_id, thread_id) else {
        return Vec::new();
    };
    t.entries
        .iter()
        .filter_map(|e| match e {
            ChatEntry::UserMessage { body, .. } => Some(json!({ "role": "user", "content": body })),
            ChatEntry::AssistantText {
                body, streaming, ..
            } if !*streaming => Some(json!({ "role": "assistant", "content": body })),
            _ => None,
        })
        .collect()
}

fn last_user_refs_and_selection(
    app: &mut App,
    design_id: Uuid,
    thread_id: Uuid,
) -> (Vec<EntityRef>, Option<Selection>) {
    let Some(t) = thread_ref(app, design_id, thread_id) else {
        return (Vec::new(), None);
    };
    for entry in t.entries.iter().rev() {
        if let ChatEntry::UserMessage {
            references,
            selection,
            ..
        } = entry
        {
            return (references.clone(), selection.as_ref().clone());
        }
    }
    (Vec::new(), None)
}

fn thread_ref(app: &mut App, design_id: Uuid, thread_id: Uuid) -> Option<&super::Thread> {
    if thread_id == workshop_thread_id() {
        return Some(app.chat.workshop_mut());
    }
    app.chat
        .per_design
        .get(&design_id)?
        .iter()
        .find(|t| t.id == thread_id)
}

/// Render a one-liner describing a tool call so the user sees what the
/// model is doing live. Falls back to the bare tool name when the args
/// don't carry an obviously useful field. Truncates to keep the chat
/// row scannable.
fn tool_call_brief(name: &str, args: &serde_json::Value) -> String {
    let pick = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
                let s = s.trim();
                if !s.is_empty() {
                    let truncated: String = s.chars().take(80).collect();
                    return Some(if s.chars().count() > 80 {
                        format!("{truncated}…")
                    } else {
                        truncated
                    });
                }
            }
        }
        None
    };
    match name {
        "search_symbols" => match pick(&["query"]) {
            Some(q) => format!("Searching symbol catalog: {q}"),
            None => "Searching symbol catalog".into(),
        },
        "get_symbol" => match pick(&["symbol_id", "name"]) {
            Some(q) => format!("Reading symbol pinout: {q}"),
            None => "Reading symbol pinout".into(),
        },
        "search_parts" => match pick(&["q"]) {
            Some(q) => format!("Searching parts catalog: {q}"),
            None => "Searching parts catalog".into(),
        },
        "find_compatible" => match pick(&["mpn_or_id"]) {
            Some(q) => format!("Finding compatible parts for {q}"),
            None => "Finding compatible parts".into(),
        },
        "list_libraries" => "Listing symbol libraries".into(),
        "get_selection" => "Reading current selection".into(),
        "get_schematic_summary" => "Reading schematic".into(),
        "get_design_bom" => "Reading BOM".into(),
        "submit_design_plan" => {
            let parts = args
                .get("parts")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let nets = args
                .get("nets")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            format!("Validating schematic plan ({parts} parts, {nets} nets)")
        }
        "commit_batch" => "Preparing schematic update".into(),
        other => match pick(&["query", "q"]) {
            Some(q) => format!("{other}: {q}"),
            None => other.to_string(),
        },
    }
}

/// Translate one `RunEvent` into a UI-shape event. Mirrors
/// `events::forward_run_events`'s translator — kept local so the spawn
/// task does not require the full forwarder helper.
fn translate(ev: tokito::services::runner::RunEvent) -> Option<ChatEventKind> {
    use tokito::services::runner::RunEvent;
    let kind = match ev {
        RunEvent::AssistantTextDelta { agent, token } => ChatEventKind::AssistantDelta {
            agent_name: agent,
            token,
        },
        RunEvent::AssistantTextDone { agent, body } => ChatEventKind::AssistantDone {
            agent_name: agent,
            body,
        },
        RunEvent::ToolCall {
            agent, name, args, ..
        } => ChatEventKind::ToolCall {
            agent_name: agent,
            brief: tool_call_brief(&name, &args),
            tool_name: name,
        },
        RunEvent::ToolResult { .. } | RunEvent::Handoff { .. } | RunEvent::ProviderCall { .. } => {
            return None
        }
        RunEvent::Suggestion {
            agent,
            payload,
            turn_id,
        } => ChatEventKind::Suggestion {
            agent_name: agent,
            turn_id,
            payload,
        },
        RunEvent::Done {
            summary, cancelled, ..
        } => ChatEventKind::Done { summary, cancelled },
        RunEvent::Error { agent, error, .. } => ChatEventKind::Error {
            agent_name: agent,
            message: error,
        },
        RunEvent::Citation { agent, url } => ChatEventKind::Citation {
            agent_name: agent,
            url,
        },
        _ => return None,
    };
    Some(kind)
}

fn done_note_body(summary: &str, cancelled: bool) -> String {
    if cancelled {
        return "Run cancelled.".into();
    }
    if summary == "Runner aborted with error" {
        return "Run stopped before making changes.".into();
    }
    format!("Run complete. {}", sanitize_error_message(summary))
}

fn sanitize_error_message(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("incorrect api key")
        || lower.contains("invalid api key")
        || (lower.contains("api key") && lower.contains("bad request"))
        || (lower.contains("api key") && lower.contains("unauthorized"))
    {
        return "AI key is invalid or no longer accepted. Open Settings and update the AI API key."
            .into();
    }
    if lower.contains("ai provider is not configured") || lower.contains("api_key") {
        return "AI is not fully configured. Open Settings and add the required AI key.".into();
    }
    if lower.contains("xai")
        || lower.contains("openai")
        || lower.contains("anthropic")
        || lower.contains("gemini")
        || lower.contains("kimi")
        || raw.contains('{')
    {
        return "AI request failed. Check Settings, then try again.".into();
    }
    raw.to_string()
}
