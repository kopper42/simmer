//! The Home Assistant destination (`src/shopping_sync/home_assistant.rs`) against a mock Home
//! Assistant that the test starts in-process: an axum server with the REST endpoints and the
//! `todo.*` actions the module uses, and the WebSocket with `auth` and `todo/item/subscribe`.
//!
//! The mock behaves as Home Assistant's documentation says (checked 2026-12-12): `get_items`
//! answers only open items unless asked for both statuses, needs `?return_response` (400
//! otherwise), `add_item` answers no uid, an action an entity does not support (a description
//! on a list without bit 64) is a 400, an unknown item is a 400 with a message. The test edits
//! items "in the Home Assistant app" with [`Mock::edit`] and friends, makes requests fail, and
//! counts calls.
//!
//! Covered: `test()` and `lists()`; push and pull called directly (identical titles, an item
//! there before never taken for a new one, an entity without descriptions, Gone); the whole path
//! through the dispatcher as `tests/shopping_sync.rs` drives it with the fake (map, add, tick /
//! rename / delete / new item there, clearing the cart); a 401; the watch causing an early pull;
//! the watch connecting again after the socket dropped and catching up. The token never
//! appears in an error, a stored `last_error` or what a test prints.
//!
//! The database tests need TEST_DATABASE_URL (they skip without it) and hold `DB_LOCK`.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use common::{Fx, DB_LOCK};
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::shopping::destination::MapRequest;
use simmer::service::shopping::{CheckRequest, ItemUpdate, ItemsAdd};
use simmer::service::AppService;
use simmer::shopping_sync::dispatcher::{Clock, Dispatcher, StepOptions, StepReport};
use simmer::shopping_sync::{self as sync, Batch, Create, Delete, Destination, DestinationSettings, ErrorKind, ItemOut, ItemResult, Pulled, Update};

const TOKEN: &str = "ha-Long-Lived-token-never-shown-0123456789";
const GROCERIES: &str = "todo.groceries";
/// A list like the Shopping list integration's: no description.
const PLAIN: &str = "todo.shopping_list";
const READ_ONLY: &str = "todo.calendar_feed";

// ----- the mock Home Assistant -----------------------------------------------------------------

#[derive(Debug, Clone)]
struct MItem {
    uid: String,
    summary: String,
    completed: bool,
    description: Option<String>,
}

#[derive(Debug)]
struct Entity {
    id: String,
    name: String,
    features: u64,
    items: Vec<MItem>,
}

#[derive(Default)]
struct MockState {
    entities: Vec<Entity>,
    next_uid: u64,
    calls: HashMap<String, usize>,
    /// Every request answers this status (and message), until cleared.
    fail_all: Option<(u16, String)>,
    /// The next N calls of this action fail with this status and message.
    fail_action: Option<(String, usize, u16, String)>,
    /// The WebSocket connections: each gets the entity ids that changed.
    sockets: Vec<tokio::sync::mpsc::UnboundedSender<String>>,
    connections: usize,
    subscriptions: usize,
}

#[derive(Clone)]
struct Mock {
    st: Arc<Mutex<MockState>>,
    /// Bumped to close every open WebSocket.
    drop_tx: Arc<tokio::sync::watch::Sender<u64>>,
    url: String,
}

fn item_json(i: &MItem) -> Value {
    let mut v = json!({"uid": i.uid, "summary": i.summary, "status": if i.completed { "completed" } else { "needs_action" }});
    if let Some(d) = &i.description {
        v["description"] = json!(d);
    }
    v
}

fn message(status: u16, m: &str) -> Response {
    (StatusCode::from_u16(status).unwrap(), Json(json!({"message": m}))).into_response()
}

