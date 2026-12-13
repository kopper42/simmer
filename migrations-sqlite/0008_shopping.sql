-- Shopping lists; the same as the Postgres migration 0017 (../migrations/0017_shopping.sql,
-- which explains them). User state (the `user_state` schema of the Postgres database): never
-- emptied by an index rebuild. Types as in 0001_init.sql: uuids are hyphenated lowercase text,
-- booleans 0 / 1, times text in UTC like the accounts, JSON is text. The outbox id is an
-- AUTOINCREMENT key, so an id is never used twice. Foreign keys are enforced (PRAGMA
-- foreign_keys is on for every connection).

-- ----- stores and aisles ----------------------------------------------------------------------

CREATE TABLE user_state_shopping_store (
    id        TEXT PRIMARY KEY,
    name      TEXT NOT NULL,
    position  INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE user_state_shopping_aisle (
    id        TEXT PRIMARY KEY,
    store_id  TEXT NOT NULL REFERENCES user_state_shopping_store(id) ON DELETE CASCADE,
    name      TEXT NOT NULL,
    position  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX shopping_aisle_store_idx ON user_state_shopping_aisle (store_id, position);

-- ----- lists, the recipes on them, their lines ------------------------------------------------

CREATE TABLE user_state_shopping_list (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    is_default   INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    store_id     TEXT REFERENCES user_state_shopping_store(id) ON DELETE SET NULL,
    archived_at  TEXT,
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    updated_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    created_by   TEXT NOT NULL,
    revision     INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1)
);
-- one default list at most
CREATE UNIQUE INDEX shopping_list_one_default ON user_state_shopping_list (is_default) WHERE is_default = 1;

-- One addition of a recipe to a list (an expanded sub-recipe has its own row, parent_id).
CREATE TABLE user_state_shopping_list_recipe (
    id               TEXT PRIMARY KEY,
    list_id          TEXT NOT NULL REFERENCES user_state_shopping_list(id) ON DELETE CASCADE,
    recipe_id        TEXT NOT NULL,                  -- soft reference: no foreign key
    recipe_title     TEXT NOT NULL,
    recipe_revision  TEXT NOT NULL,                  -- the recipe's blob sha when it was added
    servings         REAL,                            -- empty: the recipe has no numeric servings
    base_servings    REAL,
    scale_factor     REAL NOT NULL DEFAULT 1 CHECK (scale_factor > 0),
    parent_id        TEXT REFERENCES user_state_shopping_list_recipe(id) ON DELETE CASCADE,
    plan_entry_id    TEXT,                           -- the meal planner, later
    added_by         TEXT NOT NULL,
    added_at         TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
CREATE INDEX shopping_list_recipe_list_idx ON user_state_shopping_list_recipe (list_id);
CREATE INDEX shopping_list_recipe_parent_idx ON user_state_shopping_list_recipe (parent_id) WHERE parent_id IS NOT NULL;

CREATE TABLE user_state_shopping_item (
    id              TEXT PRIMARY KEY,
    list_id         TEXT NOT NULL REFERENCES user_state_shopping_list(id) ON DELETE CASCADE,
    food_key        TEXT NOT NULL,
    name            TEXT NOT NULL,
    display_text    TEXT NOT NULL,
    note            TEXT,
    aisle_id        TEXT REFERENCES user_state_shopping_aisle(id) ON DELETE SET NULL,
    total_min       REAL,                            -- only when the sources add up safely
    total_max       REAL,
    total_unit      TEXT,
    estimate        INTEGER NOT NULL DEFAULT 0 CHECK (estimate IN (0, 1)),  -- the total used a density
    to_taste        INTEGER NOT NULL DEFAULT 0 CHECK (to_taste IN (0, 1)),
    override_text   TEXT,                            -- a person changed the amount or the name
    checked_at      TEXT,
    checked_by      TEXT,
    bought_text     TEXT,                            -- what the line said when it was ticked
    bought_min      REAL,
    bought_max      REAL,
    bought_unit     TEXT,
    extra_of        TEXT REFERENCES user_state_shopping_item(id) ON DELETE SET NULL,
    removed_at      TEXT,
    removed_by      TEXT,
    changed_remote  INTEGER NOT NULL DEFAULT 0 CHECK (changed_remote IN (0, 1)),  -- the text was changed in the destination
    position        REAL NOT NULL DEFAULT 0,
    added_by        TEXT NOT NULL,
    added_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    revision        INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1)
);
CREATE INDEX shopping_item_list_idx ON user_state_shopping_item (list_id, position);
CREATE INDEX shopping_item_food_idx ON user_state_shopping_item (list_id, food_key);
CREATE INDEX shopping_item_extra_idx ON user_state_shopping_item (extra_of) WHERE extra_of IS NOT NULL;

-- Where a line's amount came from. base_* is the unscaled amount; a source's share is base
-- times the scale factor of its list_recipe.
CREATE TABLE user_state_shopping_item_source (
    id              TEXT PRIMARY KEY,
    item_id         TEXT NOT NULL REFERENCES user_state_shopping_item(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('recipe', 'plan', 'hand', 'remote')),
    list_recipe_id  TEXT REFERENCES user_state_shopping_list_recipe(id) ON DELETE CASCADE,
    base_min        REAL,
    base_max        REAL,
    unit            TEXT,
    fixed           INTEGER NOT NULL DEFAULT 0 CHECK (fixed IN (0, 1)),
    optional        INTEGER NOT NULL DEFAULT 0 CHECK (optional IN (0, 1)),
    note            TEXT,
    raw_text        TEXT,
    name            TEXT NOT NULL,                   -- the ingredient name as written
    position        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX shopping_item_source_item_idx ON user_state_shopping_item_source (item_id);
CREATE INDEX shopping_item_source_recipe_idx ON user_state_shopping_item_source (list_recipe_id) WHERE list_recipe_id IS NOT NULL;

-- ----- what the household learned -------------------------------------------------------------

CREATE TABLE user_state_shopping_staple (
    food_key     TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    synonyms     TEXT NOT NULL DEFAULT '[]',         -- JSON array of names
    running_low  INTEGER NOT NULL DEFAULT 0 CHECK (running_low IN (0, 1)),
    state        TEXT NOT NULL DEFAULT 'staple' CHECK (state IN ('staple', 'dismissed')),
    updated_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);

-- Aisles are matched by name, so a learned aisle survives a change of store.
CREATE TABLE user_state_shopping_food_aisle (
    food_key    TEXT PRIMARY KEY,
    aisle_name  TEXT NOT NULL,
    source      TEXT NOT NULL CHECK (source IN ('rule', 'ai', 'user')),
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);

-- Only what a density cannot say: counts, and units such as clove, head and bunch.
CREATE TABLE user_state_shopping_food_conversion (
    food_key    TEXT NOT NULL,
    from_unit   TEXT NOT NULL,
    to_unit     TEXT NOT NULL,
    factor      REAL NOT NULL CHECK (factor > 0),
    source      TEXT NOT NULL CHECK (source IN ('ai', 'user')),
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    PRIMARY KEY (food_key, from_unit, to_unit)
);

-- A density the AI gave that a person accepted once (user_state.density_cache holds it).
CREATE TABLE user_state_shopping_density_confirmed (
    food_key      TEXT PRIMARY KEY,
    confirmed_by  TEXT NOT NULL,
    confirmed_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);

-- Household settings such as skip_staples.
CREATE TABLE user_state_shopping_setting (
    key    TEXT PRIMARY KEY,
    value  TEXT NOT NULL
);

-- ----- destinations (another list app) --------------------------------------------------------

CREATE TABLE user_state_shopping_list_destination (
    list_id       TEXT PRIMARY KEY REFERENCES user_state_shopping_list(id) ON DELETE CASCADE,
    remote_list   TEXT NOT NULL,                     -- the list's id there
    remote_name   TEXT,
    sync_cursor   TEXT,
    last_pull_at  TEXT,
    last_push_at  TEXT,
    last_error    TEXT,
    retry_at      TEXT,
    failures      INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE user_state_shopping_sync_link (
    item_id            TEXT PRIMARY KEY REFERENCES user_state_shopping_item(id) ON DELETE CASCADE,
    remote_list        TEXT NOT NULL,
    remote_id          TEXT NOT NULL,
    remote_etag        TEXT,
    synced_at          TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    pushed_title       TEXT NOT NULL,
    pushed_checked     INTEGER NOT NULL DEFAULT 0 CHECK (pushed_checked IN (0, 1)),
    pushed_note        TEXT,
    remote_checked_at  TEXT
);
CREATE UNIQUE INDEX shopping_sync_link_remote_idx ON user_state_shopping_sync_link (remote_list, remote_id);

-- ----- the record of writes -------------------------------------------------------------------

-- No foreign key on item_id: the history of a line outlives the line.
CREATE TABLE user_state_shopping_item_history (
    id       TEXT PRIMARY KEY,
    item_id  TEXT NOT NULL,
    list_id  TEXT NOT NULL REFERENCES user_state_shopping_list(id) ON DELETE CASCADE,
    at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    by       TEXT NOT NULL,
    origin   TEXT NOT NULL CHECK (origin IN ('local', 'remote')),
    field    TEXT NOT NULL,
    old      TEXT,
    new      TEXT
);
CREATE INDEX shopping_item_history_item_idx ON user_state_shopping_item_history (item_id, at);
CREATE INDEX shopping_item_history_list_idx ON user_state_shopping_item_history (list_id, at);

-- Idempotency of list writes (kept 90 days; recipe writes find theirs in commit trailers).
CREATE TABLE user_state_shopping_list_write (
    key           TEXT NOT NULL,
    caller        TEXT NOT NULL,
    request_hash  TEXT NOT NULL,
    result        TEXT NOT NULL,                     -- JSON
    at            TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    PRIMARY KEY (caller, key)
);
CREATE INDEX shopping_list_write_at_idx ON user_state_shopping_list_write (at);

-- Every list write, from any process, adds a row; `simmer serve` reads them in id order. No
-- foreign key on list_id: the change that deletes a list must still be delivered.
CREATE TABLE user_state_shopping_outbox (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    list_id  TEXT NOT NULL,
    at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    change   TEXT NOT NULL                           -- JSON
);
CREATE INDEX shopping_outbox_at_idx ON user_state_shopping_outbox (at);

-- How far each reader of the outbox got.
CREATE TABLE user_state_shopping_outbox_cursor (
    consumer    TEXT PRIMARY KEY,
    last_id     INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
