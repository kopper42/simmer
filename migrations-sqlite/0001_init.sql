-- SQLite schema of the index and the user state: one starting schema, equivalent to the
-- Postgres migrations 0001..0010 (../migrations). Applied files are checksummed: never edit
-- this file once it is released; add a new one.
--
-- How the Postgres types are stored here (see src/db/sqlite.rs):
--   uuid         TEXT, hyphenated lowercase
--   jsonb        TEXT holding JSON (read with the json1 functions)
--   text[]       TEXT holding a JSON array
--   timestamptz  TEXT, UTC, always 'YYYY-MM-DDTHH:MM:SS.ffffffZ' (so text order is time order)
--   boolean      INTEGER 0 / 1
--   tsvector     the FTS5 table recipes_fts
-- Text compares byte by byte (BINARY, the default), which is code-point order: what
-- COLLATE "C" gives on Postgres. SQLite's lower() and LIKE only know ASCII letters, so the
-- columns ending in _key hold the lowercase form made by the server (Unicode-aware), and
-- case-insensitive matching uses those.

CREATE TABLE recipes (
    seq            INTEGER PRIMARY KEY,              -- rowid; the key of the row in recipes_fts
    path           TEXT NOT NULL UNIQUE,             -- path of the .cook file inside the repo: the key of a file
    id             TEXT NOT NULL,                    -- the id this file claims (persistent, or path-derived)
    id_source      TEXT NOT NULL CHECK (id_source IN ('persistent', 'path')),
    id_state       TEXT NOT NULL DEFAULT 'unique' CHECK (id_state IN ('unique', 'winner', 'loser', 'ambiguous', 'shadowed')),
    id_error       TEXT,
    slug           TEXT NOT NULL,
    title          TEXT NOT NULL,
    title_key      TEXT NOT NULL,                    -- lowercase title
    description    TEXT,
    description_key TEXT NOT NULL DEFAULT '',        -- lowercase description ('' when there is none)
    servings       INTEGER,
    servings_text  TEXT,
    prep_minutes   INTEGER,
    cook_minutes   INTEGER,
    total_minutes  INTEGER,
    source         TEXT,
    metadata       TEXT NOT NULL DEFAULT '{}',
    body           TEXT NOT NULL,
    source_text    TEXT NOT NULL,
    content_hash   TEXT NOT NULL,
    blob_sha       TEXT NOT NULL,
    commit_sha     TEXT,
    stale          INTEGER NOT NULL DEFAULT 0,
    stale_blob_sha TEXT,
    image_path     TEXT,
    image_generated INTEGER NOT NULL DEFAULT 0,
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    updated_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
CREATE INDEX recipes_id_idx ON recipes (id);
CREATE INDEX recipes_slug_idx ON recipes (slug);
CREATE INDEX recipes_hash_idx ON recipes (content_hash);

-- Full-text search. Three weighted columns, like the A / B / C weights of the Postgres
-- tsvector: title; description, ingredients and labels; steps and cookware. The row id is
-- recipes.seq. The rank is bm25 with the weights 10 : 4 : 2 (ts_rank's defaults for
-- A : B : C are 1.0 : 0.4 : 0.2). Words are stemmed (porter) and compared without regard to
-- case; accents are kept, as on Postgres.
CREATE VIRTUAL TABLE recipes_fts USING fts5 (
    title, labels, body,
    tokenize = 'porter unicode61 remove_diacritics 0'
);
INSERT INTO recipes_fts (recipes_fts, rank) VALUES ('rank', 'bm25(10.0, 4.0, 2.0)');
CREATE TRIGGER recipes_fts_delete AFTER DELETE ON recipes BEGIN
    DELETE FROM recipes_fts WHERE rowid = old.seq;
END;

CREATE TABLE ingredients (
    id             INTEGER PRIMARY KEY,
    recipe_path    TEXT NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position       INTEGER NOT NULL,
    step_position  INTEGER,
    quantity       TEXT,
    quantity_value REAL,
    unit           TEXT,
    name           TEXT NOT NULL,
    name_key       TEXT NOT NULL,                    -- trimmed lowercase name
    note           TEXT,
    modifiers      TEXT NOT NULL DEFAULT ''
);
CREATE INDEX ingredients_recipe_idx ON ingredients (recipe_path, position);
CREATE INDEX ingredients_name_key_idx ON ingredients (name_key);

CREATE TABLE cookware (
    id            INTEGER PRIMARY KEY,
    recipe_path   TEXT NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position      INTEGER NOT NULL,
    step_position INTEGER,
    name          TEXT NOT NULL,
    quantity      TEXT
);
CREATE INDEX cookware_recipe_idx ON cookware (recipe_path, position);

CREATE TABLE steps (
    id            INTEGER PRIMARY KEY,
    recipe_path   TEXT NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position      INTEGER NOT NULL,
    section_name  TEXT,
    text          TEXT NOT NULL,
    segments      TEXT NOT NULL,
    timer_seconds INTEGER
);
CREATE INDEX steps_recipe_idx ON steps (recipe_path, position);

CREATE TABLE timers (
    id            INTEGER PRIMARY KEY,
    recipe_path   TEXT NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    position      INTEGER NOT NULL,
    step_position INTEGER,
    name          TEXT,
    quantity      TEXT,
    unit          TEXT,
    seconds       INTEGER
);
CREATE INDEX timers_recipe_idx ON timers (recipe_path, position);

CREATE TABLE tags (
    id       INTEGER PRIMARY KEY,
    name     TEXT NOT NULL,
    name_key TEXT NOT NULL,                          -- lowercase name: one row per (kind, name_key)
    kind     TEXT NOT NULL DEFAULT 'tag' CHECK (kind IN ('tag', 'category')),
    declared INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX tags_kind_name_idx ON tags (kind, name_key);

CREATE TABLE recipe_tags (
    recipe_path TEXT    NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    tag_id      INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    name        TEXT    NOT NULL,                    -- the spelling this recipe uses
    PRIMARY KEY (recipe_path, tag_id)
);
CREATE INDEX recipe_tags_tag_idx ON recipe_tags (tag_id);

CREATE TABLE recipe_images (
    recipe_path   TEXT NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    role          TEXT NOT NULL CHECK (role IN ('main', 'gallery', 'step')),
    position      INTEGER NOT NULL,
    step_position INTEGER,
    image_path    TEXT NOT NULL,
    hash          TEXT NOT NULL
);
CREATE UNIQUE INDEX recipe_images_key ON recipe_images (recipe_path, role, COALESCE(step_position, -1), position);
CREATE INDEX recipe_images_hash ON recipe_images (hash);

CREATE TABLE image_files (
    path      TEXT PRIMARY KEY,
    hash      TEXT NOT NULL,
    is_thumb  INTEGER NOT NULL,
    blob_sha  TEXT NOT NULL,
    bytes     INTEGER NOT NULL,
    width     INTEGER,
    height    INTEGER
);
CREATE INDEX image_files_hash ON image_files (hash);

CREATE TABLE repo_state (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);

CREATE TABLE index_diagnostics (
    path        TEXT PRIMARY KEY,
    blob_sha    TEXT NOT NULL,
    commit_sha  TEXT,
    message     TEXT NOT NULL,
    source_text TEXT NOT NULL,
    recorded_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    class       TEXT NOT NULL DEFAULT 'unknown',
    severity    TEXT NOT NULL DEFAULT 'error',
    file_commit TEXT
);

CREATE TABLE identity_diagnostics (
    path        TEXT NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    class       TEXT NOT NULL,
    severity    TEXT NOT NULL,
    recipe_id   TEXT,
    paths       TEXT NOT NULL DEFAULT '[]',
    winner      TEXT,
    message     TEXT NOT NULL,
    commit_sha  TEXT,
    PRIMARY KEY (path, class)
);

-- Operational state, not part of the rebuildable index.

CREATE TABLE session_epochs (
    uid        TEXT PRIMARY KEY,
    epoch      INTEGER NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
INSERT INTO session_epochs (uid, epoch) VALUES ('*', (random() & 9223372036854775807) % 9000000000000000 + 1);

CREATE TABLE operations (
    op_id         TEXT PRIMARY KEY,
    caller        TEXT NOT NULL,
    op_type       TEXT NOT NULL,
    request_hash  TEXT NOT NULL,
    commit_sha    TEXT NOT NULL,
    committed_at  TEXT NOT NULL,
    path          TEXT,
    revision      TEXT,
    recorded_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
CREATE INDEX operations_committed_at_idx ON operations (committed_at);

-- User state: the `user_state` schema of the Postgres database. SQLite has no schemas, so
-- the tables carry the prefix. They are never emptied by an index rebuild.
CREATE TABLE user_state_user_preferences (
    uid         TEXT PRIMARY KEY,
    prefs       TEXT NOT NULL,
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now'))
);