impl Mock {
    async fn start() -> Mock {
        let st = MockState {
            entities: vec![
                Entity { id: GROCERIES.into(), name: "Groceries".into(), features: 1 | 2 | 4 | 8 | 16 | 32 | 64, items: vec![] },
                Entity { id: PLAIN.into(), name: "Shopping list".into(), features: 1 | 2 | 4 | 8, items: vec![] },
                Entity { id: READ_ONLY.into(), name: "Calendar feed".into(), features: 0, items: vec![] },
            ],
            ..Default::default()
        };
        let (drop_tx, _) = tokio::sync::watch::channel(0u64);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mock = Mock { st: Arc::new(Mutex::new(st)), drop_tx: Arc::new(drop_tx), url };
        let app = Router::new()
            .route("/api/", get(api_root))
            .route("/api/config", get(api_config))
            .route("/api/states", get(api_states))
            .route("/api/states/{entity}", get(api_state))
            .route("/api/services/todo/{service}", post(api_service))
            .route("/api/websocket", get(api_websocket))
            .with_state(mock.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        mock
    }

    fn count(&self, what: &str) -> usize {
        self.st.lock().unwrap().calls.get(what).copied().unwrap_or(0)
    }

    fn items(&self, entity: &str) -> Vec<MItem> {
        self.st.lock().unwrap().entities.iter().find(|e| e.id == entity).map(|e| e.items.clone()).unwrap_or_default()
    }

    fn there(&self, entity: &str, needle: &str) -> Option<MItem> {
        self.items(entity).into_iter().find(|i| i.summary.to_lowercase().contains(needle))
    }

    fn notify(st: &mut MockState, entity: &str) {
        st.sockets.retain(|s| s.send(entity.to_string()).is_ok());
    }

    fn with_items<T>(&self, entity: &str, f: impl FnOnce(&mut Vec<MItem>, &mut u64) -> T) -> T {
        let mut st = self.st.lock().unwrap();
        let mut next = st.next_uid;
        let e = st.entities.iter_mut().find(|e| e.id == entity).expect("the entity");
        let out = f(&mut e.items, &mut next);
        st.next_uid = next;
        Self::notify(&mut st, entity);
        out
    }

    /// A person adds an item in the Home Assistant app. Its uid.
    fn add(&self, entity: &str, summary: &str) -> String {
        self.with_items(entity, |items, next| {
            *next += 1;
            let uid = format!("uid-{next}");
            items.push(MItem { uid: uid.clone(), summary: summary.into(), completed: false, description: None });
            uid
        })
    }

    /// A person changes an item in the app.
    fn edit(&self, entity: &str, uid: &str, summary: Option<&str>, completed: Option<bool>) {
        self.with_items(entity, |items, _| {
            let it = items.iter_mut().find(|i| i.uid == uid).expect("the item");
            if let Some(s) = summary {
                it.summary = s.into();
            }
            if let Some(c) = completed {
                it.completed = c;
            }
        })
    }

    fn delete(&self, entity: &str, uid: &str) {
        self.with_items(entity, |items, _| items.retain(|i| i.uid != uid))
    }

    fn fail_all(&self, f: Option<(u16, &str)>) {
        self.st.lock().unwrap().fail_all = f.map(|(s, m)| (s, m.to_string()));
    }

    fn fail_action(&self, action: &str, times: usize, status: u16, msg: &str) {
        self.st.lock().unwrap().fail_action = Some((action.into(), times, status, msg.into()));
    }

    /// Close every open WebSocket, as a restart of Home Assistant would.
    fn drop_sockets(&self) {
        self.drop_tx.send_modify(|g| *g += 1);
    }

    fn connections(&self) -> usize {
        self.st.lock().unwrap().connections
    }

    fn subscriptions(&self) -> usize {
        self.st.lock().unwrap().subscriptions
    }

    /// Count the call, check the token, and answer a failure the test asked for.
    fn gate(&self, what: &str, headers: &HeaderMap) -> Option<Response> {
        let mut st = self.st.lock().unwrap();
        *st.calls.entry(what.to_string()).or_default() += 1;
        if let Some((s, m)) = &st.fail_all {
            return Some(message(*s, m));
        }
        let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
        if auth != format!("Bearer {TOKEN}") {
            return Some((StatusCode::UNAUTHORIZED, "401: Unauthorized").into_response());
        }
        None
    }

    fn state_json(e: &Entity) -> Value {
        let open = e.items.iter().filter(|i| !i.completed).count();
        json!({"entity_id": e.id, "state": open.to_string(), "attributes": {"friendly_name": e.name, "supported_features": e.features}})
    }
}

async fn api_root(State(m): State<Mock>, h: HeaderMap) -> Response {
    m.gate("GET /api/", &h).unwrap_or_else(|| Json(json!({"message": "API running."})).into_response())
}

async fn api_config(State(m): State<Mock>, h: HeaderMap) -> Response {
    m.gate("GET /api/config", &h).unwrap_or_else(|| Json(json!({"version": "2026.12.0", "location_name": "Test home", "components": ["todo"]})).into_response())
}

async fn api_states(State(m): State<Mock>, h: HeaderMap) -> Response {
    if let Some(r) = m.gate("GET /api/states", &h) {
        return r;
    }
    let st = m.st.lock().unwrap();
    let mut v: Vec<Value> = st.entities.iter().map(Mock::state_json).collect();
    v.push(json!({"entity_id": "light.kitchen", "state": "on", "attributes": {"friendly_name": "Kitchen", "supported_features": 0}}));
    Json(v).into_response()
}

async fn api_state(State(m): State<Mock>, h: HeaderMap, Path(entity): Path<String>) -> Response {
    if let Some(r) = m.gate("GET /api/states/x", &h) {
        return r;
    }
    let st = m.st.lock().unwrap();
    match st.entities.iter().find(|e| e.id == entity) {
        Some(e) => Json(Mock::state_json(e)).into_response(),
        None => message(404, "Entity not found."),
    }
}

async fn api_service(State(m): State<Mock>, h: HeaderMap, Path(service): Path<String>, RawQuery(q): RawQuery, Json(body): Json<Value>) -> Response {
    if let Some(r) = m.gate(&service, &h) {
        return r;
    }
    let mut st = m.st.lock().unwrap();
    if let Some((a, n, s, msg)) = st.fail_action.clone() {
        if a == service && n > 0 {
            st.fail_action = Some((a, n - 1, s, msg.clone()));
            return message(s, &msg);
        }
    }
    let wants_response = q.as_deref().is_some_and(|q| q.split('&').any(|p| p == "return_response"));
    if (service == "get_items") != wants_response {
        return (StatusCode::BAD_REQUEST, "400: Bad Request").into_response();
    }
    let entity = body["entity_id"].as_str().unwrap_or("").to_string();
    let mut next = st.next_uid;
    let Some(e) = st.entities.iter_mut().find(|e| e.id == entity) else {
        return message(400, &format!("Referenced entities {entity} are missing or not currently available"));
    };
    let has = |bit: u64| e.features & bit == bit;
    let unsupported = |f: &str| message(400, &format!("Entity {entity} does not support setting field: {f}"));
    let find = |items: &[MItem], key: &str| items.iter().position(|i| i.uid == key).or_else(|| items.iter().position(|i| i.summary == key));
    match service.as_str() {
        "get_items" => {
            let wanted: Vec<String> = match &body["status"] {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect(),
                _ => vec!["needs_action".into()],
            };
            let items: Vec<Value> = e.items.iter().filter(|i| wanted.iter().any(|w| (w == "completed") == i.completed)).map(item_json).collect();
            return Json(json!({"changed_states": [], "service_response": {entity.clone(): {"items": items}}})).into_response();
        }
        "add_item" => {
            if !has(1) {
                return unsupported("item");
            }
            if body.get("description").is_some() && !has(64) {
                return unsupported("description");
            }
            next += 1;
            e.items.push(MItem {
                uid: format!("uid-{next}"),
                summary: body["item"].as_str().unwrap_or("").into(),
                completed: false,
                description: body["description"].as_str().map(str::to_string),
            });
        }
        "update_item" => {
            if body.get("description").is_some() && !has(64) {
                return unsupported("description");
            }
            let key = body["item"].as_str().unwrap_or("");
            let Some(p) = find(&e.items, key) else { return message(400, &format!("Unable to find To-do item: {key}")) };
            let it = &mut e.items[p];
            if let Some(s) = body["rename"].as_str() {
                it.summary = s.into();
            }
            if let Some(s) = body["status"].as_str() {
                it.completed = s == "completed";
            }
            if let Some(d) = body["description"].as_str() {
                it.description = Some(d.to_string()).filter(|d| !d.is_empty());
            }
        }
        "remove_item" => {
            let keys: Vec<String> = match &body["item"] {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect(),
                _ => vec![],
            };
            for k in keys {
                let Some(p) = find(&e.items, &k) else { return message(400, &format!("Unable to find To-do item: {k}")) };
                e.items.remove(p);
            }
        }
        _ => return message(400, &format!("Action todo.{service} not found")),
    }
    st.next_uid = next;
    Mock::notify(&mut st, &entity);
    Json(json!([])).into_response()
}

async fn api_websocket(State(m): State<Mock>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| websocket(m, socket))
}

