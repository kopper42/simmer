//! The list and facet queries as they were before they were rewritten for speed (performance
//! plan 1.1, items 3 to 6), kept only so the tests can prove the rewrites return the same:
//! `tests/search_parity.rs` runs both on a generated corpus and compares hits, order, `total`
//! and facet rows. The text condition is the current one (whole words and word prefixes),
//! so the comparison is about the query shape alone. The summary columns are today's except
//! `id_conflict_paths`, which is the lookup it was before item 5. Never used by the server.
//!
//! Also the reads that plan 2.2 replaced, for `tests/read_path_parity.rs`: the duplicate
//! check's full scan ([`duplicate_candidates`]), the `author` summary column computed from
//! the metadata on every read ([`authors`]), and the label spellings of every label
//! ([`label_spellings`]).

use sqlx::Row;

use super::super::backend::RowX;
use super::super::{search_text, search_words, sqlite, summary_from_row, Pool, SearchText, SUMMARY_COLS};
use crate::error::AppResult;
use super::super::{DuplicateCandidate, LabelSpelling};
use crate::models::{ListQuery, RecipeList};

/// The summary columns before `id_conflict_paths` skipped its lookup for `unique` rows.
fn old_summary_cols(cols: &str, guarded: &str, old: &str) -> String {
    assert!(cols.contains(guarded), "the id_conflict_paths column changed; update the reference");
    cols.replace(guarded, old)
}

fn old_pg_cols() -> String {
    old_summary_cols(
        SUMMARY_COLS,
        "CASE WHEN r.id_state = 'unique' THEN '{}'::text[]
         ELSE COALESCE((SELECT array_agg(o.path ORDER BY o.path COLLATE \"C\") FROM recipes o
              WHERE o.id = r.id AND o.path <> r.path AND o.id_source = 'persistent' AND r.id_source = 'persistent'), '{}') END",
        "COALESCE((SELECT array_agg(o.path ORDER BY o.path COLLATE \"C\") FROM recipes o
              WHERE o.id = r.id AND o.path <> r.path AND o.id_source = 'persistent' AND r.id_source = 'persistent'), '{}')",
    )
}

fn old_sqlite_cols() -> String {
    old_summary_cols(
        sqlite::SUMMARY_COLS,
        "CASE WHEN r.id_state = 'unique' THEN '[]'
         ELSE (SELECT json_group_array(o.path ORDER BY o.path) FROM recipes o
      WHERE o.id = r.id AND o.path <> r.path AND o.id_source = 'persistent' AND r.id_source = 'persistent') END",
        "(SELECT json_group_array(o.path ORDER BY o.path) FROM recipes o
      WHERE o.id = r.id AND o.path <> r.path AND o.id_source = 'persistent' AND r.id_source = 'persistent')",
    )
}

/// `list_recipes` before the rewrite: every filter written into the statement, the summary
/// columns computed for every matching row before the page is cut.
pub async fn list_recipes(pool: &Pool, q: &ListQuery) -> AppResult<RecipeList> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);
    let whole = pool;
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => {
            let pool = &db.pool;
            let text = q.q.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let tags = q.tag_filters();
            let category = q.category.as_deref().filter(|s| !s.trim().is_empty()).map(str::to_lowercase);
            let ingredient = q.ingredient.as_deref().filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_lowercase());
            let s = sqlite::search(text.as_deref(), 7, &search_words::expansions_of(whole, q).await?);
            let sql = format!(
                "{with}SELECT {cols}, count(*) OVER() AS total
                 FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path{join}
                 WHERE ({condition})
                   AND (SELECT count(*) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                        WHERE rt.recipe_path = r.path AND t.kind = 'tag' AND t.name_key IN (SELECT value FROM json_each($1))) = $2
                   AND ($3 IS NULL OR EXISTS (SELECT 1 FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                        WHERE rt.recipe_path = r.path AND t.kind = 'category' AND t.name_key = $3))
                   AND ($4 IS NULL OR EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = $4))
                 ORDER BY {rank} DESC, r.title_key, r.path
                 LIMIT $5 OFFSET $6",
                cols = old_sqlite_cols(),
                with = s.with,
                join = s.join,
                condition = s.condition,
                rank = s.rank,
            );
            let mut query =
                sqlx::query(sqlx::AssertSqlSafe(sql)).bind(sqlite::json_list(&tags)).bind(tags.len() as i64).bind(&category).bind(&ingredient).bind(limit).bind(offset);
            for b in &s.binds {
                query = query.bind(b);
            }
            let rows = query.fetch_all(pool).await?;
            let total = rows.first().map(|r| r.i64("total")).unwrap_or(0);
            return Ok(RecipeList { total, limit, offset, recipes: rows.iter().map(summary_from_row).collect() });
        }
    };
    let text = match search_text(whole, q).await? {
        SearchText::None => None,
        SearchText::Query(t) => Some(t),
        SearchText::NoTerm => return Ok(RecipeList { total: 0, limit, offset, recipes: vec![] }),
    };
    let sql = format!(
        "SELECT {cols}, count(*) OVER() AS total
         FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path
         WHERE ($1::text IS NULL OR r.search_doc @@ to_tsquery('english', $1))
           AND (SELECT count(*) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                WHERE rt.recipe_path = r.path AND t.kind = 'tag' AND lower(t.name) = ANY($2)) = cardinality($2)
           AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                WHERE rt.recipe_path = r.path AND t.kind = 'category' AND lower(t.name) = lower($3)))
           AND ($4::text IS NULL OR EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = lower(trim($4))))
         ORDER BY (CASE WHEN $1::text IS NULL THEN 0 ELSE ts_rank(r.search_doc, to_tsquery('english', $1)) END) DESC,
                  lower(r.title), r.path
         LIMIT $5 OFFSET $6",
        cols = old_pg_cols(),
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&text)
        .bind(q.tag_filters())
        .bind(q.category.as_deref().filter(|s| !s.trim().is_empty()))
        .bind(q.ingredient.as_deref().filter(|s| !s.trim().is_empty()))
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;
    let total = rows.first().map(|r| r.get::<i64, _>("total")).unwrap_or(0);
    Ok(RecipeList { total, limit, offset, recipes: rows.iter().map(summary_from_row).collect() })
}

