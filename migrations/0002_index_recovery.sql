-- Index recovery: per-file diagnostics and explicit stale marking.
--
-- A file that cannot be indexed (for example: not valid UTF-8, or it contains a NUL byte,
-- which Postgres text cannot store) gets a row in index_diagnostics. If the file had been
-- indexed before, its last-known-good row in `recipes` is kept but marked stale, and
-- stale_blob_sha records the blob that failed. Both are cleared when the file indexes
-- cleanly again or is deleted.

ALTER TABLE recipes
    ADD COLUMN stale          boolean NOT NULL DEFAULT false,
    ADD COLUMN stale_blob_sha text;

CREATE TABLE index_diagnostics (
    path        text PRIMARY KEY,                   -- repo path of the file that failed
    blob_sha    text NOT NULL,                      -- git blob that was processed and failed
    commit_sha  text,                               -- commit the failure was recorded at
    message     text NOT NULL,
    source_text text NOT NULL,                      -- current raw text (lossy UTF-8, NUL replaced) for display
    recorded_at timestamptz NOT NULL DEFAULT now()  -- first time this blob failed
);
