//! The routes of the meal plan (docs/MEAL_PLAN.md, section 4), as rows of the route table. Each
//! handler hands the request to a method of the service (`service/meal_plan.rs`) with the
//! request's caller and its `Idempotency-Key`. Reads need `meal_plan_read`, changes
//! `meal_plan_write`; the switch `[meal_plan] enabled` is checked by the service, after the
//! gate. The rows name the MCP tool that covers them (`src/mcp/meal_plan.rs`): `meal_plan_get`
//! the read of a range, `meal_plan_set` adding, changing and removing entries (the batch route
//! is the same call for the page), `meal_plan_shift` the shift. Polling, the picker's recent
//! recipes and Undo of a remove are for the page and have no tool.

use axum::extract::{DefaultBodyLimit, Extension, Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, MethodRouter};
use axum::Json;
use serde::Deserialize;

use super::{caller_of, ep, header_str, Endpoint, Granted, State, SMALL_BODY_LIMIT};
use crate::access::{Group, Rule};
use crate::auth::Actor;
use crate::error::{AppError, AppResult};
use crate::service::live::Live;
use crate::service::meal_plan::{EntryCreate, EntryUpdate, PlanSet, ShiftRequest, SuggestRequest};
use crate::service::AppService;

const READ: Rule = Rule::Group(Group::MealPlanRead);
const WRITE: Rule = Rule::Group(Group::MealPlanWrite);
/// Suggestions (docs/MEAL_PLAN.md 14.6): they write nothing, but their only use is a meal that is
/// kept, and each costs a model request.
const SUGGEST: Rule = Rule::AllOf(&[Group::MealPlanRead, Group::MealPlanWrite, Group::Read, Group::Ai]);

type Actor_ = Option<Extension<Actor>>;
type Granted_ = Option<Extension<Granted>>;

/// `on_lists` of a tick (docs/MEAL_PLAN.md section 14.5): filled only for a caller who may
/// change the shopping lists (without the gate, in tests through `api_router`, nobody is known
/// and it is filled). The tick is written by then, so a failed read answers an empty list.
async fn on_lists(s: &AppService, id: &str, granted: &Granted_) -> serde_json::Value {
    let may = granted.as_ref().is_none_or(|Extension(g)| g.require(Group::ShoppingWrite).is_ok());
    match s.meal_plan_on_lists(id, may).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("reading the shopping lists of a ticked meal failed: {e}");
            serde_json::json!([])
        }
    }
}

/// `new_dishes` or `only_new_dishes` of a suggestion request: a dish is kept as a draft that is saved as a new
/// recipe, so it also needs `add` and `modify` (docs/MEAL_PLAN.md 14.6). The route's rule cannot
/// look at the body, so the groups are asked here; the drafts switch is checked by the service.
/// Without the gate (tests through `api_router`) nobody is known and nothing is asked.
fn dish_gate(b: &SuggestRequest, granted: &Granted_) -> Result<(), Response> {
    match granted {
        Some(Extension(g)) if b.new_dishes || b.only_new_dishes => g.require(Group::Add).and_then(|_| g.require(Group::Modify)),
        _ => Ok(()),
    }
}

fn key(h: &HeaderMap) -> AppResult<Option<String>> {
    Ok(header_str(h, "idempotency-key")?.map(str::to_string))
}

fn svc(s: AppService, actor: &Actor_) -> AppService {
    s.as_caller(caller_of(actor))
}

