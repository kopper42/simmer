-- The cache of what is known about ingredients the built-in density table does not know
-- (docs/MCP.md, "Weights"; src/density.rs): one row per normalised ingredient name, either a
-- density in g/ml with a liquid flag, the key of a table entry it is the same as, or the
-- verdict that it is not sensibly weighed. Written by a lookup the AI model answered (source
-- ai, with the model's name) or by an administrator (source admin). The built-in table always
-- wins over a row here.
--
-- NOT A PROJECTION OF THE REPOSITORY, like the accounts (migration 0011): it lives in schema
-- user_state, which a rebuild of the index (DROP SCHEMA public) never drops. Because
-- _sqlx_migrations lives in public, this migration runs again after every rebuild, against the
-- table that is still there: every statement is IF NOT EXISTS.

CREATE SCHEMA IF NOT EXISTS user_state;

CREATE TABLE IF NOT EXISTS user_state.density_cache (
    name_key    text PRIMARY KEY,                 -- the normalised name (src/density.rs: name_key)
    verdict     text NOT NULL CHECK (verdict IN ('density', 'same_as', 'not_weighed')),
    density     double precision CHECK (density IS NULL OR (density >= 0.1 AND density <= 1.6)),
    table_key   text,                             -- verdict same_as: the table entry's key
    liquid      boolean,                          -- verdict density: poured like a liquid
    source      text NOT NULL CHECK (source IN ('ai', 'admin')),
    model       text,                             -- source ai: the model that answered
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CHECK ((verdict = 'density') = (density IS NOT NULL AND liquid IS NOT NULL)),
    CHECK ((verdict = 'same_as') = (table_key IS NOT NULL))
);
