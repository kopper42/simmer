//! The index writer: [`index_recipe`] turns one `.cook` file into its index rows.
//!
//! One file is written in a fixed number of statements, whatever its size:
//!
//! 1. [`clear_old_rows`]: its diagnostic and, when the file had a row, every child row
//!    ([`CHILD_TABLES`]). Postgres does this in one statement (a `WITH` of `DELETE`s), SQLite in
//!    one statement per table (in-process, so a statement costs little).
//! 2. [`upsert_recipe`]: the `recipes` row ([`RecipeRow`]), including its main picture.
//! 3. [`insert_child_rows`]: every child row ([`ChildRows`]). Postgres inserts all tables in one
//!    statement (a `WITH` of `INSERT .. SELECT FROM UNNEST(..)`); SQLite writes one multi-row
//!    `INSERT` per table, in chunks below its bound-parameter limit ([`SQLITE_MAX_BINDS`]).
//! 4. The words of its search texts into the vocabulary (`search_words`): collected for the
//!    end of the index run, or written with the recipe (one statement) by a caller that does
//!    not collect them. Words are only added.
//!
//! Rows are written in the same order and with the same values as the row-by-row writer this
//! replaced (`tests/index_batch.rs` compares the two), so the serial ids of child rows and
//! labels come out the same.
//!
//! Adding a column to `recipes`: a field in [`RecipeRow`] and the column in both upserts (here
//! and `sqlite::upsert_recipe`). Adding a child table: a vector in [`ChildRows`] filled in
//! [`ChildRows::of`], its name in [`CHILD_TABLES`] (and in the Postgres `DELETE` list), one
//! `INSERT` in [`pg_insert_child_rows`] and one in `sqlite::insert_child_rows`.

use std::collections::HashMap;

use serde_json::Value;
use uuid::Uuid;

use super::backend::{Conn, ConnRef};
use super::{content_hash, saturate_i32, sqlite, truncate_utf8};
use crate::cooklang::{self, Derived, Recipe};
use crate::error::{AppError, AppResult};
use super::IndexOutcome;

/// The tables whose rows belong to one recipe (`recipe_path`), deleted before a recipe is
/// written again.
pub(super) const CHILD_TABLES: [&str; 7] = ["ingredients", "cookware", "steps", "timers", "recipe_images", "recipe_tags", "recipe_source_links"];

/// Bound parameters per SQLite statement. SQLite's own limit is 32766 (999 before 3.32); the
/// older value keeps any build safe and only splits recipes with very many child rows.
pub(super) const SQLITE_MAX_BINDS: usize = 999;

/// What an index run already knows about the row of a path, read for all of its paths at
/// once ([`prior_rows`]) instead of once per file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PriorRow {
    /// `recipes.blob_sha`; `None` when the path has no row.
    pub blob_sha: Option<String>,
    /// The path has an `index_diagnostics` row.
    pub diagnostic: bool,
}

/// [`PriorRow`] of each of `paths` (an entry for every path). Read inside the index
/// transaction, after the rows that move have moved: it is only valid while nothing else
/// writes those paths' rows.
pub async fn prior_rows(conn: &mut Conn, paths: &[String]) -> AppResult<HashMap<String, PriorRow>> {
    let mut out: HashMap<String, PriorRow> = paths.iter().map(|p| (p.clone(), PriorRow::default())).collect();
    if paths.is_empty() {
        return Ok(out);
    }
    let (rows, diags): (Vec<(String, String)>, Vec<String>) = match conn.kind() {
        ConnRef::Pg(c) => (
            sqlx::query_as("SELECT path, blob_sha FROM recipes WHERE path = ANY($1)").bind(paths).fetch_all(&mut *c).await?,
            sqlx::query_scalar("SELECT path FROM index_diagnostics WHERE path = ANY($1)").bind(paths).fetch_all(&mut *c).await?,
        ),
        ConnRef::Sqlite(c) => {
            let list = sqlite::json_list(paths);
            (
                sqlx::query_as("SELECT path, blob_sha FROM recipes WHERE path IN (SELECT value FROM json_each($1))").bind(&list).fetch_all(&mut *c).await?,
                sqlx::query_scalar("SELECT path FROM index_diagnostics WHERE path IN (SELECT value FROM json_each($1))").bind(&list).fetch_all(&mut *c).await?,
            )
        }
    };
    for (path, sha) in rows {
        if let Some(p) = out.get_mut(&path) {
            p.blob_sha = Some(sha);
        }
    }
    for path in diags {
        if let Some(p) = out.get_mut(&path) {
            p.diagnostic = true;
        }
    }
    Ok(out)
}

