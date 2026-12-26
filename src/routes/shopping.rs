//! The routes of the shopping lists (`docs/SHOPPING_API.md`), as rows of the route table. Each
//! handler hands the request to a method of the service (`service/shopping.rs`) with the
//! request's caller and its `Idempotency-Key`. Reads need `shopping_read`, everything else
//! `shopping_write`; the switch `[shopping] enabled` is checked by the service, after the gate.
//! The MCP tools (`src/mcp/shopping.rs`) are named in the rows; a tool may cover several
//! routes; `shopping_lists_update` is the `PATCH` row without `store_id`.
//! `GET .../changes` (polling) is not a tool.
//!
//! The preview of an add needs `shopping_write`, not `shopping_read`: it reads recipes and is
//! only of use to someone who may add them. With `plan` in the body (a list built from the meal
//! plan), the preview and its commit also need `meal_plan_read` ([`plan_gate`]).

use axum::extract::{Extension, Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put, MethodRouter};
use axum::Json;
use serde::Deserialize;
use serde_json::Value;

use super::{caller_of, ep, header_str, Endpoint, Granted, State, SMALL_BODY_LIMIT};
use crate::access::{Group, Rule};
use crate::auth::Actor;
use crate::error::AppResult;
use crate::service::live::Live;
use crate::service::shopping::*;
use crate::service::AppService;
use axum::extract::DefaultBodyLimit;

const READ: Rule = Rule::Group(Group::ShoppingRead);
const WRITE: Rule = Rule::Group(Group::ShoppingWrite);

/// The body limit of the free-text add (a pasted list).
const ADD_BODY_LIMIT: usize = 256 * 1024;

type Actor_ = Option<Extension<Actor>>;
type Granted_ = Option<Extension<Granted>>;

