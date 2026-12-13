-- Operation (idempotency) lookup table.
--
-- A CACHE, NOT EVIDENCE. The evidence of a completed write is its commit in the recipes
-- repository: every application commit carries Recipe-Server-Op-Id, -Caller, -Op-Type and
-- -Request-Hash trailers. This table only saves a `git log` scan on replay and status
-- lookups. It can be truncated or lost at any time: a lookup that misses here scans Git
-- (within the replay window, see service::OP_REPLAY_WINDOW_DAYS) and re-inserts what it
-- finds. Rows older than the replay window are pruned lazily.

CREATE TABLE operations (
    op_id         text PRIMARY KEY,               -- Recipe-Server-Op-Id (client key or server-generated)
    caller        text NOT NULL,                  -- Recipe-Server-Caller the key is bound to
    op_type       text NOT NULL,                  -- Recipe-Server-Op-Type (create, update, delete, tag_assign, ...)
    request_hash  text NOT NULL,                  -- Recipe-Server-Request-Hash (canonical request)
    commit_sha    text NOT NULL,                  -- the commit on the remote that carries the trailers
    committed_at  timestamptz NOT NULL,
    path          text,                           -- recipe path the operation wrote (single-recipe operations)
    revision      text,                           -- blob sha of `path` at commit_sha (NULL after a delete)
    recorded_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX operations_committed_at_idx ON operations (committed_at);