/// Parse `source` and (re)write the index rows for the recipe at `path`.
///
/// On success any stale marker and diagnostic for `path` are cleared. A row whose
/// `blob_sha` already matches is left alone unless `force` is set (format-version bump
/// or an explicit full reindex). Returns `BadRequest` when the file cannot be indexed;
/// the caller records that with [`super::record_failure`]. Any database error leaves the
/// connection in a failed statement state, so callers run this inside a savepoint.
///
/// `search_limit`: when set, the text fed to `to_tsvector` is truncated to about this many
/// bytes in total (used to retry a recipe whose search document exceeds Postgres's limit).
/// The stored source, body and metadata are never truncated.
pub async fn index_recipe(
    conn: &mut Conn,
    path: &str,
    source: &str,
    blob_sha: &str,
    commit_sha: Option<&str>,
    force: bool,
    search_limit: Option<usize>,
) -> AppResult<IndexOutcome> {
    index_recipe_with(conn, path, source, blob_sha, commit_sha, force, search_limit, None, None).await
}

/// [`index_recipe`] with what the caller already knows about the row (`prior`, from
/// [`prior_rows`]); `None` reads it here. `words`: where the recipe's vocabulary words go
/// (`search_words`); `None` writes them with the recipe.
#[allow(clippy::too_many_arguments)]
pub async fn index_recipe_with(
    conn: &mut Conn,
    path: &str,
    source: &str,
    blob_sha: &str,
    commit_sha: Option<&str>,
    force: bool,
    search_limit: Option<usize>,
    prior: Option<&PriorRow>,
    words: Option<&mut super::search_words::Vocabulary>,
) -> AppResult<IndexOutcome> {
    if source.contains('\0') {
        return Err(AppError::BadRequest("file contains a NUL byte, which the index cannot store".into()));
    }
    let looked_up;
    let prior = match prior {
        Some(p) => p,
        None => {
            let blob_sha: Option<String> =
                on_conn!(conn, |c| sqlx::query_scalar("SELECT blob_sha FROM recipes WHERE path = $1").bind(path).fetch_optional(&mut *c).await)?;
            // not known: delete whatever diagnostic there may be
            looked_up = PriorRow { blob_sha, diagnostic: true };
            &looked_up
        }
    };
    // checked before parsing: an unchanged file costs no parse
    if !force && prior.blob_sha.as_deref() == Some(blob_sha) {
        if prior.diagnostic {
            // same blob as the row: errors are resolved; a warning about this blob still holds
            on_conn!(conn, |c| {
                sqlx::query("DELETE FROM index_diagnostics WHERE path = $1 AND (severity <> 'warning' OR blob_sha <> $2)")
                    .bind(path)
                    .bind(blob_sha)
                    .execute(&mut *c)
                    .await
                    .map(|r| r.rows_affected())
            })?;
        }
        on_conn!(conn, |c| {
            sqlx::query("UPDATE recipes SET commit_sha = COALESCE($2, commit_sha), stale = false, stale_blob_sha = NULL WHERE path = $1")
                .bind(path)
                .bind(commit_sha)
                .execute(&mut *c)
                .await
                .map(|r| r.rows_affected())
        })?;
        return Ok(IndexOutcome::Unchanged);
    }

    let recipe = cooklang::parse(source);
    let d = recipe.derive(path);
    let declared = crate::identity::declared_id(source);
    let (id, id_source) = crate::identity::effective_id(path, source);
    let id_error = match &declared {
        crate::identity::DeclaredId::Invalid(why) => Some(why.clone()),
        _ => None,
    };
    let slug = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".cook").to_string();
    let title = d.title.clone().unwrap_or_else(|| slug.clone());
    let pics = crate::images::pictures_of(&recipe);
    // the duplicate check's keys, made by the functions that compare them
    let keys = crate::service::duplicates::index_keys(&title, d.source.as_deref(), &recipe.metadata);
    let children = ChildRows::of(&recipe, &d, &pics, keys.source_links)?;
    let search = SearchText::of(&title, &d, &children, search_limit);
    let metadata = Value::Object(recipe.metadata.clone());
    let body = serde_json::to_value(&recipe.sections).map_err(|e| AppError::Internal(e.to_string()))?;
    let row = RecipeRow {
        id,
        path,
        slug: &slug,
        title: &title,
        derived: &d,
        metadata: &metadata,
        body: &body,
        source,
        blob_sha,
        commit_sha,
        id_source: id_source.as_str(),
        id_error: id_error.as_deref(),
        image_path: pics.main.as_deref(),
        image_generated: pics.main_generated,
        search: &search,
        title_norm: &keys.title_norm,
        title_norm_stripped: keys.title_norm_stripped.as_deref(),
        adapted_from: crate::draft::adapted_from_id(&recipe.metadata, id),
    };

    let existed = prior.blob_sha.is_some();
    clear_old_rows(conn, path, existed, prior.diagnostic).await?;
    upsert_recipe(conn, &row).await?;
    insert_child_rows(conn, path, &children).await?;
    match words {
        Some(v) => v.add(&search),
        None => super::search_words::insert(conn, &search).await?,
    }
    Ok(if existed { IndexOutcome::Updated } else { IndexOutcome::Created })
}

