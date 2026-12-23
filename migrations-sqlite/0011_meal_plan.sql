-- The meal plan; the same as the Postgres migration 0020 (../migrations/0020_meal_plan.sql,
-- which explains it). User state, never emptied by an index rebuild. Types as in
-- 0008_shopping.sql: uuids are hyphenated lowercase text, times text in UTC, numbers that may
-- hold a fraction REAL. A day is text, YYYY-MM-DD.

CREATE TABLE user_state_meal_plan_entry (
    id             TEXT PRIMARY KEY,
    day            TEXT NOT NULL,
    position       REAL NOT NULL DEFAULT 0,
    kind           TEXT NOT NULL CHECK (kind IN ('recipe', 'leftover', 'note')),
    recipe_id      TEXT NOT NULL DEFAULT '',             -- soft reference; empty for a note
    recipe_title   TEXT NOT NULL DEFAULT '',
    servings       REAL,
    base_servings  REAL,
    scale_factor   REAL NOT NULL DEFAULT 1 CHECK (scale_factor > 0),
    leftover_of    TEXT REFERENCES user_state_meal_plan_entry(id) ON DELETE SET NULL,
    meal           TEXT CHECK (meal IN ('breakfast', 'lunch', 'dinner', 'other')),
    note           TEXT NOT NULL DEFAULT '',
    added_by       TEXT NOT NULL,
    added_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    updated_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    revision       INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    removed_at     TEXT
);
CREATE INDEX meal_plan_entry_day_idx ON user_state_meal_plan_entry (day, position);
CREATE INDEX meal_plan_entry_leftover_idx ON user_state_meal_plan_entry (leftover_of) WHERE leftover_of IS NOT NULL;

CREATE TABLE user_state_meal_plan_state (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    change      INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
INSERT INTO user_state_meal_plan_state (id, change) VALUES (1, 0);

ALTER TABLE user_state_shopping_list_recipe ADD COLUMN plan_day TEXT;
ALTER TABLE user_state_shopping_list_recipe ADD COLUMN plan_factor REAL;
CREATE UNIQUE INDEX shopping_list_recipe_plan_entry_idx ON user_state_shopping_list_recipe (list_id, plan_entry_id) WHERE plan_entry_id IS NOT NULL;

CREATE TABLE user_state_shopping_list_plan_declined (
    list_id        TEXT NOT NULL REFERENCES user_state_shopping_list(id) ON DELETE CASCADE,
    plan_entry_id  TEXT NOT NULL,
    why            TEXT NOT NULL CHECK (why IN ('removed', 'emptied')),
    at             TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    PRIMARY KEY (list_id, plan_entry_id)
);
