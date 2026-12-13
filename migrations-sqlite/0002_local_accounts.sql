-- Local accounts: people who log in with a name and a password kept by this server
-- (docs/LOGIN.md). The password is stored as an Argon2id hash in PHC string form; the
-- password itself is never stored.
--
-- User state (the `user_state` schema of the Postgres database): never emptied by an index
-- rebuild. Backed up with `simmer export-user-state` (hashes only).
CREATE TABLE user_state_accounts (
    name_key       TEXT PRIMARY KEY,
    name           TEXT NOT NULL,
    password_hash  TEXT NOT NULL,
    role           TEXT NOT NULL CHECK (role IN ('user', 'admin')),
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    updated_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