/// Run [`index_recipe`] inside a savepoint, so a failing statement rolls back only this
/// file's changes and leaves the surrounding transaction usable. An error that also prevents
/// the savepoint rollback is returned as `Err(Err(e))` (the transaction is unusable).
pub async fn index_recipe_in_savepoint(
    conn: &mut Conn,
    path: &str,
    source: &str,
    blob_sha: &str,
    commit_sha: Option<&str>,
    force: bool,
    search_limit: Option<usize>,
) -> Result<IndexOutcome, Result<AppError, AppError>> {
    index_recipe_in_savepoint_with(conn, path, source, blob_sha, commit_sha, force, search_limit, None, None).await
}

/// [`index_recipe_in_savepoint`] with what the caller already knows about the row and where
/// its vocabulary words go (see [`index_recipe_with`]). The words are collected only when the
/// recipe was written.
#[allow(clippy::too_many_arguments)]
pub async fn index_recipe_in_savepoint_with(
    conn: &mut Conn,
    path: &str,
    source: &str,
    blob_sha: &str,
    commit_sha: Option<&str>,
    force: bool,
    search_limit: Option<usize>,
    prior: Option<&PriorRow>,
    words: Option<&mut super::search_words::Vocabulary>,
) -> Result<IndexOutcome, Result<AppError, AppError>> {
    // the statements a nested sqlx transaction sends, written out: the same on both backends
    let run = |sql: &'static str| sql;
    on_conn!(conn, |c| sqlx::query(run("SAVEPOINT simmer_index_recipe")).execute(&mut *c).await.map(|r| r.rows_affected())).map_err(|e| Err(e.into()))?;
    // collected into a run of its own first: a failed recipe's words are not kept
    let mut mine = super::search_words::Vocabulary::default();
    let collect = words.is_some();
    match index_recipe_with(conn, path, source, blob_sha, commit_sha, force, search_limit, prior, collect.then_some(&mut mine)).await {
        Ok(o) => {
            on_conn!(conn, |c| sqlx::query(run("RELEASE SAVEPOINT simmer_index_recipe")).execute(&mut *c).await.map(|r| r.rows_affected())).map_err(|e| Err(e.into()))?;
            if let Some(w) = words {
                w.merge(mine);
            }
            Ok(o)
        }
        Err(e) => {
            on_conn!(conn, |c| sqlx::query(run("ROLLBACK TO SAVEPOINT simmer_index_recipe")).execute(&mut *c).await.map(|r| r.rows_affected()))
                .map_err(|re| Err(AppError::from(re)))?;
            Err(Ok(e))
        }
    }
}

