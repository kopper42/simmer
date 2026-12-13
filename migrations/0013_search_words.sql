-- The vocabulary of the search index (src/db/search_words.rs): the distinct lower-cased
-- words of the texts that make up the recipes' search documents, so the search box can
-- complete a typed fragment ("roasti") to the whole words it may be ("roasting") and match
-- those as well as the prefix (src/db/fts.rs). Filled by the reindex that index format 11
-- starts by itself; until then it is empty and search works as before. Additive only.
--
-- COLLATE "C": the fragment lookup is a range scan of the key in byte order
-- (`word >= 'roasti' AND word < 'roastj'`), which needs the key's order to be byte order.

CREATE TABLE search_words (
    word text COLLATE "C" PRIMARY KEY
);
