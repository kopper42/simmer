-- The places each user name has logged in from (docs/LOGIN.md, "Too many attempts"): per
-- name, the client address keys (an IPv4 address, or the /64 network of an IPv6 address) of
-- its recent successful logins. A login attempt from such a key is not counted against the
-- limit per name across all addresses, so a stranger who keeps a name refused cannot keep its
-- owner out at home. The server keeps at most 32 keys per name and ignores a key whose last
-- successful login is older than 180 days (`src/auth.rs`, `KNOWN_ADDR_*`).
--
-- These are addresses of people: no API shows them and no backup or export of the accounts
-- carries them. A removed account's rows go with it.
--
-- NOT A PROJECTION OF THE REPOSITORY: it lives in schema user_state, which a rebuild of the
-- index never drops, so the migration runs again after every rebuild: IF NOT EXISTS
-- throughout. `last_ok` is in seconds since 1970 (UTC).

CREATE SCHEMA IF NOT EXISTS user_state;

CREATE TABLE IF NOT EXISTS user_state.login_known_address (
    name_key  text NOT NULL,
    addr_key  text NOT NULL,
    last_ok   bigint NOT NULL,
    PRIMARY KEY (name_key, addr_key)
);