// ----- the recipes row --------------------------------------------------------------------

/// The search inputs of one recipe, truncated on a retry only.
pub(super) struct SearchText {
    pub title: String,
    pub description: String,
    pub ingredients: String,
    pub labels: String,
    pub steps: String,
    pub cookware: String,
}

impl SearchText {
    fn of(title: &str, d: &Derived, children: &ChildRows, search_limit: Option<usize>) -> SearchText {
        let ing = children.ingredients.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(" ");
        let cw = children.cookware.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(" ");
        let labels = d.tags.iter().chain(d.categories.iter()).cloned().collect::<Vec<_>>().join(" ");
        let steps = children.steps.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
        let description = d.description.clone().unwrap_or_default();
        // budget: title, description, ingredients, labels, steps, cookware
        let budget = search_limit.map(|total| [total / 64, total / 8, total / 8, total / 32, total / 2, total / 32]);
        let cut = |s: &str, i: usize| -> String {
            match budget {
                Some(b) => truncate_utf8(s, b[i]).to_string(),
                None => s.to_string(),
            }
        };
        SearchText {
            title: cut(title, 0),
            description: cut(&description, 1),
            ingredients: cut(&ing, 2),
            labels: cut(&labels, 3),
            steps: cut(&steps, 4),
            cookware: cut(&cw, 5),
        }
    }

    /// The text of the three weights: title (A); description, ingredients, labels (B); steps,
    /// cookware (C).
    pub(super) fn weighted(&self) -> [String; 3] {
        [
            self.title.clone(),
            format!("{} {} {}", self.description, self.ingredients, self.labels),
            format!("{} {}", self.steps, self.cookware),
        ]
    }
}

/// The `recipes` row of one file: every value [`upsert_recipe`] writes.
pub(super) struct RecipeRow<'a> {
    pub id: Uuid,
    pub path: &'a str,
    pub slug: &'a str,
    pub title: &'a str,
    pub derived: &'a Derived,
    pub metadata: &'a Value,
    pub body: &'a Value,
    pub source: &'a str,
    pub blob_sha: &'a str,
    pub commit_sha: Option<&'a str>,
    pub id_source: &'a str,
    pub id_error: Option<&'a str>,
    /// The main picture (`recipes.image_path`) and whether it was made by AI.
    pub image_path: Option<&'a str>,
    pub image_generated: bool,
    pub search: &'a SearchText,
    /// `recipes.title_norm` / `title_norm_stripped`: the title's `TitleKey`
    /// (`service::duplicates::index_keys`). `recipes.author` has no field: both upserts derive
    /// it from the bound metadata ([`PG_AUTHOR_OF_12`], `sqlite::upsert_recipe`).
    pub title_norm: &'a str,
    pub title_norm_stripped: Option<&'a str>,
    /// `recipes.adapted_from`: the original a variation names ([`crate::draft::adapted_from_id`]).
    pub adapted_from: Option<Uuid>,
}

