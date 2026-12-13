-- Local accounts: people who log in with a name and a password kept by this server
-- (docs/LOGIN.md). The password is stored as an Argon2id hash in PHC string form; the
-- password itself is never stored.
--
-- NOT A PROJECTION OF THE REPOSITORY, like user_state.user_preferences (migration 0009): it
-- lives in schema user_state, which a rebuild of the index (DROP SCHEMA public) never drops,
-- and nothing here references an object in public.
--
-- Because _sqlx_migrations lives in public, this migration runs again after every rebuild,
-- against the table that is still there: every statement is IF NOT EXISTS, so the rerun
-- changes nothing. Never add a statement here that is not idempotent.
--
-- Backed up with `simmer export-user-state` (hashes only).

CREATE SCHEMA IF NOT EXISTS user_state;

CREATE TABLE IF NOT EXISTS user_state.accounts (
    name_key       text PRIMARY KEY,                   -- the name in lowercase: names compare without case
    name           text NOT NULL,                      -- the name as it was typed when the account was made
    password_hash  text NOT NULL,                      -- $argon2id$v=19$m=...,t=...,p=...$salt$hash
    role           text NOT NULL CHECK (role IN ('user', 'admin')),
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now()   -- last change of the password or the role
);
