//! Async persistence shim between in-memory `ChatState` and
//! `tokito::store::chat_threads`.
//!
//! Mutations on the chat surface mark `(thread_id, entry_id)` dirty; the
//! flush helpers below spawn a tokio task per dirty row that upserts the
//! current entry state. The store layer is UPSERT-by-id, so duplicate
//! flushes are idempotent — we just trade a few extra writes for a much
//! simpler "mark dirty + flush" call pattern at every mutation site.

use std::collections::HashSet;
use uuid::Uuid;

use tokito::services::runner::{EntityRef, Selection, SuggestionPayload};
use tokito::store::chat_threads::{PersistedEntry, PersistedStatus, PersistedThread};

use crate::app::App;

use super::model::{workshop_thread_id, ChatEntry, ChatState, SuggestionStatus, Thread};

/// One-way mapping `ChatEntry → PersistedEntry`. The egui `SuggestionCardState`
/// is dropped (re-derived as `all_selected(n_ops)` on rehydration).
pub fn to_persisted(entry: &ChatEntry) -> PersistedEntry {
    match entry {
        ChatEntry::UserMessage {
            id,
            body,
            references,
            selection,
        } => PersistedEntry::UserMessage {
            id: *id,
            body: body.clone(),
            references: references.clone(),
            selection: selection.clone(),
        },
        ChatEntry::AssistantText {
            id,
            body,
            streaming,
            agent_name,
        } => PersistedEntry::AssistantText {
            id: *id,
            body: body.clone(),
            streaming: *streaming,
            agent_name: agent_name.clone(),
        },
        ChatEntry::ToolCallNote {
            id,
            agent_name,
            tool_name,
            brief,
        } => PersistedEntry::ToolCallNote {
            id: *id,
            agent_name: agent_name.clone(),
            tool_name: tool_name.clone(),
            brief: brief.clone(),
        },
        ChatEntry::SuggestionCard {
            id,
            turn_id,
            payload,
            status,
            card_state: _,
        } => PersistedEntry::SuggestionCard {
            id: *id,
            turn_id: *turn_id,
            payload: payload.clone(),
            status: status_to_persisted(status),
        },
        ChatEntry::AppliedNote {
            id,
            turn_id,
            applied_op_indices,
            rejected_op_indices,
        } => PersistedEntry::AppliedNote {
            id: *id,
            turn_id: *turn_id,
            applied_op_indices: applied_op_indices.clone(),
            rejected_op_indices: rejected_op_indices.clone(),
        },
        ChatEntry::SystemNote { id, body } => PersistedEntry::SystemNote {
            id: *id,
            body: body.clone(),
        },
    }
}

/// Inverse mapping. `card_state` is recomputed from `payload.ops.len()`.
pub fn from_persisted(entry: PersistedEntry) -> ChatEntry {
    match entry {
        PersistedEntry::UserMessage {
            id,
            body,
            references,
            selection,
        } => ChatEntry::UserMessage {
            id,
            body,
            references,
            selection,
        },
        PersistedEntry::AssistantText {
            id,
            body,
            streaming,
            agent_name,
        } => ChatEntry::AssistantText {
            id,
            body,
            streaming,
            agent_name,
        },
        PersistedEntry::ToolCallNote {
            id,
            agent_name,
            tool_name,
            brief,
        } => ChatEntry::ToolCallNote {
            id,
            agent_name,
            tool_name,
            brief,
        },
        PersistedEntry::SuggestionCard {
            id,
            turn_id,
            payload,
            status,
        } => {
            let n_ops = match &payload {
                SuggestionPayload::Schematic(b) => b.ops.len(),
                SuggestionPayload::Bom(b) => b.ops.len(),
            };
            ChatEntry::SuggestionCard {
                id,
                turn_id,
                payload,
                status: status_from_persisted(status),
                card_state: tokito_ui::components::SuggestionCardState::all_selected(n_ops),
            }
        }
        PersistedEntry::AppliedNote {
            id,
            turn_id,
            applied_op_indices,
            rejected_op_indices,
        } => ChatEntry::AppliedNote {
            id,
            turn_id,
            applied_op_indices,
            rejected_op_indices,
        },
        PersistedEntry::SystemNote { id, body } => ChatEntry::SystemNote { id, body },
    }
}

fn status_to_persisted(s: &SuggestionStatus) -> PersistedStatus {
    match s {
        SuggestionStatus::Pending => PersistedStatus::Pending,
        SuggestionStatus::AppliedAll => PersistedStatus::AppliedAll,
        SuggestionStatus::AppliedPartial { applied, total } => PersistedStatus::AppliedPartial {
            applied: applied.clone(),
            total: *total,
        },
        SuggestionStatus::Discarded => PersistedStatus::Discarded,
        SuggestionStatus::StaleRejected => PersistedStatus::StaleRejected,
    }
}

