-- Read-path indexes and columns filled at index time (performance plan 2.2). Additive only:
-- an older binary refuses this database (OPERATIONS.md, section 6), nothing else changes.
--
-- * recipes_title_path_idx: the order of the recipe list without a search text
--   (`ORDER BY lower(r.title), r.path`), so the first page needs no sort of every row.
-- * recipes.author: the `author` summary column, until now computed from the metadata on
--   every read. Written by the indexer with the expression the summary used; existing rows
--   are filled below with the same expression, so nothing reads differently before the
--   reindex.
-- * recipes.title_norm / title_norm_stripped and recipe_source_links: the keys of the
--   duplicate check (src/service/duplicates.rs: TitleKey, normalize_url), so the check reads
--   the few recipes that can match instead of every recipe. They are made by the server's
--   own normalisation and cannot be computed here: existing rows keep NULL until the
--   reindex that index format 10 starts by itself, and the check treats a row with NULL
--   title_norm as a candidate, so it misses nothing meanwhile.

CREATE INDEX recipes_title_path_idx ON recipes (lower(title), path);

ALTER TABLE recipes ADD COLUMN author text;
ALTER TABLE recipes ADD COLUMN title_norm text;
ALTER TABLE recipes ADD COLUMN title_norm_stripped text;
CREATE INDEX recipes_title_norm_idx ON recipes (title_norm);
CREATE INDEX recipes_title_norm_stripped_idx ON recipes (title_norm_stripped) WHERE title_norm_stripped IS NOT NULL;

CREATE TABLE recipe_source_links (
    url_norm    text NOT NULL,                     -- normalize_url of a source link the recipe names
    recipe_path text NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    PRIMARY KEY (url_norm, recipe_path)
);
CREATE INDEX recipe_source_links_recipe_idx ON recipe_source_links (recipe_path);

-- author backfill (tests/read_path_parity.rs runs this statement again)
UPDATE recipes r SET author = (SELECT CASE jsonb_typeof(a.v)
              WHEN 'string' THEN NULLIF(btrim(a.v #>> '{}', E' \t\r\n'), '')
              WHEN 'number' THEN a.v #>> '{}'
              WHEN 'array' THEN (SELECT NULLIF(string_agg(e #>> '{}', ', '), '') FROM jsonb_array_elements(a.v) e
                                 WHERE jsonb_typeof(e) = 'string')
            END
       FROM jsonb_each(r.metadata) a(k, v)
      WHERE translate(lower(btrim(a.k, E' \t\r\n')), ' -.', '___') = 'author'
      ORDER BY a.k <> 'author', a.k COLLATE "C" LIMIT 1);
