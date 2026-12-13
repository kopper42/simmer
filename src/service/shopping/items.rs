//! The lines of a list: adding free text, changing a line, answering its question, removing it,
//! ticks and clearing the cart (`docs/SHOPPING_API.md`, "Items"; the design's sections 3.2,
//! 3.5 and 4.4).
//!
//! # Adding free text
//!
//! Each line is read by [`shopping::parse_free_text`]:
//!
//! * **An amount and a food** ("2 lemons") joins the open line of that food on the list (a new
//!   `hand` source; the line's revision goes up). When the food's line is ticked, the amount goes
//!   on a new line with `extra_of` naming the ticked one. When the food has only a removed line,
//!   that line comes back: a person added the food again, so its recipe sources count again and
//!   its earlier hand-added sources are dropped. Otherwise it makes a new line.
//! * **Text without an amount** ("paper towels") is a line of its own, kept as typed, unless an
//!   open line with the same text exists (then nothing is added and that line is answered).
//!   A removed line with the same text comes back instead of a new one.
//!
//! A new line's aisle is the food's learned aisle, else [`shopping::aisle_for`] (stored as
//! learned with source `rule`), else Other. When anything is added to the default list, the
//! staples marked running low that have no open or removed line there are put on it as lines of
//! their own ([`running_low`]); the mark clears when such a line is ticked.
//!
//! # Ticks
//!
//! A tick sets a state and never fails on a revision. Ticking stores who and when and the bought
//! snapshot ([`shopping::Bought::of`]); unticking clears them and joins the line with its extra
//! lines (their sources move to it, they are deleted). A tick request holds the list's row and
//! then each line's while it changes them, so ticks from several phones wait for each other and
//! none is lost.
//!
//! # Locks
//!
//! Every write that changes lines locks the list's row first and the lines after it
//! (`SELECT ... FOR UPDATE` on Postgres; a SQLite transaction holds the file), so two writes
//! never wait for each other in a circle.

use std::collections::HashMap;

use serde_json::{json, Value};
use uuid::Uuid;

use super::view::{self, Knowledge};
use super::*;
use crate::db::shopping::{AisleRow, ItemRow, SourceRow};
use crate::db::{Conn, Pool};
use crate::shopping::{Answer, Bought, Confirm};

/// The aisle a new line of this food goes in, in the store whose aisles are `aisles`: the
/// learned aisle, else the rules' guess (stored as learned, source `rule`), else Other.
pub async fn aisle_for_new(conn: &mut Conn, aisles: &[AisleRow], food_key: &str) -> AppResult<Option<Uuid>> {
    let learned = q::food_aisles(conn, &[food_key.to_string()]).await?;
    if let Some(a) = learned.get(food_key).and_then(|l| view::aisle_named(aisles, &l.aisle_name)) {
        return Ok(Some(a.id));
    }
    if let Some(name) = shopping::aisle_for(food_key) {
        if let Some(a) = view::aisle_named(aisles, name) {
            q::set_food_aisle(conn, food_key, &a.name, "rule").await?;
            return Ok(Some(a.id));
        }
    }
    Ok(view::other_of(aisles).map(|a| a.id))
}

/// Recompute a line from its sources (read on `conn`) and store it with the given revision
/// bump. Returns the stored row.
pub async fn store_line(pool: &Pool, conn: &mut Conn, mut item: ItemRow, bump: bool) -> AppResult<ItemRow> {
    let sources = q::sources_of_items(conn, &[item.id]).await?.remove(&item.id).unwrap_or_default();
    let recipes = q::list_recipes(conn, item.list_id).await?.into_iter().map(|r| (r.id, r)).collect();
    let know = Knowledge::load(pool, conn, &[(item.name.clone(), item.food_key.clone())]).await?;
    let line = view::line_of(&item, &sources, &recipes, &know);
    view::apply_line(&mut item, &line);
    if bump {
        item.revision += 1;
    }
    q::save_item(conn, &item).await?;
    Ok(item)
}

