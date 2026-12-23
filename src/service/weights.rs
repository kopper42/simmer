//! Weight conversion around the scale endpoint ([`crate::density`]): the cache of what is known
//! about ingredients the built-in table does not know, the lookup that asks the AI model about
//! them, and the administrators' entries.
//!
//! * Every reader gets the table and the cache; nothing here needs the `ai` group.
//! * A lookup (`lookup: true`) needs the `ai` group and smart scaling, like `mode: ai` (checked
//!   by `scale_recipe` before anything is computed). It asks one model call about the names that
//!   are neither in the table nor in the cache, stores every valid answer (source `ai`, never
//!   replacing a row that is there) and uses it at once. Content that is not usable JSON
//!   converts nothing and is not an error; transport failures are errors, as in scaling.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::AppService;
use crate::ai_timing::Task;
use crate::db::{self, densities::DensityRow};
use crate::density::{self, Verdict};
use crate::error::{AppError, AppResult};
use crate::models::{ScaleResult, WeightMode};

/// Longest name an administrator may set (characters).
const MAX_ADMIN_NAME_CHARS: usize = 100;

impl AppService {
    /// Convert a finished scale result to weights (`mode` other than off), with the cache and,
    /// when `lookup` is set, one model call for the names nothing is known about. The caller has
    /// checked that a lookup is allowed.
    pub(crate) async fn convert_weights(&self, result: ScaleResult, mode: WeightMode, small: bool, lookup: bool) -> AppResult<ScaleResult> {
        if mode == WeightMode::Off {
            return Ok(result);
        }
        // the name lookups and the conversion read every ingredient: the bounded lane, not an async worker
        let (unknown, result) = crate::blocking::run(&crate::blocking::COMPUTE, move || (density::unknown_names(&result, small), result)).await?;
        let keys: Vec<String> = unknown.iter().map(|(k, _)| k.clone()).collect();
        let mut cache = verdicts(db::densities::get_many(&self.pool, &keys).await?);
        let (mut asked, mut model) = (0, None);
        if lookup {
            let ask: Vec<(String, String)> = unknown
                .iter()
                .filter(|(k, _)| !cache.contains_key(k))
                .filter_map(|(k, n)| density::prompt_name(n).map(|n| (k.clone(), n)))
                .take(density::MAX_LOOKUP_NAMES)
                .collect();
            if !ask.is_empty() {
                let names: Vec<String> = ask.iter().map(|(_, n)| n.clone()).collect();
                let user = density::lookup_prompt(&names);
                let timing = self.ai_start(Task::Weights, &self.llm.model);
                let ai = self.llm.chat_json(density::LOOKUP_SYSTEM, &user).await?;
                self.ai_timing.finish(timing);
                asked = ask.len();
                model = Some(self.llm.model.clone());
                for ((key, _), v) in ask.iter().zip(density::parse_lookup(ask.len(), &ai)) {
                    let Some(v) = v else { continue };
                    match db::densities::insert_ai(&self.pool, key, &v, &self.llm.model).await {
                        Ok(true) => {
                            cache.insert(key.clone(), v);
                        }
                        // a row arrived meanwhile (an administrator's): that one counts
                        Ok(false) => cache.extend(verdicts(db::densities::get_many(&self.pool, std::slice::from_ref(key)).await?)),
                        Err(e) => {
                            tracing::warn!(error = %e, "could not store a density answer; it is used for this request only");
                            cache.insert(key.clone(), v);
                        }
                    }
                }
            }
        }
        let (mut result, done) = crate::blocking::run(&crate::blocking::COMPUTE, move || {
            let mut result = result;
            let known = |n: &str| density::resolve(n, cache.get(&density::name_key(n)));
            let done = density::apply_weights_small(&mut result, mode, small, &known);
            (result, done)
        })
        .await?;
        done?;
        if let Some(w) = result.weights.as_mut() {
            w.looked_up = asked;
            w.model = model;
        }
        Ok(result)
    }

    /// `GET /api/admin/densities`: the cache and the built-in table.
    pub async fn densities_list(&self) -> AppResult<Value> {
        let rows = db::densities::list(&self.pool).await?;
        let table: Vec<Value> = density::TABLE
            .iter()
            .map(|e| json!({"key": e.key, "density": round3(e.density()), "g_per_cup": e.g_per_cup, "liquid": e.liquid, "aliases": e.aliases}))
            .collect();
        Ok(json!({"entries": rows.iter().map(entry_json).collect::<Vec<_>>(), "table": table}))
    }

    /// `PUT /api/admin/densities/{name}`: an administrator's entry for a name the table does not
    /// know. True in the answer's `created` when the name had no row.
    pub async fn density_set(&self, name: &str, body: &Value) -> AppResult<Value> {
        let key = admin_key(name)?;
        if let Some(e) = density::lookup(name) {
            return Err(AppError::BadRequest(format!(
                "the built-in table already knows {name:?} (entry {:?}); the table always wins over the cache, so this entry would never be used",
                e.key
            )));
        }
        let v = density::validate_verdict(body).ok_or_else(|| AppError::BadRequest(explain_bad_verdict(body)))?;
        let created = db::densities::set_admin(&self.pool, &key, &v).await?;
        let row = db::densities::get_many(&self.pool, std::slice::from_ref(&key)).await?.into_iter().next();
        Ok(json!({"created": created, "entry": row.as_ref().map(entry_json)}))
    }

    /// `DELETE /api/admin/densities/{name}`.
    pub async fn density_delete(&self, name: &str) -> AppResult<Value> {
        let key = admin_key(name)?;
        if !db::densities::delete(&self.pool, &key).await? {
            return Err(AppError::NotFound(format!("the cache has no entry for {name:?}")));
        }
        Ok(json!({"deleted": key}))
    }
}

fn verdicts(rows: Vec<DensityRow>) -> HashMap<String, Verdict> {
    rows.into_iter().filter_map(|r| r.verdict().map(|v| (r.name_key, v))).collect()
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn entry_json(r: &DensityRow) -> Value {
    json!({
        "name": r.name_key,
        "verdict": r.verdict,
        "density": r.density,
        "same_as": r.table_key,
        "liquid": r.liquid,
        "source": r.source,
        "model": r.model,
        "updated_at": r.updated_at,
    })
}

fn admin_key(name: &str) -> AppResult<String> {
    if name.chars().count() > MAX_ADMIN_NAME_CHARS {
        return Err(AppError::BadRequest(format!("an ingredient name may have at most {MAX_ADMIN_NAME_CHARS} characters")));
    }
    let key = density::name_key(name);
    if key.is_empty() {
        return Err(AppError::BadRequest("name an ingredient".into()));
    }
    Ok(key)
}

/// Why an administrator's body is not a usable entry.
fn explain_bad_verdict(body: &Value) -> String {
    const SHAPES: &str = "send exactly one of {\"same_as\": \"<table key>\"}, {\"density\": <g/ml>, \"liquid\": true or false} or {\"not_weighed\": true}";
    if let Some(k) = body.get("same_as").and_then(Value::as_str) {
        if density::entry(k).is_none() {
            return format!("the built-in table has no entry {k:?} (GET /api/admin/densities lists the keys); {SHAPES}");
        }
    }
    if let Some(d) = body.get("density").and_then(Value::as_f64) {
        if !density::density_ok(d) {
            return format!("a density must be between {} and {} g/ml", density::DENSITY_MIN, density::DENSITY_MAX);
        }
        if body.get("liquid").and_then(Value::as_bool).is_none() {
            return "a density needs \"liquid\": true or false".into();
        }
    }
    SHAPES.into()
}
