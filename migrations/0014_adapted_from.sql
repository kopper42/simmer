-- The original a variation names (docs/DRAFTS.md, "Variations of a saved recipe"): the id in
-- the front matter key `adapted_from`, written by the indexer when it is a UUID other than the
-- recipe's own id (src/draft/mod.rs: adapted_from_id), else NULL. No foreign key: a variation
-- whose original was deleted keeps the id and is still a variation. Additive only.
--
-- The partial index answers both "the variations of X" (`adapted_from = $1`) and "every
-- variation" (`adapted_from IS NOT NULL`), and stays as small as the number of variations.
--
-- The value is made by the server's own key lookup and UUID parsing and is not computed here:
-- existing rows keep NULL until the reindex that index format 12 starts by itself.

ALTER TABLE recipes ADD COLUMN adapted_from uuid;
CREATE INDEX recipes_adapted_from_idx ON recipes (adapted_from) WHERE adapted_from IS NOT NULL;
