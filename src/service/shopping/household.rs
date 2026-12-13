//! Household tasks (`docs/SHOPPING_API.md`, "Staples, aisles and household settings"; the
//! design's section 3.5): staples and their suggestions, the `skip_staples` setting, the stores'
//! aisles and their order, and a food's aisle.
//!
//! Staples and settings concern no list, so they add no outbox row (its `list_id` cannot be
//! null). A change of aisles that moves lines (an aisle removed, a food's aisle set) adds one
//! `aisles_changed` row per list whose lines moved, so the open pages read the list again.
//!
//! Suggestions come from the ingredient usage of the collection (recipes per ingredient name,
//! as `GET /api/ingredients` counts them) through [`shopping::suggest_staples`]: foods in at
//! least [`SUGGEST_MIN_RECIPES`] recipes, at most [`SUGGEST_LIMIT`] of them.

use std::collections::HashSet;

use serde_json::{json, Value};
use uuid::Uuid;

use super::view;
use super::*;
use crate::db::shopping::{AisleRow, StapleRow};
use crate::models::IngredientListQuery;

/// A food must be in this many recipes to be suggested as a staple.
pub const SUGGEST_MIN_RECIPES: u32 = 3;
/// At most this many suggestions.
pub const SUGGEST_LIMIT: usize = 12;
/// Most aisles a store may have.
pub const MAX_AISLES: usize = 60;

fn staple_json(s: &StapleRow) -> Value {
    json!({"food_key": s.food_key, "name": s.name, "synonyms": s.synonyms, "running_low": s.running_low})
}

/// The food key of a name from a path; empty is 400.
fn key_of(name: &str) -> AppResult<(String, String)> {
    let n = clean_text("a food's name", name, MAX_NAME_CHARS)?;
    let k = shopping::food_key(&n);
    if k.is_empty() {
        return Err(AppError::BadRequest("name a food".into()));
    }
    Ok((n, k))
}

impl AppService {
    /// `GET /api/shopping/staples`.
    pub async fn shopping_staples(&self) -> AppResult<Value> {
        self.shopping_ready().await?;
        let mut c = db::acquire(&self.pool).await?;
        let rows = q::staples(&mut c).await?;
        let skip = q::setting_get(&mut c, "skip_staples").await?.as_deref() != Some("false");
        drop(c);
        let staples: Vec<&StapleRow> = rows.iter().filter(|s| s.state == "staple").collect();
        let engine: Vec<shopping::Staple> = staples.iter().map(|s| shopping::Staple { food_key: s.food_key.clone(), name: s.name.clone(), synonyms: s.synonyms.clone() }).collect();
        let dismissed: Vec<String> = rows.iter().filter(|s| s.state == "dismissed").map(|s| s.food_key.clone()).collect();
        let usage: Vec<(String, u32)> = db::list_ingredients(&self.pool, &IngredientListQuery { q: None, limit: Some(1000), offset: None })
            .await?
            .into_iter()
            .map(|i| (i.name, u32::try_from(i.recipes).unwrap_or(0)))
            .collect();
        let suggestions = shopping::suggest_staples(&usage, &engine, &dismissed, SUGGEST_MIN_RECIPES, SUGGEST_LIMIT);
        Ok(json!({
            "skip_staples": skip,
            "staples": staples.iter().map(|s| staple_json(s)).collect::<Vec<_>>(),
            "suggestions": suggestions.iter().map(|s| json!({"food_key": s.food_key, "name": s.name, "recipes": s.recipes})).collect::<Vec<_>>(),
        }))
    }

