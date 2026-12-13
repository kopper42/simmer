-- Stable recipe ids (plan section 5).
--
-- A file is identified by its PATH; the recipe id is an attribute of the file:
--   * the persistent `id` in the file's YAML front matter (see metadata_edit::get_recipe_id), or
--   * for an un-normalised file, the UUID v5 of its repo path (namespace
--     72656369-7065-2d73-6572-7665722d7631, the ASCII bytes "recipe-server-v1"), as before.
-- Two files can claim the same id (copying a file in Forgejo copies its id), so the id is
-- indexed but NOT unique at the database level; uniqueness is decided by the indexer
-- (`id_state`) and reported in identity_diagnostics, never by a constraint that would abort
-- the index transaction.
--
-- The recipe tables are a rebuildable projection, so this migration DROPS and recreates them
-- instead of transforming rows, and forces a full reindex (the indexer's format version is
-- bumped to 4 and the index marker is cleared). NOT touched: `tags` (declared, database-only
-- tags and categories are kept; rows that only recipes used are cleaned up by the reindex),
-- `session_epochs`, `operations` (cache) and the rest of `repo_state`.

DROP TABLE IF EXISTS recipe_tags;
DROP TABLE IF EXISTS timers;
DROP TABLE IF EXISTS steps;
DROP TABLE IF EXISTS cookware;
DROP TABLE IF EXISTS ingredients;
DROP TABLE IF EXISTS recipes;

DELETE FROM index_diagnostics;
DELETE FROM repo_state WHERE key IN ('indexed_head', 'index_format_version', 'last_indexed_at');

CREATE TABLE recipes (
    path          text PRIMARY KEY,                 -- path of the .cook file inside the repo: the key of a file
    id            uuid NOT NULL,                    -- the id this file claims (persistent, or path-derived)
    id_source     text NOT NULL CHECK (id_source IN ('persistent', 'path')),
    -- unique:    the only claimant; the id resolves to this file
    -- winner:    several files claim the id; this one carried it first in history and keeps
    --            it for id-addressed reads (id-addressed writes are refused)
    -- loser:     several files claim the id and another file won; addressable by path only
    -- ambiguous: several files claim the id and history cannot decide; path only
    -- shadowed:  path-derived id equal to another file's persistent id; path only
    id_state      text NOT NULL DEFAULT 'unique' CHECK (id_state IN ('unique', 'winner', 'loser', 'ambiguous', 'shadowed')),
    id_error      text,                             -- an `id` key is present but not a valid id (file treated as un-normalised)
    slug          text NOT NULL,
    title         text NOT NULL,
    description   text,
    servings      integer,
    servings_text text,
    prep_minutes  integer,
    cook_minutes  integer,
    total_minutes integer,
    source        text,
    metadata      jsonb NOT NULL DEFAULT '{}'::jsonb,
    body          jsonb NOT NULL,
    source_text   text  NOT NULL,
    content_hash  text  NOT NULL,
    blob_sha      text  NOT NULL,
    commit_sha    text,
    search_doc    tsvector NOT NULL,
    stale          boolean NOT NULL DEFAULT false,
    stale_blob_sha text,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX recipes_id_idx ON recipes (id);
CREATE INDEX recipes_search_idx ON recipes USING GIN (search_doc);
CREATE INDEX recipes_slug_idx ON recipes (slug);
CREATE INDEX recipes_hash_idx ON recipes (content_hash);

-- Child rows follow their file: ON UPDATE CASCADE lets the indexer move a recipe (same id,
-- new path) by updating `recipes.path`.
CREATE TABLE ingredients (
    id             bigserial PRIMARY KEY,
    recipe_path    text NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position       integer NOT NULL,
    step_position  integer,
    quantity       text,
    quantity_value double precision,
    unit           text,
    name           text NOT NULL,
    name_key       text NOT NULL,
    note           text,
    modifiers      text NOT NULL DEFAULT ''
);
CREATE INDEX ingredients_recipe_idx ON ingredients (recipe_path, position);
CREATE INDEX ingredients_name_key_idx ON ingredients (name_key);

CREATE TABLE cookware (
    id            bigserial PRIMARY KEY,
    recipe_path   text NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position      integer NOT NULL,
    step_position integer,
    name          text NOT NULL,
    quantity      text
);
CREATE INDEX cookware_recipe_idx ON cookware (recipe_path, position);

CREATE TABLE steps (
    id            bigserial PRIMARY KEY,
    recipe_path   text NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position      integer NOT NULL,
    section_name  text,
    text          text NOT NULL,
    segments      jsonb NOT NULL,
    timer_seconds integer
);
CREATE INDEX steps_recipe_idx ON steps (recipe_path, position);

CREATE TABLE timers (
    id            bigserial PRIMARY KEY,
    recipe_path   text NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position      integer NOT NULL,
    step_position integer,
    name          text,
    quantity      text,
    unit          text,
    seconds       integer
);
CREATE INDEX timers_recipe_idx ON timers (recipe_path, position);

CREATE TABLE recipe_tags (
    recipe_path text    NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    tag_id      integer NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (recipe_path, tag_id)
);
CREATE INDEX recipe_tags_tag_idx ON recipe_tags (tag_id);

-- Identity findings, recomputed by the indexer from the indexed files (and Git history for
-- the winner). One row per (file, class).
-- class: id_conflict        (error)   several files carry the same persistent id; `paths` names all
--        id_shadowed        (warning) un-normalised file whose path-derived id is another file's id
--        id_invalid         (warning) the `id` key is not a valid id; the file is addressed by path id
--        moved_unnormalised (info)    an un-normalised file moved, so its path-derived id changed
CREATE TABLE identity_diagnostics (
    path        text NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    class       text NOT NULL,
    severity    text NOT NULL,
    recipe_id   uuid,
    paths       text[] NOT NULL DEFAULT '{}',
    winner      text,
    message     text NOT NULL,
    commit_sha  text,
    PRIMARY KEY (path, class)
);
