-- The original a variation names; the same as the Postgres migration 0014
-- (../migrations/0014_adapted_from.sql, which explains it). The id is stored as hyphenated
-- lower-case text, like recipes.id. Filled by the reindex that index format 12 starts by itself.

ALTER TABLE recipes ADD COLUMN adapted_from TEXT;
CREATE INDEX recipes_adapted_from_idx ON recipes (adapted_from) WHERE adapted_from IS NOT NULL;
