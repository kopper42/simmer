-- The second version of the meal plan: the SQLite form of the PostgreSQL migration 0022
-- (../migrations/0022_meal_plan_shelf.sql, which explains it). `day` becomes nullable (the
-- shelf), `done_at` is the tick, a check keeps the states of an entry, and `meal_plan_feed`
-- holds the calendar feed's token.
--
-- SQLite cannot drop NOT NULL or add a check to an existing table, so the table is made again
-- and its rows copied. Foreign keys are on for every connection and cannot be switched off
-- inside the transaction the migrations run in. So `leftover_of` of the new table names the
-- new table itself: the rename below carries that reference along. Had it named the old table,
-- dropping the old table would set `leftover_of` to NULL in every copied row, without an
-- error. Nothing else references this table (plan_entry_id on the lists is a soft reference).
-- The copy is one statement, so the foreign key is checked once all rows are in.

CREATE TABLE user_state_meal_plan_entry_new (
    id             TEXT PRIMARY KEY,
    day            TEXT,                                 -- no day: on the shelf
    position       REAL NOT NULL DEFAULT 0,
    kind           TEXT NOT NULL CHECK (kind IN ('recipe', 'leftover', 'note')),
    recipe_id      TEXT NOT NULL DEFAULT '',             -- soft reference; empty for a note
    recipe_title   TEXT NOT NULL DEFAULT '',
    servings       REAL,
    base_servings  REAL,
    scale_factor   REAL NOT NULL DEFAULT 1 CHECK (scale_factor > 0),
    leftover_of    TEXT REFERENCES user_state_meal_plan_entry_new(id) ON DELETE SET NULL,
    meal           TEXT CHECK (meal IN ('breakfast', 'lunch', 'dinner', 'other')),
    note           TEXT NOT NULL DEFAULT '',
    added_by       TEXT NOT NULL,
    added_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    updated_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    revision       INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    removed_at     TEXT,
    done_at        TEXT,                                 -- the tick
    CONSTRAINT meal_plan_entry_states CHECK (
        (day IS NOT NULL OR kind = 'recipe')
        AND (done_at IS NULL OR (day IS NOT NULL AND kind IN ('recipe', 'leftover')))
    )
);

INSERT INTO user_state_meal_plan_entry_new
    (id, day, position, kind, recipe_id, recipe_title, servings, base_servings, scale_factor, leftover_of, meal, note, added_by, added_at, updated_at, revision, removed_at, done_at)
SELECT id, day, position, kind, recipe_id, recipe_title, servings, base_servings, scale_factor, leftover_of, meal, note, added_by, added_at, updated_at, revision, removed_at, NULL
FROM user_state_meal_plan_entry;

DROP TABLE user_state_meal_plan_entry;
ALTER TABLE user_state_meal_plan_entry_new RENAME TO user_state_meal_plan_entry;

CREATE INDEX meal_plan_entry_day_idx ON user_state_meal_plan_entry (day, position);
CREATE INDEX meal_plan_entry_leftover_idx ON user_state_meal_plan_entry (leftover_of) WHERE leftover_of IS NOT NULL;
CREATE INDEX meal_plan_entry_shelf_idx ON user_state_meal_plan_entry (position) WHERE day IS NULL;

CREATE TABLE user_state_meal_plan_feed (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    token    TEXT NOT NULL,
    made_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    made_by  TEXT NOT NULL
);