/// A hand-added source on `item`.
fn hand_source(item: Uuid, ft: &shopping::FreeText, position: i64) -> SourceRow {
    SourceRow {
        id: Uuid::new_v4(),
        item_id: item,
        kind: "hand".into(),
        list_recipe_id: None,
        base_min: ft.amount.as_ref().map(|a| a.min),
        base_max: ft.amount.as_ref().map(|a| a.max),
        unit: ft.amount.as_ref().map(|a| a.unit.clone()).filter(|u| !u.is_empty()),
        fixed: false,
        optional: false,
        note: ft.note.clone(),
        raw_text: Some(ft.text.clone()),
        name: ft.name.clone(),
        position,
    }
}

/// True when a line shows plain text equal to `text` (case ignored): no amount, and its name
/// or shown text is the text.
fn same_plain_text(item: &ItemRow, text: &str) -> bool {
    item.total_min.is_none() && (item.name.eq_ignore_ascii_case(text) || item.display_text.eq_ignore_ascii_case(text))
}

/// Make a new line of `ft` on the list with one hand source.
async fn new_line(conn: &mut Conn, list: &ListRow, aisles: &[AisleRow], ft: &shopping::FreeText, extra_of: Option<Uuid>, by: &str) -> AppResult<ItemRow> {
    let aisle = aisle_for_new(conn, aisles, &ft.food_key).await?;
    let pos = q::next_position(conn, list.id).await?;
    let mut item = ItemRow::new(list.id, &ft.food_key, &ft.name, aisle, pos, by);
    item.extra_of = extra_of;
    q::insert_item(conn, &item).await?;
    q::insert_source(conn, &hand_source(item.id, ft, 0)).await?;
    Ok(item)
}

/// Put the staples marked running low on the default list (see the module documentation).
/// The ids of the lines made. Does nothing for another list.
pub async fn running_low(pool: &Pool, conn: &mut Conn, list: &ListRow, by: &str) -> AppResult<Vec<Uuid>> {
    if !list.is_default {
        return Ok(vec![]);
    }
    let low: Vec<q::StapleRow> = q::staples(conn).await?.into_iter().filter(|s| s.running_low && s.state == "staple").collect();
    if low.is_empty() {
        return Ok(vec![]);
    }
    let aisles = view::store_aisles(list, &q::aisles(conn).await?);
    let mut made = vec![];
    for s in low {
        let lines = q::items_of_food(conn, list.id, &s.food_key).await?;
        if lines.iter().any(|i| i.checked_at.is_none()) {
            continue; // an open line, or a removed one that nothing but a person brings back
        }
        let ft = shopping::FreeText { text: s.name.clone(), name: s.name.clone(), food_key: s.food_key.clone(), amount: None, note: None };
        let item = new_line(conn, list, &aisles, &ft, None, by).await?;
        let item = store_line(pool, conn, item, false).await?;
        made.push(item.id);
    }
    Ok(made)
}

