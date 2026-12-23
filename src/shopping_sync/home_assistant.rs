//! The Home Assistant destination (docs/SHOPPING_LISTS.md section 6.1; the administrator's
//! guide is docs/SHOPPING_DESTINATIONS.md, "Home Assistant"): a Simmer list kept in step with a
//! to-do list entity (`todo.*`) of Home Assistant, both ways.
//!
//! # The settings
//!
//! * `url`: the address of Home Assistant, as a browser opens it (`http://homeassistant.local:8123`).
//!   A trailing `/` or `/api` is dropped.
//! * the secret: a long-lived access token (the user's profile page in Home Assistant,
//!   "Security", "Long-lived access tokens"), sent as `Authorization: Bearer <token>` on every
//!   request and in the `auth` message of the WebSocket. Never in an address, a log line or an
//!   error: every sentence made from what Home Assistant answered goes through
//!   [`HomeAssistant::scrub`] as well.
//! * `user` is not used. `tls_ca` is honoured by the HTTP client ([`super::http_client`]) and
//!   by the WebSocket. Redirects are not followed, by either.
//! * Every address Simmer asks is the configured one plus a fixed path; an entity id from an
//!   answer goes into a path only after [`check_entity`]. Nothing of an answer is followed.
//! * An answer is read up to [`super::MAX_ANSWER`] (8 MiB; a list that large cannot sync), an
//!   error answer up to [`super::MAX_ERROR_ANSWER`], and a WebSocket message is held to the
//!   same 8 MiB.
//!
//! # What was checked, and where (2026-12-12)
//!
//! Against the Home Assistant documentation: the to-do actions
//! (www.home-assistant.io/integrations/todo and its action pages), the REST API and the
//! WebSocket API (developers.home-assistant.io, now served from contributors.home-assistant.io:
//! core/internals/rest-api and core/internals/websocket-api), the entity page
//! (core/entities/todo). Facts the pages do not give were taken from Home Assistant's source
//! (`homeassistant/components/todo/__init__.py` and `const.py`) and are marked *(source)*.
//!
//! * `GET /api/` answers `{"message": "API running."}`; `GET /api/config` has `version` and
//!   `location_name`; `GET /api/states` and `GET /api/states/<entity_id>` give the entities.
//! * The feature bits of a to-do entity (`supported_features`) *(source, const.py)*:
//!   create 1, delete 2, update 4, move 8, due date 16, due date and time 32, description 64.
//!   An entity with none of them is read-only.
//! * `todo.get_items` is called as `POST /api/services/todo/get_items?return_response`; the
//!   answer is `{"changed_states": [...], "service_response": {"todo.x": {"items": [...]}}}`,
//!   each item with `uid`, `summary`, `status` (`needs_action` | `completed`) and, when it has
//!   them, `description` and `due`. **It answers only the open items unless asked**: Simmer
//!   always sends `status: ["needs_action", "completed"]` (this differed from what the plan
//!   assumed). `?return_response` on an action without data, or its absence on one that only
//!   returns data, is a 400.
//! * `todo.add_item` takes `item` (the summary) and optional `description`, `due_date`,
//!   `due_datetime`, and answers no uid. `todo.update_item` takes `item` (a summary, or a uid
//!   when summaries repeat), `rename`, `status`, `description`. `todo.remove_item` takes `item`
//!   (one or a list). Simmer always names an item by its uid.
//! * A failing action answers 500 (400 for a request Home Assistant finds wrong); the body is
//!   not documented. Simmer takes `message` from a JSON body, or the text of the body, shortened.
//! * The WebSocket at `/api/websocket`: `auth_required`, then `{"type": "auth", "access_token"}`,
//!   then `auth_ok` or `auth_invalid`. To-do lists have their own subscription
//!   `{"type": "todo/item/subscribe", "entity_id"}` *(source; the developer pages do not list
//!   it)*: a result, then at once an event `{"event": {"items": [...]}}` with the whole list,
//!   then one each time the list changes. This is better than `state_changed`, whose state is
//!   only the number of open items, so a renamed item would not show. Simmer uses only the
//!   event as a signal and reads the items by REST, as for a poll.
//! * There is no documented way to make a Local To-do list through the API (it is added in the
//!   Home Assistant UI by a config flow), so `create_lists` is false.
//!
//! # The mapping of an item
//!
//! `RemoteItem.id` is the item's `uid`; the title is `summary`; ticked is
//! `status == "completed"`; the description is `description`. There is no ETag and no
//! modification time: the dispatcher's field-by-field comparison with what it last sent tells
//! changes apart, and a pull is always [`Pulled::Everything`] (Home Assistant has no change
//! cursor). `categories` is false, so the aisle goes in the title when the administrator asks
//! for it.
//!
//! `description` is a capability of the whole destination, but in Home Assistant it is per
//! entity (bit 64): the capability says true, and a push reads the entity's features first and
//! leaves the description out for an entity without the bit. The link still records the
//! description Simmer wanted, so the next comparison does not try to send it again.
//!
//! # A push
//!
//! 1. Read the entity's features (`GET /api/states/<entity>`; 404: the list is not there) and
//!    its items as they are now (the "before" read).
//! 2. Deletes: an item not in the before read is `Gone`; otherwise `todo.remove_item` by uid.
//! 3. Updates: an item not in the before read is `Gone`; otherwise `todo.update_item` by uid
//!    with `rename`, `status` and (when the entity has the bit) `description`. A description
//!    Simmer no longer sends is cleared with `""` when the item has one.
//! 4. Creates: `todo.add_item` for each, then one more read. Its items whose uid was not in the
//!    before read are the new ones; each create takes, in order, the first new item whose
//!    summary is its title (compared as the rules compare titles), so several identical titles
//!    in one batch each get their own uid. A create that was ticked is then completed by uid.
//!
//! **The race this leaves.** Between the before read and the read after the adds, a person may
//! add an item with the same text in the Home Assistant app. Simmer may then link the person's
//! item to its line, and its own item is found by the next pull as a new item (two-way: a line
//! of its own). Nothing is lost and nothing linked already is touched: an item that was there
//! before the batch (which includes every item the dispatcher has linked) is never taken for a
//! new one. When no new item matches a create, the create fails; the item may be there, and the
//! next pull finds it as new.
//!
//! A feature the entity lacks fails the items that need it (`Failed`), not the batch. A 401 or
//! 403 fails the batch (`refused`); no answer is `unreachable`; an action that failed is
//! `remote` with Home Assistant's message.
//!
//! # The watch
//!
//! [`Destination::watch`] keeps one WebSocket open, subscribed to every mapped entity, and
//! sends [`WatchEvent::Changed`] with the entity id for each event. The first event of each
//! subscription is the list as it is, and is skipped on the first connection (the dispatcher
//! pulls new mappings anyway); after a reconnect it is passed on, so changes made while the
//! socket was down are read at once. A ping every 30 seconds finds a dead connection; when the
//! socket drops, the watch connects again after 1 second, doubling up to a minute, and starts at
//! 1 second again once a connection was accepted. It ends when the dispatcher drops it or the
//! event channel is closed.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use super::{
    http_client, one_line, read_answer, read_error_answer, rules, status_error, transport_error, Batch, BoxFut, Capabilities, Destination, DestinationSettings, DestinationType, ItemResult, Pulled, PushOutcome,
    RemoteItem, RemoteList, SyncError, TestReport, WatchEvent,
};

