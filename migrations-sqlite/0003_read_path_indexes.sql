-- Read-path indexes and columns filled at index time (performance plan 2.2); the same as
-- the Postgres migration 0012 (../migrations/0012_read_path_indexes.sql, which explains
-- each part), plus an index for the ingredient filter.
--
-- * recipes_title_key_path_idx: the order of the recipe list without a search text.
-- * ingredients_name_recipe_idx: the ingredient filter (`i.name_key = ? AND i.recipe_path =
--   r.path`) answered from the index alone; it replaces ingredients_name_key_idx, which is
--   its first column.
-- * recipes.author, filled below with the expression the summary used.
-- * recipes.title_norm / title_norm_stripped and recipe_source_links, filled by the reindex
--   that index format 10 starts by itself (NULL title_norm: a candidate meanwhile).

CREATE INDEX recipes_title_key_path_idx ON recipes (title_key, path);

CREATE INDEX ingredients_name_recipe_idx ON ingredients (name_key, recipe_path);
DROP INDEX ingredients_name_key_idx;

ALTER TABLE recipes ADD COLUMN author TEXT;
ALTER TABLE recipes ADD COLUMN title_norm TEXT;
ALTER TABLE recipes ADD COLUMN title_norm_stripped TEXT;
CREATE INDEX recipes_title_norm_idx ON recipes (title_norm);
CREATE INDEX recipes_title_norm_stripped_idx ON recipes (title_norm_stripped) WHERE title_norm_stripped IS NOT NULL;

CREATE TABLE recipe_source_links (
    url_norm    TEXT NOT NULL,
    recipe_path TEXT NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    PRIMARY KEY (url_norm, recipe_path)
);
CREATE INDEX recipe_source_links_recipe_idx ON recipe_source_links (recipe_path);

-- author backfill (tests/read_path_parity.rs runs this statement again)
UPDATE recipes AS r SET author = (SELECT CASE a.type
              WHEN 'text' THEN NULLIF(trim(a.value, ' ' || char(9, 13, 10)), '')
              WHEN 'integer' THEN CAST(a.value AS TEXT)
              WHEN 'real' THEN CAST(a.value AS TEXT)
              WHEN 'array' THEN (SELECT NULLIF(group_concat(e.value, ', '), '') FROM json_each(a.value) e WHERE e.type = 'text')
            END
       FROM json_each(r.metadata) a
      WHERE replace(replace(replace(lower(trim(a.key, ' ' || char(9, 13, 10))), ' ', '_'), '-', '_'), '.', '_') = 'author'
      ORDER BY a.key <> 'author', a.key LIMIT 1);
