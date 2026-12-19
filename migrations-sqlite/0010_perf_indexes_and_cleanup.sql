-- Index tables that nothing reads, and the indexes the read and sync paths were missing; the
-- same as the Postgres migration 0019 (../migrations/0019_perf_indexes_and_cleanup.sql, which
-- explains each part). The ingredient index of that migration exists here since 0003.

DROP TABLE IF EXISTS timers;
DROP TABLE IF EXISTS steps;
DROP TABLE IF EXISTS cookware;
DROP TABLE IF EXISTS recipe_images;
DROP INDEX IF EXISTS recipes_hash_idx;

CREATE INDEX IF NOT EXISTS recipe_tags_tag_path_idx ON recipe_tags (tag_id, recipe_path);
DROP INDEX IF EXISTS recipe_tags_tag_idx;

CREATE INDEX IF NOT EXISTS shopping_item_food_added_idx ON user_state_shopping_item (food_key, added_at DESC, id);
CREATE INDEX IF NOT EXISTS shopping_item_aisle_idx ON user_state_shopping_item (aisle_id) WHERE aisle_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS recipes_path_id_source_idx ON recipes (path) WHERE id_source = 'path';
CREATE INDEX IF NOT EXISTS recipes_id_error_idx ON recipes (path) WHERE id_error IS NOT NULL;
