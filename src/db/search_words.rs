//! The vocabulary of the search index (`search_words`): the whole words the search documents
//! were built from, so a typed fragment can be completed to them (`fts`, module comment).
//!
//! * Written by [`index_recipe`](super::index_recipe): the words of the very texts that go into
//!   the recipe's search document ([`super::index_write::SearchText`]), tokenised as `fts`
//!   tokenises the search box, lower-cased, without stop words and words shorter than
//!   [`fts::MIN_FRAGMENT`] or longer than [`fts::MAX_WORD`] characters, `ON CONFLICT DO
//!   NOTHING`, in the index transaction. An index run collects the words of every recipe it
//!   writes in a [`Vocabulary`] and writes them once, at its end ([`Vocabulary::write`], one
//!   statement per [`WRITE_CHUNK`] words); a caller without one writes each recipe's words
//!   with the recipe (one statement).
//! * Never thinned by a single-recipe update or delete: a word nobody uses any more completes
//!   a fragment to a term that matches nothing, and still makes a typed word a known word (so
//!   a whole word, `fts`, "Known words") until the next full reindex. A forced full reindex (an explicit full one,
//!   or a new index format) empties the table first ([`clear`]), so it holds exactly the words
//!   of the recipes indexed then.
//! * Read by [`expansions`]: one statement for all fragments of a search, a range scan of the
//!   primary key per fragment (byte order: `COLLATE "C"` on Postgres, `BINARY` on SQLite), and
//!   in the same statement a lookup of the key for the words that tell whether a typed word is
//!   a known word ([`fts::known_candidates`]).
//!
//! Every write happens in a transaction that also raises the index generation
//! (`AppService::apply_plan`), so the HTTP validators (src/routes/etag.rs) cover it.

use std::collections::BTreeSet;

use super::backend::{Conn, ConnRef, Pool};
use super::fts::{self, Expansions};
use super::index_write::SearchText;
use crate::error::AppResult;

/// The vocabulary words of one recipe's search texts, sorted and each once.
pub(super) fn words_of(search: &SearchText) -> Vec<String> {
    let mut v = Vocabulary::default();
    v.add(search);
    v.0.into_iter().collect()
}

/// Words per statement of [`Vocabulary::write`].
pub const WRITE_CHUNK: usize = 5_000;

/// The words of the recipes one index run has written, sorted and each once, to be written
/// in one go at the end of the run (in its transaction).
#[derive(Debug, Default)]
pub struct Vocabulary(BTreeSet<String>);

impl Vocabulary {
    pub(super) fn add(&mut self, search: &SearchText) {
        for text in [&search.title, &search.description, &search.ingredients, &search.labels, &search.steps, &search.cookware] {
            self.0.extend(fts::tokens(text).into_iter().filter_map(fts::vocabulary_word));
        }
    }

    pub(super) fn merge(&mut self, other: Vocabulary) {
        self.0.extend(other.0);
    }

    /// Distinct words collected.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Add the collected words to `search_words` (words already there are left alone).
    pub async fn write(self, conn: &mut Conn) -> AppResult<()> {
        let words: Vec<String> = self.0.into_iter().collect();
        for chunk in words.chunks(WRITE_CHUNK) {
            insert_words(conn, chunk).await?;
        }
        Ok(())
    }
}

/// Add the words of one recipe (one statement; words already there are left alone).
pub(super) async fn insert(conn: &mut Conn, search: &SearchText) -> AppResult<()> {
    insert_words(conn, &words_of(search)).await
}

async fn insert_words(conn: &mut Conn, words: &[String]) -> AppResult<()> {
    if words.is_empty() {
        return Ok(());
    }
    match conn.kind() {
        ConnRef::Pg(c) => {
            sqlx::query("INSERT INTO search_words (word) SELECT unnest($1::text[]) ON CONFLICT DO NOTHING").bind(words).execute(&mut *c).await?;
        }
        ConnRef::Sqlite(c) => {
            sqlx::query("INSERT OR IGNORE INTO search_words (word) SELECT value FROM json_each($1)")
                .bind(super::sqlite::json_list(words))
                .execute(&mut *c)
                .await?;
        }
    }
    Ok(())
}

/// Empty the vocabulary (a forced full reindex, before it writes every recipe again).
pub async fn clear(conn: &mut Conn) -> AppResult<()> {
    on_conn!(conn, |c| sqlx::query("DELETE FROM search_words").execute(&mut *c).await.map(|r| r.rows_affected()))?;
    Ok(())
}

