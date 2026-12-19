//! Reads for the checks that compare a recipe with the rest of the index: recipe references,
//! duplicates, label spellings, and the saved recipes and labels a draft is compared with.
//! The rules live with the callers under [`crate::service`].

use std::collections::HashMap;

use sqlx::Row;
use uuid::Uuid;

use super::backend::RowX;
use super::{sqlite, Pool};
use crate::error::AppResult;
use crate::models::RecipeLink;

/// The indexed recipes at `paths`, by path: one query.
pub async fn recipe_links(pool: &Pool, paths: &[String]) -> AppResult<HashMap<String, RecipeLink>> {
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    fn link<R: RowX>(r: &R) -> (String, RecipeLink) {
        let link = RecipeLink { path: r.str("path"), id: r.uuid("id"), slug: r.str("slug"), title: r.str("title") };
        (link.path.clone(), link)
    }
    Ok(match pool {
        Pool::Pg(p) => sqlx::query("SELECT id, path, slug, title FROM recipes WHERE path = ANY($1)").bind(paths).fetch_all(p).await?.iter().map(link).collect(),
        Pool::Sqlite(db) => sqlx::query("SELECT id, path, slug, title FROM recipes WHERE path IN (SELECT value FROM json_each($1))")
            .bind(sqlite::json_list(paths))
            .fetch_all(&db.pool)
            .await?
            .iter()
            .map(link)
            .collect(),
    })
}

/// An indexed recipe as the duplicate check sees it.
pub struct DuplicateCandidate {
    pub path: String,
    pub title: String,
    pub source: Option<String>,
    /// The string values of the metadata keys that normalise (like `metadata_edit::norm_key`)
    /// to source, source_url or url.
    pub links: Vec<Option<String>>,
}

/// The link-bearing metadata values of `r` (`DuplicateCandidate::links`), Postgres.
pub(crate) const PG_LINKS: &str = "ARRAY(SELECT e.value #>> '{}'
                            FROM jsonb_each(r.metadata) e
                           WHERE jsonb_typeof(e.value) = 'string'
                             AND translate(lower(btrim(e.key)), ' -.', '___') IN ('source', 'source_url', 'url')) AS links";

