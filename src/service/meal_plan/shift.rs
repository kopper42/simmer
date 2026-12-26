//! Shifting meals that were not cooked one day later (docs/MEAL_PLAN.md, section 14.4), for
//! `POST /api/meal-plan/shift` and the tool `meal_plan_shift`.
//!
//! # What moves
//!
//! A shift starts from a day (`from`: that day and every later one) or from an entry (`entry`:
//! that entry, the entries after it on its day, and every later day). Of these, every recipe
//! and leftovers entry that is not ticked moves one day later. Ticked entries, notes, the shelf
//! and everything before the start stay. The moved entries keep their order and come after
//! what stays on the day they arrive on.
//!
//! * **A free day.** A day after the first day with a meal that moves, and before the last,
//!   that holds no recipe or leftovers that would move. When there is one and the request has
//!   no `reach`, nothing moves and the answer is 409 `choice_needed` with `free_day` and the
//!   number of meals `before` and `after` it. `reach: "free_day"` moves only the meals before
//!   it (the free day takes up the push); `reach: "all"` moves them all. A shift that meets no
//!   free day needs no `reach`.
//! * **Leftovers stay on or after their meal.** A meal whose leftovers do not move (ticked, or
//!   before the start card) and are on the meal's own day stays where it is; the answer names
//!   it in `stayed` with `why: "leftovers"`. Leftovers on a later day do not hold it back.
//! * **Refused**, with nothing moved: an entry on the last day the plan knows (400
//!   `bad_request`, `reason: "last_day"`), a day that would hold more than 40 entries (400
//!   `day_full`), a start entry that is ticked, a note, on the shelf or removed.
//!
//! # The answer, and Undo
//!
//! `{change, moved: [{id, day, from_day, revision}], stayed: [{id, day, title, why}], up_to,
//! free_day, undo}`: `up_to` is the latest day a meal moved to, `free_day` the day it stopped
//! at (with `reach: "free_day"`), and `undo` the list to send back as `{undo}`: every moved
//! entry with the day and position it had before and the revision the shift left it with. Undo
//! puts every entry back in one transaction; when one of them no longer has that revision (or
//! was removed), the answer is 409 `conflict` and nothing changes. A shift that moves nothing
//! writes nothing.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;

/// Most entries one Undo of a shift puts back.
pub const MAX_UNDO_ENTRIES: usize = 10_000;

/// `POST /api/meal-plan/shift`: exactly one of `from`, `entry` and `undo`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct ShiftRequest {
    /// Shift from this day on (YYYY-MM-DD): every meal not ticked on it and on every later day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Shift from this entry on: the entry, the entries after it on its day, and every later day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// The `undo` list of an earlier shift's answer: put every entry back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<Vec<ShiftUndo>>,
    /// When the shift meets a free day: `free_day` stops there, `all` moves the meals after it
    /// too. Without it such a shift answers 409 `choice_needed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<String>,
}

/// One entry of an Undo: where it was before the shift, and the revision the shift left it with.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct ShiftUndo {
    pub id: String,
    /// The day it had before the shift, YYYY-MM-DD.
    pub day: String,
    /// The position it had before the shift.
    pub position: f64,
    /// The revision the shift left it with.
    pub revision: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Ask,
    FreeDay,
    All,
}

fn moves(e: &EntryRow) -> bool {
    (e.kind == "recipe" || e.kind == "leftover") && e.done_at.is_none() && e.day.is_some()
}

/// The first free day between the first and the last day of `movable` (in day order).
fn free_day(movable: &[&EntryRow]) -> Option<NaiveDate> {
    let days: HashSet<NaiveDate> = movable.iter().filter_map(|e| e.day).collect();
    let (first, last) = (movable.first()?.day?, movable.last()?.day?);
    let mut d = first.succ_opt()?;
    while d < last {
        if !days.contains(&d) {
            return Some(d);
        }
        d = d.succ_opt()?;
    }
    None
}