async fn send(ws: &mut WebSocket, v: Value) -> bool {
    ws.send(Message::Text(v.to_string().into())).await.is_ok()
}

async fn websocket(m: Mock, mut ws: WebSocket) {
    let mut dropped = m.drop_tx.subscribe();
    if !send(&mut ws, json!({"type": "auth_required", "ha_version": "2026.12.0"})).await {
        return;
    }
    let Some(Ok(Message::Text(t))) = ws.recv().await else { return };
    let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
    if v["type"] != "auth" || v["access_token"] != TOKEN {
        send(&mut ws, json!({"type": "auth_invalid", "message": "Invalid access token or password"})).await;
        return;
    }
    send(&mut ws, json!({"type": "auth_ok", "ha_version": "2026.12.0"})).await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    {
        let mut st = m.st.lock().unwrap();
        st.connections += 1;
        st.sockets.push(tx);
    }
    let mut subs: Vec<(u64, String)> = vec![];
    let items_of = |entity: &str| -> Vec<Value> { m.items(entity).iter().map(item_json).collect() };
    loop {
        tokio::select! {
            _ = dropped.changed() => return,
            changed = rx.recv() => {
                let Some(entity) = changed else { return };
                for (id, e) in subs.iter().filter(|(_, e)| *e == entity) {
                    if !send(&mut ws, json!({"id": id, "type": "event", "event": {"items": items_of(e)}})).await {
                        return;
                    }
                }
            }
            msg = ws.recv() => {
                let Some(Ok(Message::Text(t))) = msg else { return };
                let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                let id = v["id"].as_u64().unwrap_or(0);
                match v["type"].as_str() {
                    Some("ping") => { send(&mut ws, json!({"id": id, "type": "pong"})).await; }
                    Some("todo/item/subscribe") => {
                        let entity = v["entity_id"].as_str().unwrap_or("").to_string();
                        if m.items(&entity).is_empty() && !m.st.lock().unwrap().entities.iter().any(|e| e.id == entity) {
                            send(&mut ws, json!({"id": id, "type": "result", "success": false, "error": {"code": "invalid_entity_id", "message": format!("To-do list entity not found: {entity}")}})).await;
                            continue;
                        }
                        m.st.lock().unwrap().subscriptions += 1;
                        send(&mut ws, json!({"id": id, "type": "result", "success": true, "result": null})).await;
                        send(&mut ws, json!({"id": id, "type": "event", "event": {"items": items_of(&entity)}})).await;
                        subs.push((id, entity));
                    }
                    _ => { send(&mut ws, json!({"id": id, "type": "result", "success": false, "error": {"code": "unknown_command", "message": "Unknown command."}})).await; }
                }
            }
        }
    }
}

