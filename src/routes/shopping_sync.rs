//! The routes of a list's destination (docs/SHOPPING_API.md, "Destinations"), as rows of the
//! route table. The destination, its secret and the mapping of lists are administration
//! (group `admin`); asking for a sync of one list is a change to the list (`shopping_write`).
//! The switch `[shopping] enabled` is checked by the service, after the gate. None of these is
//! an MCP tool: MCP reports the sync status in the list objects only.

use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State as AxState};
use axum::routing::{delete, get, post, put, MethodRouter};
use axum::body::Bytes;
use axum::Json;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;

use super::{caller_of, ep, Endpoint, State, SMALL_BODY_LIMIT};
use crate::access::{Group, Rule};
use crate::auth::Actor;
use crate::error::AppError;
use crate::service::live::Live;
use crate::service::shopping::destination::{DestinationTest, MapRequest};
use crate::service::AppService;

const ADMIN: Rule = Rule::Group(Group::Admin);
const WRITE: Rule = Rule::Group(Group::ShoppingWrite);

/// The longest a sync request waits for the dispatcher.
const MAX_WAIT_SECS: u64 = 20;
const DEFAULT_WAIT_SECS: u64 = 10;

type Actor_ = Option<Extension<Actor>>;

fn svc(s: AppService, actor: &Actor_) -> AppService {
    s.as_caller(caller_of(actor))
}

/// The secret is given by a variable (`SIMMER_SHOPPING_DESTINATION_SECRET` or `..._FILE`), so it
/// cannot be changed in Settings.
fn secret_fixed(live: &Live) -> bool {
    let names = ["SIMMER_SHOPPING_DESTINATION_SECRET", "SIMMER_SHOPPING_DESTINATION_SECRET_FILE"];
    match live.boot() {
        Some(b) => names.iter().any(|n| b.env.get(*n).is_some_and(|v| !v.trim().is_empty())),
        None => names.iter().any(|n| std::env::var(n).is_ok_and(|v| !v.trim().is_empty())),
    }
}

/// A JSON body that may be left out (or empty): the type's default then.
fn optional_body<T: DeserializeOwned + Default>(bytes: &[u8]) -> Result<T, AppError> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(bytes).map_err(|e| AppError::BadRequest(format!("the body is not valid JSON for this request: {e}")))
}

#[derive(Debug, Default, Deserialize)]
struct WaitQuery {
    #[serde(default)]
    wait: Option<u64>,
}

/// The rows of the route table for destinations.
pub(super) fn routes() -> Vec<(Endpoint, MethodRouter<Live>)> {
    let small = || DefaultBodyLimit::max(SMALL_BODY_LIMIT);
    vec![
        (
            ep(
                ADMIN,
                "Shopping lists: the destination and the sync status of each mapped list",
                "GET",
                "/api/shopping/destination",
                "",
                "access group admin; {type, title, configured, problem, capabilities, direction, secret: {set, fixed}, status, types, lists: [{list_id, name, remote_list, remote_name, status, last_push_at, last_pull_at, last_error, retry_at}]}; never the secret; docs/SHOPPING_API.md",
            ),
            get(|AxState(live): AxState<Live>, actor: Actor_| async move {
                let fixed = secret_fixed(&live);
                svc(live.current(), &actor).shopping_destination_status(fixed).await.map(Json)
            }),
        ),
        (
            ep(
                ADMIN,
                "Shopping lists: test the destination",
                "POST",
                "/api/shopping/destination/test",
                "",
                "access group admin; body: any of {type, url, user, secret, tls_ca} to test before saving (the saved secret is used only for the saved type, address and user); {ok, product, version, found, capabilities} or {ok: false, error, kind}",
            ),
            post(|State(s): State<AppService>, actor: Actor_, body: Bytes| async move {
                let req: DestinationTest = optional_body(&body)?;
                svc(s, &actor).shopping_destination_test(&req).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(
                ADMIN,
                "Shopping lists: the destination's lists",
                "GET",
                "/api/shopping/destination/lists",
                "",
                "access group admin; {lists: [{id, name, writable, mapped_to}], capabilities}; empty for a webhook (it is switched on per list instead)",
            ),
            get(|State(s): State<AppService>, actor: Actor_| async move { svc(s, &actor).shopping_destination_lists().await.map(Json::<Value>) }),
        ),
        (
            ep(
                ADMIN,
                "Shopping lists: keep a list in step with a list in the destination",
                "PUT",
                "/api/shopping/lists/{list}/destination",
                "",
                "access group admin; {remote_list} or {create: true, name}: map the list (a webhook: switch it on; the body may be {}); answers the list's destination object; 409 when either side is mapped already",
            ),
            put(|State(s): State<AppService>, actor: Actor_, Path(list): Path<String>, body: Bytes| async move {
                let req: MapRequest = optional_body(&body)?;
                svc(s, &actor).shopping_destination_map(&list, &req).await.map(Json)
            })
            .layer(small()),
        ),
        (
            ep(
                ADMIN,
                "Shopping lists: stop keeping a list in step with the destination",
                "DELETE",
                "/api/shopping/lists/{list}/destination",
                "",
                "access group admin; the links are dropped, the items there stay; {unmapped, list_id, links_dropped}",
            ),
            delete(|State(s): State<AppService>, actor: Actor_, Path(list): Path<String>| async move { svc(s, &actor).shopping_destination_unmap(&list).await.map(Json) }),
        ),
        (
            ep(
                WRITE,
                "Shopping lists: sync a list with its destination now",
                "POST",
                "/api/shopping/lists/{list}/sync",
                "",
                "?wait=N seconds (0 to 20, default 10): asks the server's dispatcher to push and pull the list now, without waiting for a retry, and waits up to N seconds for it; {done, destination}; 400 when the list has no destination",
            ),
            post(|State(s): State<AppService>, actor: Actor_, Path(list): Path<String>, Query(q): Query<WaitQuery>| async move {
                let wait = Duration::from_secs(q.wait.unwrap_or(DEFAULT_WAIT_SECS).min(MAX_WAIT_SECS));
                svc(s, &actor).shopping_list_sync(&list, wait).await.map(Json)
            })
            .layer(small()),
        ),
    ]
}