fn status_from_persisted(s: PersistedStatus) -> SuggestionStatus {
    match s {
        PersistedStatus::Pending => SuggestionStatus::Pending,
        PersistedStatus::AppliedAll => SuggestionStatus::AppliedAll,
        PersistedStatus::AppliedPartial { applied, total } => {
            SuggestionStatus::AppliedPartial { applied, total }
        }
        PersistedStatus::Discarded => SuggestionStatus::Discarded,
        PersistedStatus::StaleRejected => SuggestionStatus::StaleRejected,
    }
}

/// Dirty-tracking state owned by `App`. Threads and entries get marked dirty
/// at mutation sites; `App::flush_chat_persistence` drains them at the end
/// of each frame's chat polling.
#[derive(Default)]
pub struct ChatPersistDirty {
    pub threads: HashSet<Uuid>,
    pub entries: HashSet<(Uuid, Uuid)>,
}

impl App {
    /// Mark a (thread_id, entry_id) pair dirty so the next flush upserts it.
    pub(crate) fn mark_chat_entry_dirty(&mut self, thread_id: Uuid, entry_id: Uuid) {
        self.chat_dirty.entries.insert((thread_id, entry_id));
    }

    /// Mark a thread dirty so the next flush upserts the row.
    pub(crate) fn mark_chat_thread_dirty(&mut self, thread_id: Uuid) {
        self.chat_dirty.threads.insert(thread_id);
    }

    /// Drain dirty markers and spawn ONE tokio task that upserts threads
    /// before entries. Threads and entries used to be independent spawned
    /// tasks, so a brand-new thread's entry could reach Postgres before its
    /// thread row and die on `chat_entries_thread_id_fkey`. Every thread an
    /// entry references is included in the batch (not just dirty ones) so a
    /// flush is self-sufficient even if an earlier thread upsert is still
    /// in flight. Fire-and-forget — failures are logged, the UI never blocks.
    pub(crate) fn flush_chat_persistence(&mut self, current_design_id: Option<Uuid>) {
        let mut thread_rows: Vec<(Uuid, Option<Uuid>, String, bool)> = Vec::new();
        let mut snapshotted: HashSet<Uuid> = HashSet::new();
        for thread_id in self.chat_dirty.threads.drain() {
            if let Some(row) = snapshot_thread_meta(&self.chat, current_design_id, thread_id) {
                snapshotted.insert(row.0);
                thread_rows.push(row);
            }
        }
        let mut entry_rows: Vec<(Uuid, PersistedEntry)> = Vec::new();
        for (thread_id, entry_id) in self.chat_dirty.entries.drain() {
            let Some(persisted) =
                snapshot_entry(&self.chat, current_design_id, thread_id, entry_id)
            else {
                continue;
            };
            if snapshotted.insert(thread_id) {
                if let Some(row) = snapshot_thread_meta(&self.chat, current_design_id, thread_id) {
                    thread_rows.push(row);
                }
            }
            entry_rows.push((thread_id, persisted));
        }

        if !thread_rows.is_empty() || !entry_rows.is_empty() {
            let pool = self.state.pool.clone();
            self.rt.spawn(async move {
                for (id, design_id, title, is_workshop) in thread_rows {
                    if let Err(e) = tokito::store::chat_threads::upsert_thread(
                        &pool,
                        id,
                        design_id,
                        &title,
                        is_workshop,
                    )
                    .await
                    {
                        tracing::warn!(thread_id = %id, error = %e, "chat thread persist failed");
                    }
                }
                for (thread_id, persisted) in entry_rows {
                    if let Err(e) =
                        tokito::store::chat_threads::upsert_entry(&pool, thread_id, &persisted)
                            .await
                    {
                        tracing::warn!(thread_id = %thread_id, entry_id = %persisted.id(), error = %e, "chat entry persist failed");
                    }
                }
            });
        }
        if let (Some(design_id), Some(project_id)) = (current_design_id, self.active_project_id) {
            self.publish_chat_resources(project_id, design_id);
        }
    }

    /// First-call wrapper around [`Self::hydrate_chat_for_design`] — subsequent
    /// calls within a session are no-ops. Hydration happens on the egui
    /// thread via `rt.block_on`, so we want it to fire exactly once per
    /// design open.
    pub(crate) fn hydrate_chat_for_design_once(&mut self, design_id: Uuid) {
        if !self.chat_hydrated.insert(design_id) {
            return;
        }
        self.hydrate_chat_for_design(design_id);
    }

