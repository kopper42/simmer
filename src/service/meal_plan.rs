//! The meal plan, the service (`docs/MEAL_PLAN.md` is the design: section 3 the data, section 4
//! the web API this answers). Every statement is in [`crate::db::meal_plan`]; the HTTP handlers
//! are in `routes/meal_plan.rs`.
//!
//! # Every call
//!
//! The switch first: off is 403 `feature_off` with `feature: "meal_plan"` (the access group was
//! checked before by the route's rule).
//!
//! # Writes
//!
//! Every write is one database transaction on both backends. Its first statement raises the
//! plan's change counter (`meal_plan_state`, [`q::bump_change`]): on Postgres that takes the
//! lock of the one row, so the plan's writes wait for one another, and the positions of a day
//! and the leftovers rules are checked with no other writer in between (a SQLite transaction
//! holds the file already). The new counter is the `change` the write answers. In it:
//!
//! * the entry's revision is checked when the request sends `expected_revision` (409
//!   `conflict` with `{"id", "revision"}`, as the shopping lists do);
//! * the change is made, and the entry's revision raised;
//! * with an `Idempotency-Key`, the result is recorded in the shopping lists' table of writes
//!   (`shopping_list_write`) under (caller, key), with a request hash of an operation named
//!   `meal_plan:<op>`: a repeat answers the stored result with `replayed: true`; the same key
//!   with another request, a shopping write included, is 422 `idempotency_key_reused`.
//!
//! A write that turns out to change nothing (removing a removed entry, restoring one that is
//! not removed) is rolled back and answers the counter as it is.
//!
//! # Places in a day
//!
//! A new entry goes to the end of its day (the day's largest position plus one). A move names
//! the neighbour it goes `before` or `after`, or neither (the end of the day), and takes the
//! middle of its new neighbours' positions; when the gap is too small to halve, the day is
//! renumbered 1, 2, 3, ... in the same transaction (without raising the revisions of the
//! entries that only got a new number: their order is unchanged). A neighbour that is gone or
//! on another day is 409 `conflict` with `reason: "neighbour_moved"`, the `day` and that day's
//! `entries` as they are.
//!
//! # Leftovers
//!
//! Leftovers are never on a day before their meal; the same day is allowed. Refused with 400
//! `bad_request` that names the other entry (`reason`, `day`, `entry`):
//!
//! * `not_a_meal`: leftovers of an entry that is not a recipe entry, or is removed or gone;
//! * `before_meal`: leftovers on a day before their meal (adding, moving the leftovers, or
//!   restoring them);
//! * `after_leftovers`: a meal moved (or restored) to a day after its earliest leftovers.
//!
//! Only entries that are not removed count: the leftovers of a removed meal may go anywhere,
//! and restoring that meal is refused when they are now before it.
//!
//! # Choices where the design is silent
//!
//! * `PATCH` moves an entry when it sends `before` or `after`, or a `day` other than the
//!   entry's own; the same `day` alone changes nothing.
//! * `servings` and `factor` belong to recipe entries, `note` to notes; leftovers have
//!   neither. A recipe without numeric servings is planned by factor.
//! * Without `from` and `to` a range read takes the server's today and the 6 days after (up
//!   to [`LAST_DAY`]).
//!
//! # Limits (security wave 3; provisional numbers, all in this block of constants)
//!
//! * A day holds at most [`MAX_DAY_ENTRIES`] entries. Every write that puts an entry on a day
//!   (add, leftovers, a move from another day, Undo of a remove, `meal_plan_set`, an import)
//!   is checked after it is made, in its transaction, by [`check_day_room`]: over the limit
//!   it is refused with 400 `bad_request`, `reason: "day_full"`, and nothing is written. A day
//!   that holds more from before (an older import) stays readable, and its entries can be
//!   changed, moved inside the day, moved away and removed; only adding to it is refused.
//! * A read covers at most [`MAX_READ_DAYS`] days.
//! * Days from a caller are [`FIRST_DAY`] to [`LAST_DAY`] ([`parse_day`]); date arithmetic is
//!   checked, so no day can make a request panic.
//! * Every entry, made by the API or imported, meets [`check_entry`].
//!
//! # The shelf and the tick (the second version, docs/MEAL_PLAN.md section 14)
//!
//! An entry without a day is on the shelf ("Sometime"). The states of an entry, kept by
//! [`check_entry`], by the writes here, by the import and by the table's check:
//!
//! * no day: only a recipe, and without a tick;
//! * a tick (`done_at`): only a recipe or leftovers that has a day;
//! * leftovers never name a meal on the shelf (400 `bad_request`, `reason: "meal_on_shelf"`);
//!   a meal that goes to the shelf has its leftovers removed in the same write, and loses its
//!   tick;
//! * the shelf holds at most [`MAX_SHELF_ENTRIES`] (400 `bad_request`, `reason:
//!   "shelf_full"`), checked as the limit of a day is.
//!
//! `day` of a `PATCH` and of `meal_plan_set` has three states, which the request types keep
//! apart ([`Place`]), also in the hash of an idempotency key: not sent, the day stays; `null`,
//! the recipe goes to the shelf; a date, the entry goes to that day. `before` and `after` name
//! neighbours on the shelf as on a day. `done: true | false` sets and clears the tick; a tick
//! needs a day, so "Cooked today" for a shelf meal is one `PATCH` with today's date and `done:
//! true`, and its Undo one with `day: null`, the old neighbour and `done: false`. A `PATCH`
//! that sends a meal to the shelf answers the ids of the leftovers it removed as
//! `removed_leftovers`; its Undo sends them back as `restore_leftovers` with the meal's old day.
//!
//! The shift of uncooked meals is `meal_plan/shift.rs`; the plan as context of Home's Ask is
//! `meal_plan/ask.rs`.
//!
//! # The MCP tools
//!
//! `meal_plan_get`, `meal_plan_set` and `meal_plan_shift` (`src/mcp/meal_plan.rs`) run on
//! `meal_plan/mcp.rs` and `meal_plan/shift.rs`: the same helpers as the web writes, and one
//! write of several changes in one transaction, with the leftovers rules checked once after all
//! of them. `POST /api/meal-plan/batch` is `meal_plan_set` for the page.

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::shopping::{check_revision, clean_text};
use super::AppService;
use crate::db::meal_plan::{self as q, day_text, EntryRow};
pub use crate::db::meal_plan::{day_in_range, FIRST_DAY, LAST_DAY};
use crate::db::shopping as sq;
use crate::db::{self, Conn, Tx};
use crate::error::{AppError, AppResult};

