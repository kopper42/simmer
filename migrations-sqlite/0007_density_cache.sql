-- The cache of what is known about ingredients the built-in density table does not know; the
-- same as the Postgres migration 0016 (../migrations/0016_density_cache.sql, which explains it).
-- User state (the `user_state` schema of the Postgres database): never emptied by an index
-- rebuild. Times are text, UTC, like the accounts.
CREATE TABLE user_state_density_cache (
    name_key    TEXT PRIMARY KEY,
    verdict     TEXT NOT NULL CHECK (verdict IN ('density', 'same_as', 'not_weighed')),
    density     REAL CHECK (density IS NULL OR (density >= 0.1 AND density <= 1.6)),
    table_key   TEXT,
    liquid      INTEGER CHECK (liquid IS NULL OR liquid IN (0, 1)),
    source      TEXT NOT NULL CHECK (source IN ('ai', 'admin')),
    model       TEXT,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    CHECK ((verdict = 'density') = (density IS NOT NULL AND liquid IS NOT NULL)),
    CHECK ((verdict = 'same_as') = (table_key IS NOT NULL))
);
