//! The row-by-row index writer as it was before the writes were batched (plan 2.1), kept
//! for `tests/index_batch.rs` only: it proves that [`super::index_recipe`] writes the same
//! rows. Not used by the server; only built with the Cargo feature `testing`.
//!
//! It also writes what index format 10 added (`recipes.author`, `title_norm`,
//! `title_norm_stripped`, `recipe_source_links`), the way the row-by-row writer did on the
//! branch that added them: the same keys and author expression, the links one `INSERT` each;
//! and what format 12 added (`recipes.adapted_from`, by the same `draft::adapted_from_id`).

use super::backend::{Conn, ConnRef};
use super::index_write::{RecipeRow, SearchText, PG_AUTHOR_OF_12};
use super::{content_hash, saturate_i32, sqlite, truncate_utf8};
use crate::cooklang::{self, Recipe};
use crate::error::{AppError, AppResult};
use super::IndexOutcome;

/// Parse `source` and (re)write the index rows for the recipe at `path`.
///
/// On success any stale marker and diagnostic for `path` are cleared. A row whose
/// `blob_sha` already matches is left alone unless `force` is set (format-version bump
/// or an explicit full reindex). Returns `BadRequest` when the file cannot be indexed;
/// the caller records that with [`record_failure`]. Any database error leaves the
/// connection in a failed statement state, so callers run this inside a savepoint.
///
/// `search_limit`: when set, the text fed to `to_tsvector` is truncated to about this many
/// bytes in total (used to retry a recipe whose search document exceeds Postgres's limit).
/// The stored source, body and metadata are never truncated.
pub async fn index_recipe_legacy(
    conn: &mut Conn,
    path: &str,
    source: &str,
    blob_sha: &str,
    commit_sha: Option<&str>,
    force: bool,
    search_limit: Option<usize>,
) -> AppResult<IndexOutcome> {
    if source.contains('\0') {
        return Err(AppError::BadRequest("file contains a NUL byte, which the index cannot store".into()));
    }
    let recipe = cooklang::parse(source);
    let d = recipe.derive(path);
    let declared = crate::identity::declared_id(source);
    let (id, id_source) = crate::identity::effective_id(path, source);
    let id_error = match &declared {
        crate::identity::DeclaredId::Invalid(why) => Some(why.clone()),
        _ => None,
    };

    let existing: Option<String> =
        on_conn!(conn, |c| sqlx::query_scalar("SELECT blob_sha FROM recipes WHERE path = $1").bind(path).fetch_optional(&mut *c).await)?;
    if !force && existing.as_deref() == Some(blob_sha) {
        // same blob as the row: errors are resolved; a warning about this blob still holds
        on_conn!(conn, |c| {
            sqlx::query("DELETE FROM index_diagnostics WHERE path = $1 AND (severity <> 'warning' OR blob_sha <> $2)")
                .bind(path)
                .bind(blob_sha)
                .execute(&mut *c)
                .await
                .map(|r| r.rows_affected())
        })?;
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
    on_conn!(conn, |c| sqlx::query("DELETE FROM index_diagnostics WHERE path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;

    let slug = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".cook").to_string();
    let title = d.title.clone().unwrap_or_else(|| slug.clone());
    let ingredients = recipe.ingredients();
    let cookware = recipe.cookware();
    let timers = recipe.timers();
    let steps = recipe.steps();

    let ing_text = ingredients.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(" ");
    let cw_text = cookware.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(" ");
    let tag_text = d.tags.iter().chain(d.categories.iter()).cloned().collect::<Vec<_>>().join(" ");
    let steps_text = steps.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
    let description = d.description.clone().unwrap_or_default();
    // Search inputs, truncated on retry only (title, description, ingredients, tags, steps, cookware).
    let budget = search_limit.map(|total| [total / 64, total / 8, total / 8, total / 32, total / 2, total / 32]);
    let cut = |s: &str, i: usize| -> String {
        match budget {
            Some(b) => truncate_utf8(s, b[i]).to_string(),
            None => s.to_string(),
        }
    };
    let (s_title, s_desc, s_ing, s_tag, s_steps, s_cw) =
        (cut(&title, 0), cut(&description, 1), cut(&ing_text, 2), cut(&tag_text, 3), cut(&steps_text, 4), cut(&cw_text, 5));

    let metadata = serde_json::Value::Object(recipe.metadata.clone());
    let body = serde_json::to_value(&recipe.sections).map_err(|e| AppError::Internal(e.to_string()))?;
    let keys = crate::service::duplicates::index_keys(&title, d.source.as_deref(), &recipe.metadata);
    let adapted_from = crate::draft::adapted_from_id(&recipe.metadata, id);
    match conn.kind() {
        ConnRef::Pg(c) => {
            let sql = format!(
                "INSERT INTO recipes (id, path, slug, title, description, servings, servings_text, prep_minutes, cook_minutes,
                                      total_minutes, source, metadata, body, source_text, content_hash, blob_sha, commit_sha, search_doc,
                                      id_source, id_error, author, title_norm, title_norm_stripped, adapted_from)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,
                         setweight(to_tsvector('english', $22), 'A')
                         || setweight(to_tsvector('english', $23 || ' ' || $18 || ' ' || $19), 'B')
                         || setweight(to_tsvector('english', $20 || ' ' || $21), 'C'),
                         $24, $25, {PG_AUTHOR_OF_12}, $26, $27, $28)
                 ON CONFLICT (path) DO UPDATE SET
                    id=EXCLUDED.id, id_source=EXCLUDED.id_source, id_error=EXCLUDED.id_error, slug=EXCLUDED.slug, title=EXCLUDED.title, description=EXCLUDED.description,
                    servings=EXCLUDED.servings, servings_text=EXCLUDED.servings_text, prep_minutes=EXCLUDED.prep_minutes,
                    cook_minutes=EXCLUDED.cook_minutes, total_minutes=EXCLUDED.total_minutes, source=EXCLUDED.source,
                    metadata=EXCLUDED.metadata, body=EXCLUDED.body, source_text=EXCLUDED.source_text,
                    content_hash=EXCLUDED.content_hash, blob_sha=EXCLUDED.blob_sha, commit_sha=EXCLUDED.commit_sha,
                    search_doc=EXCLUDED.search_doc, author=EXCLUDED.author, title_norm=EXCLUDED.title_norm,
                    title_norm_stripped=EXCLUDED.title_norm_stripped, adapted_from=EXCLUDED.adapted_from, stale=false, stale_blob_sha=NULL, updated_at=now()"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(path)
            .bind(&slug)
            .bind(&title)
            .bind(&d.description)
            .bind(d.servings)
            .bind(&d.servings_text)
            .bind(d.prep_minutes)
            .bind(d.cook_minutes)
            .bind(d.total_minutes)
            .bind(&d.source)
            .bind(&metadata)
            .bind(&body)
            .bind(source)
            .bind(content_hash(source))
            .bind(blob_sha)
            .bind(commit_sha)
            .bind(&s_ing)
            .bind(&s_tag)
            .bind(&s_steps)
            .bind(&s_cw)
            .bind(&s_title)
            .bind(&s_desc)
            .bind(id_source.as_str())
            .bind(&id_error)
            .bind(&keys.title_norm)
            .bind(&keys.title_norm_stripped)
            .bind(adapted_from)
            .execute(&mut *c)
            .await?;
        }
        ConnRef::Sqlite(c) => {
            let search = SearchText {
                title: s_title.clone(),
                description: s_desc.clone(),
                ingredients: s_ing.clone(),
                labels: s_tag.clone(),
                steps: s_steps.clone(),
                cookware: s_cw.clone(),
            };
            // the old upsert left image_path / image_generated alone; index_pictures sets them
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
                image_path: None,
                image_generated: false,
                search: &search,
                title_norm: &keys.title_norm,
                title_norm_stripped: keys.title_norm_stripped.as_deref(),
                adapted_from,
            };
            sqlite::upsert_recipe(c, &row).await?;
        }
    }

    index_pictures(conn, path, &recipe).await?;
    on_conn!(conn, |c| sqlx::query("DELETE FROM recipe_source_links WHERE recipe_path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    for link in &keys.source_links {
        on_conn!(conn, |c| {
            sqlx::query("INSERT INTO recipe_source_links (url_norm, recipe_path) VALUES ($1, $2)").bind(link).bind(path).execute(&mut *c).await.map(|r| r.rows_affected())
        })?;
    }
    on_conn!(conn, |c| sqlx::query("DELETE FROM ingredients WHERE recipe_path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    on_conn!(conn, |c| sqlx::query("DELETE FROM cookware WHERE recipe_path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    on_conn!(conn, |c| sqlx::query("DELETE FROM steps WHERE recipe_path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    on_conn!(conn, |c| sqlx::query("DELETE FROM timers WHERE recipe_path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    for i in &ingredients {
        on_conn!(conn, |c| {
    sqlx::query(
                "INSERT INTO ingredients (recipe_path, position, step_position, quantity, quantity_value, unit, name, name_key, note, modifiers)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(path)
            .bind(i.index as i32)
            .bind(i.step.map(|s| s as i32))
            .bind(&i.quantity)
            .bind(i.quantity_value)
            .bind(&i.unit)
            .bind(&i.name)
            .bind(i.name.trim().to_lowercase())
            .bind(&i.note)
            .bind(&i.modifiers)
            .execute(&mut *c)
            .await
            .map(|r| r.rows_affected())
        })?;
    }
    for cw in &cookware {
        on_conn!(conn, |c| {
    sqlx::query("INSERT INTO cookware (recipe_path, position, step_position, name, quantity) VALUES ($1,$2,$3,$4,$5)")
                .bind(path)
                .bind(cw.index as i32)
                .bind(cw.step.map(|s| s as i32))
                .bind(&cw.name)
                .bind(&cw.quantity)
                .execute(&mut *c)
                .await
                .map(|r| r.rows_affected())
        })?;
    }
    for s in &steps {
        on_conn!(conn, |c| {
    sqlx::query("INSERT INTO steps (recipe_path, position, section_name, text, segments, timer_seconds) VALUES ($1,$2,$3,$4,$5,$6)")
                .bind(path)
                .bind(s.position as i32)
                .bind(&s.section)
                .bind(&s.text)
                .bind(serde_json::to_value(&s.segments).map_err(|e| AppError::Internal(e.to_string()))?)
                .bind(s.timer_seconds.map(saturate_i32))
                .execute(&mut *c)
                .await
                .map(|r| r.rows_affected())
        })?;
    }
    for t in &timers {
        on_conn!(conn, |c| {
    sqlx::query("INSERT INTO timers (recipe_path, position, step_position, name, quantity, unit, seconds) VALUES ($1,$2,$3,$4,$5,$6,$7)")
                .bind(path)
                .bind(t.index as i32)
                .bind(t.step.map(|s| s as i32))
                .bind(&t.name)
                .bind(&t.quantity)
                .bind(&t.unit)
                .bind(t.seconds.map(saturate_i32))
                .execute(&mut *c)
                .await
                .map(|r| r.rows_affected())
        })?;
    }

    on_conn!(conn, |c| sqlx::query("DELETE FROM recipe_tags WHERE recipe_path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    for (kind, names) in [("tag", &d.tags), ("category", &d.categories)] {
        for name in names {
            // A new label starts with this recipe's spelling. An existing row keeps its name
            // here (the no-op update only makes RETURNING work); the display name is chosen
            // for the whole index by `refresh_label_names` at the end of the run.
            let tag_id: i32 = match conn.kind() {
                ConnRef::Pg(c) => {
                    sqlx::query_scalar(
                        "INSERT INTO tags (name, kind) VALUES ($1, $2)
                 ON CONFLICT (kind, lower(name)) DO UPDATE SET name = tags.name
                 RETURNING id",
                    )
                    .bind(name)
                    .bind(kind)
                    .fetch_one(&mut *c)
                    .await?
                }
                ConnRef::Sqlite(c) => tag_id_sqlite(c, name, kind).await?,
            };
            // the link records the spelling this recipe uses (the input of the display name)
            on_conn!(conn, |c| {
                sqlx::query("INSERT INTO recipe_tags (recipe_path, tag_id, name) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
                    .bind(path)
                    .bind(tag_id)
                    .bind(name)
                    .execute(&mut *c)
                    .await
                    .map(|r| r.rows_affected())
            })?;
        }
    }

    Ok(if existing.is_some() { IndexOutcome::Updated } else { IndexOutcome::Created })
}

/// The picture references of a recipe row: `recipes.image_path` and `recipe_images` (main,
/// gallery and step pictures; original pictures get no rows, see `index_write::ImageRow`).
async fn index_pictures(conn: &mut Conn, path: &str, recipe: &Recipe) -> AppResult<()> {
    let pics = crate::images::pictures_of(recipe);
    on_conn!(conn, |c| {
        sqlx::query("UPDATE recipes SET image_path = $2, image_generated = $3 WHERE path = $1")
            .bind(path)
            .bind(&pics.main)
            .bind(pics.main_generated)
            .execute(&mut *c)
            .await
            .map(|r| r.rows_affected())
    })?;
    on_conn!(conn, |c| sqlx::query("DELETE FROM recipe_images WHERE recipe_path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    let mut rows: Vec<(&str, i32, Option<i32>, &str)> = vec![];
    if let Some(m) = &pics.main {
        rows.push(("main", 0, None, m));
    }
    for (i, g) in pics.gallery.iter().enumerate() {
        rows.push(("gallery", i as i32, None, g));
    }
    for (step, list) in pics.steps.iter().enumerate() {
        for (i, p) in list.iter().enumerate() {
            rows.push(("step", i as i32, Some(step as i32), p));
        }
    }
    for (role, position, step, image) in rows {
        let hash = crate::images::PicturePath::parse(image).map(|p| p.hash).unwrap_or_default();
        on_conn!(conn, |c| {
    sqlx::query("INSERT INTO recipe_images (recipe_path, role, position, step_position, image_path, hash) VALUES ($1,$2,$3,$4,$5,$6)")
                .bind(path)
                .bind(role)
                .bind(position)
                .bind(step)
                .bind(image)
                .bind(hash)
                .execute(&mut *c)
                .await
                .map(|r| r.rows_affected())
        })?;
    }
    Ok(())
}

/// The id of the label `(kind, name)`, created with this spelling when it is new (SQLite).
async fn tag_id_sqlite(conn: &mut sqlx::SqliteConnection, name: &str, kind: &str) -> AppResult<i32> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tags (name, name_key, kind) VALUES ($1, $2, $3)
         ON CONFLICT (kind, name_key) DO UPDATE SET name = tags.name
         RETURNING id",
    )
    .bind(name)
    .bind(name.to_lowercase())
    .bind(kind)
    .fetch_one(conn)
    .await?)
}