/// The indexed recipes, except the one at `except_path`, that the duplicate check can match
/// with a recipe whose title keys are `title_norm` / `title_norm_stripped` (`TitleKey`) and
/// whose normalised source links are `links`; ordered by path (code-point order).
///
/// The comparison (`service::duplicates`) runs on these rows unchanged. They are every row
/// it can accept, read through indexes instead of reading every recipe:
///
/// * `duplicate_title` (`TitleKey::matches`, never for an empty `title_norm`): equal full
///   keys, the stripped key equal to the other's full key, or the other way round, i.e.
///   `title_norm IN (title_norm, title_norm_stripped) OR title_norm_stripped = title_norm`;
/// * `duplicate_source`: a link of `links` that the row also names. The row's links are
///   in `recipe_source_links` (every link the comparison can find in the row, see
///   `duplicates::index_keys`), so `recipe_source_links.url_norm IN links`; whatever the titles
///   (`TitleKey::overlaps` is tested on these rows afterwards);
/// * a row with no `title_norm` yet (written before index format 10, until the reindex that
///   the format change starts) is always read.
///
/// Each of these is one index lookup of paths (`recipes_title_norm_idx`,
/// `recipes_title_norm_stripped_idx`, `recipe_source_links_pkey`), and the rows are those
/// paths: a `UNION ALL` under `IN`, because an `OR` of them is read as a scan of every row.
pub async fn duplicate_candidates(
    pool: &Pool,
    except_path: Option<&str>,
    title_norm: &str,
    title_norm_stripped: Option<&str>,
    links: &[String],
) -> AppResult<Vec<DuplicateCandidate>> {
    fn candidate<R: RowX>(r: &R) -> DuplicateCandidate {
        DuplicateCandidate { path: r.str("path"), title: r.str("title"), source: r.opt_str("source"), links: r.opt_strings("links") }
    }
    let titles: Vec<String> = std::iter::once(title_norm).chain(title_norm_stripped).map(str::to_string).collect();
    let (by_title, by_link) = (!title_norm.is_empty(), !links.is_empty());
    let pg = matches!(pool, Pool::Pg(_));
    // each kind of match is one indexed lookup of paths, the candidates are their union;
    // $1 the excluded path, then the title keys, then the links: each written only when
    // used, numbered in order
    let mut branches = vec!["SELECT path FROM recipes WHERE title_norm IS NULL".to_string()];
    let mut n = 1;
    let mut next = || {
        n += 1;
        n
    };
    if by_title {
        // the full key, then the stripped one if there is one (an IN list of parameters: SQLite
        // scans the table for `IN (SELECT .. json_each)` here)
        let keys: Vec<String> = titles.iter().map(|_| format!("${}", next())).collect();
        branches.push(format!("SELECT path FROM recipes WHERE title_norm IN ({})", keys.join(", ")));
        branches.push(format!("SELECT path FROM recipes WHERE title_norm_stripped = {}", keys[0]));
    }
    if by_link {
        let l = next();
        branches.push(if pg {
            format!("SELECT recipe_path FROM recipe_source_links WHERE url_norm = ANY(${l})")
        } else {
            format!("SELECT recipe_path FROM recipe_source_links WHERE url_norm IN (SELECT value FROM json_each(${l}))")
        });
    }
    let conds = format!("r.path IN ({})", branches.join(" UNION ALL "));
    let rows = match pool {
        Pool::Pg(p) => {
            let sql = format!(
                "SELECT r.path, r.title, r.source, {PG_LINKS}
                   FROM recipes r
                  WHERE r.path IS DISTINCT FROM $1 AND {conds}
                  ORDER BY r.path COLLATE \"C\""
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(except_path);
            if by_title {
                for t in &titles {
                    q = q.bind(t);
                }
            }
            if by_link {
                q = q.bind(links);
            }
            q.fetch_all(p).await?.iter().map(candidate).collect()
        }
        Pool::Sqlite(db) => {
            let sql = format!(
                "SELECT r.path, r.title, r.source, {}
                   FROM recipes r
                  WHERE r.path IS NOT $1 AND {conds}
                  ORDER BY r.path",
                sqlite::DUPLICATE_LINKS
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(except_path);
            if by_title {
                for t in &titles {
                    q = q.bind(t);
                }
            }
            if by_link {
                q = q.bind(sqlite::json_list(links));
            }
            q.fetch_all(&db.pool).await?.iter().map(candidate).collect()
        }
    };
    Ok(rows)
}

/// One spelling of a label: used by `n` other recipes (`defined` false), or a definition
/// (`defined` true, `n` 0).
pub struct LabelSpelling {
    pub kind: String,
    pub spelling: String,
    pub n: i64,
    pub defined: bool,
}

/// Every spelling of the labels `wanted` accepts that recipes other than those at
/// `own_paths` (and other than the files carrying `own_id`) use, with its count, and every
/// definition among them. A definition is a declared row; in legacy mode (database-only
/// definitions not yet exported) a declared row that recipes use is named by the recipes like
/// an ad-hoc label ([`super::refresh_label_names`]), so only unused ones count as definitions
/// there.
///
/// `wanted(kind, name)` is asked about each label row (`tags`, a small table) by its stored
/// name; the spellings are then read for the accepted rows only, through
/// `recipe_tags_tag_path_idx`, instead of aggregating every link. Every spelling a label row's
/// links carry equals the row's name without regard to case (`lower` on Postgres, the
/// lowercase `name_key` on SQLite: links are made by that key), which is what `wanted` may
/// rely on (`service::label_check` says how it does).
pub async fn label_spellings(pool: &Pool, own_paths: &[&str], own_id: Option<Uuid>, wanted: &(dyn Fn(&str, &str) -> bool + Sync)) -> AppResult<Vec<LabelSpelling>> {
    let labels: Vec<(i32, String, String)> = on_pool!(pool, |p| {
        let rows = sqlx::query("SELECT id, kind, name FROM tags").fetch_all(p).await?;
        rows.iter().map(|r| (r.get("id"), r.get("kind"), r.get("name"))).collect()
    });
    let ids: Vec<i32> = labels.into_iter().filter(|(_, kind, name)| wanted(kind, name)).map(|(id, _, _)| id).collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::label_spellings(&db.pool, own_paths, own_id, &ids).await,
    };
    let rows = sqlx::query(
        "SELECT t.kind, rt.name AS spelling, count(*)::bigint AS n, false AS defined
               FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
              WHERE rt.tag_id = ANY($3)
                AND rt.recipe_path <> ALL($1)
                AND ($2::uuid IS NULL OR rt.recipe_path NOT IN (SELECT path FROM recipes WHERE id = $2))
              GROUP BY t.kind, rt.name
             UNION ALL
             SELECT t.kind, t.name, 0, true FROM tags t
              WHERE t.declared AND t.id = ANY($3)
                AND (coalesce((SELECT value FROM repo_state WHERE key = 'taxonomy_source'), '') = 'file'
                     OR NOT EXISTS (SELECT 1 FROM recipe_tags rt WHERE rt.tag_id = t.id))",
    )
    .bind(own_paths)
    .bind(own_id)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|r| LabelSpelling { kind: r.get("kind"), spelling: r.get("spelling"), n: r.get("n"), defined: r.get("defined") }).collect())
}

/// (id, title, source) of at most 20000 indexed recipes, by path. A row that cannot be read
/// is left out.
pub async fn saved_titles(pool: &Pool) -> AppResult<Vec<(Uuid, String, Option<String>)>> {
    Ok(on_pool!(pool, |p| {
        let rows = sqlx::query("SELECT id, title, source FROM recipes ORDER BY path LIMIT 20000").fetch_all(p).await?;
        rows.iter().filter_map(|r| Some((r.try_uuid("id")?, r.try_str("title")?, r.try_opt_str("source")?))).collect()
    }))
}

/// (kind, name, declared) of at most 5000 tags and categories, most used first. A row whose
/// kind or name cannot be read is left out.
pub async fn labels_by_use(pool: &Pool) -> AppResult<Vec<(String, String, bool)>> {
    let sql = pool.pick(
        "SELECT t.kind, t.name, t.declared FROM tags t LEFT JOIN recipe_tags rt ON rt.tag_id = t.id
             WHERE t.kind IN ('tag', 'category') GROUP BY t.id, t.kind, t.name, t.declared
             ORDER BY count(rt.recipe_path) DESC, t.name COLLATE \"C\" LIMIT 5000",
        "SELECT t.kind, t.name, t.declared FROM tags t LEFT JOIN recipe_tags rt ON rt.tag_id = t.id
             WHERE t.kind IN ('tag', 'category') GROUP BY t.id, t.kind, t.name, t.declared
             ORDER BY count(rt.recipe_path) DESC, t.name LIMIT 5000",
    );
    Ok(on_pool!(pool, |p| {
        let rows = sqlx::query(sql).fetch_all(p).await?;
        rows.iter().filter_map(|r| Some((r.try_str("kind")?, r.try_str("name")?, r.try_bool("declared").unwrap_or(false)))).collect()
    }))
}