impl AppService {
    /// `POST /api/meal-plan/shift` and `meal_plan_shift` (see the module documentation).
    pub async fn meal_plan_shift(&self, req: &ShiftRequest, key: Option<&str>) -> AppResult<Value> {
        self.require_meal_plan()?;
        let starts = [req.from.is_some(), req.entry.is_some(), req.undo.is_some()].iter().filter(|x| **x).count();
        if starts != 1 {
            return Err(bad("send exactly one of `from` (a day), `entry` (an entry id) and `undo`"));
        }
        let reach = match req.reach.as_deref().map(str::trim) {
            None | Some("") => Reach::Ask,
            Some("free_day") => Reach::FreeDay,
            Some("all") => Reach::All,
            Some(r) => return Err(bad(format!("`reach` {r:?} is not one of free_day, all"))),
        };
        if req.undo.is_some() && reach != Reach::Ask {
            return Err(bad("`reach` belongs to a shift, not to its Undo"));
        }
        let (idem, replay) = self.meal_plan_idem(key, "shift", "", req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        if let Some(undo) = &req.undo {
            return self.meal_plan_shift_undo(undo, &idem).await;
        }
        let from = req.from.as_deref().map(|d| parse_day("from", d)).transpose()?;
        let entry = req.entry.as_deref().map(parse_entry_id).transpose()?;

        let mut tx = db::begin(&self.pool).await?;
        let change = q::bump_change(&mut tx).await?;
        // the start: a day, or an entry and what comes after it on its day
        let (start_day, start_entry) = match (from, entry) {
            (Some(d), _) => (d, None),
            (None, Some(id)) => {
                let e = q::entry_get(&mut tx, id, true).await?.filter(|x| x.removed_at.is_none()).ok_or_else(|| not_found(id))?;
                let Some(d) = e.day else { return Err(bad("a meal on the shelf does not shift")) };
                if e.kind == "note" {
                    return Err(bad("a note does not shift; shift from a meal or from a day"));
                }
                if e.done_at.is_some() {
                    return Err(bad("a ticked entry does not shift; take the tick off first, or shift from the next meal"));
                }
                (d, Some(id))
            }
            (None, None) => unreachable!("one start was checked"),
        };
        let all = q::entries_from(&mut tx, start_day).await?;
        // entries before the start card on its day are not part of the shift
        let skip = start_entry.and_then(|id| all.iter().position(|e| e.id == id)).unwrap_or(0);
        let candidates: Vec<&EntryRow> = all[skip..].iter().collect();
        let mut movable: Vec<&EntryRow> = candidates.iter().copied().filter(|e| moves(e)).collect();

        // a free day ahead: ask, stop there or move everything
        let mut stopped_at = None;
        if let Some(free) = free_day(&movable) {
            let before = movable.iter().filter(|e| e.day < Some(free)).count();
            let after = movable.len() - before;
            match reach {
                Reach::Ask => {
                    let mut details = Map::new();
                    details.insert("reason".into(), json!("free_day"));
                    details.insert("free_day".into(), json!(day_text(free)));
                    details.insert("before".into(), json!(before));
                    details.insert("after".into(), json!(after));
                    return Err(AppError::ChoiceNeeded {
                        message: format!(
                            "{} is free: stop there (moving {before} meals), or move the {after} meals after it too; send `reach`: \"free_day\" or \"all\"",
                            day_text(free)
                        ),
                        details: Box::new(details),
                    });
                }
                Reach::FreeDay => {
                    movable.retain(|e| e.day < Some(free));
                    stopped_at = Some(free);
                }
                Reach::All => {}
            }
        }

        // a meal does not pass its leftovers that stay
        let mut moving: HashSet<Uuid> = movable.iter().map(|e| e.id).collect();
        let mut stayed = Vec::new();
        for m in movable.iter().filter(|e| e.kind == "recipe") {
            let held = q::leftovers_of(&mut tx, m.id).await?.into_iter().any(|l| !moving.contains(&l.id) && l.day <= m.day);
            if held {
                stayed.push(json!({"id": m.id.to_string(), "day": m.day.map(day_text), "title": m.recipe_title, "why": "leftovers"}));
            }
        }
        for s in &stayed {
            if let Some(id) = s["id"].as_str().and_then(|i| Uuid::parse_str(i).ok()) {
                moving.remove(&id);
            }
        }
        movable.retain(|e| moving.contains(&e.id));
        if movable.is_empty() {
            drop(tx);
            let change = q::change_on_pool(&self.pool).await?;
            return Ok(json!({"change": change, "moved": [], "stayed": stayed, "up_to": null, "free_day": stopped_at.map(day_text), "undo": []}));
        }
        if let Some(last) = movable.iter().find(|e| e.day == Some(LAST_DAY)) {
            let mut details = Map::new();
            details.insert("reason".into(), json!("last_day"));
            details.insert("day".into(), json!(day_text(LAST_DAY)));
            details.insert("entry".into(), json!(last.id.to_string()));
            return Err(AppError::BadRequestWith { message: format!("an entry is on {}, the last day the plan knows; nothing was moved", day_text(LAST_DAY)), details: Box::new(details) });
        }

        // the places: after what stays on the day they arrive on, in their order
        let mut base: HashMap<NaiveDate, f64> = HashMap::new();
        for e in all.iter().filter(|e| !moving.contains(&e.id)) {
            if let Some(d) = e.day {
                let b = base.entry(d).or_insert(0.0);
                *b = b.max(e.position);
            }
        }
        let mut moved = Vec::new();
        let mut undo = Vec::new();
        let mut arrived: Vec<NaiveDate> = Vec::new();
        let mut views_of = Vec::new();
        for e in &movable {
            let old = e.day.expect("a moving entry has a day");
            let new = old.succ_opt().ok_or_else(|| bad("no day after this one"))?;
            let b = base.entry(new).or_insert(0.0);
            *b += 1.0;
            let pos = *b;
            q::set_place(&mut tx, e.id, Some(new), pos).await?;
            moved.push(json!({"id": e.id.to_string(), "day": day_text(new), "from_day": day_text(old), "revision": e.revision + 1}));
            undo.push(json!({"id": e.id.to_string(), "day": day_text(old), "position": e.position, "revision": e.revision + 1}));
            if !arrived.contains(&new) {
                arrived.push(new);
            }
            views_of.push(e.id);
        }
        for d in &arrived {
            check_day_room(&mut tx, Some(*d)).await?;
        }
        // the leftovers rules hold by construction; checked again, so a mistake refuses the shift
        for id in &views_of {
            if let Some(e) = q::entry_get(&mut tx, *id, false).await? {
                if e.kind == "leftover" {
                    check_leftover_day(&mut tx, &e, e.day).await?;
                }
                check_meal_day(&mut tx, &e, e.day).await?;
            }
        }
        let up_to = arrived.iter().max().map(|d| day_text(*d));
        let result = json!({"change": change, "moved": moved, "stayed": stayed, "up_to": up_to, "free_day": stopped_at.map(day_text), "undo": undo});
        self.meal_plan_finish(tx, &idem, result).await
    }

    /// The Undo of a shift: `{change, restored: [id]}`.
    async fn meal_plan_shift_undo(&self, undo: &[ShiftUndo], idem: &Idem) -> AppResult<Value> {
        if undo.is_empty() {
            return Err(bad("`undo` is empty: nothing to put back"));
        }
        if undo.len() > MAX_UNDO_ENTRIES {
            return Err(bad(format!("one Undo puts back at most {MAX_UNDO_ENTRIES} entries")));
        }
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for (i, u) in undo.iter().enumerate() {
            let id = parse_entry_id(&u.id).map_err(|_| bad(format!("undo[{i}].id {:?} is not an entry id", u.id)))?;
            if !seen.insert(id) {
                return Err(bad(format!("undo[{i}]: the entry {id} is named twice")));
            }
            let day = parse_day(&format!("undo[{i}].day"), &u.day)?;
            if !u.position.is_finite() {
                return Err(bad(format!("undo[{i}].position must be a finite number")));
            }
            items.push((id, day, u.position, u.revision));
        }
        let mut tx = db::begin(&self.pool).await?;
        let change = q::bump_change(&mut tx).await?;
        for (id, _, _, revision) in &items {
            let e = q::entry_get(&mut tx, *id, true).await?.filter(|x| x.removed_at.is_none());
            let Some(e) = e else {
                let mut details = Map::new();
                details.insert("id".into(), json!(id.to_string()));
                details.insert("revision".into(), Value::Null);
                return Err(AppError::SetConflict { message: format!("the entry {id} was removed since the shift; nothing was put back"), details: Box::new(details) });
            };
            check_revision("entry", *id, e.revision, Some(*revision))?;
        }
        let mut days = Vec::new();
        for (id, day, position, _) in &items {
            q::set_place(&mut tx, *id, Some(*day), *position).await?;
            if !days.contains(day) {
                days.push(*day);
            }
        }
        for d in &days {
            check_day_room(&mut tx, Some(*d)).await?;
        }
        for (id, _, _, _) in &items {
            if let Some(e) = q::entry_get(&mut tx, *id, false).await? {
                if e.kind == "leftover" {
                    check_leftover_day(&mut tx, &e, e.day).await?;
                }
                check_meal_day(&mut tx, &e, e.day).await?;
            }
        }
        let restored: Vec<String> = items.iter().map(|(id, ..)| id.to_string()).collect();
        self.meal_plan_finish(tx, idem, json!({"change": change, "restored": restored})).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(day: &str) -> EntryRow {
        EntryRow {
            id: Uuid::new_v4(),
            day: Some(NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap()),
            position: 1.0,
            kind: "recipe".into(),
            recipe_id: "r".into(),
            recipe_title: "R".into(),
            servings: None,
            base_servings: None,
            scale_factor: 1.0,
            leftover_of: None,
            note: String::new(),
            added_by: "a".into(),
            added_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            revision: 1,
            removed_at: None,
            done_at: None,
        }
    }

    #[test]
    fn the_first_gap_between_meals_is_the_free_day() {
        let (a, b, c) = (e("2026-12-21"), e("2026-12-22"), e("2026-12-24"));
        assert_eq!(free_day(&[&a, &b, &c]), NaiveDate::from_ymd_opt(2026, 12, 23));
        assert_eq!(free_day(&[&a, &b]), None);
        assert_eq!(free_day(&[&a]), None);
        assert_eq!(free_day(&[]), None);
    }
}
