//! Durable chat thread + entry persistence (docs/AI_ROADMAP.md item A).
//!
//! Threads are addressed by their UUID. The Workshop is a singleton row with
//! `is_workshop = true` and `design_id IS NULL`; its UUID is the same nil
//! value the native chat surface uses (see `workshop_thread_id()` in
//! `native/src/app/studio/chat/model.rs`).
//!
//! Entries are persisted as `(id, thread_id, kind, body_json)`. The wire
//! shape is `PersistedEntry` below — a sibling of `native::chat::ChatEntry`
//! that drops the egui-specific `SuggestionCardState`; that field is
//! re-derived as `all_selected(n_ops)` on hydration.

use crate::error::{AppError, AppResult};
use crate::services::runner::{EntityRef, Selection, SuggestionPayload};
use serde::{Deserialize, Serialize};
use sqlx::{types::Json, PgPool};
use uuid::Uuid;

pub const KIND_USER_MESSAGE: &str = "user_message";
pub const KIND_ASSISTANT_TEXT: &str = "assistant_text";
pub const KIND_TOOL_CALL_NOTE: &str = "tool_call_note";
pub const KIND_SUGGESTION_CARD: &str = "suggestion_card";
pub const KIND_APPLIED_NOTE: &str = "applied_note";
pub const KIND_SYSTEM_NOTE: &str = "system_note";

/// Serialisable mirror of `native::chat::ChatEntry`. The egui-specific
/// `SuggestionCardState` is dropped on persist and rehydrated as
/// `all_selected(n_ops)` on load — preserving per-op selection across
/// restarts is a follow-up.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PersistedEntry {
    UserMessage {
        id: Uuid,
        body: String,
        references: Vec<EntityRef>,
        selection: Box<Option<Selection>>,
    },
    AssistantText {
        id: Uuid,
        body: String,
        streaming: bool,
        agent_name: String,
    },
    ToolCallNote {
        id: Uuid,
        agent_name: String,
        tool_name: String,
        brief: String,
    },
    SuggestionCard {
        id: Uuid,
        turn_id: Uuid,
        payload: SuggestionPayload,
        status: PersistedStatus,
    },
    AppliedNote {
        id: Uuid,
        turn_id: Uuid,
        applied_op_indices: Vec<usize>,
        rejected_op_indices: Vec<usize>,
    },
    SystemNote {
        id: Uuid,
        body: String,
    },
}

impl PersistedEntry {
    pub fn id(&self) -> Uuid {
        match self {
            PersistedEntry::UserMessage { id, .. }
            | PersistedEntry::AssistantText { id, .. }
            | PersistedEntry::ToolCallNote { id, .. }
            | PersistedEntry::SuggestionCard { id, .. }
            | PersistedEntry::AppliedNote { id, .. }
            | PersistedEntry::SystemNote { id, .. } => *id,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            PersistedEntry::UserMessage { .. } => KIND_USER_MESSAGE,
            PersistedEntry::AssistantText { .. } => KIND_ASSISTANT_TEXT,
            PersistedEntry::ToolCallNote { .. } => KIND_TOOL_CALL_NOTE,
            PersistedEntry::SuggestionCard { .. } => KIND_SUGGESTION_CARD,
            PersistedEntry::AppliedNote { .. } => KIND_APPLIED_NOTE,
            PersistedEntry::SystemNote { .. } => KIND_SYSTEM_NOTE,
        }
    }
}

/// Serialisable mirror of `native::chat::SuggestionStatus`. Identical fields
/// — defined here so the store doesn't pull `native::*` into the lib crate.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PersistedStatus {
    Pending,
    AppliedAll,
    AppliedPartial { applied: Vec<usize>, total: usize },
    Discarded,
    StaleRejected,
}

/// Row shape returned by `list_threads_for_design` and `load_workshop`. The
/// caller hydrates the entries via `load_entries(pool, thread_id)`.
#[derive(Debug, Clone)]
pub struct PersistedThread {
    pub id: Uuid,
    pub design_id: Option<Uuid>,
    pub title: String,
    pub is_workshop: bool,
}

