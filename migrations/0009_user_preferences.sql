-- Per-user preferences (the web UI's colour theme: {"palette": "<id>", "mode": "auto|light|dark"}).
--
-- NOT A PROJECTION OF THE REPOSITORY. Unlike everything in schema public, this cannot be rebuilt
-- from Git, so it lives in its own schema, user_state, which scripts/rebuild-index.sh and the
-- restore drill never drop (they drop and recreate public only). Nothing here may reference an
-- object in public (no foreign keys, types or functions from it), or DROP SCHEMA public CASCADE
-- would reach it.
--
-- Because _sqlx_migrations lives in public, this migration runs again after every rebuild,
-- against the user_state table that is still there: every statement is IF NOT EXISTS, so the
-- rerun changes nothing. Never add a statement here that is not idempotent; a later change
-- to user_state needs its own migration written the same way.
--
-- Backed up with `recipe-server export-user-state` (docs/OPERATIONS.md, section 10).

CREATE SCHEMA IF NOT EXISTS user_state;

CREATE TABLE IF NOT EXISTS user_state.user_preferences (
    uid         text PRIMARY KEY,                   -- the login uid (session), never the bearer token
    prefs       jsonb NOT NULL,                     -- {"palette": "...", "mode": "..."}; other keys are kept
    updated_at  timestamptz NOT NULL DEFAULT now()
);
