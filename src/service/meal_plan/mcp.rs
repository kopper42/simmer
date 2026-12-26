//! What the MCP tools of the meal plan (`src/mcp/meal_plan.rs`, docs/MEAL_PLAN.md section 7)
//! need beyond the methods of the web API: a read that answers the days with their entries in
//! a short form, and one write that adds, changes and removes several entries at once.
//!
//! # `meal_plan_set`
//!
//! One call holds at most [`MAX_SET_ROWS`] rows: `remove` (entry ids), `update` (the fields of
//! `PATCH /api/meal-plan/entries/{id}` with the entry's `id`) and `add` (the body of `POST
//! /api/meal-plan/entries`, with an optional `ref`). They are applied in that order, remove,
//! update, add, in one transaction that raises the plan's change counter once:
//!
//! * the updates in the order they are sent, so a later one can be placed `before` or `after`
//!   an entry an earlier one moved;
//! * the adds at the end of their days in the order they are sent. `leftover_of` names an
//!   entry id or the `ref` of another add of the call (in any order: the meals are written
//!   before their leftovers, their places having been given first);
//! * then the leftovers rules for every entry the call changed or made, against the days as
//!   they are after the whole call (the leftovers first, so when both of a pair are wrong the
//!   error names the leftovers' row). So a meal and its leftovers can be moved forward together,
//!   which two single moves cannot do (the first would be refused);
//! * then the day limit ([`MAX_DAY_ENTRIES`]) of every day an add or a move put an entry on,
//!   as the days are after the whole call (an update that moves an entry to another day is also
//!   checked when it is made). The error names the first row that put an entry on that day.
//!
//! Any refusal rolls the whole call back. Its message starts with the row (`add[2]`,
//! `update[0]`, `remove[1]`), and an error object with details carries it as `row`.
//!
//! `day` of an add or an update may be `null`: a recipe on the shelf (an update that sends a
//! meal there removes its leftovers, as the `PATCH` does). `done` of an update sets or clears
//! the tick. Leftovers of a meal on the shelf are refused, also when the meal went there in the
//! same call. The shelf has its limit ([`MAX_SHELF_ENTRIES`]) as a day has its own.
//!
//! An entry may be named once per call (in `remove` or in `update`). With an
//! `idempotency_key`, the result is recorded like the web writes' (operation `meal_plan:set`):
//! a retry answers the first result, its ids included, with `replayed: true`. A call that
//! only removes entries that are removed already changes nothing and records nothing.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, NaiveDate};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::*;

/// Most rows (adds, updates and removes together) of one `meal_plan_set`.
pub const MAX_SET_ROWS: usize = 100;

/// One entry to add.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct PlanAdd {
    /// The day, YYYY-MM-DD; `null` puts a recipe on the shelf ("Sometime": planned, no day
    /// chosen yet). Required.
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub day: Place,
    /// A recipe to cook: its id, slug or path. Exactly one of `recipe`, `leftover_of` and `note`.
    #[serde(default)]
    pub recipe: Option<String>,
    /// The servings to cook (a recipe with numeric servings). Without `servings` and `factor`:
    /// the recipe's own servings.
    #[serde(default)]
    pub servings: Option<f64>,
    /// Scale the recipe by this factor instead (for a recipe without numeric servings).
    #[serde(default)]
    pub factor: Option<f64>,
    /// Leftovers: eaten on `day`, not cooked or bought again. The id of a recipe entry, or the
    /// `ref` of another row of this `add`. Never on a day before that meal; the same day is fine.
    #[serde(default)]
    pub leftover_of: Option<String>,
    /// A note instead of a recipe ("Eating out"), at most 500 characters.
    #[serde(default)]
    pub note: Option<String>,
    /// A name of your choice for this row, so that a leftovers row of the same call can name it
    /// in `leftover_of`. Answered back with the new entry.
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
}