mod ask;
pub mod feed;
mod mcp;
mod shift;
mod suggest;
pub use mcp::{PlanAdd, PlanSet, PlanUpdate, MAX_SET_ROWS};
pub use suggest::{SuggestJobs, SuggestRequest, MAX_SUGGEST_CANDIDATES};
pub use shift::{ShiftRequest, ShiftUndo};

/// Most days one read of the plan covers (`GET /api/meal-plan`, `meal_plan_get`): three months
/// and a day, so a quarter fits whatever its months. Provisional (security wave 3).
pub const MAX_READ_DAYS: i64 = 92;
/// Most entries one day holds: every way of putting an entry on a day is refused past it
/// ([`check_day_room`]). Provisional (security wave 3).
pub const MAX_DAY_ENTRIES: i64 = 40;
/// Most entries the shelf holds, checked as the limit of a day is: every read of the plan
/// answers the whole shelf (docs/MEAL_PLAN.md section 14.2).
pub const MAX_SHELF_ENTRIES: i64 = 40;
/// Most plan entries in an ordinary user’s import. Administrator and CLI restores are exempt.
/// Provisional (security wave 3).
pub const MAX_IMPORT_ENTRIES: usize = 10_000;
/// Longest note (characters).
pub const MAX_NOTE_CHARS: usize = 500;
/// The default and the largest `limit` of `GET /api/meal-plan/recent`.
pub const RECENT_DEFAULT: i64 = 12;
pub const RECENT_MAX: i64 = 50;
/// Two neighbours closer than this are not halved: the day is renumbered first.
const MIN_GAP: f64 = 1e-6;

// ----- requests ------------------------------------------------------------------------------

/// A `day` of three states, as `PATCH` and `meal_plan_set` take it: `None` not sent (the day
/// stays), `Some(None)` sent as `null` (the shelf), `Some(Some(day))` a day. Serialized back
/// the same way (not sent stays out), so the hash of an idempotency key keeps them apart.
pub type Place = Option<Option<String>>;

/// The deserializer of a [`Place`]: a field that is present is `Some`, also when it is `null`.
pub(crate) fn sent<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Place, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// `POST /api/meal-plan/entries`: a recipe (`recipe`, with `servings` or `factor`), leftovers
/// (`leftover_of`) or a note (`note`); exactly one of the three.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct EntryCreate {
    /// The day, `YYYY-MM-DD`; `null` puts a recipe on the shelf (no day). Required.
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub day: Place,
    /// The recipe to cook: its id, slug or path.
    #[serde(default)]
    pub recipe: Option<String>,
    /// The servings to cook. Without `servings` and `factor`, the recipe's own servings.
    #[serde(default)]
    pub servings: Option<f64>,
    /// The scale factor, for a recipe without numeric servings (or instead of `servings`).
    #[serde(default)]
    pub factor: Option<f64>,
    /// The id of the recipe entry whose leftovers are eaten on this day (the same day or later).
    #[serde(default)]
    pub leftover_of: Option<String>,
    /// A note without a recipe ("Eating out").
    #[serde(default)]
    pub note: Option<String>,
}

/// `PATCH /api/meal-plan/entries/{id}`: any of the fields.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct EntryUpdate {
    /// Move to this day, `YYYY-MM-DD`; `null` moves a recipe to the shelf (its leftovers are
    /// removed, its tick taken off); not sent, the day stays.
    #[serde(default, deserialize_with = "sent", skip_serializing_if = "Option::is_none")]
    pub day: Place,
    /// Put the entry in front of this entry of the day. At most one of `before` and `after`;
    /// neither puts a moved entry at the end of the day.
    #[serde(default)]
    pub before: Option<String>,
    /// Put the entry behind this entry of the day.
    #[serde(default)]
    pub after: Option<String>,
    /// New servings (a recipe entry).
    #[serde(default)]
    pub servings: Option<f64>,
    /// New scale factor (a recipe entry).
    #[serde(default)]
    pub factor: Option<f64>,
    /// New text (a note).
    #[serde(default)]
    pub note: Option<String>,
    /// `true` ticks the entry (cooked, or eaten), `false` takes the tick off. Only a recipe or
    /// leftovers that has a day (the day it ends up on in this change).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    /// Undo of a move to the shelf: the leftovers that move removed (its `removed_leftovers`),
    /// brought back with the meal on its day, in the same transaction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restore_leftovers: Vec<String>,
    /// The entry's revision as last read; another is 409 `conflict`.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

// ----- answers -------------------------------------------------------------------------------

