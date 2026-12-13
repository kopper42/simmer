-- The vocabulary of the search index; the same as the Postgres migration 0013
-- (../migrations/0013_search_words.sql, which explains it). The key's BINARY collation is
-- byte order, which the fragment lookup's range scan needs.

CREATE TABLE search_words (
    word TEXT PRIMARY KEY
) WITHOUT ROWID;