#[derive(Debug, Default, Deserialize)]
struct RangeQuery {
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SinceQuery {
    #[serde(default)]
    since: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct WaitQuery {
    #[serde(default)]
    wait: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct LimitQuery {
    #[serde(default)]
    limit: Option<i64>,
}

/// The rows of the route table for the meal plan.
pub(super) fn routes() -> Vec<(Endpoint, MethodRouter<Live>)> {
    let small = || DefaultBodyLimit::max(SMALL_BODY_LIMIT);
    vec![
        (
            ep(READ, "Meal plan: read a range of days", "GET", "/api/meal-plan", "meal_plan_get", "?from=&to= (YYYY-MM-DD, 1900-01-01 to 9999-12-31; at most 92 days; default: the server's today and the 6 days after); {from, to, change, entries, shelf}: the entries by day and position, and the shelf (the recipes without a day) in its order; each with its recipe's current title and picture while it exists (recipe_deleted when not), done_at (the tick), and for leftovers leftover_of_day (the meal's day, also outside the range; null when the meal is gone); docs/MEAL_PLAN.md"),
            get(|State(s): State<AppService>, actor: Actor_, Query(q): Query<RangeQuery>| async move { svc(s, &actor).meal_plan_range(q.from.as_deref(), q.to.as_deref()).await.map(Json) }),
        ),
        (
            ep(READ, "Meal plan: has the plan changed", "GET", "/api/meal-plan/changes", "", "?since=N; {change, changed}: whether the plan's change counter is above N; one query, for polling every few seconds"),
            get(|State(s): State<AppService>, actor: Actor_, Query(q): Query<SinceQuery>| async move { svc(s, &actor).meal_plan_changes(q.since.unwrap_or(0)).await.map(Json) }),
        ),
        (
            ep(READ, "Meal plan: recipes planned recently", "GET", "/api/meal-plan/recent", "", "?limit=N (default 12, at most 50); {recipes: [{recipe, title, image, day}]}: the recipes planned most recently on a day that still exist, each once, newest day first (the shelf does not count); for the picker"),
            get(|State(s): State<AppService>, actor: Actor_, Query(q): Query<LimitQuery>| async move { svc(s, &actor).meal_plan_recent(q.limit).await.map(Json) }),
        ),
        (
            ep(WRITE, "Meal plan: add an entry", "POST", "/api/meal-plan/entries", "meal_plan_set", "{day, recipe, servings or factor}, {day, leftover_of} or {day, note}; day null puts a recipe on the shelf; at the end of the day; at most 40 on one day (400 bad_request, reason day_full) and on the shelf (shelf_full); leftovers are never before their meal nor of a meal on the shelf (400 bad_request with reason, day, entry); 201 {entry, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<EntryCreate>| async move {
                let r = svc(s, &actor).meal_plan_create(&b, key(&h)?.as_deref()).await?;
                Ok::<Response, AppError>((StatusCode::CREATED, Json(r)).into_response())
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Meal plan: change or move an entry", "PATCH", "/api/meal-plan/entries/{id}", "meal_plan_set", "any of {day, before or after, servings, factor, note, done, restore_leftovers}; day: not sent keeps the day, null moves a recipe to the shelf (its leftovers are removed and answered as removed_leftovers, its tick is taken off), a date moves the entry there; before/after name an entry of the day or the shelf (409 conflict with day and entries when it is not there); done true/false sets or clears the tick (only with a day); restore_leftovers brings back the leftovers of a move to the shelf (its Undo); optional expected_revision (409 conflict with id and revision); a meal never after its leftovers, leftovers never before their meal (400 bad_request); {entry, change, removed_leftovers}, with done true also on_lists: [{list, name, recipe, revision, open_lines}], the lists on which the recipe built from the entry still has lines to buy (empty with shopping off or without shopping_write); Idempotency-Key"),
            patch(|State(s): State<AppService>, actor: Actor_, granted: Granted_, h: HeaderMap, Path(id): Path<String>, Json(b): Json<EntryUpdate>| async move {
                let s = svc(s, &actor);
                let mut r = s.meal_plan_update(&id, &b, key(&h)?.as_deref()).await?;
                if b.done == Some(true) {
                    r["on_lists"] = on_lists(&s, &id, &granted).await;
                }
                Ok::<_, AppError>(Json(r))
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Meal plan: change several entries at once", "POST", "/api/meal-plan/batch", "meal_plan_set", "{add, update, remove} as meal_plan_set takes them (at most 100 rows; day null for the shelf, done for the tick), in one transaction, all or nothing; {change, added, updated, removed, removed_leftovers}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<PlanSet>| async move { svc(s, &actor).meal_plan_set(&b, key(&h)?.as_deref()).await.map(Json) }).layer(small()),
        ),
        (
            ep(WRITE, "Meal plan: shift uncooked meals a day", "POST", "/api/meal-plan/shift", "meal_plan_shift", "exactly one of {from} (a day), {entry} (an id) and {undo} (the undo list of an earlier answer); reach free_day or all when the shift meets a free day (without it: 409 choice_needed with free_day, before, after; nothing moves); 400 bad_request with reason last_day or day_full, nothing moves; {change, moved: [{id, day, from_day, revision}], stayed: [{id, day, title, why}], up_to, free_day, undo: [{id, day, position, revision}]}; Undo: {change, restored}, 409 conflict when an entry changed since; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<ShiftRequest>| async move { svc(s, &actor).meal_plan_shift(&b, key(&h)?.as_deref()).await.map(Json) }).layer(small()),
        ),
        (
            ep(SUGGEST, "Meal plan: suggest meals for free days", "POST", "/api/meal-plan/suggest", "", "needs meal_plan_read, meal_plan_write, read and the access group ai, and the switch ai.features.plan_suggest (403 feature_off; 503 without a text model); {from, to (the days on screen), days (the free days to fill, between from and to), shelf (also for the shelf), shared, skip_recent (the 28 days before from), note, use_up, exclude (recipe ids already offered)}; 202 {job, state: running, elapsed_secs}: an AI model picks recipes of the collection in a background job of the caller's (follow it with GET /api/meal-plan/suggest/{job}); new_dishes: true lets the model add dishes that are not in the collection, kept as drafts, only_new_dishes: true asks for such dishes only (no recipe of the collection is offered), exclude_dishes names dishes already offered; both need the access groups add and modify and the switch ai.features.drafts too; one job per person and the model's one slot (429 busy); writes nothing to the plan; not an MCP tool (an assistant that plans suggests itself); docs/MEAL_PLAN.md 14.6"),
            post(|State(s): State<AppService>, actor: Actor_, granted: Granted_, Json(b): Json<SuggestRequest>| async move {
                if let Err(refusal) = dish_gate(&b, &granted) {
                    return Ok(refusal);
                }
                let r = svc(s, &actor).start_plan_suggest(&b).await?;
                Ok::<Response, AppError>((StatusCode::ACCEPTED, Json(r)).into_response())
            })
            .layer(small()),
        ),
        (
            ep(SUGGEST, "Meal plan: follow a suggestion job", "GET", "/api/meal-plan/suggest/{job}", "", "?wait=N (seconds, at most 20): waits for the end; {job, state (running, done or failed), elapsed_secs}; done adds {days: [{day, ideas}], shelf: [ideas], not_free, message?}, each idea {recipe, shelf_entry?, title, image, reason, servings, base_servings, shares: [{ingredient, entry, title}], uses_up} or, with new_dishes, {dish: {title, description}, title, image: null, reason, servings, base_servings: null} for a dish that is not in the collection, up to five a day, ranked; failed adds error {status, code, message}; 404 for a job that is unknown, another person's, cancelled, expired (10 minutes after its end) or lost in a restart"),
            get(|State(s): State<AppService>, actor: Actor_, Path(job): Path<String>, Query(q): Query<WaitQuery>| async move {
                let wait = match q.wait.as_deref().map(str::trim) {
                    None | Some("") => 0,
                    Some(w) => w.parse::<u64>().map_err(|_| AppError::BadRequest("wait must be a whole number of seconds".into()))?,
                };
                let v = svc(s, &actor).plan_suggest_job(&job, std::time::Duration::from_secs(wait)).await?;
                let mut resp = Json(v).into_response();
                resp.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
                Ok::<Response, AppError>(resp)
            }),
        ),
        (
            ep(SUGGEST, "Meal plan: cancel a suggestion job", "DELETE", "/api/meal-plan/suggest/{job}", "", "stops a running job, forgets a finished one; 204; 404 as for the GET"),
            delete(|State(s): State<AppService>, actor: Actor_, Path(job): Path<String>| async move {
                svc(s, &actor).cancel_plan_suggest(&job).await?;
                Ok::<StatusCode, AppError>(StatusCode::NO_CONTENT)
            }),
        ),
        (
            ep(WRITE, "Meal plan: remove an entry", "DELETE", "/api/meal-plan/entries/{id}", "meal_plan_set", "marks the entry removed (kept a day for Undo, then deleted); {removed: id, change}; Idempotency-Key"),
            delete(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(id): Path<String>| async move { svc(s, &actor).meal_plan_remove(&id, key(&h)?.as_deref()).await.map(Json) }),
        ),
        (
            ep(WRITE, "Meal plan: undo removing an entry", "POST", "/api/meal-plan/entries/{id}/restore", "", "brings back a removed entry with its id while it is kept; {entry, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(id): Path<String>| async move { svc(s, &actor).meal_plan_restore(&id, key(&h)?.as_deref()).await.map(Json) }),
        ),
    ]
}
