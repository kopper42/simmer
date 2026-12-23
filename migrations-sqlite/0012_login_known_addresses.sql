-- The places each user name has logged in from: the SQLite form of the PostgreSQL migration
-- 0021 (see there). These are addresses of people: no API shows them and no backup or export
-- of the accounts carries them. `last_ok` is in seconds since 1970 (UTC).

CREATE TABLE user_state_login_known_address (
    name_key  TEXT NOT NULL,
    addr_key  TEXT NOT NULL,
    last_ok   INTEGER NOT NULL,
    PRIMARY KEY (name_key, addr_key)
);