// ----- helpers ---------------------------------------------------------------------------------

fn settings(url: &str, token: &str) -> DestinationSettings {
    DestinationSettings { kind: "home_assistant".into(), url: url.into(), secret: Some(token.into()), ..Default::default() }
}

fn dest(url: &str, token: &str) -> Arc<dyn Destination> {
    sync::build(&settings(url, token)).unwrap().unwrap()
}

fn out(title: &str, description: Option<&str>) -> ItemOut {
    ItemOut { title: title.into(), checked: false, description: description.map(str::to_string), category: None }
}

fn create(title: &str, description: Option<&str>) -> Create {
    Create { item_id: uuid::Uuid::new_v4(), item: out(title, description) }
}

fn no_token(s: &str) {
    assert!(!s.contains(TOKEN), "the token must never be shown: {s}");
}

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("waited 5 seconds for {what}");
}

// ----- the module on its own (no database) -----------------------------------------------------

#[tokio::test]
async fn test_and_lists_report_what_is_there() {
    let m = Mock::start().await;
    let d = dest(&format!("{}/", m.url), TOKEN);
    let caps = d.capabilities();
    assert!(caps.two_way && caps.lists && !caps.create_lists && !caps.categories && caps.description && caps.push_changes && !caps.whole_list, "{caps:?}");
    let rep = d.test().await.unwrap();
    assert_eq!((rep.product.as_str(), rep.version.as_deref()), ("Home Assistant", Some("2026.12.0")));
    let found = rep.found.join(" ");
    assert!(found.contains("3 to-do lists") && found.contains("Groceries") && found.contains("1 of them cannot be written"), "{found}");
    let lists = d.lists().await.unwrap();
    let got: Vec<(&str, &str, bool)> = lists.iter().map(|l| (l.id.as_str(), l.name.as_str(), l.writable)).collect();
    assert_eq!(got, vec![(READ_ONLY, "Calendar feed", false), (GROCERIES, "Groceries", true), (PLAIN, "Shopping list", true)]);
    assert_eq!(d.create_list("Weekly").await.unwrap_err().kind, ErrorKind::Unsupported);
    // "/api" at the end of the address is taken off
    assert!(dest(&format!("{}/api", m.url), TOKEN).test().await.is_ok());
}