/// How long one request may take.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// The first wait before the WebSocket connects again; it doubles up to [`MAX_RECONNECT`].
pub const FIRST_RECONNECT: Duration = Duration::from_secs(1);
pub const MAX_RECONNECT: Duration = Duration::from_secs(60);
/// How often the WebSocket is pinged; no message for twice as long is a dead connection.
pub const PING_EVERY: Duration = Duration::from_secs(30);

/// The feature bits of a to-do entity (`supported_features`), see the module documentation.
pub mod feature {
    pub const CREATE: u64 = 1;
    pub const DELETE: u64 = 2;
    pub const UPDATE: u64 = 4;
    pub const MOVE: u64 = 8;
    pub const DUE_DATE: u64 = 16;
    pub const DUE_DATETIME: u64 = 32;
    pub const DESCRIPTION: u64 = 64;
    /// What Simmer needs to write a list: create, update and delete.
    pub const WRITE: u64 = CREATE | UPDATE | DELETE;
}

pub static TYPE: DestinationType = DestinationType { name: "home_assistant", title: "Home Assistant", needs_url: true, build };

fn build(s: &DestinationSettings) -> Result<Arc<dyn Destination>, String> {
    let client = http_client(s, TIMEOUT)?;
    let mut base = s.url.trim().trim_end_matches('/').to_string();
    if let Some(b) = base.strip_suffix("/api") {
        base = b.to_string();
    }
    let token = s.secret.clone().filter(|t| !t.trim().is_empty());
    Ok(Arc::new(HomeAssistant { base, token, client, tls_ca: s.tls_ca.clone(), answer_limit: s.answer_limit }))
}

