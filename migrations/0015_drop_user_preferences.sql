-- The colour theme is a choice of the browser (localStorage `simmer-theme`), no longer saved
-- per user on the server: PUT /api/me/preferences and `preferences` in GET /api/me are gone.
-- This drops the table that held it (migration 0009). Schema user_state stays: it holds the
-- local accounts (migration 0011).
--
-- IF EXISTS: like 0009 and 0011, this may run again after a rebuild of the index (DROP SCHEMA
-- public also drops the migration history), against a user_state schema that is still there.

DROP TABLE IF EXISTS user_state.user_preferences;