    /// Hydrate the workshop thread + the design's threads from DB. Spawns
    /// one blocking-on-rt load and merges the result into `ChatState`.
    /// Idempotent — calling again refreshes from disk (we drop the in-memory
    /// per-design vec and rebuild).
    pub(crate) fn hydrate_chat_for_design(&mut self, design_id: Uuid) {
        let pool = self.state.pool.clone();
        let result: Result<HydrationResult, tokito::error::AppError> =
            self.rt.block_on(async move {
                let workshop = tokito::store::chat_threads::load_workshop(&pool).await?;
                let mut workshop_entries = Vec::new();
                if let Some(ws) = &workshop {
                    workshop_entries =
                        tokito::store::chat_threads::load_entries(&pool, ws.id).await?;
                }
                let threads =
                    tokito::store::chat_threads::list_threads_for_design(&pool, design_id).await?;
                let mut thread_entries = Vec::with_capacity(threads.len());
                for t in &threads {
                    let entries = tokito::store::chat_threads::load_entries(&pool, t.id).await?;
                    thread_entries.push((t.id, entries));
                }
                Ok(HydrationResult {
                    workshop,
                    workshop_entries,
                    threads,
                    thread_entries,
                })
            });
        match result {
            Ok(hr) => merge_hydration(&mut self.chat, design_id, hr),
            Err(e) => tracing::warn!(design_id = %design_id, error = %e, "chat hydrate failed"),
        }
    }
}

struct HydrationResult {
    workshop: Option<PersistedThread>,
    workshop_entries: Vec<PersistedEntry>,
    threads: Vec<PersistedThread>,
    thread_entries: Vec<(Uuid, Vec<PersistedEntry>)>,
}

fn merge_hydration(state: &mut ChatState, design_id: Uuid, hr: HydrationResult) {
    // Workshop: only adopt persisted entries if the in-memory workshop is
    // empty (avoids clobbering a freshly-pushed message on a re-hydrate).
    if state.workshop.as_ref().is_none_or(|t| t.entries.is_empty()) {
        let mut ws = Thread::new(
            hr.workshop
                .as_ref()
                .map(|t| t.title.as_str())
                .unwrap_or("Workshop"),
        );
        ws.id = workshop_thread_id();
        ws.entries = hr
            .workshop_entries
            .into_iter()
            .map(from_persisted)
            .collect();
        state.workshop = Some(ws);
    }
    // Per-design: replace the cached vec when we hit hydration with no
    // pending in-flight thread (no active selection yet, or the cached
    // threads all came from a previous design).
    let cached = state.per_design.entry(design_id).or_default();
    if cached.iter().all(|t| t.entries.is_empty()) {
        cached.clear();
        let mut entries_by_id: std::collections::HashMap<Uuid, Vec<PersistedEntry>> =
            hr.thread_entries.into_iter().collect();
        for pt in hr.threads {
            let mut t = Thread::new(&pt.title);
            t.id = pt.id;
            t.entries = entries_by_id
                .remove(&pt.id)
                .unwrap_or_default()
                .into_iter()
                .map(from_persisted)
                .collect();
            cached.push(t);
        }
    }
}

fn snapshot_thread_meta(
    state: &ChatState,
    design_id: Option<Uuid>,
    thread_id: Uuid,
) -> Option<(Uuid, Option<Uuid>, String, bool)> {
    if thread_id == workshop_thread_id() {
        let t = state.workshop.as_ref()?;
        return Some((t.id, None, t.title.clone(), true));
    }
    let (design_id, t) = find_design_thread(state, design_id, thread_id)?;
    Some((t.id, Some(design_id), t.title.clone(), false))
}

fn snapshot_entry(
    state: &ChatState,
    design_id: Option<Uuid>,
    thread_id: Uuid,
    entry_id: Uuid,
) -> Option<PersistedEntry> {
    let thread = if thread_id == workshop_thread_id() {
        state.workshop.as_ref()?
    } else {
        find_design_thread(state, design_id, thread_id)?.1
    };
    let entry = thread.entries.iter().find(|e| e.id() == entry_id)?;
    Some(to_persisted(entry))
}

fn find_design_thread(
    state: &ChatState,
    preferred_design_id: Option<Uuid>,
    thread_id: Uuid,
) -> Option<(Uuid, &Thread)> {
    if let Some(design_id) = preferred_design_id {
        if let Some(thread) = state
            .per_design
            .get(&design_id)
            .and_then(|threads| threads.iter().find(|t| t.id == thread_id))
        {
            return Some((design_id, thread));
        }
    }

    state.per_design.iter().find_map(|(design_id, threads)| {
        threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|thread| (*design_id, thread))
    })
}

// Silence unused-import warnings when EntityRef / Selection aren't reached
// directly above; the conversion path uses them transitively.
const _ASSERT_TYPES: fn() = || {
    let _: Option<EntityRef> = None;
    let _: Option<Selection> = None;
};
