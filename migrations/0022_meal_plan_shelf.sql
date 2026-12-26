-- The second version of the meal plan (docs/MEAL_PLAN.md, section 14.8): entries without a
-- day (the shelf, "Sometime"), the tick (`done_at`: a recipe cooked or leftovers eaten), the
-- check that keeps the states of an entry, an index for the shelf's order, and the one row of
-- the calendar feed's token (used by a later step; made here so that it needs no migration of
-- its own).
--
-- NOT A PROJECTION OF THE REPOSITORY: schema user_state, which a rebuild of the index never
-- drops, so this migration runs again after every rebuild, against the tables that are still
-- there. Every statement can run twice: DROP NOT NULL is a no-op on a nullable column,
-- ADD COLUMN and CREATE are IF NOT EXISTS, and the check (ADD CONSTRAINT has no IF NOT
-- EXISTS) is added inside a guard that looks for it first.

CREATE SCHEMA IF NOT EXISTS user_state;

-- No day: the entry is on the shelf. Only a recipe entry can be there, and without a tick.
ALTER TABLE user_state.meal_plan_entry ALTER COLUMN day DROP NOT NULL;

-- The tick: when a recipe was marked cooked or leftovers eaten; null when not ticked.
ALTER TABLE user_state.meal_plan_entry ADD COLUMN IF NOT EXISTS done_at timestamptz;

-- The states of an entry: no day only for a recipe; a tick only for a recipe or leftovers
-- that has a day.
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'meal_plan_entry_states' AND conrelid = 'user_state.meal_plan_entry'::regclass
    ) THEN
        ALTER TABLE user_state.meal_plan_entry ADD CONSTRAINT meal_plan_entry_states CHECK (
            (day IS NOT NULL OR kind = 'recipe')
            AND (done_at IS NULL OR (day IS NOT NULL AND kind IN ('recipe', 'leftover')))
        );
    END IF;
END
$$;

-- The shelf's order (its entries have no day; `position` orders them as it orders a day).
CREATE INDEX IF NOT EXISTS meal_plan_entry_shelf_idx ON user_state.meal_plan_entry (position) WHERE day IS NULL;

-- One row: the secret part of the calendar feed's address, who made it and when. Not written
-- to a backup.
CREATE TABLE IF NOT EXISTS user_state.meal_plan_feed (
    id       integer PRIMARY KEY CHECK (id = 1),
    token    text NOT NULL,
    made_at  timestamptz NOT NULL DEFAULT now(),
    made_by  text NOT NULL
);