/// The Home Assistant of the settings.
pub struct HomeAssistant {
    /// The address without a trailing `/` or `/api`.
    base: String,
    token: Option<String>,
    client: reqwest::Client,
    tls_ca: Option<PathBuf>,
    /// The largest answer read ([`super::MAX_ANSWER`]).
    answer_limit: usize,
}

/// An item as `todo.get_items` answers it.
#[derive(Debug, Clone)]
struct HaItem {
    uid: String,
    summary: String,
    completed: bool,
    description: Option<String>,
}

impl HaItem {
    fn remote(&self) -> RemoteItem {
        RemoteItem { id: self.uid.clone(), title: self.summary.clone(), checked: self.completed, description: self.description.clone(), etag: None }
    }
}

/// The longest piece of an answer's text put in a sentence.
const MAX_MESSAGE: usize = 300;

impl HomeAssistant {
    fn token(&self) -> Result<&str, SyncError> {
        self.token.as_deref().ok_or_else(|| SyncError::settings("Home Assistant needs a long-lived access token; set shopping.destination.secret"))
    }

    /// A text from Home Assistant, safe for a status line: the token taken out (should it ever
    /// come back), one line without control characters, and not too long.
    fn scrub(&self, text: &str) -> String {
        let mut t = one_line(text, usize::MAX);
        if let Some(tok) = self.token.as_deref().filter(|t| t.len() >= 4) {
            t = t.replace(tok, "(the token)");
        }
        one_line(&t, MAX_MESSAGE)
    }

