-- The colour theme is a choice of the browser (localStorage `simmer-theme`), no longer saved
-- per user on the server. This drops the table that held it. The accounts
-- (user_state_accounts) stay.

DROP TABLE IF EXISTS user_state_user_preferences;