/// One entry as the API answers it.
#[derive(Debug, Clone, Serialize)]
pub struct EntryView {
    pub id: String,
    /// `YYYY-MM-DD`; null on the shelf.
    pub day: Option<String>,
    /// The order inside the day or the shelf (with `added_at` and `id` after it).
    pub position: f64,
    /// `recipe`, `leftover` or `note`.
    pub kind: String,
    /// The recipe's id (a recipe entry, and leftovers: their meal's recipe); null for a note.
    pub recipe: Option<String>,
    /// The recipe's current title while it exists, else the title stored with the entry;
    /// empty for a note.
    pub title: String,
    /// The entry names a recipe that the collection no longer has.
    pub recipe_deleted: bool,
    /// The recipe's main picture, while it exists and has one.
    pub image: Option<crate::images::ImageRef>,
    /// The servings to cook (a recipe entry with numeric servings; null otherwise).
    pub servings: Option<f64>,
    /// The recipe's servings when the entry was made.
    pub base_servings: Option<f64>,
    /// The scale factor (a recipe entry; null otherwise).
    pub factor: Option<f64>,
    /// The meal these leftovers reuse (null once that entry is deleted for good).
    pub leftover_of: Option<String>,
    /// The day of that meal, also outside the range read; null when the meal is removed or gone.
    pub leftover_of_day: Option<String>,
    /// The text of a note; empty for the other kinds.
    pub note: String,
    /// The tick: when the recipe was marked cooked or the leftovers eaten; null when not ticked.
    pub done_at: Option<chrono::DateTime<chrono::Utc>>,
    pub revision: i64,
    pub added_by: String,
    pub added_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// A read of the plan: the range, the change counter, the range's entries and the shelf.
struct Read {
    from: NaiveDate,
    to: NaiveDate,
    change: i64,
    entries: Vec<EntryView>,
    shelf: Vec<EntryView>,
}

// ----- helpers -------------------------------------------------------------------------------

fn bad(msg: impl Into<String>) -> AppError {
    AppError::BadRequest(msg.into())
}

/// A day from a request: `YYYY-MM-DD`, from [`FIRST_DAY`] to [`LAST_DAY`]. The one check of
/// every day a caller sends: the routes, the MCP tools and a build of a list from the plan
/// (the import reads its days with [`q::parse_caller_day`], the same rule).
pub fn parse_day(what: &str, s: &str) -> AppResult<NaiveDate> {
    let t = s.trim();
    if t.is_empty() {
        return Err(bad(format!("{what} is required (a date, YYYY-MM-DD)")));
    }
    let d = NaiveDate::parse_from_str(t, "%Y-%m-%d").map_err(|_| bad(format!("{what} {t:?} is not a date (YYYY-MM-DD)")))?;
    if !day_in_range(d) {
        return Err(bad(format!("{what} {t:?} is outside the days the plan takes, {} to {}", day_text(FIRST_DAY), day_text(LAST_DAY))));
    }
    Ok(d)
}

/// `d` and `n` days, never past [`LAST_DAY`] (checked: no panic).
pub fn days_after(d: NaiveDate, n: u64) -> NaiveDate {
    d.checked_add_days(chrono::Days::new(n)).filter(|x| *x <= LAST_DAY).unwrap_or(LAST_DAY)
}

/// The 400 of a day that would hold more than [`MAX_DAY_ENTRIES`] entries, or of the shelf
/// (`day` `None`) over [`MAX_SHELF_ENTRIES`].
pub fn place_full(day: Option<NaiveDate>, n: i64) -> AppError {
    let Some(day) = day else {
        let mut details = Map::new();
        details.insert("reason".into(), json!("shelf_full"));
        details.insert("day".into(), Value::Null);
        details.insert("entries".into(), json!(n));
        details.insert("limit".into(), json!(MAX_SHELF_ENTRIES));
        return AppError::BadRequestWith {
            message: format!("the shelf of the plan holds at most {MAX_SHELF_ENTRIES} entries; it would hold {n}"),
            details: Box::new(details),
        };
    };
    day_full(day, n)
}

/// The 400 of a day that would hold more than [`MAX_DAY_ENTRIES`] entries.
pub fn day_full(day: NaiveDate, n: i64) -> AppError {
    let mut details = Map::new();
    details.insert("reason".into(), json!("day_full"));
    details.insert("day".into(), json!(day_text(day)));
    details.insert("entries".into(), json!(n));
    details.insert("limit".into(), json!(MAX_DAY_ENTRIES));
    AppError::BadRequestWith {
        message: format!("a day of the plan holds at most {MAX_DAY_ENTRIES} entries; {} would hold {n}", day_text(day)),
        details: Box::new(details),
    }
}

/// The day limit, checked in the open transaction after a write that put an entry on `day`:
/// 400 `day_full` when the day now holds more than [`MAX_DAY_ENTRIES`], `shelf_full` when the
/// shelf (`None`) holds more than [`MAX_SHELF_ENTRIES`] (the caller's transaction is then
/// dropped, so nothing is written).
pub(crate) async fn check_day_room(conn: &mut Conn, day: Option<NaiveDate>) -> AppResult<()> {
    let n = q::count_of_day(conn, day).await?;
    if n > if day.is_some() { MAX_DAY_ENTRIES } else { MAX_SHELF_ENTRIES } {
        return Err(place_full(day, n));
    }
    Ok(())
}

/// The value rules of an entry, whichever way it comes in (the web API, `meal_plan_set` and an
/// import call this one function): the day within [`FIRST_DAY`] to [`LAST_DAY`]; a known
/// kind; a recipe entry names a recipe, has a factor within `crate::scale::MIN_FACTOR` to
/// `MAX_FACTOR`, servings and the recipe's servings above 0 (when given), and servings over the
/// recipe's servings within the same range; a note has 1 to [`MAX_NOTE_CHARS`] characters.
/// What a kind does not use is emptied (a leftovers entry keeps its meal's recipe and title):
/// so the entry is stored as the API would store it. The states of an entry (the module
/// documentation): no day only for a recipe, without a tick; a tick only for a recipe or
/// leftovers with a day. The message names the field.
pub fn check_entry(e: &mut EntryRow) -> Result<(), String> {
    match e.day {
        Some(d) if !day_in_range(d) => {
            return Err(format!("the day {} is outside the days the plan takes, {} to {}", day_text(d), day_text(FIRST_DAY), day_text(LAST_DAY)));
        }
        None if e.kind != "recipe" => return Err("only a recipe entry can be on the shelf (without a `day`); leftovers and notes need a day".into()),
        None if e.done_at.is_some() => return Err("a meal on the shelf cannot be ticked (`done_at` needs a `day`)".into()),
        _ => {}
    }
    if e.done_at.is_some() && e.kind == "note" {
        return Err("a note cannot be ticked (`done_at` is for a recipe or leftovers)".into());
    }
    if !e.position.is_finite() {
        return Err("`position` must be a finite number".into());
    }
    let positive = |what: &str, v: Option<f64>| match v {
        Some(x) if !(x.is_finite() && x > 0.0) => Err(format!("`{what}` must be a positive number")),
        _ => Ok(()),
    };
    match e.kind.as_str() {
        "recipe" => {
            if e.recipe_id.trim().is_empty() {
                return Err("a recipe entry must name its recipe (`recipe_id`)".into());
            }
            check_factor(e.scale_factor, "the factor").map_err(|x| x.to_string())?;
            positive("servings", e.servings)?;
            positive("base_servings", e.base_servings)?;
            if let (Some(s), Some(b)) = (e.servings, e.base_servings) {
                check_factor(s / b, "the servings over the recipe's servings").map_err(|x| x.to_string())?;
            }
            e.note = String::new();
            e.leftover_of = None;
        }
        "leftover" => {
            (e.servings, e.base_servings, e.scale_factor, e.note) = (None, None, 1.0, String::new());
        }
        "note" => {
            e.note = clean_text("a note", &e.note, MAX_NOTE_CHARS).map_err(|x| x.to_string())?;
            (e.recipe_id, e.recipe_title, e.servings, e.base_servings, e.scale_factor, e.leftover_of) = (String::new(), String::new(), None, None, 1.0, None);
        }
        k => return Err(format!("`kind` {k:?} is not one of recipe, leftover, note")),
    }
    Ok(())
}

/// An entry's id from a path; not a uuid is `not_found`.
fn parse_entry_id(s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s.trim()).map_err(|_| AppError::NotFound(format!("no meal plan entry {s:?}")))
}

