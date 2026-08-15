-- Yank Firecrawl: delete any pre-existing scrape/search artifact rows,
-- then narrow the kind constraint to manual_note + annotation only.
-- xAI's server-side web_search replaced the Firecrawl pipeline; nothing
-- writes firecrawl_* kinds anymore.

DELETE FROM design_research_artifacts
WHERE kind IN ('firecrawl_scrape', 'firecrawl_search');

ALTER TABLE design_research_artifacts
    DROP CONSTRAINT IF EXISTS design_research_artifacts_kind_check;

ALTER TABLE design_research_artifacts
    ADD CONSTRAINT design_research_artifacts_kind_check
    CHECK (kind IN ('manual_note', 'annotation'));
