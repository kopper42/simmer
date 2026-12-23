-- The meal plan (docs/MEAL_PLAN.md, section 3): the entries of the calendar, one counter row
-- that every write of the plan raises, and what a shopping list needs to be built from the
-- plan (the day and factor a recipe was last built with, and the entries a list declined).
--
-- NOT A PROJECTION OF THE REPOSITORY, like the shopping lists (migration 0017): every table
-- lives in schema user_state, which a rebuild of the index never drops. This migration runs
-- again after every rebuild, against the tables that are still there: every statement is
-- IF NOT EXISTS (or ON CONFLICT DO NOTHING). A recipe is named by its id as a soft
-- reference, with its title stored beside it.

CREATE SCHEMA IF NOT EXISTS user_state;

-- One entry of a day: a recipe with its servings, leftovers of a recipe entry, or a note.
-- `position` orders a day's entries (then added_at, then id). `removed_at` marks an entry a
-- person removed; the hourly clean-up deletes it a day later (only then does ON DELETE SET
-- NULL reach its leftovers). `meal` is not used yet.
CREATE TABLE IF NOT EXISTS user_state.meal_plan_entry (
    id             uuid PRIMARY KEY,
    day            date NOT NULL,
    position       double precision NOT NULL DEFAULT 0,
    kind           text NOT NULL CHECK (kind IN ('recipe', 'leftover', 'note')),
    recipe_id      text NOT NULL DEFAULT '',             -- soft reference; empty for a note
    recipe_title   text NOT NULL DEFAULT '',
    servings       double precision,
    base_servings  double precision,
    scale_factor   double precision NOT NULL DEFAULT 1 CHECK (scale_factor > 0),
    leftover_of    uuid REFERENCES user_state.meal_plan_entry(id) ON DELETE SET NULL,
    meal           text CHECK (meal IN ('breakfast', 'lunch', 'dinner', 'other')),
    note           text NOT NULL DEFAULT '',
    added_by       text NOT NULL,
    added_at       timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now(),
    revision       bigint NOT NULL DEFAULT 1 CHECK (revision >= 1),
    removed_at     timestamptz
);
CREATE INDEX IF NOT EXISTS meal_plan_entry_day_idx ON user_state.meal_plan_entry (day, position);
CREATE INDEX IF NOT EXISTS meal_plan_entry_leftover_idx ON user_state.meal_plan_entry (leftover_of) WHERE leftover_of IS NOT NULL;

-- One row: the plan's change counter. Every write raises it in its transaction, which also
-- makes the plan's writes wait for one another.
CREATE TABLE IF NOT EXISTS user_state.meal_plan_state (
    id          integer PRIMARY KEY CHECK (id = 1),
    change      bigint NOT NULL DEFAULT 0,
    updated_at  timestamptz NOT NULL DEFAULT now()
);
INSERT INTO user_state.meal_plan_state (id, change) VALUES (1, 0) ON CONFLICT (id) DO NOTHING;

-- A recipe on a list that came from the plan: the entry's day and the factor the plan asked
-- for when it was last built. On one list, one recipe belongs to one plan entry.
ALTER TABLE user_state.shopping_list_recipe ADD COLUMN IF NOT EXISTS plan_day date;
ALTER TABLE user_state.shopping_list_recipe ADD COLUMN IF NOT EXISTS plan_factor double precision;
CREATE UNIQUE INDEX IF NOT EXISTS shopping_list_recipe_plan_entry_idx ON user_state.shopping_list_recipe (list_id, plan_entry_id) WHERE plan_entry_id IS NOT NULL;

-- The plan entries whose recipe left a list and stays off it: removed by a person, or emptied
-- (no line of it was left). No foreign key on plan_entry_id: it is a soft reference like
-- shopping_list_recipe.plan_entry_id.
CREATE TABLE IF NOT EXISTS user_state.shopping_list_plan_declined (
    list_id        uuid NOT NULL REFERENCES user_state.shopping_list(id) ON DELETE CASCADE,
    plan_entry_id  text NOT NULL,
    why            text NOT NULL CHECK (why IN ('removed', 'emptied')),
    at             timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (list_id, plan_entry_id)
);