fn not_found(id: Uuid) -> AppError {
    AppError::NotFound(format!("no meal plan entry {id}"))
}

/// The 400 of a leftovers rule, naming the other entry and its day.
fn rule(reason: &str, message: String, other: Option<&EntryRow>) -> AppError {
    let mut details = Map::new();
    details.insert("reason".into(), json!(reason));
    details.insert("day".into(), json!(other.and_then(|o| o.day).map(day_text)));
    details.insert("entry".into(), json!(other.map(|o| o.id.to_string())));
    AppError::BadRequestWith { message, details: Box::new(details) }
}

/// The factor rule of the plan: the one of "Add to list" and the scale sheet
/// ([`crate::scale::factor_in_range`], 0.05 to 20).
fn check_factor(f: f64, what: &str) -> AppResult<()> {
    if !crate::scale::factor_in_range(f) {
        return Err(bad(format!("{what} must be between {} and {}", crate::scale::MIN_FACTOR, crate::scale::MAX_FACTOR)));
    }
    Ok(())
}

/// The servings and factor of `servings` or `factor` for a recipe with `base` servings: the
/// rule of "Add to list", so an entry goes onto a list without conversion.
fn scale_of(servings: Option<f64>, factor: Option<f64>, base: Option<f64>, title: &str) -> AppResult<(Option<f64>, f64)> {
    match (servings, factor) {
        (Some(_), Some(_)) => Err(bad("send `servings` or `factor`, not both")),
        (Some(s), None) => {
            if !s.is_finite() || s <= 0.0 {
                return Err(bad("`servings` must be a positive number"));
            }
            let Some(b) = base else {
                return Err(bad(format!("{title} has no numeric servings, so it is planned by factor; send `factor` instead")));
            };
            let f = s / b;
            check_factor(f, "the servings asked over the recipe's servings")?;
            Ok((Some(s), f))
        }
        (None, Some(f)) => {
            check_factor(f, "`factor`")?;
            Ok((base.map(|b| b * f), f))
        }
        (None, None) => Ok((base, 1.0)),
    }
}

/// A non-empty optional text.
fn given(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

/// The idempotency of one write: the caller's key (if any) and the request's hash.
pub struct Idem {
    caller: String,
    key: Option<String>,
    hash: String,
}

/// The stored result of a repeated key: the result with `replayed: true` for the same request,
/// 422 `idempotency_key_reused` for another.
fn replay_of(idem: &Idem, stored: Option<(String, String)>) -> AppResult<Option<Value>> {
    let Some((hash, result)) = stored else { return Ok(None) };
    if hash != idem.hash {
        return Err(AppError::IdempotencyMismatch {
            message: "this Idempotency-Key was used for another request; use a new key for a new request".into(),
            operation_id: idem.key.clone().unwrap_or_default(),
        });
    }
    let mut v: Value = serde_json::from_str(&result).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        m.insert("replayed".into(), json!(true));
    }
    Ok(Some(v))
}

/// The entries as the API answers them: each with its recipe's current title and picture, and
/// for leftovers the day of their meal.
pub async fn views(conn: &mut Conn, rows: &[EntryRow]) -> AppResult<Vec<EntryView>> {
    let mut ids: Vec<String> = rows.iter().filter(|e| !e.recipe_id.is_empty()).map(|e| e.recipe_id.clone()).collect();
    ids.sort();
    ids.dedup();
    let info = q::recipe_info(conn, &ids).await?;
    let mut meals: Vec<Uuid> = rows.iter().filter_map(|e| e.leftover_of).collect();
    meals.sort();
    meals.dedup();
    let days = q::days_of(conn, &meals).await?;
    Ok(rows
        .iter()
        .map(|e| {
            let found = (!e.recipe_id.is_empty()).then(|| info.get(&e.recipe_id)).flatten();
            let recipe = e.kind == "recipe";
            EntryView {
                id: e.id.to_string(),
                day: e.day.map(day_text),
                position: e.position,
                kind: e.kind.clone(),
                recipe: (!e.recipe_id.is_empty()).then(|| e.recipe_id.clone()),
                title: found.map(|i| i.title.clone()).unwrap_or_else(|| e.recipe_title.clone()),
                recipe_deleted: !e.recipe_id.is_empty() && found.is_none(),
                image: found.and_then(|i| i.image.clone()),
                servings: if recipe { e.servings } else { None },
                base_servings: if recipe { e.base_servings } else { None },
                factor: recipe.then_some(e.scale_factor),
                leftover_of: e.leftover_of.map(|u| u.to_string()),
                leftover_of_day: e.leftover_of.and_then(|m| days.get(&m)).map(|d| day_text(*d)),
                note: e.note.clone(),
                done_at: e.done_at,
                revision: e.revision,
                added_by: e.added_by.clone(),
                added_at: e.added_at,
                updated_at: e.updated_at,
            }
        })
        .collect())
}

async fn view_of(conn: &mut Conn, id: Uuid) -> AppResult<Value> {
    let row = q::entry_get(conn, id, false).await?.ok_or_else(|| AppError::Internal("the entry is not there".into()))?;
    let v = views(conn, &[row]).await?;
    Ok(serde_json::to_value(&v[0]).unwrap_or(Value::Null))
}

/// The 409 of a neighbour that is gone or on another day: the day as it is.
async fn neighbour_moved(conn: &mut Conn, day: Option<NaiveDate>, neighbour: &str) -> AppResult<AppError> {
    let rows = q::entries_of_day(conn, day).await?;
    let entries = views(conn, &rows).await?;
    let mut details = Map::new();
    details.insert("reason".into(), json!("neighbour_moved"));
    details.insert("day".into(), json!(day.map(day_text)));
    details.insert("entries".into(), serde_json::to_value(entries).unwrap_or(Value::Null));
    let place = day.map(day_text).unwrap_or_else(|| "the shelf".into());
    Ok(AppError::SetConflict { message: format!("the entry {neighbour:?} is not on {place} (anymore); read it again"), details: Box::new(details) })
}