/// One entry to change or move.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct PlanUpdate {
    /// The entry's id.
    #[serde(default)]
    pub id: String,
    /// Move it to this day, YYYY-MM-DD; `null` moves a recipe to the shelf (its leftovers are
    /// removed and its tick is taken off). Leave it out to keep the day.
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub day: Place,
    /// Put it in front of this entry of the (new) day. At most one of `before` and `after`;
    /// neither puts a moved entry at the end of the day.
    #[serde(default)]
    pub before: Option<String>,
    /// Put it behind this entry of the (new) day.
    #[serde(default)]
    pub after: Option<String>,
    /// New servings (a recipe entry).
    #[serde(default)]
    pub servings: Option<f64>,
    /// New scale factor (a recipe entry).
    #[serde(default)]
    pub factor: Option<f64>,
    /// New text (a note entry).
    #[serde(default)]
    pub note: Option<String>,
    /// `true`: cooked (a recipe) or eaten (leftovers); `false` takes the tick off. Only an
    /// entry with a day: to tick a shelf meal, send its `day` too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    /// The entry's `revision` as last read; if it changed since, the call is refused with a
    /// conflict.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// `meal_plan_set`: the rows of one call.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct PlanSet {
    /// Entries to add, each at the end of its day, in this order.
    #[serde(default)]
    pub add: Vec<PlanAdd>,
    /// Entries to change or move, applied in this order.
    #[serde(default)]
    pub update: Vec<PlanUpdate>,
    /// Ids of entries to remove.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// An error of one row: its message starts with the row, and details carry it as `row`.
fn at(row: &str, e: AppError) -> AppError {
    match e {
        AppError::BadRequest(m) => AppError::BadRequest(format!("{row}: {m}")),
        AppError::NotFound(m) => AppError::NotFound(format!("{row}: {m}")),
        AppError::BadRequestWith { message, mut details } => {
            details.insert("row".into(), json!(row));
            AppError::BadRequestWith { message: format!("{row}: {message}"), details }
        }
        AppError::SetConflict { message, mut details } => {
            details.insert("row".into(), json!(row));
            AppError::SetConflict { message: format!("{row}: {message}"), details }
        }
        other => other,
    }
}

/// An entry in the short form of the tools.
fn brief(v: &EntryView) -> Value {
    json!({
        "id": v.id,
        "day": v.day,
        "kind": v.kind,
        "recipe": v.recipe,
        "title": v.title,
        "recipe_deleted": v.recipe_deleted,
        "servings": v.servings,
        "factor": v.factor,
        "leftover_of": v.leftover_of,
        "leftover_of_day": v.leftover_of_day,
        "note": (v.kind == "note").then_some(&v.note),
        "done": v.done_at.is_some(),
        "revision": v.revision,
    })
}

fn weekday(d: NaiveDate) -> &'static str {
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][d.weekday().num_days_from_monday() as usize]
}

impl AppService {
    /// `meal_plan_get`: `{from, to, today, change, days: [{day, weekday, entries}], shelf}`, every
    /// day of the range (empty ones too), each with its entries in order in the short form, and
    /// the shelf's entries in order.
    pub async fn meal_plan_get(&self, from: Option<&str>, to: Option<&str>) -> AppResult<Value> {
        let Read { from, to, change, entries, shelf } = self.meal_plan_read(from, to).await?;
        let mut days = Vec::new();
        let mut d = from;
        while d <= to {
            let text = day_text(d);
            let of_day: Vec<Value> = entries.iter().filter(|e| e.day.as_deref() == Some(text.as_str())).map(brief).collect();
            days.push(json!({"day": text, "weekday": weekday(d), "entries": of_day}));
            // checked: the last day the plan takes is far from chrono's last, but no day panics
            match d.succ_opt() {
                Some(n) => d = n,
                None => break,
            }
        }
        let shelf: Vec<Value> = shelf.iter().map(brief).collect();
        Ok(json!({"from": day_text(from), "to": day_text(to), "today": day_text(server_today()), "change": change, "days": days, "shelf": shelf}))
    }