pub async fn upsert_thread(
    pool: &PgPool,
    id: Uuid,
    design_id: Option<Uuid>,
    title: &str,
    is_workshop: bool,
) -> AppResult<()> {
    // The CHECK constraint guards the invariant; reject mismatched callers
    // early with a clear error rather than letting Postgres complain.
    if is_workshop != design_id.is_none() {
        return Err(AppError::BadRequest(
            "chat thread: workshop ⇔ design_id IS NULL".into(),
        ));
    }
    sqlx::query(
        r#"
        INSERT INTO chat_threads (id, design_id, title, is_workshop)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (id) DO UPDATE SET
            title = EXCLUDED.title,
            updated_at = now()
        "#,
    )
    .bind(id)
    .bind(design_id)
    .bind(title)
    .bind(is_workshop)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete_thread(pool: &PgPool, id: Uuid) -> AppResult<()> {
    sqlx::query("DELETE FROM chat_threads WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn list_threads_for_design(
    pool: &PgPool,
    design_id: Uuid,
) -> AppResult<Vec<PersistedThread>> {
    let rows: Vec<(Uuid, Option<Uuid>, String, bool)> = sqlx::query_as(
        r#"
        SELECT id, design_id, title, is_workshop
        FROM chat_threads
        WHERE design_id = $1
        ORDER BY created_at ASC
        "#,
    )
    .bind(design_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, design_id, title, is_workshop)| PersistedThread {
            id,
            design_id,
            title,
            is_workshop,
        })
        .collect())
}

pub async fn load_workshop(pool: &PgPool) -> AppResult<Option<PersistedThread>> {
    let row: Option<(Uuid, Option<Uuid>, String, bool)> = sqlx::query_as(
        r#"
        SELECT id, design_id, title, is_workshop
        FROM chat_threads
        WHERE is_workshop = true
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await?;
    Ok(
        row.map(|(id, design_id, title, is_workshop)| PersistedThread {
            id,
            design_id,
            title,
            is_workshop,
        }),
    )
}

pub async fn upsert_entry(pool: &PgPool, thread_id: Uuid, entry: &PersistedEntry) -> AppResult<()> {
    let body = serde_json::to_value(entry)
        .map_err(|e| AppError::BadRequest(format!("serialize chat entry: {e}")))?;
    sqlx::query(
        r#"
        INSERT INTO chat_entries (id, thread_id, kind, body_json)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (id) DO UPDATE SET
            body_json = EXCLUDED.body_json,
            updated_at = now()
        "#,
    )
    .bind(entry.id())
    .bind(thread_id)
    .bind(entry.kind())
    .bind(body)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn load_entries(pool: &PgPool, thread_id: Uuid) -> AppResult<Vec<PersistedEntry>> {
    let rows: Vec<(Json<PersistedEntry>,)> = sqlx::query_as(
        r#"
        SELECT body_json
        FROM chat_entries
        WHERE thread_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
    )
    .bind(thread_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(Json(e),)| e).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_entry_roundtrip_user_message() {
        let entry = PersistedEntry::UserMessage {
            id: Uuid::new_v4(),
            body: "Move @U3 to align with @VBUS".into(),
            references: vec![
                EntityRef::Instance {
                    ref_des: "U3".into(),
                },
                EntityRef::Net {
                    name: "VBUS".into(),
                },
            ],
            selection: Box::new(Some(Selection {
                schematic_ref_des: vec!["U3".into()],
                ..Default::default()
            })),
        };
        let value = serde_json::to_value(&entry).unwrap();
        let back: PersistedEntry = serde_json::from_value(value).unwrap();
        assert_eq!(back.id(), entry.id());
        assert_eq!(back.kind(), KIND_USER_MESSAGE);
    }

    #[test]
    fn persisted_status_roundtrip_partial() {
        let s = PersistedStatus::AppliedPartial {
            applied: vec![0, 2],
            total: 3,
        };
        let v = serde_json::to_value(&s).unwrap();
        let back: PersistedStatus = serde_json::from_value(v).unwrap();
        match back {
            PersistedStatus::AppliedPartial { applied, total } => {
                assert_eq!(applied, vec![0, 2]);
                assert_eq!(total, 3);
            }
            other => panic!("unexpected variant {other:?}"),
        }
    }
}