/// The position for an entry (`moving`, which is left out of the day's order) put on `day` (or
/// the shelf, `None`) before or after a neighbour, or at the end. Renumbers the place when the
/// gap is too small.
async fn place(conn: &mut Conn, day: Option<NaiveDate>, before: Option<&str>, after: Option<&str>, moving: Uuid) -> AppResult<f64> {
    if before.is_some() && after.is_some() {
        return Err(bad("send `before` or `after`, not both"));
    }
    let neighbour = before.or(after);
    let mut renumbered = false;
    loop {
        let entries: Vec<EntryRow> = q::entries_of_day(conn, day).await?.into_iter().filter(|e| e.id != moving).collect();
        let Some(n) = neighbour else {
            return Ok(entries.last().map(|e| e.position + 1.0).unwrap_or(1.0));
        };
        if Uuid::parse_str(n.trim()).ok() == Some(moving) {
            return Err(bad("an entry cannot be placed next to itself"));
        }
        let Some(i) = Uuid::parse_str(n.trim()).ok().and_then(|id| entries.iter().position(|e| e.id == id)) else {
            return Err(neighbour_moved(conn, day, n).await?);
        };
        let (low, high) = if before.is_some() {
            (i.checked_sub(1).map(|j| entries[j].position), Some(entries[i].position))
        } else {
            (Some(entries[i].position), entries.get(i + 1).map(|e| e.position))
        };
        let pos = match (low, high) {
            (Some(l), Some(h)) => {
                let mid = l + (h - l) / 2.0;
                if h - l >= MIN_GAP && l < mid && mid < h {
                    Some(mid)
                } else {
                    None
                }
            }
            (None, Some(h)) => Some(h - 1.0),
            (Some(l), None) => Some(l + 1.0),
            (None, None) => Some(1.0),
        };
        match pos {
            Some(p) => return Ok(p),
            None if !renumbered => {
                q::renumber_day(conn, day, moving).await?;
                renumbered = true;
            }
            None => return Err(AppError::Internal("no place between two entries after renumbering the day".into())),
        }
    }
}

/// Leftovers on `day` must not be before their meal, and their meal must not be on the shelf
/// (only a meal that is not removed counts). Leftovers always have a day ([`check_entry`]).
pub(crate) async fn check_leftover_day(conn: &mut Conn, e: &EntryRow, day: Option<NaiveDate>) -> AppResult<()> {
    let Some(m) = e.leftover_of else { return Ok(()) };
    if let Some(meal) = q::entry_get(conn, m, false).await?.filter(|x| x.removed_at.is_none()) {
        let Some(meal_day) = meal.day else {
            return Err(rule("meal_on_shelf", "leftovers cannot be of a meal on the shelf; give the meal a day first".into(), Some(&meal)));
        };
        let Some(day) = day else { return Err(bad("leftovers need a day")) };
        if day < meal_day {
            return Err(rule(
                "before_meal",
                format!("leftovers cannot be before their meal, which is on {}; move the meal first", day_text(meal_day)),
                Some(&meal),
            ));
        }
    }
    Ok(())
}