    /// `meal_plan_set` (see the module documentation): `{change, added: [entry with ref],
    /// updated: [entry], removed: [id], removed_leftovers: [id]}`, the entries in the short form
    /// as they are after the call; `removed_leftovers` are the leftovers of meals the call sent
    /// to the shelf.
    pub async fn meal_plan_set(&self, req: &PlanSet, key: Option<&str>) -> AppResult<Value> {
        self.require_meal_plan()?;
        let rows = req.add.len() + req.update.len() + req.remove.len();
        if rows == 0 {
            return Err(bad("nothing to do: send `add`, `update` or `remove`"));
        }
        if rows > MAX_SET_ROWS {
            return Err(bad(format!("one call takes at most {MAX_SET_ROWS} rows (adds, updates and removes together); this one has {rows}")));
        }
        let (idem, replay) = self.meal_plan_idem(key, "set", "", req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }

        // ----- what can be checked before the transaction
        let mut named: HashSet<Uuid> = HashSet::new();
        let mut once = |row: &str, id: Uuid| -> AppResult<()> {
            if named.insert(id) {
                Ok(())
            } else {
                Err(at(row, bad(format!("the entry {id} is named twice in this call; name each entry once, in `remove` or in `update`"))))
            }
        };
        let mut removes = Vec::new();
        for (i, r) in req.remove.iter().enumerate() {
            let row = format!("remove[{i}]");
            let id = parse_entry_id(r).map_err(|e| at(&row, e))?;
            once(&row, id)?;
            removes.push((row, id));
        }
        let mut updates = Vec::new();
        for (i, u) in req.update.iter().enumerate() {
            let row = format!("update[{i}]");
            let id = parse_entry_id(&u.id).map_err(|e| at(&row, e))?;
            once(&row, id)?;
            let change = EntryUpdate {
                day: u.day.clone(),
                before: u.before.clone(),
                after: u.after.clone(),
                servings: u.servings,
                factor: u.factor,
                note: u.note.clone(),
                done: u.done,
                restore_leftovers: Vec::new(),
                expected_revision: u.expected_revision,
            };
            let wanted = check_update(&change).map_err(|e| at(&row, e))?;
            updates.push((row, id, change, wanted));
        }
        let mut refs: HashMap<&str, usize> = HashMap::new();
        for (i, a) in req.add.iter().enumerate() {
            if let Some(r) = given(&a.reference) {
                if refs.insert(r, i).is_some() {
                    return Err(at(&format!("add[{i}]"), bad(format!("the ref {r:?} is used twice in this call"))));
                }
            }
        }
        let mut adds: Vec<(String, EntryRow, Option<String>)> = Vec::new();
        for (i, a) in req.add.iter().enumerate() {
            let row = format!("add[{i}]");
            let create = EntryCreate { day: a.day.clone(), recipe: a.recipe.clone(), servings: a.servings, factor: a.factor, leftover_of: a.leftover_of.clone(), note: a.note.clone() };
            let (e, leftover) = prepare_create(self, &create).await.map_err(|e| at(&row, e))?;
            adds.push((row, e, leftover));
        }

        // ----- the transaction: remove, update, add, then the leftovers rules
        let mut tx = db::begin(&self.pool).await?;
        let change = q::bump_change(&mut tx).await?;
        let mut changed = false;
        let mut removed = Vec::new();
        for (row, id) in &removes {
            let e = q::entry_get(&mut tx, *id, true).await?.ok_or_else(|| at(row, not_found(*id)))?;
            if e.removed_at.is_none() {
                q::set_removed(&mut tx, *id, true).await?;
                changed = true;
            }
            removed.push(id.to_string());
        }
        // the entries whose days the rules check at the end, with their rows
        let mut touched: Vec<(String, Uuid)> = Vec::new();
        // the updates that moved their entry to another day
        let mut moved: HashSet<Uuid> = HashSet::new();
        // the leftovers of meals an update sent to the shelf
        let mut removed_leftovers: Vec<String> = Vec::new();
        for (row, id, change, wanted) in &updates {
            let before = q::entry_get(&mut tx, *id, false).await?.map(|e| e.day);
            let done = change_entry(&mut tx, *id, change, wanted, false).await.map_err(|e| at(row, e))?;
            removed_leftovers.extend(done.removed_leftovers.iter().map(Uuid::to_string));
            let after = done.entry;
            if before != Some(after.day) {
                moved.insert(*id);
            }
            touched.push((row.clone(), *id));
        }
        // leftovers: their meal, an entry of the plan or another add of this call
        for i in 0..adds.len() {
            let Some(asked) = adds[i].2.clone() else { continue };
            let meal = match refs.get(asked.as_str()) {
                Some(&j) if j == i => return Err(at(&adds[i].0, bad("an entry cannot be leftovers of itself"))),
                Some(&j) => leftover_meal(Some(adds[j].1.clone()), &asked),
                None => {
                    let found = match Uuid::parse_str(asked.trim()) {
                        Ok(m) => q::entry_get(&mut tx, m, true).await?,
                        Err(_) => None,
                    };
                    leftover_meal(found, &asked)
                }
            }
            .map_err(|e| at(&adds[i].0, e))?;
            attach_meal(&mut adds[i].1, &meal);
        }
        // places in the order of the rows; the meals are written before their leftovers
        let mut next: HashMap<Option<NaiveDate>, f64> = HashMap::new();
        for (_, e, _) in adds.iter_mut() {
            let p = match next.get(&e.day) {
                Some(p) => *p,
                None => q::last_position(&mut tx, e.day).await?,
            };
            e.position = p + 1.0;
            next.insert(e.day, e.position);
        }
        for leftovers in [false, true] {
            for (_, e, _) in adds.iter().filter(|(_, e, _)| (e.kind == "leftover") == leftovers) {
                q::insert_entry(&mut tx, e).await?;
            }
        }
        touched.extend(adds.iter().map(|(row, e, _)| (row.clone(), e.id)));
        // leftovers first: when both of a pair are wrong, the error names the leftovers' row
        let mut stored = Vec::new();
        for (row, id) in &touched {
            let e = q::entry_get(&mut tx, *id, false).await?.ok_or_else(|| AppError::Internal("an entry of the call is not there".into()))?;
            stored.push((row, e));
        }
        for (row, e) in stored.iter().filter(|(_, e)| e.kind == "leftover") {
            check_leftover_day(&mut tx, e, e.day).await.map_err(|err| at(row, err))?;
        }
        for (row, e) in stored.iter().filter(|(_, e)| e.kind == "recipe") {
            check_meal_day(&mut tx, e, e.day).await.map_err(|err| at(row, err))?;
        }
        // the day limit of every day the call put an entry on (an update that stays on its day
        // is checked too: harmless, a day over the limit from before only refuses additions)
        let mut seen_days: HashSet<Option<NaiveDate>> = HashSet::new();
        for (row, e) in &stored {
            let gained = adds.iter().any(|(_, a, _)| a.id == e.id) || moved.contains(&e.id);
            if gained && seen_days.insert(e.day) {
                check_day_room(&mut tx, e.day).await.map_err(|err| at(row, err))?;
            }
        }
        if !changed && touched.is_empty() {
            drop(tx);
            return Ok(json!({"change": q::change_on_pool(&self.pool).await?, "added": [], "updated": [], "removed": removed}));
        }

        // ----- the answer: the entries as they are now
        let mut updated_rows = Vec::new();
        for (_, id, _, _) in &updates {
            updated_rows.extend(q::entry_get(&mut tx, *id, false).await?);
        }
        let mut added_rows = Vec::new();
        for (_, e, _) in &adds {
            added_rows.extend(q::entry_get(&mut tx, e.id, false).await?);
        }
        let updated: Vec<Value> = views(&mut tx, &updated_rows).await?.iter().map(brief).collect();
        let added: Vec<Value> = views(&mut tx, &added_rows)
            .await?
            .iter()
            .zip(req.add.iter())
            .map(|(v, a)| {
                let mut b = brief(v);
                b["ref"] = json!(given(&a.reference));
                b
            })
            .collect();
        let result = json!({"change": change, "added": added, "updated": updated, "removed": removed, "removed_leftovers": removed_leftovers});
        self.meal_plan_finish(tx, &idem, result).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_error_names_its_row() {
        let e = at("add[2]", bad("no"));
        assert_eq!(e.to_string(), "add[2]: no");
        let e = at("update[0]", rule("before_meal", "too early".into(), None));
        assert_eq!(e.to_json()["error"]["row"], "update[0]", "{}", e.to_json());
    }

    #[test]
    fn weekdays_are_named() {
        assert_eq!(weekday(NaiveDate::from_ymd_opt(2026, 12, 21).unwrap()), "Monday");
        assert_eq!(weekday(NaiveDate::from_ymd_opt(2026, 12, 27).unwrap()), "Sunday");
    }
}