/// A body with `plan` builds the list from the meal plan, so it also needs `meal_plan_read`.
/// The route's rule cannot look at the body, so the group is asked here (as the scale route
/// asks for `ai`); a body without `plan` answers as before, whatever that group's level. The
/// plan's switch is checked by the service. Without the gate (tests through `api_router`)
/// nobody is known and nothing is asked.
fn plan_gate(b: &AddRequest, granted: &Granted_) -> Result<(), Response> {
    match (&b.plan, granted) {
        (Some(_), Some(Extension(g))) => g.require(Group::MealPlanRead),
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
struct ArchivedQuery {
    #[serde(default)]
    archived: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct RevisionQuery {
    #[serde(default)]
    expected_revision: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct SinceQuery {
    #[serde(default)]
    since: Option<i64>,
}

/// The rows of the route table for shopping lists.
pub(super) fn routes() -> Vec<(Endpoint, MethodRouter<Live>)> {
    let small = || DefaultBodyLimit::max(SMALL_BODY_LIMIT);
    vec![
        // ----- lists
        (
            ep(READ, "Shopping lists: list them", "GET", "/api/shopping/lists", "shopping_lists_list", "?archived=true adds archived lists; {lists: [ListSummary], default_id}; makes the first store, its aisles, the default list and the default staples on first use; docs/SHOPPING_API.md"),
            get(|State(s): State<AppService>, actor: Actor_, Query(q): Query<ArchivedQuery>| async move { svc(s, &actor).shopping_lists(q.archived.unwrap_or(false)).await.map(Json) }),
        ),
        (
            ep(WRITE, "Shopping lists: create a list", "POST", "/api/shopping/lists", "shopping_lists_create", "body {name}; 201 ListSummary; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<ListCreate>| async move {
                let r = svc(s, &actor).shopping_list_create(&b, key(&h)?.as_deref()).await?;
                Ok::<Response, crate::error::AppError>((StatusCode::CREATED, Json(r)).into_response())
            })
            .layer(small()),
        ),
        (
            ep(READ, "Shopping lists: read a list", "GET", "/api/shopping/lists/{list}", "shopping_lists_get", "{list} is an id or `default`; ListDetail (the list, its store's aisles, open and ticked lines, the recipes on it, the skipped staples)"),
            get(|State(s): State<AppService>, actor: Actor_, Path(list): Path<String>| async move { svc(s, &actor).shopping_list_detail(&list).await.map(Json) }),
        ),
        (
            ep(WRITE, "Shopping lists: rename, make default, archive or change the store of a list", "PATCH", "/api/shopping/lists/{list}", "shopping_lists_update", "any of {name, is_default: true, archived, store_id}; optional expected_revision (the list's; 409 conflict with id and revision); the default list cannot be archived; ListSummary; Idempotency-Key; the tool takes name, is_default and archived, not store_id"),
            patch(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(list): Path<String>, Json(b): Json<ListUpdate>| async move {
                svc(s, &actor).shopping_list_update(&list, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: delete a list", "DELETE", "/api/shopping/lists/{list}", "shopping_lists_delete", "{deleted: id, change}; 400 for the default list; Idempotency-Key"),
            delete(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(list): Path<String>| async move { svc(s, &actor).shopping_list_delete(&list, key(&h)?.as_deref()).await.map(Json) }),
        ),
        (
            ep(READ, "Shopping lists: has the list changed", "GET", "/api/shopping/lists/{list}/changes", "", "?since=N; {change, changed}: whether the list has an outbox row newer than N; one query, for polling every few seconds"),
            get(|State(s): State<AppService>, actor: Actor_, Path(list): Path<String>, Query(q): Query<SinceQuery>| async move {
                svc(s, &actor).shopping_list_changes(&list, q.since.unwrap_or(0)).await.map(Json)
            }),
        ),
        (
            ep(READ, "Shopping lists: a list as text (copy, print)", "GET", "/api/shopping/lists/{list}/text", "shopping_lists_text", "{text}: the open lines by aisle as Markdown tasks"),
            get(|State(s): State<AppService>, actor: Actor_, Path(list): Path<String>| async move { svc(s, &actor).shopping_list_text(&list).await.map(Json) }),
        ),
        // ----- items
        (
            ep(WRITE, "Shopping lists: add items as text", "POST", "/api/shopping/lists/{list}/items", "shopping_lists_add_items", "{text} (one item per line, a pasted list) or {lines: []}; an amount and a food joins the line of that food, other text is kept as typed; {added: [Item], change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(list): Path<String>, Json(b): Json<ItemsAdd>| async move {
                svc(s, &actor).shopping_items_add(&list, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(DefaultBodyLimit::max(ADD_BODY_LIMIT)),
        ),
        (
            ep(WRITE, "Shopping lists: change an item (note, aisle, name, amount)", "PATCH", "/api/shopping/items/{item}", "shopping_lists_update_item", "any of {name, amount, note, aisle_id, reset_override: true}; optional expected_revision (the item's; 409 conflict with id and revision); name or amount set override_text; aisle_id also sets the food's aisle; {item: Item, change}; Idempotency-Key"),
            patch(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(item): Path<String>, Json(b): Json<ItemUpdate>| async move {
                svc(s, &actor).shopping_item_update(&item, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: answer an item's question", "POST", "/api/shopping/items/{item}/answer", "shopping_lists_answer_item", "{use: suggestion | apart | text, text}; optional expected_revision; a suggestion stores what it confirms; apart is remembered; {item: Item, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(item): Path<String>, Json(b): Json<ItemAnswer>| async move {
                svc(s, &actor).shopping_item_answer(&item, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: remove an item", "DELETE", "/api/shopping/items/{item}", "shopping_lists_delete_item", "marks the line removed (nothing recreates it but a person adding the food again); {removed: id, change}; Idempotency-Key"),
            delete(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(item): Path<String>| async move { svc(s, &actor).shopping_item_remove(&item, key(&h)?.as_deref()).await.map(Json) }),
        ),
        (
            ep(WRITE, "Shopping lists: tick or untick items", "POST", "/api/shopping/lists/{list}/check", "shopping_lists_check", "{items: [{id, checked}]} or {names: [], checked}; sets a state, takes no revision; unticking joins a line with its extra line; {applied: [Item], ambiguous, not_found, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(list): Path<String>, Json(b): Json<CheckRequest>| async move {
                svc(s, &actor).shopping_check(&list, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: clear the cart", "POST", "/api/shopping/lists/{list}/clear-checked", "shopping_lists_clear_checked", "deletes the ticked lines with their sources; {removed: n, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(list): Path<String>| async move { svc(s, &actor).shopping_clear_checked(&list, key(&h)?.as_deref()).await.map(Json) })
                .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: restore a removed item", "POST", "/api/shopping/items/{item}/restore", "shopping_lists_restore_item", "brings a removed line back with its sources; an unticked one joins the open line of the same food when there is one; 404 unless the line is removed; {item: Item, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(item): Path<String>| async move { svc(s, &actor).shopping_item_restore(&item, key(&h)?.as_deref()).await.map(Json) })
                .layer(small()),
        ),
        // ----- recipes on a list
        (
            ep(WRITE, "Shopping lists: preview adding recipes", "POST", "/api/shopping/lists/{list}/preview", "shopping_lists_preview_add", "AddRequest {recipes: [{recipe, servings | factor, if_present, expand}], skip_staples} or {plan: {from, to, restore, shelf}, skip_staples}; writes nothing; Preview with preview_token (15 minutes), each line's aisle and effect (new, merge, extra, removed), questions, skipped staples and what the AI proposed (learned), with plan also what the build does with each entry; needs shopping_write, with plan also meal_plan_read"),
            post(|State(s): State<AppService>, actor: Actor_, granted: Granted_, Path(list): Path<String>, Json(b): Json<AddRequest>| async move {
                if let Err(refusal) = plan_gate(&b, &granted) {
                    return refusal;
                }
                svc(s, &actor).shopping_preview(&list, &b).await.map(Json).into_response()
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: add recipes (commit a preview)", "POST", "/api/shopping/lists/{list}/recipes", "shopping_lists_add_recipes", "the AddRequest of the preview plus preview_token, answers, exclude, include, learned; {detail: ListDetail, added, raised, skipped, change}, with plan also removed and rescaled; 409 preview_expired with a fresh preview; Idempotency-Key; with plan also meal_plan_read"),
            post(|State(s): State<AppService>, actor: Actor_, granted: Granted_, h: HeaderMap, Path(list): Path<String>, Json(b): Json<AddRequest>| async move {
                if let Err(refusal) = plan_gate(&b, &granted) {
                    return refusal;
                }
                let key = match key(&h) {
                    Ok(k) => k,
                    Err(e) => return e.into_response(),
                };
                svc(s, &actor).shopping_recipes_add(&list, &b, key.as_deref()).await.map(Json).into_response()
            })
            .layer(DefaultBodyLimit::max(ADD_BODY_LIMIT)),
        ),
        (
            ep(WRITE, "Shopping lists: rescale a recipe on a list", "PATCH", "/api/shopping/lists/{list}/recipes/{list_recipe}", "shopping_lists_rescale_recipe", "{servings} or {factor}; optional expected_revision (the list's); its sub-recipes follow by the same ratio; ticked lines stay, extra demand goes on an extra line; {detail, rescaled, change}; Idempotency-Key"),
            patch(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path((list, entry)): Path<(String, String)>, Json(b): Json<RescaleRequest>| async move {
                svc(s, &actor).shopping_recipe_rescale(&list, &entry, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: remove a recipe from a list", "DELETE", "/api/shopping/lists/{list}/recipes/{list_recipe}", "shopping_lists_remove_recipe", "?expected_revision=N (the list's); its sub-recipes and their shares go; a line left without sources goes unless changed by hand or ticked; {detail, removed, change}; Idempotency-Key"),
            delete(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path((list, entry)): Path<(String, String)>, Query(q): Query<RevisionQuery>| async move {
                svc(s, &actor).shopping_recipe_remove(&list, &entry, q.expected_revision, key(&h)?.as_deref()).await.map(Json)
            }),
        ),
        (
            ep(WRITE, "Shopping lists: refresh a recipe on a list from the recipe", "POST", "/api/shopping/lists/{list}/recipes/{list_recipe}/refresh", "shopping_lists_refresh_recipe", "optional {expected_revision} (the list's); the entry's lines are read again from the recipe as it is now, at the same servings; {detail, skipped, change}; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path((list, entry)): Path<(String, String)>, body: axum::body::Bytes| async move {
                // the body is optional, even when a JSON content type is sent with none
                let b: RefreshRequest = if body.iter().all(u8::is_ascii_whitespace) {
                    RefreshRequest::default()
                } else {
                    serde_json::from_slice(&body).map_err(|e| crate::error::AppError::BadRequest(format!("the body is not a refresh request: {e}")))?
                };
                svc(s, &actor).shopping_recipe_refresh(&list, &entry, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        // ----- staples, settings, aisles
        (
            ep(READ, "Shopping lists: staples and suggestions", "GET", "/api/shopping/staples", "staples_list", "{skip_staples, staples: [{food_key, name, synonyms, running_low}], suggestions: [{food_key, name, recipes}]}"),
            get(|State(s): State<AppService>, actor: Actor_| async move { svc(s, &actor).shopping_staples().await.map(Json) }),
        ),
        (
            ep(WRITE, "Shopping lists: make or change a staple", "PUT", "/api/shopping/staples/{name}", "staples_update", "name = a food (URL-encoded); body {synonyms, running_low} (both optional); the staple; Idempotency-Key; the tool with action set"),
            put(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(name): Path<String>, body: Option<Json<StaplePut>>| async move {
                let b = body.map(|Json(b)| b).unwrap_or_default();
                svc(s, &actor).shopping_staple_put(&name, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: remove a staple", "DELETE", "/api/shopping/staples/{name}", "staples_update", "{deleted: food_key}; 404 when it is not a staple; a default staple does not come back; Idempotency-Key; the tool with action remove"),
            delete(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(name): Path<String>| async move { svc(s, &actor).shopping_staple_delete(&name, key(&h)?.as_deref()).await.map(Json) }),
        ),
        (
            ep(WRITE, "Shopping lists: dismiss a staple suggestion", "POST", "/api/shopping/staples/dismiss", "staples_update", "{name}; {dismissed: food_key}: not suggested again; Idempotency-Key; the tool with action dismiss"),
            post(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<StapleDismiss>| async move {
                svc(s, &actor).shopping_staple_dismiss(&b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: household settings (skip staples)", "PUT", "/api/shopping/settings", "staples_update", "{skip_staples: bool}; Idempotency-Key; the tool with action skip_staples"),
            put(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<SettingsPut>| async move {
                svc(s, &actor).shopping_settings_put(&b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(READ, "Shopping lists: stores and aisles", "GET", "/api/shopping/aisles", "aisles_list", "{stores: [{id, name}], aisles: [{id, store_id, name, position}]}; the first store and its aisles are made on first use"),
            get(|State(s): State<AppService>, actor: Actor_| async move { svc(s, &actor).shopping_aisles().await.map(Json::<Value>) }),
        ),
        (
            ep(WRITE, "Shopping lists: order, add, rename and remove aisles", "PUT", "/api/shopping/aisles", "aisles_update", "{store_id, aisles: [{id, name}]}: the store's aisles in their new order; no id: new; left out: removed, its lines go to Other; Other cannot be removed or renamed; answers as GET; Idempotency-Key; the tool with aisles (store_id may be left out while there is one store)"),
            put(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Json(b): Json<AislesPut>| async move {
                svc(s, &actor).shopping_aisles_put(&b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: rename a store", "PATCH", "/api/shopping/stores/{store}", "", "{name}; another store with that name is 400; answers as GET /api/shopping/aisles; Idempotency-Key"),
            patch(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(store): Path<String>, Json(b): Json<StorePatch>| async move {
                svc(s, &actor).shopping_store_rename(&store, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(WRITE, "Shopping lists: remove a store", "DELETE", "/api/shopping/stores/{store}", "", "the store and its aisles go; 400 while a list is sorted by it (a list without a store is sorted by the first) and for the last store; answers as GET /api/shopping/aisles; Idempotency-Key"),
            delete(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(store): Path<String>| async move { svc(s, &actor).shopping_store_delete(&store, key(&h)?.as_deref()).await.map(Json) }),
        ),
        (
            ep(READ, "Shopping lists: foods with a learned aisle", "GET", "/api/shopping/foods", "aisles_list", "{foods: [{food_key, name, aisle, source}]}: every food with a learned aisle (source user, rule or ai), by name; the tool answers them as `foods` with the aisles"),
            get(|State(s): State<AppService>, actor: Actor_| async move { svc(s, &actor).shopping_foods().await.map(Json) }),
        ),
        (
            ep(WRITE, "Shopping lists: set a food's aisle", "PUT", "/api/shopping/foods/{name}/aisle", "aisles_update", "name = a food (URL-encoded); {aisle: name}; {food_key, aisle, source: user}; the food's open lines move; Idempotency-Key; the tool with food and aisle"),
            put(|State(s): State<AppService>, actor: Actor_, h: HeaderMap, Path(name): Path<String>, Json(b): Json<FoodAislePut>| async move {
                svc(s, &actor).shopping_food_aisle_put(&name, &b, key(&h)?.as_deref()).await.map(Json)
            })
            .layer(small()),
        ),
    ]
}
