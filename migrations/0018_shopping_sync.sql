-- Shopping lists, the sync engine (docs/SHOPPING_LISTS.md section 6, src/shopping_sync/): what
-- the dispatcher of `simmer serve` needs beyond migration 0017.
--
-- * shopping_sync_link loses its foreign key to shopping_item. Clearing the cart and joining an
--   extra line delete lines for good; with the cascade their links went with them, and the
--   dispatcher could no longer tell which remote items to delete. A link now outlives its line
--   until the dispatcher has dealt with the remote item.
-- * shopping_sync_link.owned: true for an item Simmer created there, false for one it adopted
--   (an item that was in the remote list, or was added there). Simmer deletes only what it owns.
-- * shopping_sync_link.pushed_category: the category (the aisle) last sent, for a destination
--   that has categories, so a line moved to another aisle is sent again.
-- * shopping_list_destination.dirty_change / pushed_change: the newest outbox id seen for the
--   list, and the newest whose state was pushed. More seen than pushed is work to do, kept per
--   list, so the outbox cursor can move on while one list fails.
-- * shopping_list_destination.pull_now: an administrator or a person asked for a sync.
-- * one Simmer list per remote list (unique remote_list);
-- * the outbox read by list and id (the changes endpoint and the pending status).
--
-- User state like 0017: every statement is IF NOT EXISTS / IF EXISTS, because this runs again
-- after every rebuild of the index.

ALTER TABLE user_state.shopping_sync_link DROP CONSTRAINT IF EXISTS shopping_sync_link_item_id_fkey;
ALTER TABLE user_state.shopping_sync_link ADD COLUMN IF NOT EXISTS owned boolean NOT NULL DEFAULT true;
ALTER TABLE user_state.shopping_sync_link ADD COLUMN IF NOT EXISTS pushed_category text;

ALTER TABLE user_state.shopping_list_destination ADD COLUMN IF NOT EXISTS dirty_change bigint NOT NULL DEFAULT 0;
ALTER TABLE user_state.shopping_list_destination ADD COLUMN IF NOT EXISTS pushed_change bigint NOT NULL DEFAULT 0;
ALTER TABLE user_state.shopping_list_destination ADD COLUMN IF NOT EXISTS pull_now boolean NOT NULL DEFAULT false;
CREATE UNIQUE INDEX IF NOT EXISTS shopping_list_destination_remote_idx ON user_state.shopping_list_destination (remote_list);

CREATE INDEX IF NOT EXISTS shopping_outbox_list_idx ON user_state.shopping_outbox (list_id, id);