/// `recipes.author` from the metadata bound as `$12`: the first key (`author` itself first,
/// then by code point) that normalises to `author`; a string trimmed, a number as text, an
/// array its strings joined by `, `; empty is NULL. This is the expression `SUMMARY_COLS`
/// evaluated on every read before index format 10 (migration 0012 backfills with it too).
pub(super) const PG_AUTHOR_OF_12: &str = "(SELECT CASE jsonb_typeof(a.v)
              WHEN 'string' THEN NULLIF(btrim(a.v #>> '{}', E' \\t\\r\\n'), '')
              WHEN 'number' THEN a.v #>> '{}'
              WHEN 'array' THEN (SELECT NULLIF(string_agg(e #>> '{}', ', '), '') FROM jsonb_array_elements(a.v) e
                                 WHERE jsonb_typeof(e) = 'string')
            END
       FROM jsonb_each($12) a(k, v)
      WHERE translate(lower(btrim(a.k, E' \\t\\r\\n')), ' -.', '___') = 'author'
      ORDER BY a.k <> 'author', a.k COLLATE \"C\" LIMIT 1)";

/// Insert or update the `recipes` row (one statement on Postgres; the row and its FTS5 entry
/// on SQLite).
pub(super) async fn upsert_recipe(conn: &mut Conn, r: &RecipeRow<'_>) -> AppResult<()> {
    let c = match conn.kind() {
        ConnRef::Pg(c) => c,
        ConnRef::Sqlite(c) => return sqlite::upsert_recipe(c, r).await,
    };
    let d = r.derived;
    let s = r.search;
    let sql = format!(
        "INSERT INTO recipes (id, path, slug, title, description, servings, servings_text, prep_minutes, cook_minutes,
                              total_minutes, source, metadata, body, source_text, content_hash, blob_sha, commit_sha, search_doc,
                              id_source, id_error, image_path, image_generated, author, title_norm, title_norm_stripped, adapted_from)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,
                 setweight(to_tsvector('english', $22), 'A')
                 || setweight(to_tsvector('english', $23 || ' ' || $18 || ' ' || $19), 'B')
                 || setweight(to_tsvector('english', $20 || ' ' || $21), 'C'),
                 $24, $25, $26, $27, {PG_AUTHOR_OF_12}, $28, $29, $30)
         ON CONFLICT (path) DO UPDATE SET
            id=EXCLUDED.id, id_source=EXCLUDED.id_source, id_error=EXCLUDED.id_error, slug=EXCLUDED.slug, title=EXCLUDED.title, description=EXCLUDED.description,
            servings=EXCLUDED.servings, servings_text=EXCLUDED.servings_text, prep_minutes=EXCLUDED.prep_minutes,
            cook_minutes=EXCLUDED.cook_minutes, total_minutes=EXCLUDED.total_minutes, source=EXCLUDED.source,
            metadata=EXCLUDED.metadata, body=EXCLUDED.body, source_text=EXCLUDED.source_text,
            content_hash=EXCLUDED.content_hash, blob_sha=EXCLUDED.blob_sha, commit_sha=EXCLUDED.commit_sha,
            search_doc=EXCLUDED.search_doc, image_path=EXCLUDED.image_path, image_generated=EXCLUDED.image_generated,
            author=EXCLUDED.author, title_norm=EXCLUDED.title_norm, title_norm_stripped=EXCLUDED.title_norm_stripped,
            adapted_from=EXCLUDED.adapted_from,
            stale=false, stale_blob_sha=NULL, updated_at=now()"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
    .bind(r.id)
    .bind(r.path)
    .bind(r.slug)
    .bind(r.title)
    .bind(&d.description)
    .bind(d.servings)
    .bind(&d.servings_text)
    .bind(d.prep_minutes)
    .bind(d.cook_minutes)
    .bind(d.total_minutes)
    .bind(&d.source)
    .bind(r.metadata)
    .bind(r.body)
    .bind(r.source)
    .bind(content_hash(r.source))
    .bind(r.blob_sha)
    .bind(r.commit_sha)
    .bind(&s.ingredients)
    .bind(&s.labels)
    .bind(&s.steps)
    .bind(&s.cookware)
    .bind(&s.title)
    .bind(&s.description)
    .bind(r.id_source)
    .bind(r.id_error)
    .bind(r.image_path)
    .bind(r.image_generated)
    .bind(r.title_norm)
    .bind(r.title_norm_stripped)
    .bind(r.adapted_from)
    .execute(&mut *c)
    .await?;
    Ok(())
}

// ----- child rows -------------------------------------------------------------------------

pub(super) struct IngredientRow {
    pub position: i32,
    pub step_position: Option<i32>,
    pub quantity: Option<String>,
    pub quantity_value: Option<f64>,
    pub unit: Option<String>,
    pub name: String,
    pub name_key: String,
    pub note: Option<String>,
    pub modifiers: String,
}

pub(super) struct CookwareRow {
    pub position: i32,
    pub step_position: Option<i32>,
    pub name: String,
    pub quantity: Option<String>,
}

pub(super) struct StepRow {
    pub position: i32,
    pub section_name: Option<String>,
    pub text: String,
    pub segments: Value,
    pub timer_seconds: Option<i32>,
}

pub(super) struct TimerRow {
    pub position: i32,
    pub step_position: Option<i32>,
    pub name: Option<String>,
    pub quantity: Option<String>,
    pub unit: Option<String>,
    pub seconds: Option<i32>,
}

/// One picture reference (`recipe_images`): the main picture, the gallery and step pictures
/// only. The table's `role` CHECK allows nothing else, and nothing reads the table: original
/// pictures (`source_images`) get no rows; the detail reads every picture from the stored
/// metadata and body.
pub(super) struct ImageRow {
    pub role: &'static str,
    pub position: i32,
    pub step_position: Option<i32>,
    pub image_path: String,
    pub hash: String,
}

/// One label of the recipe (`tags` + `recipe_tags`): its kind and this recipe's spelling.
pub(super) struct LabelRow {
    pub kind: &'static str,
    pub name: String,
}

/// Every child row of one recipe, one vector per table, in the order the rows are inserted
/// (which fixes their serial ids).
pub(super) struct ChildRows {
    pub ingredients: Vec<IngredientRow>,
    pub cookware: Vec<CookwareRow>,
    pub steps: Vec<StepRow>,
    pub timers: Vec<TimerRow>,
    pub images: Vec<ImageRow>,
    /// Tags, then categories. A new label starts with the spelling of the first recipe that
    /// uses it; `refresh_label_names` chooses the display name at the end of the run. When
    /// a recipe spells one label twice, its link keeps the first spelling.
    pub labels: Vec<LabelRow>,
    /// `recipe_source_links.url_norm`: the normalised links the duplicate check can find in
    /// this recipe (`service::duplicates::index_keys`), without repeats.
    pub source_links: Vec<String>,
}

impl ChildRows {
    pub(super) fn of(recipe: &Recipe, d: &Derived, pics: &crate::images::RecipePictures, source_links: Vec<String>) -> AppResult<ChildRows> {
        let step_of = |s: Option<usize>| s.map(|s| s as i32);
        let ingredients = recipe
            .ingredients()
            .into_iter()
            .map(|i| IngredientRow {
                position: i.index as i32,
                step_position: step_of(i.step),
                name_key: i.name.trim().to_lowercase(),
                quantity: i.quantity,
                quantity_value: i.quantity_value,
                unit: i.unit,
                name: i.name,
                note: i.note,
                modifiers: i.modifiers,
            })
            .collect();
        let cookware = recipe
            .cookware()
            .into_iter()
            .map(|c| CookwareRow { position: c.index as i32, step_position: step_of(c.step), name: c.name, quantity: c.quantity })
            .collect();
        let steps = recipe
            .steps()
            .into_iter()
            .map(|s| {
                Ok(StepRow {
                    position: s.position as i32,
                    segments: serde_json::to_value(&s.segments).map_err(|e| AppError::Internal(e.to_string()))?,
                    section_name: s.section,
                    text: s.text,
                    timer_seconds: s.timer_seconds.map(saturate_i32),
                })
            })
            .collect::<AppResult<Vec<_>>>()?;
        let timers = recipe
            .timers()
            .into_iter()
            .map(|t| TimerRow {
                position: t.index as i32,
                step_position: step_of(t.step),
                name: t.name,
                quantity: t.quantity,
                unit: t.unit,
                seconds: t.seconds.map(saturate_i32),
            })
            .collect();
        // main, gallery and step pictures; not the original pictures (see [`ImageRow`])
        let mut images = vec![];
        let mut picture = |role: &'static str, position: usize, step_position: Option<usize>, image: &str| {
            let hash = crate::images::PicturePath::parse(image).map(|p| p.hash).unwrap_or_default();
            images.push(ImageRow { role, position: position as i32, step_position: step_of(step_position), image_path: image.to_string(), hash });
        };
        if let Some(m) = &pics.main {
            picture("main", 0, None, m);
        }
        for (i, g) in pics.gallery.iter().enumerate() {
            picture("gallery", i, None, g);
        }
        for (step, list) in pics.steps.iter().enumerate() {
            for (i, p) in list.iter().enumerate() {
                picture("step", i, Some(step), p);
            }
        }
        let labels = [("tag", &d.tags), ("category", &d.categories)]
            .into_iter()
            .flat_map(|(kind, names)| names.iter().map(move |name| LabelRow { kind, name: name.clone() }))
            .collect();
        Ok(ChildRows { ingredients, cookware, steps, timers, images, labels, source_links })
    }
}

/// Remove what the file's previous version left: its diagnostic (when `diagnostic`) and, when
/// it had a row (`existed`), its child rows. A path without a row has no child rows (they
/// reference `recipes(path)` and go with it), so a new file costs no `DELETE`.
pub(super) async fn clear_old_rows(conn: &mut Conn, path: &str, existed: bool, diagnostic: bool) -> AppResult<()> {
    match conn.kind() {
        ConnRef::Pg(c) if existed => {
            // the tables of CHILD_TABLES, and the diagnostic, in one statement
            sqlx::query(
                "WITH ingredients_gone AS (DELETE FROM ingredients WHERE recipe_path = $1),
                      cookware_gone AS (DELETE FROM cookware WHERE recipe_path = $1),
                      steps_gone AS (DELETE FROM steps WHERE recipe_path = $1),
                      timers_gone AS (DELETE FROM timers WHERE recipe_path = $1),
                      recipe_images_gone AS (DELETE FROM recipe_images WHERE recipe_path = $1),
                      recipe_tags_gone AS (DELETE FROM recipe_tags WHERE recipe_path = $1),
                      recipe_source_links_gone AS (DELETE FROM recipe_source_links WHERE recipe_path = $1)
                 DELETE FROM index_diagnostics WHERE path = $1",
            )
            .bind(path)
            .execute(&mut *c)
            .await?;
        }
        ConnRef::Pg(c) => {
            if diagnostic {
                sqlx::query("DELETE FROM index_diagnostics WHERE path = $1").bind(path).execute(&mut *c).await?;
            }
        }
        ConnRef::Sqlite(c) => sqlite::clear_old_rows(c, path, existed, diagnostic).await?,
    }
    Ok(())
}

/// Insert every child row of the recipe at `path` (whose `recipes` row exists).
pub(super) async fn insert_child_rows(conn: &mut Conn, path: &str, rows: &ChildRows) -> AppResult<()> {
    match conn.kind() {
        ConnRef::Pg(c) => pg_insert_child_rows(c, path, rows).await,
        ConnRef::Sqlite(c) => sqlite::insert_child_rows(c, path, rows).await,
    }
}

/// Postgres: one statement for all child tables. Each table's rows go in as one array per
/// column, unnested `WITH ORDINALITY` and inserted in that order. Labels: new ones are
/// inserted with this recipe's spelling (`DO NOTHING` on an existing one, which the same
/// statement cannot see as inserted, so the ids come from the inserted rows plus the rows
/// that were there), then the links. An empty array inserts nothing; the text of the
/// statement never changes, so it is prepared once per connection.
async fn pg_insert_child_rows(c: &mut sqlx::PgConnection, path: &str, rows: &ChildRows) -> AppResult<()> {
    fn col<T, U>(v: &[T], f: impl Fn(&T) -> U) -> Vec<U> {
        v.iter().map(f).collect()
    }
    let (ing, cw, st, tm, img, lab) = (&rows.ingredients, &rows.cookware, &rows.steps, &rows.timers, &rows.images, &rows.labels);
    sqlx::query(
        "WITH
         ingredients_new AS (
             INSERT INTO ingredients (recipe_path, position, step_position, quantity, quantity_value, unit, name, name_key, note, modifiers)
             SELECT $1::text, position, step_position, quantity, quantity_value, unit, name, name_key, note, modifiers
             FROM UNNEST($2::int4[], $3::int4[], $4::text[], $5::float8[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[])
                  WITH ORDINALITY AS u(position, step_position, quantity, quantity_value, unit, name, name_key, note, modifiers, ord)
             ORDER BY ord),
         cookware_new AS (
             INSERT INTO cookware (recipe_path, position, step_position, name, quantity)
             SELECT $1::text, position, step_position, name, quantity
             FROM UNNEST($11::int4[], $12::int4[], $13::text[], $14::text[]) WITH ORDINALITY AS u(position, step_position, name, quantity, ord)
             ORDER BY ord),
         steps_new AS (
             INSERT INTO steps (recipe_path, position, section_name, text, segments, timer_seconds)
             SELECT $1::text, position, section_name, text, segments, timer_seconds
             FROM UNNEST($15::int4[], $16::text[], $17::text[], $18::jsonb[], $19::int4[])
                  WITH ORDINALITY AS u(position, section_name, text, segments, timer_seconds, ord)
             ORDER BY ord),
         timers_new AS (
             INSERT INTO timers (recipe_path, position, step_position, name, quantity, unit, seconds)
             SELECT $1::text, position, step_position, name, quantity, unit, seconds
             FROM UNNEST($20::int4[], $21::int4[], $22::text[], $23::text[], $24::text[], $25::int4[])
                  WITH ORDINALITY AS u(position, step_position, name, quantity, unit, seconds, ord)
             ORDER BY ord),
         recipe_images_new AS (
             INSERT INTO recipe_images (recipe_path, role, position, step_position, image_path, hash)
             SELECT $1::text, role, position, step_position, image_path, hash
             FROM UNNEST($26::text[], $27::int4[], $28::int4[], $29::text[], $30::text[])
                  WITH ORDINALITY AS u(role, position, step_position, image_path, hash, ord)
             ORDER BY ord),
         labels AS (
             SELECT kind, name, ord FROM UNNEST($31::text[], $32::text[]) WITH ORDINALITY AS u(kind, name, ord)),
         tags_new AS (
             INSERT INTO tags (name, kind) SELECT name, kind FROM labels ORDER BY ord
             ON CONFLICT (kind, lower(name)) DO NOTHING
             RETURNING id, kind, lower(name) AS key),
         recipe_source_links_new AS (
             INSERT INTO recipe_source_links (url_norm, recipe_path) SELECT url_norm, $1::text FROM UNNEST($33::text[]) AS u(url_norm)),
         label_ids AS (
             SELECT id, kind, key FROM tags_new
             UNION ALL
             SELECT t.id, t.kind, lower(t.name) FROM tags t WHERE (t.kind, lower(t.name)) IN (SELECT kind, lower(name) FROM labels))
         INSERT INTO recipe_tags (recipe_path, tag_id, name)
         SELECT $1::text, i.id, l.name FROM labels l JOIN label_ids i ON i.kind = l.kind AND i.key = lower(l.name)
         ORDER BY l.ord
         ON CONFLICT DO NOTHING",
    )
    .bind(path)
    .bind(col(ing, |r| r.position))
    .bind(col(ing, |r| r.step_position))
    .bind(col(ing, |r| r.quantity.clone()))
    .bind(col(ing, |r| r.quantity_value))
    .bind(col(ing, |r| r.unit.clone()))
    .bind(col(ing, |r| r.name.clone()))
    .bind(col(ing, |r| r.name_key.clone()))
    .bind(col(ing, |r| r.note.clone()))
    .bind(col(ing, |r| r.modifiers.clone()))
    .bind(col(cw, |r| r.position))
    .bind(col(cw, |r| r.step_position))
    .bind(col(cw, |r| r.name.clone()))
    .bind(col(cw, |r| r.quantity.clone()))
    .bind(col(st, |r| r.position))
    .bind(col(st, |r| r.section_name.clone()))
    .bind(col(st, |r| r.text.clone()))
    .bind(col(st, |r| r.segments.clone()))
    .bind(col(st, |r| r.timer_seconds))
    .bind(col(tm, |r| r.position))
    .bind(col(tm, |r| r.step_position))
    .bind(col(tm, |r| r.name.clone()))
    .bind(col(tm, |r| r.quantity.clone()))
    .bind(col(tm, |r| r.unit.clone()))
    .bind(col(tm, |r| r.seconds))
    .bind(col(img, |r| r.role.to_string()))
    .bind(col(img, |r| r.position))
    .bind(col(img, |r| r.step_position))
    .bind(col(img, |r| r.image_path.clone()))
    .bind(col(img, |r| r.hash.clone()))
    .bind(col(lab, |r| r.kind.to_string()))
    .bind(col(lab, |r| r.name.clone()))
    .bind(&rows.source_links)
    .execute(&mut *c)
    .await?;
    Ok(())
}