    /// Turn an answer into its JSON, or into the error it is.
    async fn answer(&self, what: &str, resp: reqwest::Response) -> Result<Value, SyncError> {
        let status = resp.status();
        if status.is_success() {
            let body = read_answer(what, resp, self.answer_limit).await?;
            return serde_json::from_slice::<Value>(&body).map_err(|e| SyncError::remote(format!("{what}: the answer is not JSON: {}", self.scrub(&e.to_string()))));
        }
        if status.is_redirection() || status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            let location = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).map(|l| self.scrub(l));
            return Err(status_error(what, status, location.as_deref()));
        }
        let body = String::from_utf8_lossy(&read_error_answer(resp, self.answer_limit).await).into_owned();
        let message = serde_json::from_str::<Value>(&body).ok().and_then(|v| v["message"].as_str().map(str::to_string)).unwrap_or(body);
        let message = self.scrub(&message);
        if message.is_empty() {
            return Err(status_error(what, status, None));
        }
        Err(SyncError::remote(format!("{what} failed ({status}): {message}")))
    }

    async fn get(&self, what: &str, path: &str) -> Result<Value, SyncError> {
        let token = self.token()?;
        let resp = self.client.get(format!("{}{path}", self.base)).bearer_auth(token).send().await.map_err(|e| self.transport(what, &e))?;
        self.answer(what, resp).await
    }

    /// Call a `todo` action with `data` (`entity_id` included).
    async fn call(&self, service: &str, data: &Value, return_response: bool) -> Result<Value, SyncError> {
        let token = self.token()?;
        let what = format!("Home Assistant's todo.{service}");
        let q = if return_response { "?return_response" } else { "" };
        let resp = self
            .client
            .post(format!("{}/api/services/todo/{service}{q}", self.base))
            .bearer_auth(token)
            .json(data)
            .send()
            .await
            .map_err(|e| self.transport(&what, &e))?;
        self.answer(&what, resp).await
    }

    fn transport(&self, what: &str, e: &reqwest::Error) -> SyncError {
        let mut err = transport_error(what, e);
        err.message = self.scrub(&err.message);
        err
    }

    /// Every entity's state.
    async fn states(&self) -> Result<Vec<Value>, SyncError> {
        let v = self.get("Home Assistant's entities", "/api/states").await?;
        match v {
            Value::Array(a) => Ok(a),
            _ => Err(SyncError::remote("Home Assistant's entities: the answer is not a list")),
        }
    }

    /// The `supported_features` of one to-do entity.
    async fn features(&self, entity: &str) -> Result<u64, SyncError> {
        check_entity(entity)?;
        let token = self.token()?;
        let what = format!("Home Assistant's to-do list {entity}");
        let resp = self.client.get(format!("{}/api/states/{entity}", self.base)).bearer_auth(token).send().await.map_err(|e| self.transport(&what, &e))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(SyncError::refused(format!("Home Assistant has no to-do list {entity} (any more); map the Simmer list to another one")));
        }
        let v = self.answer(&what, resp).await?;
        Ok(v["attributes"]["supported_features"].as_u64().unwrap_or(0))
    }

    /// Every item of a to-do entity, open and completed.
    async fn items(&self, entity: &str) -> Result<Vec<HaItem>, SyncError> {
        check_entity(entity)?;
        let v = self.call("get_items", &json!({"entity_id": entity, "status": ["needs_action", "completed"]}), true).await?;
        let Some(list) = v["service_response"].get(entity) else {
            return Err(SyncError::remote(format!("Home Assistant answered no items for {entity}; is it a to-do list?")));
        };
        let Some(items) = list["items"].as_array() else {
            return Err(SyncError::remote(format!("Home Assistant's items of {entity} are not a list")));
        };
        Ok(items
            .iter()
            .filter_map(|i| {
                let uid = i["uid"].as_str().filter(|u| !u.is_empty())?;
                Some(HaItem {
                    uid: uid.to_string(),
                    summary: i["summary"].as_str().unwrap_or("").to_string(),
                    completed: i["status"].as_str() == Some("completed"),
                    description: i["description"].as_str().filter(|d| !d.is_empty()).map(str::to_string),
                })
            })
            .collect())
    }

    /// The WebSocket address.
    fn ws_url(&self) -> String {
        let rest = self.base.strip_prefix("https://").map(|r| format!("wss://{r}")).or_else(|| self.base.strip_prefix("http://").map(|r| format!("ws://{r}")));
        format!("{}/api/websocket", rest.unwrap_or_else(|| self.base.clone()))
    }

    /// One WebSocket connection: authenticate, subscribe, pass events on. `Ok` when the
    /// connection was accepted (even if it dropped later), `Err` with a sentence when it never
    /// was. Returns when the socket drops or `events` closes.
    async fn watch_once(&self, lists: &[String], events: &tokio::sync::mpsc::Sender<WatchEvent>, skip_first: bool) -> Result<(), String> {
        let token = self.token().map_err(|e| e.message)?;
        let connector = match &self.tls_ca {
            None => None,
            Some(path) => {
                let pem = std::fs::read(path).map_err(|e| format!("cannot read the destination's CA certificate {}: {e}", path.display()))?;
                let cert = native_tls::Certificate::from_pem(&pem).map_err(|e| format!("the destination's CA certificate {} is not a PEM certificate: {e}", path.display()))?;
                let tls = native_tls::TlsConnector::builder().add_root_certificate(cert).build().map_err(|e| format!("cannot make the TLS connector: {e}"))?;
                Some(tokio_tungstenite::Connector::NativeTls(tls))
            }
        };
        // a message or frame larger than an answer may be is refused (the library's default is 64 MiB)
        let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(self.answer_limit)).max_frame_size(Some(self.answer_limit));
        let connect = tokio_tungstenite::connect_async_tls_with_config(self.ws_url(), Some(config), false, connector);
        let (mut ws, _) = tokio::time::timeout(TIMEOUT, connect)
            .await
            .map_err(|_| "Home Assistant's WebSocket did not answer in time".to_string())?
            .map_err(|e| self.scrub(&format!("Home Assistant's WebSocket: {e}")))?;
        // auth_required, auth, auth_ok
        let mut authed = false;
        while !authed {
            let msg = tokio::time::timeout(TIMEOUT, ws.next()).await.map_err(|_| "Home Assistant's WebSocket did not ask for the token in time".to_string())?;
            let Some(Ok(msg)) = msg else { return Err("Home Assistant's WebSocket closed before it accepted the token".into()) };
            let Message::Text(text) = msg else { continue };
            let v: Value = serde_json::from_str(text.as_str()).unwrap_or(Value::Null);
            match v["type"].as_str() {
                Some("auth_required") => {
                    let auth = json!({"type": "auth", "access_token": token}).to_string();
                    ws.send(Message::Text(auth.into())).await.map_err(|e| self.scrub(&format!("Home Assistant's WebSocket: {e}")))?;
                }
                Some("auth_ok") => authed = true,
                Some("auth_invalid") => {
                    let why = self.scrub(v["message"].as_str().unwrap_or(""));
                    return Err(format!("Home Assistant's WebSocket refused the token ({why}); check shopping.destination.secret"));
                }
                _ => {}
            }
        }
        let mut next_id: u64 = 1;
        let mut subs: HashMap<u64, (String, bool)> = HashMap::new();
        for l in lists {
            let id = next_id;
            next_id += 1;
            subs.insert(id, (l.clone(), skip_first));
            let m = json!({"id": id, "type": "todo/item/subscribe", "entity_id": l}).to_string();
            if ws.send(Message::Text(m.into())).await.is_err() {
                return Ok(());
            }
        }
        let mut ping = tokio::time::interval(PING_EVERY);
        ping.tick().await;
        let mut last_seen = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = events.closed() => return Ok(()),
                _ = ping.tick() => {
                    if last_seen.elapsed() > PING_EVERY * 2 {
                        tracing::debug!(target: "simmer::shopping", "home assistant: the WebSocket is silent; connecting again");
                        return Ok(());
                    }
                    let m = json!({"id": next_id, "type": "ping"}).to_string();
                    next_id += 1;
                    if ws.send(Message::Text(m.into())).await.is_err() {
                        return Ok(());
                    }
                }
                msg = ws.next() => {
                    let Some(Ok(msg)) = msg else { return Ok(()) };
                    last_seen = tokio::time::Instant::now();
                    let text = match msg {
                        Message::Text(t) => t,
                        Message::Close(_) => return Ok(()),
                        _ => continue,
                    };
                    let v: Value = serde_json::from_str(text.as_str()).unwrap_or(Value::Null);
                    let Some(id) = v["id"].as_u64() else { continue };
                    match v["type"].as_str() {
                        Some("event") => {
                            if let Some((entity, skip)) = subs.get_mut(&id) {
                                if *skip {
                                    *skip = false;
                                } else if events.send(WatchEvent::Changed(entity.clone())).await.is_err() {
                                    return Ok(());
                                }
                            }
                        }
                        Some("result") if v["success"] == false => {
                            if let Some((entity, _)) = subs.remove(&id) {
                                let why = self.scrub(v["error"]["message"].as_str().unwrap_or("no reason given"));
                                tracing::warn!(target: "simmer::shopping", entity = %entity, error = %why, "home assistant: the to-do list cannot be watched; it is polled");
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// An entity id Simmer will put in a path: `todo.` and the characters Home Assistant allows.
fn check_entity(entity: &str) -> Result<(), SyncError> {
    let ok = entity.strip_prefix("todo.").is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
    if ok { Ok(()) } else { Err(SyncError::refused(format!("{entity:?} is not a Home Assistant to-do list (todo.<name>)"))) }
}

fn list_of(state: &Value) -> Option<RemoteList> {
    let id = state["entity_id"].as_str()?;
    if !id.starts_with("todo.") {
        return None;
    }
    let name = state["attributes"]["friendly_name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or(id).to_string();
    let features = state["attributes"]["supported_features"].as_u64().unwrap_or(0);
    Some(RemoteList { id: id.to_string(), name, writable: features & feature::WRITE == feature::WRITE })
}

impl Destination for HomeAssistant {
    fn kind(&self) -> &'static str {
        TYPE.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { two_way: true, lists: true, create_lists: false, categories: false, description: true, push_changes: true, whole_list: false }
    }

    fn test(&self) -> BoxFut<'_, Result<TestReport, SyncError>> {
        Box::pin(async move {
            let api = self.get("Home Assistant", "/api/").await?;
            if api["message"].as_str().is_none() {
                return Err(SyncError::remote("the address answered, but not as Home Assistant's API does; check shopping.destination.url"));
            }
            let config = self.get("Home Assistant's configuration", "/api/config").await?;
            let version = config["version"].as_str().map(str::to_string);
            let mut lists: Vec<RemoteList> = self.states().await?.iter().filter_map(list_of).collect();
            lists.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            let mut found = vec![];
            if let Some(place) = config["location_name"].as_str().filter(|p| !p.is_empty()) {
                found.push(format!("The home is called {}.", self.scrub(place)));
            }
            let names: Vec<&str> = lists.iter().map(|l| l.name.as_str()).collect();
            found.push(match lists.len() {
                0 => "No to-do lists. Add one in Home Assistant (Local To-do) first.".to_string(),
                1 => format!("1 to-do list: {}.", names[0]),
                n => format!("{n} to-do lists: {}.", names.join(", ")),
            });
            let read_only = lists.iter().filter(|l| !l.writable).count();
            if read_only > 0 {
                found.push(format!("{read_only} of them cannot be written by Simmer."));
            }
            Ok(TestReport { product: "Home Assistant".into(), version, found })
        })
    }

    fn lists(&self) -> BoxFut<'_, Result<Vec<RemoteList>, SyncError>> {
        Box::pin(async move {
            let mut lists: Vec<RemoteList> = self.states().await?.iter().filter_map(list_of).collect();
            lists.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
            Ok(lists)
        })
    }

    fn create_list<'a>(&'a self, _name: &'a str) -> BoxFut<'a, Result<RemoteList, SyncError>> {
        Box::pin(async {
            Err(SyncError::unsupported(
                "Simmer cannot make a list in Home Assistant; add one there (Settings, Devices & services, Add integration, Local To-do) and pick it here",
            ))
        })
    }

    fn push<'a>(&'a self, remote_list: &'a str, batch: &'a Batch) -> BoxFut<'a, Result<PushOutcome, SyncError>> {
        Box::pin(async move {
            let entity = remote_list;
            let features = self.features(entity).await?;
            let has = |bit: u64| features & bit == bit;
            let before = self.items(entity).await?;
            let by_uid: HashMap<&str, &HaItem> = before.iter().map(|i| (i.uid.as_str(), i)).collect();
            let mut out = PushOutcome::default();

            for d in &batch.deletes {
                let r = if !by_uid.contains_key(d.remote_id.as_str()) {
                    ItemResult::Gone
                } else if !has(feature::DELETE) {
                    ItemResult::Failed(format!("{entity} does not let items be deleted"))
                } else {
                    match self.call("remove_item", &json!({"entity_id": entity, "item": [d.remote_id]}), false).await {
                        Ok(_) => ItemResult::Done { remote_id: d.remote_id.clone(), etag: None },
                        Err(e) if e.kind == super::ErrorKind::Refused || e.kind == super::ErrorKind::Unreachable => return Err(e),
                        Err(e) => ItemResult::Failed(e.message),
                    }
                };
                out.deletes.push(r);
            }

            for u in &batch.updates {
                let Some(cur) = by_uid.get(u.remote_id.as_str()) else {
                    out.updates.push(ItemResult::Gone);
                    continue;
                };
                if !has(feature::UPDATE) {
                    out.updates.push(ItemResult::Failed(format!("{entity} does not let items be changed")));
                    continue;
                }
                let mut data = json!({
                    "entity_id": entity,
                    "item": u.remote_id,
                    "rename": u.item.title,
                    "status": if u.item.checked { "completed" } else { "needs_action" },
                });
                if has(feature::DESCRIPTION) {
                    match (&u.item.description, &cur.description) {
                        (Some(d), _) => data["description"] = json!(d),
                        (None, Some(_)) => data["description"] = json!(""),
                        (None, None) => {}
                    }
                }
                let r = match self.call("update_item", &data, false).await {
                    Ok(_) => ItemResult::Done { remote_id: u.remote_id.clone(), etag: None },
                    Err(e) if e.kind == super::ErrorKind::Refused || e.kind == super::ErrorKind::Unreachable => return Err(e),
                    Err(e) => ItemResult::Failed(e.message),
                };
                out.updates.push(r);
            }

            // creates: add each, then read once and match the new uids (module documentation)
            let mut added: Vec<bool> = vec![];
            let mut create_errors: Vec<Option<String>> = vec![];
            for c in &batch.creates {
                if !has(feature::CREATE) {
                    added.push(false);
                    create_errors.push(Some(format!("{entity} does not let items be added")));
                    continue;
                }
                let mut data = json!({"entity_id": entity, "item": c.item.title});
                if let Some(d) = c.item.description.as_ref().filter(|_| has(feature::DESCRIPTION)) {
                    data["description"] = json!(d);
                }
                match self.call("add_item", &data, false).await {
                    Ok(_) => {
                        added.push(true);
                        create_errors.push(None);
                    }
                    Err(e) if e.kind == super::ErrorKind::Refused || e.kind == super::ErrorKind::Unreachable => {
                        if added.iter().any(|a| *a) {
                            // some were added: match them, fail the rest
                            added.push(false);
                            create_errors.push(Some(e.message));
                            for _ in added.len()..batch.creates.len() {
                                added.push(false);
                                create_errors.push(Some("not sent: Home Assistant stopped answering".into()));
                            }
                            break;
                        }
                        return Err(e);
                    }
                    Err(e) => {
                        added.push(false);
                        create_errors.push(Some(e.message));
                    }
                }
            }
            if added.iter().any(|a| *a) {
                let after = self.items(entity).await?;
                let known: HashSet<&str> = before.iter().map(|i| i.uid.as_str()).collect();
                let mut fresh: Vec<(&HaItem, bool)> = after.iter().filter(|i| !known.contains(i.uid.as_str())).map(|i| (i, false)).collect();
                for (i, c) in batch.creates.iter().enumerate() {
                    if !added[i] {
                        out.creates.push(ItemResult::Failed(create_errors[i].clone().unwrap_or_default()));
                        continue;
                    }
                    let found = fresh.iter_mut().find(|(it, taken)| !*taken && rules::same_title(&it.summary, &c.item.title));
                    let Some((it, taken)) = found else {
                        out.creates.push(ItemResult::Failed(format!("added to {entity}, but not found when the list was read again; the next read takes it as a new item")));
                        continue;
                    };
                    *taken = true;
                    let uid = it.uid.clone();
                    if c.item.checked && has(feature::UPDATE) {
                        let _ = self.call("update_item", &json!({"entity_id": entity, "item": uid, "status": "completed"}), false).await;
                    }
                    out.creates.push(ItemResult::Done { remote_id: uid, etag: None });
                }
            } else {
                out.creates = create_errors.into_iter().map(|e| ItemResult::Failed(e.unwrap_or_default())).collect();
            }
            Ok(out)
        })
    }

    fn pull<'a>(&'a self, remote_list: &'a str, _cursor: Option<&'a str>) -> BoxFut<'a, Result<Pulled, SyncError>> {
        Box::pin(async move {
            let items = self.items(remote_list).await?;
            Ok(Pulled::Everything { items: items.iter().map(HaItem::remote).collect(), cursor: None })
        })
    }

    fn watch(self: Arc<Self>, lists: Vec<String>, events: tokio::sync::mpsc::Sender<WatchEvent>) -> Option<BoxFut<'static, ()>> {
        Some(Box::pin(async move {
            let mut delay = FIRST_RECONNECT;
            let mut first = true;
            let mut last_error: Option<String> = None;
            loop {
                if events.is_closed() {
                    return;
                }
                match self.watch_once(&lists, &events, first).await {
                    Ok(()) => {
                        first = false;
                        delay = FIRST_RECONNECT;
                        last_error = None;
                        tracing::debug!(target: "simmer::shopping", "home assistant: the WebSocket closed; connecting again");
                    }
                    Err(why) => {
                        if last_error.as_deref() != Some(why.as_str()) {
                            tracing::warn!(target: "simmer::shopping", error = %why, "home assistant: cannot watch the to-do lists; they are polled meanwhile");
                            last_error = Some(why);
                        }
                    }
                }
                tokio::select! {
                    _ = events.closed() => return,
                    _ = tokio::time::sleep(delay) => {}
                }
                delay = (delay * 2).min(MAX_RECONNECT);
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ha(url: &str) -> HomeAssistant {
        let s = DestinationSettings { kind: "home_assistant".into(), url: url.into(), secret: Some("tok-secret-123".into()), ..Default::default() };
        let client = http_client(&s, TIMEOUT).unwrap();
        HomeAssistant { base: url.trim_end_matches('/').trim_end_matches("/api").to_string(), token: s.secret.clone(), client, tls_ca: None, answer_limit: s.answer_limit }
    }

    #[test]
    fn addresses_and_scrubbing() {
        assert_eq!(ha("http://homeassistant.local:8123").ws_url(), "ws://homeassistant.local:8123/api/websocket");
        assert_eq!(ha("https://192.0.2.4/").ws_url(), "wss://192.0.2.4/api/websocket");
        let h = ha("http://homeassistant.local:8123");
        assert_eq!(h.scrub("bad  token\ntok-secret-123 here"), "bad token (the token) here");
        assert_eq!(h.scrub("tok-secret\x07-123 \u{202E}x"), "(the token) x", "a control character does not hide the token");
        assert!(h.scrub(&"x".repeat(1000)).chars().count() <= MAX_MESSAGE + 1);
        assert!(check_entity("todo.shopping_list").is_ok());
        assert!(check_entity("todo.../x").is_err() && check_entity("light.kitchen").is_err() && check_entity("todo.").is_err());
    }

    #[test]
    fn lists_from_states() {
        let l = list_of(&json!({"entity_id": "todo.groceries", "attributes": {"friendly_name": "Groceries", "supported_features": 127}})).unwrap();
        assert_eq!((l.id.as_str(), l.name.as_str(), l.writable), ("todo.groceries", "Groceries", true));
        let l = list_of(&json!({"entity_id": "todo.feed", "attributes": {"supported_features": 0}})).unwrap();
        assert_eq!((l.name.as_str(), l.writable), ("todo.feed", false));
        assert!(list_of(&json!({"entity_id": "light.kitchen", "attributes": {}})).is_none());
    }
}