/// The first string after every string that starts with `f`, in byte (code point) order: `f`
/// with its last character raised by one. `None` when there is no such character (then the
/// fragment is not completed).
fn upper_bound(f: &str) -> Option<String> {
    let mut chars: Vec<char> = f.chars().collect();
    let last = chars.pop()?;
    let mut code = last as u32 + 1;
    let next = loop {
        if code > char::MAX as u32 {
            return None;
        }
        if let Some(c) = char::from_u32(code) {
            break c;
        }
        code += 1; // past the surrogates
    };
    chars.push(next);
    Some(chars.into_iter().collect())
}

/// The search text of a list or facet query, read once per request: parsed and checked against
/// the limits ([`fts::read`]), and what the vocabulary says about its words ([`expansions`]).
pub(super) struct Prepared {
    pub parsed: fts::Parsed,
    pub ex: Expansions,
}

/// The search text of a list or facet query, prepared ([`Prepared`]); `None` without one
/// (no `q`, or only white space). Every search of the recipe list and the facets, on both
/// backends and from every entry (HTTP, MCP), passes here, so this is where the limits of
/// [`fts::read`] hold: a text over one is a 400 before any statement is run.
pub(super) async fn prepare(pool: &Pool, q: &crate::models::ListQuery) -> AppResult<Option<Prepared>> {
    let Some(t) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    let parsed = fts::read(t)?;
    let ex = expansions(pool, &parsed).await?;
    Ok(Some(Prepared { parsed, ex }))
}

/// The completions of every fragment of `query` ([`fts::fragments`]): up to
/// [`fts::MAX_EXPANSIONS`] words per fragment, the shortest first, then in byte order; and
/// which of its [`fts::known_candidates`] the vocabulary holds. One statement; none when the
/// search has no fragment.
pub(super) async fn expansions(pool: &Pool, query: &fts::Parsed) -> AppResult<Expansions> {
    let mut out = Expansions::new();
    let ranges: Vec<(String, String)> = fts::fragments(query).into_iter().filter_map(|f| upper_bound(&f).map(|hi| (f, hi))).collect();
    let candidates = fts::known_candidates(query);
    if ranges.is_empty() && candidates.is_empty() {
        return Ok(out);
    }
    let limit = fts::MAX_EXPANSIONS as i64;
    // (fragment, word): a completion of the fragment; (NULL, word): a known candidate
    let rows: Vec<(Option<String>, String)> = match pool {
        Pool::Pg(p) => {
            let (lo, hi): (Vec<String>, Vec<String>) = ranges.into_iter().unzip();
            sqlx::query_as(
                "SELECT f.lo, w.word FROM unnest($1::text[], $2::text[]) AS f(lo, hi)
                 CROSS JOIN LATERAL (SELECT s.word FROM search_words s
                                      WHERE s.word >= f.lo COLLATE \"C\" AND s.word < f.hi COLLATE \"C\"
                                      ORDER BY length(s.word), s.word COLLATE \"C\" LIMIT $3) w
                 UNION ALL
                 SELECT NULL::text, s.word FROM search_words s WHERE s.word = ANY($4::text[])",
            )
            .bind(&lo)
            .bind(&hi)
            .bind(limit)
            .bind(&candidates)
            .fetch_all(p)
            .await?
        }
        Pool::Sqlite(db) => {
            let pairs = serde_json::to_string(&ranges).expect("strings serialize");
            sqlx::query_as(
                "SELECT lo, word FROM (
                     SELECT json_extract(f.value, '$[0]') AS lo, s.word,
                            row_number() OVER (PARTITION BY f.key ORDER BY length(s.word), s.word) AS n
                     FROM json_each($1) f JOIN search_words s ON s.word >= json_extract(f.value, '$[0]') AND s.word < json_extract(f.value, '$[1]'))
                 WHERE n <= $2
                 UNION ALL
                 SELECT NULL, word FROM search_words WHERE word IN (SELECT value FROM json_each($3))",
            )
            .bind(pairs)
            .bind(limit)
            .bind(super::sqlite::json_list(&candidates))
            .fetch_all(&db.pool)
            .await?
        }
    };
    for (f, w) in rows {
        match f {
            Some(f) => out.add_completion(f, w),
            None => out.add_known(w),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_upper_bound_follows_every_word_with_the_prefix() {
        assert_eq!(upper_bound("roa").as_deref(), Some("rob"));
        assert_eq!(upper_bound("ro9").as_deref(), Some("ro:"));
        assert_eq!(upper_bound("cr\u{d7ff}").as_deref(), Some("cr\u{e000}"));
        assert_eq!(upper_bound("x\u{10ffff}"), None);
        assert_eq!(upper_bound(""), None);
        for w in ["roast", "roasting", "roa", "roa\u{10ffff}"] {
            assert!(w >= "roa" && w < "rob");
        }
    }
}