    /// `PUT /api/shopping/staples/{name}`: the staple; made when it is not one.
    pub async fn shopping_staple_put(&self, name: &str, req: &StaplePut, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "staple_put", name, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let (name, food_key) = key_of(name)?;
        let synonyms = match &req.synonyms {
            Some(list) => {
                let mut out: Vec<String> = vec![];
                for s in list {
                    let s = clean_text("a synonym", s, MAX_NAME_CHARS)?;
                    if !out.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                        out.push(s);
                    }
                }
                Some(out)
            }
            None => None,
        };
        let mut tx = db::begin(&self.pool).await?;
        let existing = q::staples(&mut tx).await?.into_iter().find(|s| s.food_key == food_key);
        let row = match existing {
            Some(s) if s.state == "staple" => StapleRow { synonyms: synonyms.unwrap_or(s.synonyms), running_low: req.running_low.unwrap_or(s.running_low), ..s },
            _ => StapleRow { food_key: food_key.clone(), name, synonyms: synonyms.unwrap_or_default(), running_low: req.running_low.unwrap_or(false), state: "staple".into() },
        };
        q::upsert_staple(&mut tx, &row).await?;
        self.shopping_finish(tx, &idem, staple_json(&row)).await
    }

    /// `DELETE /api/shopping/staples/{name}`: `{"deleted": food_key}`; 404 when it is not a staple.
    pub async fn shopping_staple_delete(&self, name: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "staple_delete", name, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let (_, food_key) = key_of(name)?;
        let mut tx = db::begin(&self.pool).await?;
        if !q::staples(&mut tx).await?.iter().any(|s| s.food_key == food_key && s.state == "staple") {
            return Err(AppError::NotFound(format!("{name:?} is not a staple")));
        }
        q::delete_staple(&mut tx, &food_key).await?;
        self.shopping_finish(tx, &idem, json!({"deleted": food_key})).await
    }

    /// `POST /api/shopping/staples/dismiss`: `{"dismissed": food_key}`. A staple stays a staple.
    pub async fn shopping_staple_dismiss(&self, req: &StapleDismiss, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "staple_dismiss", "", req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let (name, food_key) = key_of(&req.name)?;
        let mut tx = db::begin(&self.pool).await?;
        let is_staple = q::staples(&mut tx).await?.iter().any(|s| s.food_key == food_key && s.state == "staple");
        if !is_staple {
            q::upsert_staple(&mut tx, &StapleRow { food_key: food_key.clone(), name, synonyms: vec![], running_low: false, state: "dismissed".into() }).await?;
        }
        self.shopping_finish(tx, &idem, json!({"dismissed": food_key})).await
    }

    /// `PUT /api/shopping/settings`: `{"skip_staples": bool}`.
    pub async fn shopping_settings_put(&self, req: &SettingsPut, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "settings_put", "", req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let mut tx = db::begin(&self.pool).await?;
        q::setting_set(&mut tx, "skip_staples", if req.skip_staples { "true" } else { "false" }).await?;
        self.shopping_finish(tx, &idem, json!({"skip_staples": req.skip_staples})).await
    }

    /// The household setting `skip_staples` (true unless set to false).
    pub async fn shopping_skip_staples(&self) -> AppResult<bool> {
        let mut c = db::acquire(&self.pool).await?;
        Ok(q::setting_get(&mut c, "skip_staples").await?.as_deref() != Some("false"))
    }

    /// `GET /api/shopping/aisles`.
    pub async fn shopping_aisles(&self) -> AppResult<Value> {
        self.shopping_ready().await?;
        let mut c = db::acquire(&self.pool).await?;
        aisles_json(&mut c).await
    }

    /// `PUT /api/shopping/aisles`: the aisles of one store in their new order; answers as `GET`.
    pub async fn shopping_aisles_put(&self, req: &AislesPut, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "aisles_put", "", req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let store = Uuid::parse_str(req.store_id.trim()).map_err(|_| AppError::BadRequest(format!("no store {:?}", req.store_id)))?;
        if req.aisles.len() > MAX_AISLES {
            return Err(AppError::BadRequest(format!("a store may have at most {MAX_AISLES} aisles")));
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        if !q::stores(&mut tx).await?.iter().any(|s| s.id == store) {
            return Err(AppError::BadRequest(format!("no store {:?}", req.store_id)));
        }
        let old: Vec<AisleRow> = q::aisles(&mut tx).await?.into_iter().filter(|a| a.store_id == store).collect();
        let other_name = shopping::DEFAULT_AISLES[shopping::DEFAULT_AISLES.len() - 1];
        let other = old.iter().find(|a| a.name == other_name).cloned();
        // read and check the new order
        let mut new: Vec<(Option<Uuid>, String)> = vec![];
        let mut names: HashSet<String> = HashSet::new();
        for e in &req.aisles {
            let name = clean_text("an aisle's name", &e.name, MAX_NAME_CHARS)?;
            if !names.insert(name.to_lowercase()) {
                return Err(AppError::BadRequest(format!("the aisle {name:?} is there twice")));
            }
            let id = match e.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => {
                    let id = Uuid::parse_str(s).map_err(|_| AppError::BadRequest(format!("no aisle {s:?} in this store")))?;
                    if !old.iter().any(|a| a.id == id) {
                        return Err(AppError::BadRequest(format!("no aisle {s:?} in this store")));
                    }
                    if new.iter().any(|(x, _)| *x == Some(id)) {
                        return Err(AppError::BadRequest(format!("the aisle {s:?} is there twice")));
                    }
                    Some(id)
                }
                None => None,
            };
            if let Some(o) = &other {
                if id == Some(o.id) && name != other_name {
                    return Err(AppError::BadRequest(format!("{other_name} cannot be renamed")));
                }
            }
            new.push((id, name));
        }
        if let Some(o) = &other {
            if !new.iter().any(|(id, _)| *id == Some(o.id)) {
                return Err(AppError::BadRequest(format!("{other_name} cannot be removed")));
            }
        }
        // removed aisles: their lines go to Other
        let keep: HashSet<Uuid> = new.iter().filter_map(|(id, _)| *id).collect();
        let removed: Vec<Uuid> = old.iter().filter(|a| !keep.contains(&a.id)).map(|a| a.id).collect();
        let moved_lists = q::lists_with_items_in_aisles(&mut tx, &removed).await?;
        // a new Other when the store had none
        let mut target = other.as_ref().map(|o| o.id);
        for (pos, (id, name)) in new.iter().enumerate() {
            let position = pos as i64 + 1;
            match id {
                Some(id) => {
                    let before = old.iter().find(|a| a.id == *id).map(|a| a.name.clone()).unwrap_or_default();
                    q::update_aisle(&mut tx, *id, name, position).await?;
                    if before != *name {
                        q::rename_food_aisles(&mut tx, &before, name).await?;
                    }
                }
                None => {
                    let nid = Uuid::new_v4();
                    q::insert_aisle(&mut tx, &AisleRow { id: nid, store_id: store, name: name.clone(), position }).await?;
                    if name == other_name {
                        target = Some(nid);
                    }
                }
            }
        }
        if !removed.is_empty() {
            let to = match target {
                Some(t) => t,
                None => {
                    let nid = Uuid::new_v4();
                    q::insert_aisle(&mut tx, &AisleRow { id: nid, store_id: store, name: other_name.into(), position: new.len() as i64 + 1 }).await?;
                    nid
                }
            };
            q::delete_aisles(&mut tx, &removed, to).await?;
        }
        for l in moved_lists {
            outbox(&mut tx, l, "aisles_changed", &[], &by).await?;
        }
        let out = aisles_json(&mut tx).await?;
        self.shopping_finish(tx, &idem, out).await
    }

    /// `PATCH /api/shopping/stores/{store}`: rename a store; answers as `GET /api/shopping/aisles`.
    pub async fn shopping_store_rename(&self, store: &str, req: &StorePatch, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "store_rename", store, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let id = Uuid::parse_str(store.trim()).map_err(|_| AppError::NotFound(format!("no store {store:?}")))?;
        let name = clean_text("a store's name", &req.name, MAX_NAME_CHARS)?;
        let mut tx = db::begin(&self.pool).await?;
        let stores = q::stores(&mut tx).await?;
        if !stores.iter().any(|s| s.id == id) {
            return Err(AppError::NotFound(format!("no store {store:?}")));
        }
        if stores.iter().any(|s| s.id != id && s.name.eq_ignore_ascii_case(&name)) {
            return Err(AppError::BadRequest(format!("there is a store called {name:?} already")));
        }
        q::rename_store(&mut tx, id, &name).await?;
        let out = aisles_json(&mut tx).await?;
        self.shopping_finish(tx, &idem, out).await
    }

    /// `DELETE /api/shopping/stores/{store}`: remove a store and its aisles; answers as
    /// `GET /api/shopping/aisles`. Refused (400) while a list is sorted by it (a list that names
    /// no store is sorted by the first one) and for the last store.
    pub async fn shopping_store_delete(&self, store: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "store_delete", store, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let id = Uuid::parse_str(store.trim()).map_err(|_| AppError::NotFound(format!("no store {store:?}")))?;
        let mut tx = db::begin(&self.pool).await?;
        let stores = q::stores(&mut tx).await?;
        let Some(pos) = stores.iter().position(|s| s.id == id) else {
            return Err(AppError::NotFound(format!("no store {store:?}")));
        };
        if stores.len() == 1 {
            return Err(AppError::BadRequest("the last store cannot be removed".into()));
        }
        let using = q::lists_using_store(&mut tx, id, pos == 0).await?;
        if !using.is_empty() {
            let names = using.iter().map(|n| format!("{n:?}")).collect::<Vec<_>>().join(", ");
            return Err(AppError::BadRequest(format!("the store is in use by the list {names}: give the list another store first")));
        }
        q::delete_store(&mut tx, id).await?;
        let out = aisles_json(&mut tx).await?;
        self.shopping_finish(tx, &idem, out).await
    }

    /// `PUT /api/shopping/foods/{name}/aisle`: `{"food_key", "aisle", "source": "user"}`. The
    /// open lines of that food on every list move to the aisle.
    pub async fn shopping_food_aisle_put(&self, name: &str, req: &FoodAislePut, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "food_aisle_put", name, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let (_, food_key) = key_of(name)?;
        let wanted = clean_text("an aisle's name", &req.aisle, MAX_NAME_CHARS)?;
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let all = q::aisles(&mut tx).await?;
        let aisle_name = view::aisle_named(&all, &wanted).map(|a| a.name.clone()).ok_or_else(|| AppError::BadRequest(format!("no aisle {wanted:?}")))?;
        q::set_food_aisle(&mut tx, &food_key, &aisle_name, "user").await?;
        let lines = q::open_items_of_foods(&mut tx, std::slice::from_ref(&food_key)).await?;
        let mut lists: Vec<Uuid> = vec![];
        for mut line in lines {
            let Some(list) = q::list_get(&mut tx, line.list_id, false).await? else { continue };
            let Some(to) = view::aisle_named(&view::store_aisles(&list, &all), &aisle_name).map(|a| a.id) else { continue };
            if line.aisle_id != Some(to) {
                let old = line.aisle_id;
                line.aisle_id = Some(to);
                line.revision += 1;
                q::save_item(&mut tx, &line).await?;
                q::insert_history(&mut tx, line.id, line.list_id, &by, "local", "aisle", old.map(|u| u.to_string()).as_deref(), Some(&to.to_string())).await?;
                if !lists.contains(&line.list_id) {
                    lists.push(line.list_id);
                }
            }
        }
        for l in lists {
            outbox(&mut tx, l, "aisles_changed", &[], &by).await?;
        }
        self.shopping_finish(tx, &idem, json!({"food_key": food_key, "aisle": aisle_name, "source": "user"})).await
    }
}

/// `{"stores", "aisles"}` as `GET /api/shopping/aisles` answers.
async fn aisles_json(conn: &mut db::Conn) -> AppResult<Value> {
    let stores = q::stores(conn).await?;
    let aisles = q::aisles(conn).await?;
    Ok(json!({
        "stores": stores.iter().map(|s| json!({"id": s.id.to_string(), "name": s.name})).collect::<Vec<_>>(),
        "aisles": aisles.iter().map(|a| json!({"id": a.id.to_string(), "store_id": a.store_id.to_string(), "name": a.name, "position": a.position})).collect::<Vec<_>>(),
    }))
}