impl AppService {
    /// `POST /api/shopping/lists/{list}/items`: `{"added": [Item], "change"}`.
    pub async fn shopping_items_add(&self, list: &str, req: &ItemsAdd, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "items_add", list, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let mut lines: Vec<String> = vec![];
        if let Some(t) = &req.text {
            lines.extend(shopping::split_pasted(t));
        }
        for l in req.lines.iter().flatten() {
            lines.extend(shopping::split_pasted(l));
        }
        if lines.is_empty() {
            return Err(AppError::BadRequest("send the items as \"text\" (one per line) or \"lines\"".into()));
        }
        if lines.len() > MAX_LINES {
            return Err(AppError::BadRequest(format!("at most {MAX_LINES} lines at a time")));
        }
        for l in &lines {
            if l.chars().count() > MAX_TEXT_CHARS {
                return Err(AppError::BadRequest(format!("a line may have at most {MAX_TEXT_CHARS} characters")));
            }
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let list = self.shopping_list_row(&mut tx, list, true).await?;
        let aisles = view::store_aisles(&list, &q::aisles(&mut tx).await?);
        let mut touched: Vec<Uuid> = vec![];
        let mut answer: Vec<Uuid> = vec![];
        for text in &lines {
            let ft = shopping::parse_free_text(text);
            let lines_of_food = q::items_of_food(&mut tx, list.id, &ft.food_key).await?;
            let id = if ft.amount.is_some() {
                if let Some(open) = lines_of_food.iter().find(|i| i.is_open()) {
                    let pos = q::next_source_position(&mut tx, open.id).await?;
                    q::insert_source(&mut tx, &hand_source(open.id, &ft, pos)).await?;
                    store_line(&self.pool, &mut tx, open.clone(), true).await?.id
                } else if let Some(ticked) = lines_of_food.iter().find(|i| i.checked_at.is_some() && i.removed_at.is_none()) {
                    let item = new_line(&mut tx, &list, &aisles, &ft, Some(ticked.id), &by).await?;
                    store_line(&self.pool, &mut tx, item, false).await?.id
                } else if let Some(removed) = lines_of_food.iter().find(|i| i.removed_at.is_some()) {
                    self.revive(&mut tx, removed, &ft).await?
                } else {
                    let item = new_line(&mut tx, &list, &aisles, &ft, None, &by).await?;
                    store_line(&self.pool, &mut tx, item, false).await?.id
                }
            } else if let Some(same) = lines_of_food.iter().find(|i| i.is_open() && same_plain_text(i, &ft.text)) {
                same.id
            } else if let Some(removed) = lines_of_food.iter().find(|i| i.removed_at.is_some() && same_plain_text(i, &ft.text)) {
                self.revive(&mut tx, removed, &ft).await?
            } else {
                let item = new_line(&mut tx, &list, &aisles, &ft, None, &by).await?;
                store_line(&self.pool, &mut tx, item, false).await?.id
            };
            if !answer.contains(&id) {
                answer.push(id);
            }
            if !touched.contains(&id) {
                touched.push(id);
            }
        }
        for id in running_low(&self.pool, &mut tx, &list, &by).await? {
            touched.push(id);
            answer.push(id);
        }
        q::bump_list(&mut tx, list.id).await?;
        let change = outbox(&mut tx, list.id, "items_added", &touched, &by).await?;
        let mut rows = vec![];
        for id in &answer {
            if let Some(r) = q::item_get(&mut tx, *id, false).await? {
                rows.push(r);
            }
        }
        let added = view::render_items(&self.pool, &mut tx, &list, &rows, self.cfg.shopping.unit_hint).await?;
        self.shopping_finish(tx, &idem, json!({"added": added, "change": change})).await
    }

    /// Bring a removed line back with a new hand source (its earlier hand sources dropped).
    async fn revive(&self, conn: &mut Conn, removed: &ItemRow, ft: &shopping::FreeText) -> AppResult<Uuid> {
        q::delete_sources_of_kind(conn, removed.id, "hand").await?;
        q::unremove_item(conn, removed.id).await?;
        let pos = q::next_source_position(conn, removed.id).await?;
        q::insert_source(conn, &hand_source(removed.id, ft, pos)).await?;
        q::insert_history(conn, removed.id, removed.list_id, &self.shopping_by(), "local", "removed", Some("true"), Some("false")).await?;
        let mut row = removed.clone();
        row.removed_at = None;
        if row.override_text.is_none() {
            row.name = ft.name.clone();
        }
        Ok(store_line(&self.pool, conn, row, true).await?.id)
    }

    /// Read a line for a change with its list, both locked: the list first, as every write
    /// locks them, so two writes never wait for each other in a circle.
    async fn item_for_write(&self, conn: &mut Conn, item: &str) -> AppResult<(ItemRow, ListRow)> {
        let id = parse_id("item", item)?;
        let missing = || AppError::NotFound(format!("no item {item:?}"));
        let first = q::item_get(conn, id, false).await?.ok_or_else(missing)?;
        let list = q::list_get(conn, first.list_id, true).await?.ok_or_else(missing)?;
        let row = q::item_get(conn, id, true).await?.filter(|r| r.removed_at.is_none()).ok_or_else(missing)?;
        Ok((row, list))
    }

    /// One line rendered, read on `conn`.
    async fn one_item(&self, conn: &mut Conn, list: &ListRow, id: Uuid) -> AppResult<Item> {
        let row = q::item_get(conn, id, false).await?.ok_or_else(|| AppError::Internal("the line is not there".into()))?;
        Ok(view::render_items(&self.pool, conn, list, &[row], self.cfg.shopping.unit_hint).await?.remove(0))
    }

    /// `PATCH /api/shopping/items/{item}`: `{"item": Item, "change"}`.
    pub async fn shopping_item_update(&self, item: &str, req: &ItemUpdate, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "item_update", item, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let (row, list) = self.item_for_write(&mut tx, item).await?;
        check_revision("item", row.id, row.revision, req.expected_revision)?;
        let mut new = row.clone();
        let mut history: Vec<(&str, Option<String>, Option<String>)> = vec![];
        if let Some(n) = &req.note {
            let n = n.split_whitespace().collect::<Vec<_>>().join(" ");
            if n.chars().count() > MAX_TEXT_CHARS {
                return Err(AppError::BadRequest(format!("a note may have at most {MAX_TEXT_CHARS} characters")));
            }
            new.note = Some(n).filter(|n| !n.is_empty());
            if new.note != row.note {
                history.push(("note", row.note.clone(), new.note.clone()));
            }
        }
        if let Some(a) = &req.aisle_id {
            let aid = Uuid::parse_str(a.trim()).map_err(|_| AppError::BadRequest(format!("no aisle {a:?}")))?;
            let aisle = q::aisles(&mut tx).await?.into_iter().find(|x| x.id == aid).ok_or_else(|| AppError::BadRequest(format!("no aisle {a:?}")))?;
            new.aisle_id = Some(aid);
            q::set_food_aisle(&mut tx, &row.food_key, &aisle.name, "user").await?;
            if new.aisle_id != row.aisle_id {
                history.push(("aisle", row.aisle_id.map(|u| u.to_string()), Some(aid.to_string())));
            }
        }
        if req.reset_override == Some(true) {
            if req.name.is_some() || req.amount.is_some() {
                return Err(AppError::BadRequest("send reset_override without name or amount".into()));
            }
            let first = q::sources_of_items(&mut tx, &[row.id]).await?.remove(&row.id).unwrap_or_default().into_iter().next();
            new.override_text = None;
            if let Some(f) = first.filter(|f| !f.name.trim().is_empty()) {
                new.name = f.name;
            }
            history.push(("override_text", row.override_text.clone(), None));
        } else if req.name.is_some() || req.amount.is_some() {
            let name = match &req.name {
                Some(n) => clean_text("a name", n, MAX_NAME_CHARS)?,
                None => row.name.clone(),
            };
            let amount = match &req.amount {
                Some(a) => {
                    let a = a.split_whitespace().collect::<Vec<_>>().join(" ");
                    if a.chars().count() > MAX_TEXT_CHARS {
                        return Err(AppError::BadRequest(format!("an amount may have at most {MAX_TEXT_CHARS} characters")));
                    }
                    a
                }
                None => current_amount(&self.pool, &mut tx, &row).await?,
            };
            new.name = name;
            new.override_text = Some(if amount.is_empty() { new.name.clone() } else { format!("{amount} {}", new.name) });
            if new.override_text != row.override_text {
                history.push(("override_text", row.override_text.clone(), new.override_text.clone()));
            }
        }
        if new.name != row.name {
            history.push(("name", Some(row.name.clone()), Some(new.name.clone())));
        }
        let new = store_line(&self.pool, &mut tx, new, true).await?;
        for (field, old, newv) in &history {
            q::insert_history(&mut tx, row.id, row.list_id, &by, "local", field, old.as_deref(), newv.as_deref()).await?;
        }
        let change = outbox(&mut tx, list.id, "item_changed", &[row.id], &by).await?;
        let out = self.one_item(&mut tx, &list, new.id).await?;
        self.shopping_finish(tx, &idem, json!({"item": out, "change": change})).await
    }

    /// `POST /api/shopping/items/{item}/answer`: `{"item": Item, "change"}`.
    pub async fn shopping_item_answer(&self, item: &str, req: &ItemAnswer, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "item_answer", item, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let answer = match req.use_.trim() {
            "suggestion" => Answer::Suggestion,
            "apart" => Answer::Apart,
            "text" => Answer::Text { text: clean_text("the text", req.text.as_deref().unwrap_or(""), MAX_TEXT_CHARS)? },
            other => return Err(AppError::BadRequest(format!("\"use\" must be suggestion, apart or text, not {other:?}"))),
        };
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let (row, list) = self.item_for_write(&mut tx, item).await?;
        check_revision("item", row.id, row.revision, req.expected_revision)?;
        let sources = q::sources_of_items(&mut tx, &[row.id]).await?.remove(&row.id).unwrap_or_default();
        let recipes = q::list_recipes(&mut tx, list.id).await?.into_iter().map(|r| (r.id, r)).collect();
        let know = Knowledge::load(&self.pool, &mut tx, &[(row.name.clone(), row.food_key.clone())]).await?;
        let fk = know.of(&row.name, &row.food_key);
        let engine = view::engine_sources(&sources, &recipes);
        let question = shopping::combine(&engine, &fk).question;
        match (&answer, &question) {
            (Answer::Text { .. }, _) => {}
            (_, None) => return Err(AppError::BadRequest("this line has no question to answer".into())),
            (Answer::Suggestion, Some(qn)) if qn.suggestion.is_none() => return Err(AppError::BadRequest("this line has no suggestion to take".into())),
            _ => {}
        }
        let done = shopping::apply_answer(&engine, &fk, &answer);
        for c in &done.confirms {
            match c {
                Confirm::Density { food_key } => q::confirm_density(&mut tx, food_key, &by).await?,
                Confirm::Conversion(conv) => {
                    let row = q::ConversionRow { food_key: conv.food_key.clone(), from_unit: conv.from_unit.clone(), to_unit: conv.to_unit.clone(), factor: conv.factor, source: "user".into() };
                    q::upsert_conversion(&mut tx, &row).await?;
                }
            }
        }
        let mut new = row.clone();
        if let Some(t) = &done.override_text {
            new.override_text = Some(t.clone());
            q::insert_history(&mut tx, row.id, row.list_id, &by, "local", "override_text", row.override_text.as_deref(), Some(t)).await?;
        }
        q::set_kept_apart(&mut tx, row.id, done.keep_apart).await?;
        q::insert_history(&mut tx, row.id, row.list_id, &by, "local", "answer", None, Some(req.use_.trim())).await?;
        let new = store_line(&self.pool, &mut tx, new, true).await?;
        let change = outbox(&mut tx, list.id, "item_changed", &[row.id], &by).await?;
        let out = self.one_item(&mut tx, &list, new.id).await?;
        self.shopping_finish(tx, &idem, json!({"item": out, "change": change})).await
    }

    /// `DELETE /api/shopping/items/{item}`: `{"removed": id, "change"}`. A line removed already
    /// answers the same without a new change.
    pub async fn shopping_item_remove(&self, item: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "item_remove", item, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let id = parse_id("item", item)?;
        let mut tx = db::begin(&self.pool).await?;
        let missing = || AppError::NotFound(format!("no item {item:?}"));
        let first = q::item_get(&mut tx, id, false).await?.ok_or_else(missing)?;
        q::list_get(&mut tx, first.list_id, true).await?.ok_or_else(missing)?;
        let row = q::item_get(&mut tx, id, true).await?.ok_or_else(missing)?;
        if row.removed_at.is_some() {
            let change = q::outbox_latest(&self.pool, row.list_id).await?;
            return self.shopping_finish(tx, &idem, json!({"removed": id.to_string(), "change": change})).await;
        }
        q::remove_item(&mut tx, id, &by).await?;
        q::insert_history(&mut tx, id, row.list_id, &by, "local", "removed", Some("false"), Some("true")).await?;
        q::bump_list(&mut tx, row.list_id).await?;
        let change = outbox(&mut tx, row.list_id, "item_removed", &[id], &by).await?;
        self.shopping_finish(tx, &idem, json!({"removed": id.to_string(), "change": change})).await
    }

    /// `POST /api/shopping/lists/{list}/check`: `{"applied": [Item], "ambiguous", "not_found",
    /// "change"}`. No revision; the list's revision does not go up.
    pub async fn shopping_check(&self, list: &str, req: &CheckRequest, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "check", list, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let mut wanted: Vec<(String, bool)> = req.items.iter().flatten().map(|c| (c.id.clone(), c.checked)).collect();
        let names: Vec<String> = req.names.iter().flatten().map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty()).collect();
        if !names.is_empty() && req.checked.is_none() {
            return Err(AppError::BadRequest("names need \"checked\": true or false".into()));
        }
        if wanted.is_empty() && names.is_empty() {
            return Err(AppError::BadRequest("send \"items\" [{id, checked}] or \"names\" with \"checked\"".into()));
        }
        if wanted.len() + names.len() > MAX_LINES {
            return Err(AppError::BadRequest(format!("at most {MAX_LINES} lines at a time")));
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        // the list's row first (as every write), then each line's
        let list = self.shopping_list_row(&mut tx, list, true).await?;
        let mut not_found: Vec<String> = vec![];
        let mut ambiguous: Vec<Value> = vec![];
        if !names.is_empty() {
            let state = req.checked.unwrap_or(true);
            let lines = q::items_of_list(&mut tx, list.id, false).await?;
            for n in &names {
                let key = shopping::parse_free_text(n).food_key;
                let matches = |i: &&ItemRow| i.food_key == key || i.display_text.eq_ignore_ascii_case(n) || i.name.eq_ignore_ascii_case(n);
                // the lines a tick would change; else those already in that state
                let mut found: Vec<&ItemRow> = lines.iter().filter(|i| i.checked_at.is_some() != state).filter(matches).collect();
                if found.is_empty() {
                    found = lines.iter().filter(|i| i.checked_at.is_some() == state).filter(matches).collect();
                }
                match found.len() {
                    0 => not_found.push(n.clone()),
                    1 => wanted.push((found[0].id.to_string(), state)),
                    _ => ambiguous.push(json!({"name": n, "candidates": found.iter().map(|i| json!({"id": i.id.to_string(), "display_text": i.display_text})).collect::<Vec<_>>()})),
                }
            }
        }
        let mut applied: Vec<Uuid> = vec![];
        let mut changed: Vec<Uuid> = vec![];
        for (id_text, state) in &wanted {
            let Ok(id) = Uuid::parse_str(id_text.trim()) else {
                not_found.push(id_text.clone());
                continue;
            };
            let Some(row) = q::item_get(&mut tx, id, true).await?.filter(|r| r.list_id == list.id && r.removed_at.is_none()) else {
                not_found.push(id_text.clone());
                continue;
            };
            if row.checked_at.is_some() != *state {
                if *state {
                    self.tick_line(&mut tx, &row, &by).await?;
                } else {
                    self.untick_line(&mut tx, &row, &by).await?;
                }
                changed.push(id);
            }
            if !applied.contains(&id) {
                applied.push(id);
            }
        }
        let change = if changed.is_empty() {
            q::outbox_latest(&self.pool, list.id).await?
        } else {
            q::touch_list(&mut tx, list.id).await?;
            outbox(&mut tx, list.id, "checked", &changed, &by).await?
        };
        let mut rows = vec![];
        for id in &applied {
            if let Some(r) = q::item_get(&mut tx, *id, false).await? {
                rows.push(r);
            }
        }
        let applied = view::render_items(&self.pool, &mut tx, &list, &rows, self.cfg.shopping.unit_hint).await?;
        self.shopping_finish(tx, &idem, json!({"applied": applied, "ambiguous": ambiguous, "not_found": not_found, "change": change})).await
    }

    /// Tick a line: who, when, what it said; a staple running low is no longer.
    async fn tick_line(&self, conn: &mut Conn, row: &ItemRow, by: &str) -> AppResult<()> {
        let sources = q::sources_of_items(conn, &[row.id]).await?.remove(&row.id).unwrap_or_default();
        let recipes = q::list_recipes(conn, row.list_id).await?.into_iter().map(|r| (r.id, r)).collect();
        let know = Knowledge::load(&self.pool, conn, &[(row.name.clone(), row.food_key.clone())]).await?;
        let line = view::line_of(row, &sources, &recipes, &know);
        let bought = Bought::of(&line);
        let a = bought.amount.as_ref();
        q::tick(conn, row.id, by, &bought.text, a.map(|a| a.min), a.map(|a| a.max), a.map(|a| a.unit.as_str())).await?;
        for s in q::staples(conn).await?.iter().filter(|s| s.running_low && s.state == "staple") {
            let st = shopping::Staple { food_key: s.food_key.clone(), name: s.name.clone(), synonyms: s.synonyms.clone() };
            if st.covers(&row.food_key) {
                q::clear_running_low(conn, &s.food_key).await?;
            }
        }
        Ok(())
    }

    /// Untick a line and join its extra lines into it. The extra sources a rescale made
/// (`recipes.rs`, "Ticked lines") are dropped first: the line's own sources hold that demand.
    async fn untick_line(&self, conn: &mut Conn, row: &ItemRow, _by: &str) -> AppResult<()> {
        q::untick(conn, row.id).await?;
        let extras = q::extra_items(conn, row.id).await?;
        let mut fresh = q::item_get(conn, row.id, false).await?.unwrap_or_else(|| row.clone());
        if !extras.is_empty() {
            // the extra a rescale put there is part of the line's own sources again: drop it
            // before the sources move, or it would count twice
            let ids: Vec<Uuid> = extras.iter().map(|e| e.id).collect();
            q::delete_extra_sources(conn, &ids).await?;
            for e in &extras {
                q::move_sources(conn, e.id, row.id).await?;
            }
            let ids: Vec<Uuid> = extras.iter().map(|e| e.id).collect();
            q::delete_items(conn, &ids).await?;
            fresh.checked_at = None;
            store_line(&self.pool, conn, fresh, true).await?;
        }
        Ok(())
    }

    /// `POST /api/shopping/lists/{list}/clear-checked`: `{"removed": n, "change"}`. The ticked
    /// lines are deleted with their sources.
    pub async fn shopping_clear_checked(&self, list: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "clear_checked", list, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let list = self.shopping_list_row(&mut tx, list, true).await?;
        let ids = q::delete_checked(&mut tx, list.id).await?;
        let change = if ids.is_empty() {
            q::outbox_latest(&self.pool, list.id).await?
        } else {
            q::bump_list(&mut tx, list.id).await?;
            outbox(&mut tx, list.id, "cleared", &ids, &by).await?
        };
        self.shopping_finish(tx, &idem, json!({"removed": ids.len(), "change": change})).await
    }
}

/// The amount part a line shows: of its override when it has one that ends with its name,
/// else what its sources add up to.
async fn current_amount(pool: &Pool, conn: &mut Conn, row: &ItemRow) -> AppResult<String> {
    if let Some(o) = row.override_text.as_deref() {
        let cut = o.len().checked_sub(row.name.len()).filter(|c| o.is_char_boundary(*c));
        if let Some(c) = cut.filter(|c| o[*c..].eq_ignore_ascii_case(&row.name)) {
            return Ok(o[..c].trim().to_string());
        }
    }
    let sources = q::sources_of_items(conn, &[row.id]).await?.remove(&row.id).unwrap_or_default();
    let recipes: HashMap<Uuid, q::ListRecipeRow> = q::list_recipes(conn, row.list_id).await?.into_iter().map(|r| (r.id, r)).collect();
    let know = Knowledge::load(pool, conn, &[(row.name.clone(), row.food_key.clone())]).await?;
    Ok(view::line_of(row, &sources, &recipes, &know).amount_text())
}
