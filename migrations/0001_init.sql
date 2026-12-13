-- The .cook files in the Forgejo repo are canonical. These tables are only the
-- parsed index (search + API) and can be rebuilt at any time with POST /api/sync {"full":true}.

CREATE TABLE recipes (
    id            uuid PRIMARY KEY,                 -- uuid v5 of the repo path, stable across reindexes
    path          text NOT NULL UNIQUE,             -- path of the .cook file inside the repo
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
    body          jsonb NOT NULL,                   -- parsed sections/steps/segments
    source_text   text  NOT NULL,                   -- original .cook text
    content_hash  text  NOT NULL,                   -- sha256 of source_text
    blob_sha      text  NOT NULL,                   -- git blob sha of the file at the indexed commit
    commit_sha    text,                             -- commit the row was indexed from
    search_doc    tsvector NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX recipes_search_idx ON recipes USING GIN (search_doc);
CREATE INDEX recipes_slug_idx ON recipes (slug);
CREATE INDEX recipes_hash_idx ON recipes (content_hash);

CREATE TABLE ingredients (
    id             bigserial PRIMARY KEY,
    recipe_id      uuid NOT NULL REFERENCES recipes(id) ON DELETE CASCADE,
    position       integer NOT NULL,                -- recipe-wide ingredient index
    step_position  integer,
    quantity       text,
    quantity_value double precision,
    unit           text,
    name           text NOT NULL,
    name_key       text NOT NULL,                   -- lower(name), used for grouping/renaming
    note           text,
    modifiers      text NOT NULL DEFAULT ''
);
CREATE INDEX ingredients_recipe_idx ON ingredients (recipe_id, position);
CREATE INDEX ingredients_name_key_idx ON ingredients (name_key);

CREATE TABLE cookware (
    id            bigserial PRIMARY KEY,
    recipe_id     uuid NOT NULL REFERENCES recipes(id) ON DELETE CASCADE,
    position      integer NOT NULL,
    step_position integer,
    name          text NOT NULL,
    quantity      text
);
CREATE INDEX cookware_recipe_idx ON cookware (recipe_id, position);

CREATE TABLE steps (
    id            bigserial PRIMARY KEY,
    recipe_id     uuid NOT NULL REFERENCES recipes(id) ON DELETE CASCADE,
    position      integer NOT NULL,
    section_name  text,
    text          text NOT NULL,                    -- plain text rendering
    segments      jsonb NOT NULL,                   -- ordered text/ingredient/cookware/timer segments
    timer_seconds integer                           -- sum of the step's timers
);
CREATE INDEX steps_recipe_idx ON steps (recipe_id, position);

CREATE TABLE timers (
    id            bigserial PRIMARY KEY,
    recipe_id     uuid NOT NULL REFERENCES recipes(id) ON DELETE CASCADE,
    position      integer NOT NULL,
    step_position integer,
    name          text,
    quantity      text,
    unit          text,
    seconds       integer
);
CREATE INDEX timers_recipe_idx ON timers (recipe_id, position);

-- Tags and categories share one table; `kind` tells them apart.
CREATE TABLE tags (
    id       serial PRIMARY KEY,
    name     text NOT NULL,
    kind     text NOT NULL DEFAULT 'tag' CHECK (kind IN ('tag', 'category')),
    declared boolean NOT NULL DEFAULT false         -- created without recipes (DB only, not in the repo)
);
CREATE UNIQUE INDEX tags_kind_name_idx ON tags (kind, lower(name));

CREATE TABLE recipe_tags (
    recipe_id uuid    NOT NULL REFERENCES recipes(id) ON DELETE CASCADE,
    tag_id    integer NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (recipe_id, tag_id)
);
CREATE INDEX recipe_tags_tag_idx ON recipe_tags (tag_id);

CREATE TABLE repo_state (
    key        text PRIMARY KEY,
    value      text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
