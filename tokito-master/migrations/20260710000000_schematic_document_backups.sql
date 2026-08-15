CREATE TABLE design_schematic_document_backups (
    id UUID PRIMARY KEY,
    design_id UUID NOT NULL REFERENCES designs(id) ON DELETE CASCADE,
    document_json JSONB NOT NULL,
    schema_version INTEGER NOT NULL,
    reason TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_schematic_document_backups_design
    ON design_schematic_document_backups (design_id, created_at DESC);