#[tokio::test]
async fn a_wrong_token_or_an_unreachable_server_is_said_plainly_without_the_token() {
    let m = Mock::start().await;
    let wrong = "wrong-token-also-secret-987";
    let e = dest(&m.url, wrong).test().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Refused, "{e:?}");
    assert!(e.message.contains("401"), "{e}");
    assert!(!e.message.contains(wrong));
    // no token at all
    let mut s = settings(&m.url, TOKEN);
    s.secret = None;
    let e = sync::build(&s).unwrap().unwrap().lists().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Settings, "{e:?}");
    // nothing listening
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let e = dest(&dead, TOKEN).test().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unreachable, "{e:?}");
    no_token(&e.message);
    // an action that fails, with a message that (badly) repeats the token
    m.fail_action("get_items", 1, 500, &format!("Error talking to the list with {TOKEN}"));
    let e = dest(&m.url, TOKEN).pull(GROCERIES, None).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Remote, "{e:?}");
    assert!(e.message.contains("Error talking to the list"), "Home Assistant's message is kept: {e}");
    no_token(&e.message);
    println!("{e}");
}

#[tokio::test]
async fn push_and_pull_by_uid_with_identical_titles() {
    let m = Mock::start().await;
    let d = dest(&m.url, TOKEN);
    let before = m.add(GROCERIES, "milk");
    let batch = Batch { creates: vec![create("milk", Some("For: Pancakes")), create("milk", None), create("2 lemons", None)], ..Default::default() };
    let o = d.push(GROCERIES, &batch).await.unwrap();
    let ids: Vec<String> = o
        .creates
        .iter()
        .map(|r| match r {
            ItemResult::Done { remote_id, etag: None } => remote_id.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(ids[0] != ids[1] && !ids.contains(&before), "each identical title has its own uid, never the one there before: {ids:?}");
    let items = m.items(GROCERIES);
    assert_eq!(items.len(), 4);
    assert_eq!(items.iter().find(|i| i.uid == ids[0]).unwrap().description.as_deref(), Some("For: Pancakes"));

    // pull: everything, open and completed, by uid
    m.edit(GROCERIES, &ids[2], None, Some(true));
    let Pulled::Everything { items, cursor: None } = d.pull(GROCERIES, None).await.unwrap() else { panic!() };
    assert_eq!(items.len(), 4, "completed items are read too");
    let lemons = items.iter().find(|i| i.id == ids[2]).unwrap();
    assert!(lemons.checked && lemons.title == "2 lemons" && lemons.etag.is_none());
    assert_eq!(items.iter().find(|i| i.id == ids[0]).unwrap().description.as_deref(), Some("For: Pancakes"));

    // update and delete by uid; an item that is not there is Gone
    let up = |rid: &str, title: &str, checked: bool, desc: Option<&str>| Update { item_id: uuid::Uuid::new_v4(), remote_id: rid.into(), etag: None, item: ItemOut { checked, ..out(title, desc) } };
    let batch = Batch {
        updates: vec![up(&ids[0], "2 l milk", true, None), up("uid-404", "ghost", false, None)],
        deletes: vec![Delete { item_id: None, remote_id: ids[1].clone(), etag: None }, Delete { item_id: None, remote_id: "uid-405".into(), etag: None }],
        ..Default::default()
    };
    let o = d.push(GROCERIES, &batch).await.unwrap();
    assert_eq!(o.updates, vec![ItemResult::Done { remote_id: ids[0].clone(), etag: None }, ItemResult::Gone]);
    assert_eq!(o.deletes, vec![ItemResult::Done { remote_id: ids[1].clone(), etag: None }, ItemResult::Gone]);
    let milk = m.items(GROCERIES).into_iter().find(|i| i.uid == ids[0]).unwrap();
    assert!(milk.completed && milk.summary == "2 l milk" && milk.description.is_none(), "the description Simmer no longer sends is cleared: {milk:?}");
    assert!(m.items(GROCERIES).iter().all(|i| i.uid != ids[1]));
}

#[tokio::test]
async fn an_entity_without_descriptions_gets_none_and_a_read_only_one_fails_per_item() {
    let m = Mock::start().await;
    let d = dest(&m.url, TOKEN);
    let o = d.push(PLAIN, &Batch { creates: vec![create("bread", Some("For: Toast"))], ..Default::default() }).await.unwrap();
    let ItemResult::Done { remote_id, .. } = &o.creates[0] else { panic!("{o:?}") };
    let it = m.items(PLAIN).into_iter().find(|i| &i.uid == remote_id).unwrap();
    assert_eq!((it.summary.as_str(), it.description.as_deref()), ("bread", None));
    let u = Update { item_id: uuid::Uuid::new_v4(), remote_id: remote_id.clone(), etag: None, item: ItemOut { checked: true, ..out("bread", Some("For: Toast")) } };
    let o = d.push(PLAIN, &Batch { updates: vec![u], ..Default::default() }).await.unwrap();
    assert!(matches!(o.updates[0], ItemResult::Done { .. }), "{o:?}");
    assert_eq!(m.count("add_item") + m.count("update_item"), 2, "no request was refused for its description");

    let o = d.push(READ_ONLY, &Batch { creates: vec![create("x", None)], ..Default::default() }).await.unwrap();
    assert!(matches!(&o.creates[0], ItemResult::Failed(m) if m.contains("does not let items be added")), "{o:?}");
    // a list that is not there (any more)
    let e = d.push("todo.gone", &Batch { creates: vec![create("x", None)], ..Default::default() }).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Refused, "{e:?}");
    // one item's action fails: only that item
    m.fail_action("add_item", 1, 500, "Failed to save the item");
    let o = d.push(GROCERIES, &Batch { creates: vec![create("a", None), create("b", None)], ..Default::default() }).await.unwrap();
    assert!(matches!(&o.creates[0], ItemResult::Failed(m) if m.contains("Failed to save")), "{o:?}");
    assert!(matches!(&o.creates[1], ItemResult::Done { .. }), "{o:?}");
}

// ----- through the dispatcher (database) -------------------------------------------------------

async fn wipe(pool: &Pool) {
    let names = [
        "outbox",
        "outbox_cursor",
        "list_write",
        "item_history",
        "sync_link",
        "list_destination",
        "item_source",
        "item",
        "list_recipe",
        "list",
        "aisle",
        "store",
        "staple",
        "food_aisle",
        "food_conversion",
        "density_confirmed",
        "setting",
    ];
    let tables: Vec<String> = names.iter().map(|n| t(pool, n)).collect();
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.shopping_{name}"), &format!("user_state_shopping_{name}")).to_string()
}

struct Rig {
    _fx: Fx,
    svc: AppService,
    d: Dispatcher,
    clock: Clock,
    m: Mock,
}

impl Rig {
    async fn new(token: &str) -> Option<(Rig, tokio::sync::MutexGuard<'static, ()>)> {
        let guard = DB_LOCK.lock().await;
        let m = Mock::start().await;
        let s = settings(&m.url, token);
        let fx = Fx::with::<&str>(&[], |c: &mut Config| {
            c.shopping.enabled = true;
            c.shopping_destination = s;
        })
        .await?;
        wipe(&fx.svc.pool).await;
        let svc = fx.service_with(fx.cfg.clone());
        let s2 = svc.clone();
        let clock = Clock::fixed(Utc::now());
        let d = Dispatcher::new(Arc::new(move || s2.clone())).with_clock(clock.clone());
        Some((Rig { _fx: fx, svc, d, clock, m }, guard))
    }

    async fn step(&self) -> StepReport {
        self.d.step().await.expect("a step")
    }

    async fn pull(&self) -> StepReport {
        self.d.step_with(StepOptions { pull_all: true, ignore_retry: false }).await.expect("a step")
    }

    async fn map(&self, entity: &str) -> Value {
        self.svc.shopping_destination_map("default", &MapRequest { remote_list: Some(entity.into()), ..Default::default() }).await.expect("map")
    }

    async fn add(&self, text: &str) {
        self.svc.shopping_items_add("default", &ItemsAdd { text: Some(text.into()), lines: None }, None).await.expect("add");
    }

    async fn line(&self, needle: &str) -> Option<Value> {
        let v = serde_json::to_value(self.svc.shopping_list_detail("default").await.unwrap()).unwrap();
        v["items"].as_array().unwrap().iter().find(|i| i["food_key"].as_str().unwrap().contains(needle)).cloned()
    }

    async fn tick(&self, name: &str) {
        let req = CheckRequest { items: None, names: Some(vec![name.into()]), checked: Some(true) };
        self.svc.shopping_check("default", &req, None).await.expect("tick");
    }

    async fn summary(&self) -> Value {
        let v = serde_json::to_value(self.svc.shopping_list_detail("default").await.unwrap()).unwrap();
        v["list"]["destination"].clone()
    }
}

macro_rules! rig {
    ($token:expr) => {
        match Rig::new($token).await {
            Some(r) => r,
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

#[tokio::test]
async fn a_list_kept_in_step_with_a_to_do_list_both_ways() {
    let (r, _g) = rig!(TOKEN);
    let m = &r.m;
    let there_before = m.add(GROCERIES, "coffee");
    r.add("2 lemons\nmilk\n3 eggs\nbutter").await;
    let obj = r.map(GROCERIES).await;
    assert_eq!((obj["type"].as_str(), obj["remote_name"].as_str()), (Some("home_assistant"), Some("Groceries")), "{obj}");
    let rep = r.step().await;
    assert_eq!(rep.pushed.len(), 1, "{rep:?}");
    assert!(rep.failed.is_empty(), "{rep:?}");
    assert_eq!(m.items(GROCERIES).len(), 5);
    assert!(r.line("coffee").await.is_some(), "the item there before is taken as a hand-added line");
    // the adoption's own outbox row is read by the next step
    r.step().await;
    assert_eq!(r.summary().await["status"], "ok");
    // nothing changed: nothing written
    let writes = || m.count("add_item") + m.count("update_item") + m.count("remove_item");
    let w = writes();
    r.pull().await;
    r.step().await;
    assert_eq!(writes(), w, "Simmer's own items do not come back as edits");

    // ticked in the app
    let milk = m.there(GROCERIES, "milk").unwrap();
    m.edit(GROCERIES, &milk.uid, None, Some(true));
    r.pull().await;
    let l = r.line("milk").await.unwrap();
    assert_eq!((l["checked"].as_bool(), l["checked_by"].as_str()), (Some(true), Some("sync:home_assistant")), "{l}");
    // renamed in the app: the same food, a new amount
    let lemons = m.there(GROCERIES, "lemon").unwrap();
    m.edit(GROCERIES, &lemons.uid, Some("4 lemons"), None);
    r.pull().await;
    assert_eq!(r.line("lemon").await.unwrap()["override_text"], "4 lemons");
    // deleted in the app: removed here, and not made again
    let eggs = m.there(GROCERIES, "egg").unwrap();
    m.delete(GROCERIES, &eggs.uid);
    r.pull().await;
    assert!(r.line("egg").await.is_none());
    r.step().await;
    assert!(m.there(GROCERIES, "egg").is_none());
    // a new item in the app
    m.add(GROCERIES, "2 limes");
    r.pull().await;
    assert_eq!(r.line("lime").await.expect("a new line")["added_by"], "sync:home_assistant");
    r.step().await;
    assert_eq!(m.items(GROCERIES).iter().filter(|i| i.summary.contains("lime")).count(), 1, "not sent back as a new item");
    assert!(writes() == w, "none of these was written back: {} writes", writes() - w);

    // ticked in Simmer, then the cart cleared: Simmer's item goes, the one there before stays
    r.tick("butter").await;
    r.step().await;
    assert!(m.there(GROCERIES, "butter").unwrap().completed);
    r.tick("coffee").await;
    r.step().await;
    r.svc.shopping_clear_checked("default", None).await.unwrap();
    r.step().await;
    assert!(m.there(GROCERIES, "butter").is_none() && m.there(GROCERIES, "milk").is_none(), "{:?}", m.items(GROCERIES));
    assert!(m.items(GROCERIES).iter().any(|i| i.uid == there_before), "an item Simmer did not make is never deleted");
}

#[tokio::test]
async fn identical_lines_and_a_list_without_descriptions_through_the_dispatcher() {
    let (r, _g) = rig!(TOKEN);
    let m = &r.m;
    r.map(PLAIN).await;
    // Simmer's milk, with a note (so it has a description to send), and a milk there already
    let v = r.svc.shopping_items_add("default", &ItemsAdd { text: Some("milk".into()), lines: None }, None).await.unwrap();
    let id = v["added"][0]["id"].as_str().unwrap().to_string();
    r.svc.shopping_item_update(&id, &ItemUpdate { note: Some("whole".into()), ..Default::default() }, None).await.unwrap();
    m.add(PLAIN, "milk");
    let rep = r.step().await;
    assert!(rep.failed.is_empty(), "{rep:?}");
    let milks: Vec<MItem> = m.items(PLAIN).into_iter().filter(|i| i.summary == "milk").collect();
    assert_eq!(milks.len(), 2, "{milks:?}");
    let links = testing::strings(&r.svc.pool, &format!("SELECT remote_id FROM {}", t(&r.svc.pool, "sync_link")), &[]).await;
    assert_eq!(links.len(), 2, "Simmer's milk and the adopted milk each have their own uid: {links:?}");
    assert!(links[0] != links[1]);
    assert!(m.items(PLAIN).iter().all(|i| i.description.is_none()), "{:?}", m.items(PLAIN));
    let notes = testing::strings(&r.svc.pool, &format!("SELECT coalesce(pushed_note, '') FROM {}", t(&r.svc.pool, "sync_link")), &[]).await;
    assert!(notes.iter().any(|n| n.contains("whole")), "the link keeps the description Simmer wanted: {notes:?}");
    let w = m.count("add_item") + m.count("update_item");
    r.later_pull().await;
    r.later_pull().await;
    assert_eq!(m.count("add_item") + m.count("update_item"), w, "a description that cannot go there is not sent again and again");
}

impl Rig {
    async fn later_pull(&self) {
        self.clock.advance(chrono::Duration::seconds(120));
        self.step().await;
        self.pull().await;
    }
}

#[tokio::test]
async fn a_refused_token_is_said_by_the_test_and_the_mapping_without_the_token() {
    let wrong = "wrong-Token-stored-nowhere-55";
    let (r, _g) = rig!(wrong);
    let e = r.svc.shopping_destination_map("default", &MapRequest { remote_list: Some(GROCERIES.into()), ..Default::default() }).await.unwrap_err();
    let shown = format!("{e} {e:?}");
    assert!(shown.contains("401") && !shown.contains(wrong), "{shown}");
    let test = r.svc.shopping_destination_test(&Default::default()).await.unwrap();
    assert_eq!((test["ok"].as_bool(), test["kind"].as_str()), (Some(false), Some("refused")), "{test}");
    assert!(!test.to_string().contains(wrong), "{test}");
}

#[tokio::test]
async fn a_failing_home_assistant_backs_off_and_the_error_never_holds_the_token() {
    let (r, _g) = rig!(TOKEN);
    r.add("milk").await;
    r.map(GROCERIES).await;
    r.m.fail_all(Some((401, &format!("401: Unauthorized ({TOKEN})"))));
    let rep = r.step().await;
    assert_eq!(rep.failed.len(), 1, "{rep:?}");
    let s = r.summary().await;
    let err = s["last_error"].as_str().unwrap().to_string();
    assert!(err.contains("refused"), "{err}");
    no_token(&err);
    let stored = testing::strings(&r.svc.pool, &format!("SELECT coalesce(last_error, '') FROM {}", t(&r.svc.pool, "list_destination")), &[]).await;
    stored.iter().for_each(|e| no_token(e));
    // a 500 whose body repeats the token
    r.m.fail_all(Some((500, &format!("Internal error near {TOKEN}"))));
    r.clock.advance(chrono::Duration::seconds(10));
    let rep = r.step().await;
    assert_eq!(rep.failed.len(), 1, "{rep:?}");
    let err = r.summary().await["last_error"].as_str().unwrap().to_string();
    assert!(err.contains("Internal error near"), "{err}");
    no_token(&err);
    println!("{err}");
    // back: the next attempt works
    r.m.fail_all(None);
    r.clock.advance(chrono::Duration::seconds(60));
    let rep = r.step().await;
    assert_eq!(rep.pushed.len(), 1, "{rep:?}");
    assert!(r.m.there(GROCERIES, "milk").is_some());
    assert_eq!(r.summary().await["status"], "ok");
}

#[tokio::test]
async fn the_watch_pulls_at_once_and_catches_up_after_the_socket_dropped() {
    let (r, _g) = rig!(TOKEN);
    let m = &r.m;
    r.add("milk\nbread").await;
    r.map(GROCERIES).await;
    r.step().await;
    wait_for("the subscription", || m.subscriptions() >= 1).await;
    // what the push itself caused is read; then the list is quiet
    tokio::time::sleep(Duration::from_millis(200)).await;
    r.step().await;
    let rep = r.step().await;
    assert!(rep.pulled.is_empty(), "nothing due without an event: {rep:?}");

    // ticked in the app: the event makes the next step pull, though the clock did not move
    let milk = m.there(GROCERIES, "milk").unwrap();
    m.edit(GROCERIES, &milk.uid, None, Some(true));
    let mut ticked = false;
    for _ in 0..50 {
        r.step().await;
        if r.line("milk").await.unwrap()["checked"] == true {
            ticked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ticked, "the watch event made the dispatcher pull early");

    // Home Assistant restarts: the socket drops; a change made meanwhile is caught on reconnect
    let before = m.connections();
    m.drop_sockets();
    let bread = m.there(GROCERIES, "bread").unwrap();
    m.edit(GROCERIES, &bread.uid, None, Some(true));
    wait_for("the watch to connect again", || m.connections() > before).await;
    let mut caught = false;
    for _ in 0..50 {
        r.step().await;
        if r.line("bread").await.unwrap()["checked"] == true {
            caught = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(caught, "the first event after the reconnect made the dispatcher read the list");
}
