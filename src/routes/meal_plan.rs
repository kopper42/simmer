//! The routes of the meal plan (docs/MEAL_PLAN.md, section 4), as rows of the route table. Each
//! handler hands the request to a method of the service (`service/meal_plan.rs`) with the
//! request's caller and its `Idempotency-Key`. Reads need `meal_plan_read`, changes
//! `meal_plan_write`; the switch `[meal_plan] enabled` is checked by the service, after the
//! gate. The rows name the MCP tool that covers them (`src/mcp/meal_plan.rs`): `meal_plan_get`
//! the read of a range, `meal_plan_set` adding, changing and removing entries. Polling, the
//! picker's recent recipes and Undo of a remove are for the page and have no tool.

use axum::extract::{DefaultBodyLimit, Extension, Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, MethodRouter};
use axum::Json;
use serde::Deserialize;

use super::{caller_of, ep, header_str, Endpoint, State, SMALL_BODY_LIMIT};
use crate::access::{Group, Rule};
use crate::auth::Actor;
use crate::error::{AppError, AppResult};
use crate::service::live::Live;
use crate::service::meal_plan::{EntryCreate, EntryUpdate};
use crate::service::AppService;

const READ: Rule = Rule::Group(Group::MealPlanRead);
const WRITE: Rule = Rule::Group(Group::MealPlanWrite);

type Actor_ = Option<Extension<Actor>>;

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
struct LimitQuery {
    #[serde(default)]
    limit: Option<i64>,
}

/// The rows of the route table for the meal plan.
pub(super) fn routes() -> Vec<(Endpoint, MethodRouter<Live>)> {
    let small = || DefaultBodyLimit::max(SMALL_BODY_LIMIT);
    vec![
        (
            ep(READ, "Meal plan: read a range of days", "GET", "/api/meal-plan", "meal_plan_get", "?from=&to= (YYYY-MM-DD, 1900-01-01 to 9999-12-31; at most 92 days; default: the server's today and the 6 days after); {from, to, change, entries}: the entries by day and position, each with its recipe's current title and picture while it exists (recipe_deleted when not), and for leftovers leftover_of_day (the meal's day, also outside the range; null when the meal is gone); docs/MEAL_PLAN.md"),
            get(|State(s): State<AppService>, actor: Actor_, Query(q): Query<RangeQuery>| async move { svc(s, &actor).meal_plan_range(q.from.as_deref(), q.to.as_deref()).await.map(Json) }),
        ),
        (
            ep(READ, "Meal plan: has the plan changed", "GET", "/api/meal-plan/changes", "", "?since=N; {change, changed}: whether the plan's change counter is above N; one query, for polling every few seconds"),
            get(|State(s): State<AppService>, actor: Actor_, Query(q): Query<SinceQuery>| async move { svc(s, &actor).meal_plan_changes(q.since.unwrap_or(0)).await.map(Json) }),
        ),
        (
            ep(READ, "Meal plan: recipes planned recently", "GET", "/api/meal-plan/recent", "", "?limit=N (default 12, at most 50); {recipes: [{recipe, title, image, day}]}: the recipes planned most recently that still exist, each once, newest day first; for the picker"),
            get(|State(s): State<AppService>, actor: Actor_, Query(q): Query<LimitQuery>| async move { svc(s, &actor).meal_plan_recent(q.limit).await.map(Json) }),
        ),
        (
            ep(WRITE, "Meal plan: add an entry", "POST", "/api/meal-plan/entries", "meal_plan_set", "{day, recipe, servings or factor}, {day, leftover_of} or {day, note}; at the end of the day; at most 40 on one day (400 bad_request, reason day_full); leftovers are never before their meal (400 bad_request with reason, day, entry); 201 {entry, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<EntryCreate>| async move {
                let r = svc(s, &actor).meal_plan_create(&b, key(&h)?.as_deref()).await?;
                Ok::<Response, AppError>((StatusCode::CREATED, Json(r)).into_response())
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Meal plan: change or move an entry", "PATCH", "/api/meal-plan/entries/{id}", "meal_plan_set", "any of {day, before or after, servings, factor, note}; before/after name an entry of the day (409 conflict with day and entries when it is not there); optional expected_revision (409 conflict with id and revision); a meal never after its leftovers, leftovers never before their meal (400 bad_request); {entry, change}; Idempotency-Key"),
            patch(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(id): Path<String>, Json(b): Json<EntryUpdate>| async move {
                svc(s, &actor).meal_plan_update(&id, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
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
