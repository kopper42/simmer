-- The sync engine's additions to the shopping tables; the same as the Postgres migration 0018
-- (../migrations/0018_shopping_sync.sql, which explains them). SQLite cannot drop a foreign key,
-- so the link table is made again without it.

CREATE TABLE user_state_shopping_sync_link_new (
    item_id            TEXT PRIMARY KEY,
    remote_list        TEXT NOT NULL,
    remote_id          TEXT NOT NULL,
    remote_etag        TEXT,
    synced_at          TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')),
    pushed_title       TEXT NOT NULL,
    pushed_checked     INTEGER NOT NULL DEFAULT 0 CHECK (pushed_checked IN (0, 1)),
    pushed_note        TEXT,
    remote_checked_at  TEXT,
    owned              INTEGER NOT NULL DEFAULT 1 CHECK (owned IN (0, 1)),
    pushed_category    TEXT
);
INSERT INTO user_state_shopping_sync_link_new (item_id, remote_list, remote_id, remote_etag, synced_at, pushed_title, pushed_checked, pushed_note, remote_checked_at)
    SELECT item_id, remote_list, remote_id, remote_etag, synced_at, pushed_title, pushed_checked, pushed_note, remote_checked_at FROM user_state_shopping_sync_link;
DROP TABLE user_state_shopping_sync_link;
ALTER TABLE user_state_shopping_sync_link_new RENAME TO user_state_shopping_sync_link;
CREATE UNIQUE INDEX shopping_sync_link_remote_idx ON user_state_shopping_sync_link (remote_list, remote_id);

ALTER TABLE user_state_shopping_list_destination ADD COLUMN dirty_change INTEGER NOT NULL DEFAULT 0;
ALTER TABLE user_state_shopping_list_destination ADD COLUMN pushed_change INTEGER NOT NULL DEFAULT 0;
ALTER TABLE user_state_shopping_list_destination ADD COLUMN pull_now INTEGER NOT NULL DEFAULT 0 CHECK (pull_now IN (0, 1));
CREATE UNIQUE INDEX shopping_list_destination_remote_idx ON user_state_shopping_list_destination (remote_list);

CREATE INDEX shopping_outbox_list_idx ON user_state_shopping_outbox (list_id, id);
