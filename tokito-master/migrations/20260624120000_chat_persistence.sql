-- Durable chat persistence (docs/AI_ROADMAP.md item A).
--
-- One thread row per Workshop (singleton, design_id = NULL, is_workshop = true)
-- and per design-scoped thread (design_id NOT NULL, is_workshop = false). Each
-- ChatEntry persists as a row in chat_entries with the variant carried in
-- `kind` and the payload in `body_json` (see src/store/chat_threads.rs for the
-- wire shape).
--
-- Ordering is by created_at + id; positions are not stored because entries are
-- append-only from the runner event loop. UPSERTs preserve created_at.

CREATE TABLE chat_threads (
    id              UUID PRIMARY KEY,
    design_id       UUID REFERENCES designs (id) ON DELETE CASCADE,
    title           TEXT NOT NULL,
    is_workshop     BOOLEAN NOT NULL DEFAULT false,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT chat_threads_target CHECK (
        (is_workshop = true AND design_id IS NULL)
        OR (is_workshop = false AND design_id IS NOT NULL)
    )
);

CREATE INDEX idx_chat_threads_design ON chat_threads (design_id) WHERE design_id IS NOT NULL;
CREATE UNIQUE INDEX idx_chat_threads_workshop_singleton ON chat_threads (is_workshop) WHERE is_workshop = true;

CREATE TABLE chat_entries (
    id              UUID PRIMARY KEY,
    thread_id       UUID NOT NULL REFERENCES chat_threads (id) ON DELETE CASCADE,
    kind            TEXT NOT NULL,
    body_json       JSONB NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT chat_entries_kind_check CHECK (kind IN (
        'user_message',
        'assistant_text',
        'tool_call_note',
        'suggestion_card',
        'applied_note',
        'system_note'
    ))
);

CREATE INDEX idx_chat_entries_thread_ord ON chat_entries (thread_id, created_at, id);
