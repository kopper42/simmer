-- Shopping lists (docs/SHOPPING_LISTS.md, section 4): the lists, their lines and where each
-- line's amount came from, the stores and their aisles, what the household learned (staples,
-- the aisle of a food, conversions, accepted densities), the link to a destination (another
-- list app), and the record of writes (idempotency, history, the outbox that `simmer serve`
-- reads). The service makes the defaults (the first store, its aisles, the default list); this
-- migration seeds nothing.
--
-- NOT A PROJECTION OF THE REPOSITORY, like the accounts (migration 0011) and the density cache
-- (migration 0016): every table lives in schema user_state, which a rebuild of the index
-- (DROP SCHEMA public) never drops. Because _sqlx_migrations lives in public, this migration
-- runs again after every rebuild, against the tables that are still there: every statement is
-- IF NOT EXISTS. Nothing here has a foreign key into public: a recipe is named by its id as a
-- soft reference, with its title stored beside it.
--
-- Ids are uuids made by the application, except the outbox's, which counts up. Revisions are
-- counters that start at 1. Numbers that may hold a fraction (amounts, factors, servings,
-- the position of a line) are double precision.

CREATE SCHEMA IF NOT EXISTS user_state;

-- ----- stores and aisles ----------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS user_state.shopping_store (
    id        uuid PRIMARY KEY,
    name      text NOT NULL,
    position  integer NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS user_state.shopping_aisle (
    id        uuid PRIMARY KEY,
    store_id  uuid NOT NULL REFERENCES user_state.shopping_store(id) ON DELETE CASCADE,
    name      text NOT NULL,
    position  integer NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS shopping_aisle_store_idx ON user_state.shopping_aisle (store_id, position);

-- ----- lists, the recipes on them, their lines ------------------------------------------------

CREATE TABLE IF NOT EXISTS user_state.shopping_list (
    id           uuid PRIMARY KEY,
    name         text NOT NULL,
    is_default   boolean NOT NULL DEFAULT false,
    store_id     uuid REFERENCES user_state.shopping_store(id) ON DELETE SET NULL,
    archived_at  timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    created_by   text NOT NULL,
    revision     bigint NOT NULL DEFAULT 1 CHECK (revision >= 1)
);
-- one default list at most
CREATE UNIQUE INDEX IF NOT EXISTS shopping_list_one_default ON user_state.shopping_list (is_default) WHERE is_default;

-- One addition of a recipe to a list (an expanded sub-recipe has its own row, parent_id).
CREATE TABLE IF NOT EXISTS user_state.shopping_list_recipe (
    id               uuid PRIMARY KEY,
    list_id          uuid NOT NULL REFERENCES user_state.shopping_list(id) ON DELETE CASCADE,
    recipe_id        text NOT NULL,                  -- soft reference: no foreign key
    recipe_title     text NOT NULL,
    recipe_revision  text NOT NULL,                  -- the recipe's blob sha when it was added
    servings         double precision,               -- empty: the recipe has no numeric servings
    base_servings    double precision,
    scale_factor     double precision NOT NULL DEFAULT 1 CHECK (scale_factor > 0),
    parent_id        uuid REFERENCES user_state.shopping_list_recipe(id) ON DELETE CASCADE,
    plan_entry_id    text,                           -- the meal planner, later
    added_by         text NOT NULL,
    added_at         timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS shopping_list_recipe_list_idx ON user_state.shopping_list_recipe (list_id);
CREATE INDEX IF NOT EXISTS shopping_list_recipe_parent_idx ON user_state.shopping_list_recipe (parent_id) WHERE parent_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS user_state.shopping_item (
    id              uuid PRIMARY KEY,
    list_id         uuid NOT NULL REFERENCES user_state.shopping_list(id) ON DELETE CASCADE,
    food_key        text NOT NULL,
    name            text NOT NULL,
    display_text    text NOT NULL,
    note            text,
    aisle_id        uuid REFERENCES user_state.shopping_aisle(id) ON DELETE SET NULL,
    total_min       double precision,                -- only when the sources add up safely
    total_max       double precision,
    total_unit      text,
    estimate        boolean NOT NULL DEFAULT false,  -- the total used a density
    to_taste        boolean NOT NULL DEFAULT false,
    override_text   text,                            -- a person changed the amount or the name
    checked_at      timestamptz,
    checked_by      text,
    bought_text     text,                            -- what the line said when it was ticked
    bought_min      double precision,
    bought_max      double precision,
    bought_unit     text,
    extra_of        uuid REFERENCES user_state.shopping_item(id) ON DELETE SET NULL,
    removed_at      timestamptz,
    removed_by      text,
    changed_remote  boolean NOT NULL DEFAULT false,  -- the text was changed in the destination
    position        double precision NOT NULL DEFAULT 0,
    added_by        text NOT NULL,
    added_at        timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    revision        bigint NOT NULL DEFAULT 1 CHECK (revision >= 1)
);
CREATE INDEX IF NOT EXISTS shopping_item_list_idx ON user_state.shopping_item (list_id, position);
CREATE INDEX IF NOT EXISTS shopping_item_food_idx ON user_state.shopping_item (list_id, food_key);
CREATE INDEX IF NOT EXISTS shopping_item_extra_idx ON user_state.shopping_item (extra_of) WHERE extra_of IS NOT NULL;

-- Where a line's amount came from. base_* is the unscaled amount; a source's share is base
-- times the scale factor of its list_recipe.
CREATE TABLE IF NOT EXISTS user_state.shopping_item_source (
    id              uuid PRIMARY KEY,
    item_id         uuid NOT NULL REFERENCES user_state.shopping_item(id) ON DELETE CASCADE,
    kind            text NOT NULL CHECK (kind IN ('recipe', 'plan', 'hand', 'remote')),
    list_recipe_id  uuid REFERENCES user_state.shopping_list_recipe(id) ON DELETE CASCADE,
    base_min        double precision,
    base_max        double precision,
    unit            text,
    fixed           boolean NOT NULL DEFAULT false,
    optional        boolean NOT NULL DEFAULT false,
    note            text,
    raw_text        text,
    name            text NOT NULL,                   -- the ingredient name as written
    position        integer NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS shopping_item_source_item_idx ON user_state.shopping_item_source (item_id);
CREATE INDEX IF NOT EXISTS shopping_item_source_recipe_idx ON user_state.shopping_item_source (list_recipe_id) WHERE list_recipe_id IS NOT NULL;

-- ----- what the household learned -------------------------------------------------------------

CREATE TABLE IF NOT EXISTS user_state.shopping_staple (
    food_key     text PRIMARY KEY,
    name         text NOT NULL,
    synonyms     text NOT NULL DEFAULT '[]',         -- JSON array of names
    running_low  boolean NOT NULL DEFAULT false,
    state        text NOT NULL DEFAULT 'staple' CHECK (state IN ('staple', 'dismissed')),
    updated_at   timestamptz NOT NULL DEFAULT now()
);

-- Aisles are matched by name, so a learned aisle survives a change of store.
CREATE TABLE IF NOT EXISTS user_state.shopping_food_aisle (
    food_key    text PRIMARY KEY,
    aisle_name  text NOT NULL,
    source      text NOT NULL CHECK (source IN ('rule', 'ai', 'user')),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

-- Only what a density cannot say: counts, and units such as clove, head and bunch.
CREATE TABLE IF NOT EXISTS user_state.shopping_food_conversion (
    food_key    text NOT NULL,
    from_unit   text NOT NULL,
    to_unit     text NOT NULL,
    factor      double precision NOT NULL CHECK (factor > 0),
    source      text NOT NULL CHECK (source IN ('ai', 'user')),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (food_key, from_unit, to_unit)
);

-- A density the AI gave that a person accepted once (user_state.density_cache holds it).
CREATE TABLE IF NOT EXISTS user_state.shopping_density_confirmed (
    food_key      text PRIMARY KEY,
    confirmed_by  text NOT NULL,
    confirmed_at  timestamptz NOT NULL DEFAULT now()
);

-- Household settings such as skip_staples.
CREATE TABLE IF NOT EXISTS user_state.shopping_setting (
    key    text PRIMARY KEY,
    value  text NOT NULL
);

-- ----- destinations (another list app) --------------------------------------------------------

CREATE TABLE IF NOT EXISTS user_state.shopping_list_destination (
    list_id       uuid PRIMARY KEY REFERENCES user_state.shopping_list(id) ON DELETE CASCADE,
    remote_list   text NOT NULL,                     -- the list's id there
    remote_name   text,
    sync_cursor   text,
    last_pull_at  timestamptz,
    last_push_at  timestamptz,
    last_error    text,
    retry_at      timestamptz,
    failures      integer NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS user_state.shopping_sync_link (
    item_id            uuid PRIMARY KEY REFERENCES user_state.shopping_item(id) ON DELETE CASCADE,
    remote_list        text NOT NULL,
    remote_id          text NOT NULL,
    remote_etag        text,
    synced_at          timestamptz NOT NULL DEFAULT now(),
    pushed_title       text NOT NULL,
    pushed_checked     boolean NOT NULL DEFAULT false,
    pushed_note        text,
    remote_checked_at  timestamptz
);
CREATE UNIQUE INDEX IF NOT EXISTS shopping_sync_link_remote_idx ON user_state.shopping_sync_link (remote_list, remote_id);

-- ----- the record of writes -------------------------------------------------------------------

-- No foreign key on item_id: the history of a line outlives the line.
CREATE TABLE IF NOT EXISTS user_state.shopping_item_history (
    id       uuid PRIMARY KEY,
    item_id  uuid NOT NULL,
    list_id  uuid NOT NULL REFERENCES user_state.shopping_list(id) ON DELETE CASCADE,
    at       timestamptz NOT NULL DEFAULT now(),
    by       text NOT NULL,
    origin   text NOT NULL CHECK (origin IN ('local', 'remote')),
    field    text NOT NULL,
    old      text,
    new      text
);
CREATE INDEX IF NOT EXISTS shopping_item_history_item_idx ON user_state.shopping_item_history (item_id, at);
CREATE INDEX IF NOT EXISTS shopping_item_history_list_idx ON user_state.shopping_item_history (list_id, at);

-- Idempotency of list writes (kept 90 days; recipe writes find theirs in commit trailers).
CREATE TABLE IF NOT EXISTS user_state.shopping_list_write (
    key           text NOT NULL,
    caller        text NOT NULL,
    request_hash  text NOT NULL,
    result        text NOT NULL,                     -- JSON
    at            timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (caller, key)
);
CREATE INDEX IF NOT EXISTS shopping_list_write_at_idx ON user_state.shopping_list_write (at);

-- Every list write, from any process, adds a row; `simmer serve` reads them in id order. No
-- foreign key on list_id: the change that deletes a list must still be delivered.
CREATE TABLE IF NOT EXISTS user_state.shopping_outbox (
    id       bigserial PRIMARY KEY,
    list_id  uuid NOT NULL,
    at       timestamptz NOT NULL DEFAULT now(),
    change   text NOT NULL                           -- JSON
);
CREATE INDEX IF NOT EXISTS shopping_outbox_at_idx ON user_state.shopping_outbox (at);

-- How far each reader of the outbox got.
CREATE TABLE IF NOT EXISTS user_state.shopping_outbox_cursor (
    consumer    text PRIMARY KEY,
    last_id     bigint NOT NULL DEFAULT 0,
    updated_at  timestamptz NOT NULL DEFAULT now()
);