/// A meal on `day` must not be after its earliest leftovers, and a meal with leftovers cannot
/// be on the shelf (`None`; a move to the shelf removes them first).
pub(crate) async fn check_meal_day(conn: &mut Conn, e: &EntryRow, day: Option<NaiveDate>) -> AppResult<()> {
    if e.kind != "recipe" {
        return Ok(());
    }
    if let Some(first) = q::leftovers_of(conn, e.id).await?.into_iter().next() {
        let first_day = first.day.unwrap_or(FIRST_DAY);
        match day {
            None => return Err(rule("has_leftovers", "a meal with leftovers cannot be on the shelf; remove the leftovers or give the meal a day".into(), Some(&first))),
            Some(d) if d > first_day => {
                return Err(rule(
                    "after_leftovers",
                    format!("the meal cannot be after its leftovers, which are on {}; move the leftovers first", day_text(first_day)),
                    Some(&first),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// What an add needs to know of a recipe: its id, title and numeric servings.
async fn read_recipe(svc: &AppService, reference: &str) -> AppResult<(String, String, Option<f64>)> {
    let path = db::resolve(&svc.pool, reference).await?;
    let stored = db::get_stored(&svc.pool, &path).await?;
    let recipe = crate::cooklang::parse(&stored.source_text);
    let derived = recipe.derive(&stored.path);
    Ok((stored.id.to_string(), stored.title, derived.servings.filter(|n| *n > 0).map(f64::from)))
}

/// The days of a read: `from` (default the server's today) to `to` (default 6 days after
/// `from`), at most [`MAX_READ_DAYS`].
fn read_range(from: Option<&str>, to: Option<&str>) -> AppResult<(NaiveDate, NaiveDate)> {
    let from = match from.map(str::trim).filter(|s| !s.is_empty()) {
        Some(f) => parse_day("from", f)?,
        None => server_today(),
    };
    let to = match to.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => parse_day("to", t)?,
        None => days_after(from, 6),
    };
    if to < from {
        return Err(bad("`to` is before `from`"));
    }
    let days = (to - from).num_days() + 1;
    if days > MAX_READ_DAYS {
        return Err(bad(format!("a read of the plan covers at most {MAX_READ_DAYS} days; this range has {days}")));
    }
    Ok((from, to))
}

/// The server's local day (UTC in a container unless `TZ` is set).
fn server_today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// What an add knows before its transaction: the entry without its place (and leftovers
/// without their meal), and the `leftover_of` that is resolved in the transaction.
async fn prepare_create(svc: &AppService, req: &EntryCreate) -> AppResult<(EntryRow, Option<String>)> {
    let day = match &req.day {
        None => return Err(bad("day is required (a date, YYYY-MM-DD, or null for the shelf)")),
        Some(None) => None,
        Some(Some(d)) => Some(parse_day("day", d)?),
    };
    let (recipe, leftover, note) = (given(&req.recipe), given(&req.leftover_of), req.note.as_deref().filter(|n| !n.trim().is_empty()));
    if [recipe.is_some(), leftover.is_some(), note.is_some()].iter().filter(|x| **x).count() != 1 {
        return Err(bad("send exactly one of `recipe`, `leftover_of` and `note`"));
    }
    if recipe.is_none() && (req.servings.is_some() || req.factor.is_some()) {
        return Err(bad("`servings` and `factor` belong to a recipe entry"));
    }
    let mut e = EntryRow {
        id: Uuid::new_v4(),
        day,
        position: 0.0,
        kind: String::new(),
        recipe_id: String::new(),
        recipe_title: String::new(),
        servings: None,
        base_servings: None,
        scale_factor: 1.0,
        leftover_of: None,
        note: String::new(),
        added_by: svc.meal_plan_by(),
        added_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        revision: 1,
        removed_at: None,
        done_at: None,
    };
    if let Some(r) = recipe {
        let (id, title, base) = read_recipe(svc, r).await?;
        let (servings, factor) = scale_of(req.servings, req.factor, base, &title)?;
        e.kind = "recipe".into();
        (e.recipe_id, e.recipe_title, e.base_servings, e.servings, e.scale_factor) = (id, title, base, servings, factor);
    } else if let Some(n) = note {
        e.kind = "note".into();
        e.note = clean_text("a note", n, MAX_NOTE_CHARS)?;
    } else {
        e.kind = "leftover".into();
    }
    check_entry(&mut e).map_err(bad)?;
    Ok((e, leftover.map(str::to_string)))
}

/// The meal leftovers name (`asked`, as the request said it): a recipe entry that is not
/// removed, else 400 `not_a_meal`.
pub(crate) fn leftover_meal(meal: Option<EntryRow>, asked: &str) -> AppResult<EntryRow> {
    match meal.filter(|m| m.removed_at.is_none()) {
        Some(m) if m.kind == "recipe" && m.day.is_none() => {
            Err(rule("meal_on_shelf", format!("leftovers cannot be of a meal on the shelf; {asked:?} has no day yet"), Some(&m)))
        }
        Some(m) if m.kind == "recipe" => Ok(m),
        other => Err(rule("not_a_meal", format!("leftovers must be of a recipe entry on the plan; {asked:?} is not one"), other.as_ref())),
    }
}

/// Leftovers take their meal's id, recipe and title.
fn attach_meal(e: &mut EntryRow, meal: &EntryRow) {
    (e.leftover_of, e.recipe_id, e.recipe_title) = (Some(meal.id), meal.recipe_id.clone(), meal.recipe_title.clone());
}

/// What a change asks for, checked before its transaction: the new place (not sent, the shelf
/// or a day), `before` or `after`, and the leftovers to bring back.
struct Wanted {
    day: Option<Option<NaiveDate>>,
    before: Option<String>,
    after: Option<String>,
    restore: Vec<Uuid>,
}

fn check_update(req: &EntryUpdate) -> AppResult<Wanted> {
    let day = match &req.day {
        None => None,
        Some(None) => Some(None),
        Some(Some(d)) => Some(Some(parse_day("day", d)?)),
    };
    let (before, after) = (given(&req.before), given(&req.after));
    if before.is_some() && after.is_some() {
        return Err(bad("send `before` or `after`, not both"));
    }
    let mut restore = Vec::new();
    for r in &req.restore_leftovers {
        let id = Uuid::parse_str(r.trim()).map_err(|_| bad(format!("restore_leftovers: {r:?} is not an entry id")))?;
        if !restore.contains(&id) {
            restore.push(id);
        }
    }
    if day.is_none() && before.is_none() && after.is_none() && req.servings.is_none() && req.factor.is_none() && req.note.is_none() && req.done.is_none() && restore.is_empty() {
        return Err(bad("nothing to change: send any of `day`, `before`, `after`, `servings`, `factor`, `note`, `done` and `restore_leftovers`"));
    }
    Ok(Wanted { day, before: before.map(str::to_string), after: after.map(str::to_string), restore })
}

/// What [`change_entry`] did: the entry as stored, and the leftovers a move to the shelf removed.
pub(crate) struct Changed {
    pub entry: EntryRow,
    pub removed_leftovers: Vec<Uuid>,
}

/// Change one entry in the open transaction; the entry as stored, and the leftovers a move to
/// the shelf removed. With `rules`, the leftovers rules are checked against the plan as it is
/// now; without, the caller checks them after the rest of its changes (`meal_plan_set`).
///
/// A meal that goes to the shelf has its leftovers removed and loses its tick (unless the
/// request sends `done: true`, which is refused there). `restore_leftovers` brings back removed
/// leftovers of this meal once it is on its day, and checks their days.
async fn change_entry(conn: &mut Conn, id: Uuid, req: &EntryUpdate, wanted: &Wanted, rules: bool) -> AppResult<Changed> {
    let mut e = q::entry_get(conn, id, true).await?.filter(|x| x.removed_at.is_none()).ok_or_else(|| not_found(id))?;
    check_revision("entry", id, e.revision, req.expected_revision)?;
    let old_day = e.day;
    if req.servings.is_some() || req.factor.is_some() {
        if e.kind != "recipe" {
            return Err(bad("only a recipe entry has servings"));
        }
        let (servings, factor) = scale_of(req.servings, req.factor, e.base_servings, &e.recipe_title)?;
        (e.servings, e.scale_factor) = (servings, factor);
    }
    if let Some(n) = &req.note {
        if e.kind != "note" {
            return Err(bad("only a note entry has a note"));
        }
        e.note = clean_text("a note", n, MAX_NOTE_CHARS)?;
    }
    let (before, after) = (wanted.before.as_deref(), wanted.after.as_deref());
    let day = wanted.day.unwrap_or(e.day);
    if day.is_none() && e.kind != "recipe" {
        return Err(bad("only a recipe can go to the shelf; leftovers and notes need a day"));
    }
    if day.is_none() && !wanted.restore.is_empty() {
        return Err(rule("meal_on_shelf", "leftovers cannot be brought back while their meal is on the shelf; send the meal's day too".into(), None));
    }
    // the tick: as asked, else kept while the entry has a day
    let done = req.done.unwrap_or(e.done_at.is_some() && day.is_some());
    if done && e.kind == "note" {
        return Err(bad("a note cannot be ticked"));
    }
    if done && day.is_none() {
        return Err(bad("a meal on the shelf cannot be ticked; send the day it was cooked with the tick (for \"Cooked today\": today)"));
    }
    e.done_at = if done { e.done_at.or_else(|| Some(chrono::Utc::now())) } else { None };
    // to the shelf: the meal's leftovers are removed in the same write
    let mut removed_leftovers = Vec::new();
    if day.is_none() && old_day.is_some() {
        for l in q::leftovers_of(conn, e.id).await? {
            q::set_removed(conn, l.id, true).await?;
            removed_leftovers.push(l.id);
        }
    }
    if before.is_some() || after.is_some() || day != e.day {
        if rules {
            if e.kind == "leftover" {
                check_leftover_day(conn, &e, day).await?;
            }
            check_meal_day(conn, &e, day).await?;
        }
        e.position = place(conn, day, before, after, e.id).await?;
        e.day = day;
    }
    check_entry(&mut e).map_err(bad)?;
    let moved_in = e.day != old_day;
    q::update_entry(conn, &e).await?;
    if moved_in {
        check_day_room(conn, e.day).await?;
    }
    e.revision += 1;
    // Undo of a move to the shelf: the leftovers come back with their meal
    let mut days = Vec::new();
    for l in &wanted.restore {
        let left = q::entry_get(conn, *l, true).await?.ok_or_else(|| not_found(*l))?;
        if left.kind != "leftover" || left.leftover_of != Some(e.id) {
            return Err(bad(format!("restore_leftovers: {l} is not leftovers of this meal")));
        }
        if left.removed_at.is_none() {
            continue;
        }
        q::set_removed(conn, *l, false).await?;
        if rules {
            check_leftover_day(conn, &left, left.day).await?;
        }
        if !days.contains(&left.day) {
            days.push(left.day);
        }
    }
    for d in days {
        check_day_room(conn, d).await?;
    }
    if rules && !wanted.restore.is_empty() {
        check_meal_day(conn, &e, e.day).await?;
    }
    Ok(Changed { entry: e, removed_leftovers })
}

impl AppService {
    /// The name a write is attributed to: the logged-in user's, else the principal.
    pub(crate) fn meal_plan_by(&self) -> String {
        self.caller.uid.clone().unwrap_or_else(|| self.caller.principal.clone())
    }

    /// Start a write: check the key, and answer a stored result when this is a repeat.
    async fn meal_plan_idem<T: Serialize>(&self, key: Option<&str>, op: &str, target: &str, payload: &T) -> AppResult<(Idem, Option<Value>)> {
        let payload = serde_json::to_value(payload).unwrap_or(Value::Null);
        let hash = super::request_hash(&format!("meal_plan:{op}"), target, &payload, None);
        let idem = Idem { caller: self.caller.principal.clone(), key: key.map(str::to_string), hash };
        let Some(k) = idem.key.as_deref() else { return Ok((idem, None)) };
        super::validate_idempotency_key(k)?;
        let mut c = db::acquire(&self.pool).await?;
        let stored = sq::write_get(&mut c, &idem.caller, k).await?;
        let replay = replay_of(&idem, stored)?;
        Ok((idem, replay))
    }

    /// Finish a write: record its result under the key (if any) and commit. When a request with
    /// the same key committed first, this one is rolled back and that one's result answered.
    async fn meal_plan_finish(&self, mut tx: Tx, idem: &Idem, result: Value) -> AppResult<Value> {
        if let Some(k) = idem.key.as_deref() {
            if !sq::write_insert(&mut tx, &idem.caller, k, &idem.hash, &result.to_string()).await? {
                drop(tx);
                let mut c = db::acquire(&self.pool).await?;
                let stored = sq::write_get(&mut c, &idem.caller, k).await?;
                return replay_of(idem, stored)?.ok_or_else(|| AppError::Internal("an idempotency record vanished".into()));
            }
        }
        db::commit(tx).await?;
        Ok(result)
    }

    /// Delete the entries removed more than a day ago (with their declined marks on lists).
    /// The number deleted. The hourly clean-up of `simmer serve` calls it, whether the plan is
    /// switched on or not (`crate::shopping_sync::dispatcher`).
    pub async fn meal_plan_prune(&self) -> AppResult<u64> {
        let mut tx = db::begin(&self.pool).await?;
        let n = q::purge_removed(&mut tx).await?;
        if n > 0 {
            q::bump_change(&mut tx).await?;
        }
        db::commit(tx).await?;
        Ok(n)
    }

    // ----- reads -----------------------------------------------------------------------------

    /// `GET /api/meal-plan?from=&to=`: `{from, to, change, entries}`, the entries by day and
    /// position. `change` is read in the same snapshot as the entries on Postgres; on SQLite it
    /// is read first, so it is never newer than the entries.
    pub async fn meal_plan_range(&self, from: Option<&str>, to: Option<&str>) -> AppResult<Value> {
        let r = self.meal_plan_read(from, to).await?;
        Ok(json!({"from": day_text(r.from), "to": day_text(r.to), "change": r.change, "entries": r.entries, "shelf": r.shelf}))
    }

    /// The range of a read (`from` and `to` as sent, each optional), its change counter and its
    /// entries. `change` is read in the same snapshot as the entries on Postgres; on SQLite it
    /// is read first, so it is never newer than the entries.
    async fn meal_plan_read(&self, from: Option<&str>, to: Option<&str>) -> AppResult<Read> {
        self.require_meal_plan()?;
        let (from, to) = read_range(from, to)?;
        async fn rows(c: &mut Conn, from: NaiveDate, to: NaiveDate) -> AppResult<(i64, Vec<EntryView>, Vec<EntryView>)> {
            let change = q::change(c).await?;
            let rows = q::entries_between(c, from, to).await?;
            let entries = views(c, &rows).await?;
            let rows = q::shelf(c).await?;
            let shelf = views(c, &rows).await?;
            Ok((change, entries, shelf))
        }
        let (change, entries, shelf) = if self.pool.is_sqlite() {
            let mut c = db::acquire(&self.pool).await?;
            rows(&mut c, from, to).await?
        } else {
            let mut tx = db::begin(&self.pool).await?;
            q::snapshot(&mut tx).await?;
            let r = rows(&mut tx, from, to).await?;
            db::commit(tx).await?;
            r
        };
        Ok(Read { from, to, change, entries, shelf })
    }

    /// `GET /api/meal-plan/changes?since=N`: `{change, changed}`, one statement.
    pub async fn meal_plan_changes(&self, since: i64) -> AppResult<Value> {
        self.require_meal_plan()?;
        let change = q::change_on_pool(&self.pool).await?;
        Ok(json!({"change": change, "changed": change > since}))
    }

    /// `GET /api/meal-plan/recent?limit=N`: `{recipes: [{recipe, title, image, day}]}`, the
    /// recipes planned most recently that still exist, each once, newest day first.
    pub async fn meal_plan_recent(&self, limit: Option<i64>) -> AppResult<Value> {
        self.require_meal_plan()?;
        let limit = limit.unwrap_or(RECENT_DEFAULT).clamp(1, RECENT_MAX);
        let mut c = db::acquire(&self.pool).await?;
        // a few more than asked for, for the recipes that were deleted since
        let rows = q::recent_recipes(&mut c, limit * 2 + 10).await?;
        let ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
        let info = q::recipe_info(&mut c, &ids).await?;
        let recipes: Vec<Value> = rows
            .iter()
            .filter_map(|(id, _, day)| info.get(id).map(|i| json!({"recipe": id, "title": i.title, "image": i.image, "day": day_text(*day)})))
            .take(limit as usize)
            .collect();
        Ok(json!({"recipes": recipes}))
    }

    // ----- writes ----------------------------------------------------------------------------

    /// `POST /api/meal-plan/entries`: `{entry, change}`.
    pub async fn meal_plan_create(&self, req: &EntryCreate, key: Option<&str>) -> AppResult<Value> {
        self.require_meal_plan()?;
        let (idem, replay) = self.meal_plan_idem(key, "create", "", req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let (mut e, leftover) = prepare_create(self, req).await?;
        let mut tx = db::begin(&self.pool).await?;
        let change = q::bump_change(&mut tx).await?;
        if let Some(l) = leftover.as_deref() {
            let meal = match Uuid::parse_str(l) {
                Ok(m) => q::entry_get(&mut tx, m, true).await?,
                Err(_) => None,
            };
            let meal = leftover_meal(meal, l)?;
            if e.day < meal.day {
                let on = meal.day.map(day_text).unwrap_or_default();
                return Err(rule("before_meal", format!("leftovers cannot be before their meal, which is on {on}"), Some(&meal)));
            }
            attach_meal(&mut e, &meal);
        }
        e.position = q::last_position(&mut tx, e.day).await? + 1.0;
        q::insert_entry(&mut tx, &e).await?;
        check_day_room(&mut tx, e.day).await?;
        let entry = view_of(&mut tx, e.id).await?;
        self.meal_plan_finish(tx, &idem, json!({"entry": entry, "change": change})).await
    }

    /// `PATCH /api/meal-plan/entries/{id}`: `{entry, change}`.
    pub async fn meal_plan_update(&self, id: &str, req: &EntryUpdate, key: Option<&str>) -> AppResult<Value> {
        self.require_meal_plan()?;
        let (idem, replay) = self.meal_plan_idem(key, "update", id, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let id = parse_entry_id(id)?;
        let wanted = check_update(req)?;
        let mut tx = db::begin(&self.pool).await?;
        let change = q::bump_change(&mut tx).await?;
        let done = change_entry(&mut tx, id, req, &wanted, true).await?;
        let entry = view_of(&mut tx, id).await?;
        let removed: Vec<String> = done.removed_leftovers.iter().map(Uuid::to_string).collect();
        self.meal_plan_finish(tx, &idem, json!({"entry": entry, "change": change, "removed_leftovers": removed})).await
    }

    /// `DELETE /api/meal-plan/entries/{id}`: marks the entry removed; `{removed: id, change}`.
    pub async fn meal_plan_remove(&self, id: &str, key: Option<&str>) -> AppResult<Value> {
        self.require_meal_plan()?;
        let (idem, replay) = self.meal_plan_idem(key, "remove", id, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let id = parse_entry_id(id)?;
        let mut tx = db::begin(&self.pool).await?;
        let change = q::bump_change(&mut tx).await?;
        let e = q::entry_get(&mut tx, id, true).await?.ok_or_else(|| not_found(id))?;
        if e.removed_at.is_some() {
            drop(tx);
            return Ok(json!({"removed": id.to_string(), "change": q::change_on_pool(&self.pool).await?}));
        }
        q::set_removed(&mut tx, id, true).await?;
        self.meal_plan_finish(tx, &idem, json!({"removed": id.to_string(), "change": change})).await
    }

    /// `POST /api/meal-plan/entries/{id}/restore`: Undo of a remove while the entry is kept;
    /// `{entry, change}`.
    pub async fn meal_plan_restore(&self, id: &str, key: Option<&str>) -> AppResult<Value> {
        self.require_meal_plan()?;
        let (idem, replay) = self.meal_plan_idem(key, "restore", id, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let id = parse_entry_id(id)?;
        let mut tx = db::begin(&self.pool).await?;
        let change = q::bump_change(&mut tx).await?;
        let e = q::entry_get(&mut tx, id, true).await?.ok_or_else(|| not_found(id))?;
        if e.removed_at.is_none() {
            let entry = view_of(&mut tx, id).await?;
            drop(tx);
            return Ok(json!({"entry": entry, "change": q::change_on_pool(&self.pool).await?}));
        }
        if e.kind == "leftover" {
            check_leftover_day(&mut tx, &e, e.day).await?;
        }
        check_meal_day(&mut tx, &e, e.day).await?;
        q::set_removed(&mut tx, id, false).await?;
        check_day_room(&mut tx, e.day).await?;
        let entry = view_of(&mut tx, id).await?;
        self.meal_plan_finish(tx, &idem, json!({"entry": entry, "change": change})).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servings_and_factor_follow_the_rule_of_add_to_list() {
        assert_eq!(scale_of(None, None, Some(4.0), "x").unwrap(), (Some(4.0), 1.0));
        assert_eq!(scale_of(Some(6.0), None, Some(4.0), "x").unwrap(), (Some(6.0), 1.5));
        assert_eq!(scale_of(None, Some(2.0), Some(4.0), "x").unwrap(), (Some(8.0), 2.0));
        assert_eq!(scale_of(None, Some(2.0), None, "x").unwrap(), (None, 2.0));
        assert!(scale_of(Some(2.0), None, None, "Bread").unwrap_err().to_string().contains("send `factor`"));
        assert!(scale_of(Some(2.0), Some(1.0), Some(4.0), "x").is_err());
        assert!(scale_of(Some(-1.0), None, Some(4.0), "x").is_err());
    }

    #[test]
    fn days_are_dates() {
        assert_eq!(parse_day("day", " 2026-12-21 ").unwrap(), NaiveDate::from_ymd_opt(2026, 12, 21).unwrap());
        assert!(parse_day("day", "2026-13-01").is_err());
        assert!(parse_day("day", "").unwrap_err().to_string().contains("required"));
        assert!(parse_day("from", "next week").unwrap_err().to_string().contains("not a date"));
    }
}
