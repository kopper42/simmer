-- Display names of tags and categories (docs/TAXONOMY.md, "Display names").
--
-- The index used to keep the first spelling it ever saw of a label ("main course") even after
-- every recipe said "Main Course". Each recipe -> label link now records the spelling that
-- recipe uses, so the indexer can show the spelling most recipes use (or the definitions
-- file's spelling for a defined label). Existing links get the current display name; the
-- marker below is cleared, so the first start after the upgrade is a full reindex that fills
-- in each recipe's own spelling from Git.

ALTER TABLE recipe_tags ADD COLUMN name text;
UPDATE recipe_tags rt SET name = t.name FROM tags t WHERE t.id = rt.tag_id;
ALTER TABLE recipe_tags ALTER COLUMN name SET NOT NULL;

DELETE FROM repo_state WHERE key = 'index_format_version';