/// `facet_rows` before the rewrite: two correlated subqueries per recipe. One row per
/// matching recipe: its lowercase tag names and category names.
pub async fn facet_rows(pool: &Pool, q: &ListQuery) -> AppResult<Vec<(Vec<String>, Vec<String>)>> {
    let whole = pool;
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => {
            let text = q.q.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let ingredient = q.ingredient.as_deref().filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_lowercase());
            let s = sqlite::search(text.as_deref(), 2, &search_words::expansions_of(whole, q).await?);
            let sql = format!(
                "{with}SELECT (SELECT json_group_array(t.name_key) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                                WHERE rt.recipe_path = r.path AND t.kind = 'tag') AS tags,
                               (SELECT json_group_array(t.name_key) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                                WHERE rt.recipe_path = r.path AND t.kind = 'category') AS categories
                 FROM recipes r{join}
                 WHERE ({condition})
                   AND ($1 IS NULL OR EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = $1))",
                with = s.with,
                join = s.join,
                condition = s.condition,
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(&ingredient);
            for b in &s.binds {
                query = query.bind(b);
            }
            let rows = query.fetch_all(&db.pool).await?;
            return Ok(rows.iter().map(|r| (r.strings("tags"), r.strings("categories"))).collect());
        }
    };
    let text = match search_text(whole, q).await? {
        SearchText::None => None,
        SearchText::Query(t) => Some(t),
        SearchText::NoTerm => return Ok(vec![]),
    };
    let rows = sqlx::query(
        "SELECT COALESCE((SELECT array_agg(lower(t.name)) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                          WHERE rt.recipe_path = r.path AND t.kind = 'tag'), '{}') AS tags,
                COALESCE((SELECT array_agg(lower(t.name)) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                          WHERE rt.recipe_path = r.path AND t.kind = 'category'), '{}') AS categories
         FROM recipes r
         WHERE ($1::text IS NULL OR r.search_doc @@ to_tsquery('english', $1))
           AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = lower(trim($2))))",
    )
    .bind(&text)
    .bind(q.ingredient.as_deref().filter(|s| !s.trim().is_empty()))
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|r| (r.get("tags"), r.get("categories"))).collect())
}

/// `db::duplicate_candidates` before plan 2.2: every indexed recipe except the one at
/// `except_path`, ordered by path.
pub async fn duplicate_candidates(pool: &Pool, except_path: Option<&str>) -> AppResult<Vec<DuplicateCandidate>> {
    fn candidate<R: RowX>(r: &R) -> DuplicateCandidate {
        DuplicateCandidate { path: r.str("path"), title: r.str("title"), source: r.opt_str("source"), links: r.opt_strings("links") }
    }
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => {
            let rows = sqlx::query(
                "SELECT r.path, r.title, r.source,
                        (SELECT json_group_array(e.value) FROM json_each(r.metadata) e
                          WHERE e.type = 'text'
                            AND replace(replace(replace(lower(trim(e.key)), ' ', '_'), '-', '_'), '.', '_') IN ('source', 'source_url', 'url')) AS links
                   FROM recipes r
                  WHERE r.path IS NOT $1
                  ORDER BY r.path",
            )
            .bind(except_path)
            .fetch_all(&db.pool)
            .await?;
            return Ok(rows.iter().map(candidate).collect());
        }
    };
    let rows = sqlx::query(
        "SELECT r.path, r.title, r.source,
                    ARRAY(SELECT e.value #>> '{}'
                            FROM jsonb_each(r.metadata) e
                           WHERE jsonb_typeof(e.value) = 'string'
                             AND translate(lower(btrim(e.key)), ' -.', '___') IN ('source', 'source_url', 'url')) AS links
               FROM recipes r
              WHERE r.path IS DISTINCT FROM $1
              ORDER BY r.path COLLATE \"C\"",
    )
    .bind(except_path)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(candidate).collect())
}

