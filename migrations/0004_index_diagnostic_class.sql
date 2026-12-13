-- Per-file index diagnostics: a machine-readable class, a severity, and the commit that last
-- changed the file, so a reader of /api/sync/status (or list_diagnostics) can find and fix it.
--
-- class:       rejected_path | not_regular_file | too_large | invalid_utf8 | nul_byte | parse
--              | database | search_truncated   ('unknown' for rows written before this migration)
-- severity:    'error'   - the file is not indexed (an older row may be served, marked stale)
--              'warning' - the file is indexed, with a caveat (e.g. truncated search document)
-- file_commit: commit that last changed the path, as of commit_sha
ALTER TABLE index_diagnostics
    ADD COLUMN class       text NOT NULL DEFAULT 'unknown',
    ADD COLUMN severity    text NOT NULL DEFAULT 'error',
    ADD COLUMN file_commit text;
