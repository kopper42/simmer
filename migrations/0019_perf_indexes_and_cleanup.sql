-- Index tables that nothing reads, and the indexes the read and sync paths were missing.
--
-- * cookware, steps, timers, recipe_images: written by the indexer for every recipe but never
--   read; the detail and the search read the stored body, metadata and search document. The
--   indexer no longer writes them, so they are dropped (a rebuildable projection: nothing is
--   lost). recipes_hash_idx (content_hash) had no query.
-- * ingredients_name_recipe_idx: the ingredient filter (`i.name_key = $1 AND i.recipe_path =
--   r.path`) answered from the index alone, as on SQLite (migrations-sqlite/0003); it
--   replaces ingredients_name_key_idx, which is its first column.
-- * recipe_tags_tag_path_idx: the label filter and label counts, from the index alone; it
--   replaces recipe_tags_tag_idx, which is its first column.
-- * shopping_item_food_added_idx: the latest line of a food across all lists (the aisle a
--   food was last given, open lines of foods), instead of a scan per food.
-- * shopping_item_aisle_idx: the lines of an aisle when an aisle or a store is deleted
--   (ON DELETE SET NULL) without scanning every line.
-- * recipes_path_id_source_idx / recipes_id_error_idx: the sync's look-ups of un-normalised
--   files and of files with an invalid id.

DROP TABLE IF EXISTS timers;
DROP TABLE IF EXISTS steps;
DROP TABLE IF EXISTS cookware;
DROP TABLE IF EXISTS recipe_images;
DROP INDEX IF EXISTS recipes_hash_idx;

CREATE INDEX IF NOT EXISTS ingredients_name_recipe_idx ON ingredients (name_key, recipe_path);
DROP INDEX IF EXISTS ingredients_name_key_idx;

CREATE INDEX IF NOT EXISTS recipe_tags_tag_path_idx ON recipe_tags (tag_id, recipe_path);
DROP INDEX IF EXISTS recipe_tags_tag_idx;

CREATE INDEX IF NOT EXISTS shopping_item_food_added_idx ON user_state.shopping_item (food_key, added_at DESC, id);
CREATE INDEX IF NOT EXISTS shopping_item_aisle_idx ON user_state.shopping_item (aisle_id) WHERE aisle_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS recipes_path_id_source_idx ON recipes (path) WHERE id_source = 'path';
CREATE INDEX IF NOT EXISTS recipes_id_error_idx ON recipes (path) WHERE id_error IS NOT NULL;
