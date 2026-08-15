-- Generated-symbol store for the datasheet-to-symbol pipeline (Wave C.1).
--
-- Lives in its own SQLite database (`generated.sqlite`, beside
-- `tokito-ai.sqlite` under TOKITO_AI_DATA_DIR) rather than in the accounts DB:
-- published revisions are immutable catalog content with a completely different
-- lifecycle from user rows, and `tokito-mcp-pack --generated` reads this file
-- directly during the sync step.
--
-- Applied by `tokito_ai_catalog_ingestion::store::GeneratedStore::open`, which
-- `include_str!`s this file so the DDL has exactly one home.

-- One immutable published revision.
CREATE TABLE IF NOT EXISTS generated_revision (
    revision_id            TEXT PRIMARY KEY,          -- 'gen_sha256_<64 hex>'

    -- Normalized part identity (tokito_catalog::pipeline::identity::PartId).
    manufacturer_norm      TEXT NOT NULL,
    mpn                    TEXT NOT NULL,
    package                TEXT NOT NULL,

    -- Catalog identity: 'generated:<slug>' + symbol name.
    lib                    TEXT NOT NULL,
    name                   TEXT NOT NULL,

    -- Denormalized symbol surface, so the packer can fill tokito-mcp's
    -- generated_symbol row without re-parsing the symbol text.
    reference_prefix       TEXT NOT NULL,
    description            TEXT NOT NULL DEFAULT '',
    keywords               TEXT NOT NULL DEFAULT '',
    datasheet              TEXT NOT NULL DEFAULT '',
    footprint              TEXT NOT NULL DEFAULT '',
    pin_count              INTEGER NOT NULL,

    -- The canonical artifact: exactly the bytes the compiler emitted, LF-only.
    symbol_text            TEXT NOT NULL,
    content_hash           TEXT NOT NULL,             -- 'sha256:<hex>' of symbol_text

    status                 TEXT NOT NULL
                           CHECK (status IN ('draft','validating','verified',
                                             'published','superseded','quarantined')),

    -- Full inputs, kept for audit and reproduction.
    spec_json              TEXT NOT NULL,
    evidence_json          TEXT NOT NULL,
    provenance_json        TEXT NOT NULL,             -- CONTRACTS.md §5 record

    -- Idempotency: sha256 of (source_hash, extractor_version, compiler_version)
    -- per CONTRACTS.md §6. A repeat publish of the same triple returns the
    -- existing revision instead of creating a second one.
    idempotency_key        TEXT NOT NULL UNIQUE,
    source_hash            TEXT NOT NULL,             -- bare sha256 of the datasheet
    extractor_version      TEXT NOT NULL,
    compiler_version       TEXT NOT NULL,
    layout_policy_version  TEXT NOT NULL,

    published_at           TEXT NOT NULL,             -- ISO 8601 UTC
    ingested_by            TEXT NOT NULL              -- JWT subject that published
);

CREATE INDEX IF NOT EXISTS idx_generated_revision_part
    ON generated_revision(manufacturer_norm, mpn, package, status, published_at DESC);

CREATE INDEX IF NOT EXISTS idx_generated_revision_lib_name
    ON generated_revision(lib, name, status);

CREATE INDEX IF NOT EXISTS idx_generated_revision_content_hash
    ON generated_revision(content_hash);

-- Immutability is enforced in the database, not just in the service: a revision
-- id is derived from its content, so mutating a row would silently invalidate
-- every schematic that embedded that revision.
CREATE TRIGGER IF NOT EXISTS generated_revision_no_update
BEFORE UPDATE ON generated_revision BEGIN
    SELECT RAISE(ABORT, 'generated_revision rows are immutable');
END;

CREATE TRIGGER IF NOT EXISTS generated_revision_no_delete
BEFORE DELETE ON generated_revision BEGIN
    SELECT RAISE(ABORT, 'generated_revision rows are immutable');
END;

-- Append-only audit trail for every ingest attempt, including the rejected ones.
CREATE TABLE IF NOT EXISTS generated_audit (
    id           INTEGER PRIMARY KEY,
    at           TEXT NOT NULL,                       -- ISO 8601 UTC
    actor        TEXT NOT NULL,                       -- JWT subject
    action       TEXT NOT NULL,                       -- 'published' | 'idempotent_hit' | 'rejected'
    revision_id  TEXT,                                -- NULL when nothing was published
    source_hash  TEXT NOT NULL,
    detail       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_generated_audit_at ON generated_audit(at DESC);