/// (path, stored `recipes.author`, the `author` summary column as it was computed from the
/// metadata on every read before plan 2.2) of every recipe, by path.
pub async fn authors(pool: &Pool) -> AppResult<Vec<(String, Option<String>, Option<String>)>> {
    let sql = pool.pick(
        "SELECT r.path, r.author,
            (SELECT CASE jsonb_typeof(a.v)
                      WHEN 'string' THEN NULLIF(btrim(a.v #>> '{}', E' \\t\\r\\n'), '')
                      WHEN 'number' THEN a.v #>> '{}'
                      WHEN 'array' THEN (SELECT NULLIF(string_agg(e #>> '{}', ', '), '') FROM jsonb_array_elements(a.v) e
                                         WHERE jsonb_typeof(e) = 'string')
                    END
               FROM jsonb_each(r.metadata) a(k, v)
              WHERE translate(lower(btrim(a.k, E' \\t\\r\\n')), ' -.', '___') = 'author'
              ORDER BY a.k <> 'author', a.k COLLATE \"C\" LIMIT 1) AS old_author
         FROM recipes r ORDER BY r.path COLLATE \"C\"",
        "SELECT r.path, r.author,
            (SELECT CASE a.type
                      WHEN 'text' THEN NULLIF(trim(a.value, ' ' || char(9, 13, 10)), '')
                      WHEN 'integer' THEN CAST(a.value AS TEXT)
                      WHEN 'real' THEN CAST(a.value AS TEXT)
                      WHEN 'array' THEN (SELECT NULLIF(group_concat(e.value, ', '), '') FROM json_each(a.value) e WHERE e.type = 'text')
                    END
               FROM json_each(r.metadata) a
              WHERE replace(replace(replace(lower(trim(a.key, ' ' || char(9, 13, 10))), ' ', '_'), '-', '_'), '.', '_') = 'author'
              ORDER BY a.key <> 'author', a.key LIMIT 1) AS old_author
         FROM recipes r ORDER BY r.path",
    );
    Ok(on_pool!(pool, |p| {
        let rows = sqlx::query(sql).fetch_all(p).await?;
        rows.iter().map(|r| (r.str("path"), r.opt_str("author"), r.opt_str("old_author"))).collect()
    }))
}

/// `db::label_spellings` before plan 2.2: the spellings of every label, not only of the
/// labels the check asks about.
pub async fn label_spellings(pool: &Pool, own_paths: &[&str], own_id: Option<uuid::Uuid>) -> AppResult<Vec<LabelSpelling>> {
    let rows = match pool {
        Pool::Pg(p) => {
            sqlx::query(
                "SELECT t.kind, rt.name AS spelling, count(*)::bigint AS n, false AS defined
                   FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                  WHERE rt.recipe_path <> ALL($1)
                    AND ($2::uuid IS NULL OR rt.recipe_path NOT IN (SELECT path FROM recipes WHERE id = $2))
                  GROUP BY t.kind, rt.name
                 UNION ALL
                 SELECT t.kind, t.name, 0, true FROM tags t
                  WHERE t.declared
                    AND (coalesce((SELECT value FROM repo_state WHERE key = 'taxonomy_source'), '') = 'file'
                         OR NOT EXISTS (SELECT 1 FROM recipe_tags rt WHERE rt.tag_id = t.id))",
            )
            .bind(own_paths)
            .bind(own_id)
            .fetch_all(p)
            .await?
            .iter()
            .map(|r| LabelSpelling { kind: r.get("kind"), spelling: r.get("spelling"), n: r.get("n"), defined: r.get("defined") })
            .collect()
        }
        Pool::Sqlite(db) => sqlx::query(
            "SELECT t.kind, rt.name AS spelling, count(*) AS n, 0 AS defined
               FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
              WHERE rt.recipe_path NOT IN (SELECT value FROM json_each($1))
                AND ($2 IS NULL OR rt.recipe_path NOT IN (SELECT path FROM recipes WHERE id = $2))
              GROUP BY t.kind, rt.name
             UNION ALL
             SELECT t.kind, t.name, 0, 1 FROM tags t
              WHERE t.declared
                AND (coalesce((SELECT value FROM repo_state WHERE key = 'taxonomy_source'), '') = 'file'
                     OR NOT EXISTS (SELECT 1 FROM recipe_tags rt WHERE rt.tag_id = t.id))",
        )
        .bind(sqlite::json_list(own_paths))
        .bind(own_id.as_ref().map(sqlite::id_text))
        .fetch_all(&db.pool)
        .await?
        .iter()
        .map(|r| LabelSpelling { kind: r.get("kind"), spelling: r.get("spelling"), n: r.get("n"), defined: r.get("defined") })
        .collect(),
    };
    Ok(rows)
}
