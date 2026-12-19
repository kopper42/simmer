//! Shopping lists, the service (`docs/SHOPPING_LISTS.md` is the design, `docs/SHOPPING_API.md`
//! the web API this answers). The rules about amounts and foods are pure code in
//! [`crate::shopping`]; every statement is in [`crate::db::shopping`]; this module puts them
//! together. HTTP handlers (`routes/shopping.rs`) and, later, the MCP tools call the methods of
//! [`AppService`] here with their own caller (`as_caller`).
//!
//! # Every call
//!
//! 1. The feature switch: off is 403 `feature_off` with `feature: "shopping"` (the access
//!    group was checked before by the route's rule).
//! 2. The defaults, made on first use ([`AppService::shopping_defaults`]): one store
//!    ("My store") with the aisles of [`shopping::DEFAULT_AISLES`] in order, the default list
//!    "Groceries", the setting `skip_staples = true` and the staples of
//!    [`shopping::default_staples`]. One transaction under a lock (the Postgres advisory lock
//!    [`q::DEFAULTS_LOCK_KEY`]; SQLite's write lock), so two first calls make them once. The
//!    staples are seeded only then: a default staple a person deleted stays deleted.
//! 3. `{list}` is a list's id or the word `default`.
//!
//! # Writes
//!
//! Every write is one database transaction on both backends. In it:
//!
//! * the revision is checked when the request sends `expected_revision` (409 `conflict` with
//!   `{"id", "revision"}` of the list or item, [`conflict`]);
//! * the change is made, with the computed columns of each changed line stored
//!   (`display_text`, `total_*`, `estimate`, `to_taste`), so other processes and a destination
//!   read them without the rules;
//! * one outbox row `{"kind", "list_id", "item_ids", "by"}` is added ([`outbox`]); its id is the
//!   `change` the write answers. Kinds: `list_created`, `list_changed`, `list_deleted`,
//!   `items_added`, `item_changed`, `item_removed`, `checked`, `cleared`. The outbox's
//!   `list_id` cannot be null, so a household write (staples, settings) adds no row, and an
//!   aisle write adds one row (`aisles_changed`) per list whose lines it moved;
//! * with an `Idempotency-Key`, the result is recorded under (caller, key) with the request's
//!   hash ([`Idem`]): a repeat answers the stored result with `replayed: true`, the same key
//!   with another request is 422 `idempotency_key_reused`. Records older than 90 days are
//!   removed by [`AppService::shopping_prune`] (once an hour, by the dispatcher of `simmer serve`).
//!
//! Which revision a write raises: the list's for a change to the list itself and to which
//! lines it has (rename, default, archive, store, adding lines, removing a line, clearing the
//! cart); the item's for a change to one line (note, aisle, name or amount, an answer, an
//! amount added to it, an untick that joins an extra line). A tick raises neither.
//!
//! # Who
//!
//! `added_by`, `checked_by`, `removed_by` and the history name the caller as recipe writes
//! attribute it: the logged-in user's name, else the principal (`visitor`, `bearer`,
//! `stdio:...`).
//!
//! # Choices this module makes where the design is silent
//!
//! * "Keep apart" is remembered per line in `shopping_setting` (`keep_apart:<item id>`, see
//!   [`crate::db::shopping`]): the schema has no column for it. A marked line keeps showing why
//!   its amounts are apart but asks no more, whatever is added to it later.
//! * Skipped staples are kept per recipe entry in `shopping_setting`
//!   (`skipped_staples:<list_recipe id>`), for the same reason.
//! * A line changed by hand (`override_text`) or ticked does not ask.
//! * Changing a line's `name` renames the line (`name`) and sets `override_text`; the line
//!   stays the same food (`food_key`), so it still merges. `reset_override` gives it back the
//!   name of its first source.

use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::AppService;
use crate::db::shopping::{self as q, ListRow};
use crate::db::{self, Conn, Tx};
use crate::error::{AppError, AppResult};
use crate::shopping;

pub mod destination;
mod household;
mod items;
mod mcp;
pub mod models;
mod recipes;
mod suggest;
pub mod view;

pub use models::*;

/// Longest list, aisle, staple or food name (characters).
pub const MAX_NAME_CHARS: usize = 100;
/// Longest line of free text, note or amount (characters).
pub const MAX_TEXT_CHARS: usize = 500;
/// Most lines one add may carry.
pub const MAX_LINES: usize = 200;
/// Outbox rows are kept this many days.
pub const OUTBOX_DAYS: i32 = 7;
/// Idempotency records are kept this many days.
pub const WRITE_RECORD_DAYS: i32 = 90;

/// The name of the first store.
pub const DEFAULT_STORE: &str = "My store";
/// The name of the default list.
pub const DEFAULT_LIST: &str = "Groceries";

/// The 409 `conflict` of a revision that is not the one sent: `{"id", "revision"}` of the list
/// or item, and `reason: "revision_mismatch"`.
pub fn conflict(what: &str, id: Uuid, revision: i64) -> AppError {
    let mut details = Map::new();
    details.insert("reason".into(), json!("revision_mismatch"));
    details.insert("id".into(), json!(id.to_string()));
    details.insert("revision".into(), json!(revision));
    AppError::SetConflict { message: format!("the {what} was changed meanwhile (its revision is now {revision}); read it again"), details: Box::new(details) }
}

/// Check an expected revision when one was sent.
pub fn check_revision(what: &str, id: Uuid, current: i64, expected: Option<i64>) -> AppResult<()> {
    match expected {
        Some(e) if e != current => Err(conflict(what, id, current)),
        _ => Ok(()),
    }
}

/// Add the outbox row of a write. Its id is the write's `change`.
pub async fn outbox(conn: &mut Conn, list_id: Uuid, kind: &str, item_ids: &[Uuid], by: &str) -> AppResult<i64> {
    let ids: Vec<String> = item_ids.iter().map(Uuid::to_string).collect();
    q::outbox_insert(conn, list_id, &json!({"kind": kind, "list_id": list_id.to_string(), "item_ids": ids, "by": by})).await
}

/// A name or text from a request: whitespace collapsed, not empty, at most `max` characters.
pub fn clean_text(what: &str, s: &str, max: usize) -> AppResult<String> {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return Err(AppError::BadRequest(format!("{what} must not be empty")));
    }
    if t.chars().count() > max {
        return Err(AppError::BadRequest(format!("{what} may have at most {max} characters")));
    }
    Ok(t)
}

/// An id from a path or body; not a uuid is `not_found` for `what`.
pub fn parse_id(what: &str, s: &str) -> AppResult<Uuid> {
    Uuid::parse_str(s.trim()).map_err(|_| AppError::NotFound(format!("no {what} {s:?}")))
}

/// The idempotency of one write: the caller's key (if any) and the request's hash.
pub struct Idem {
    caller: String,
    key: Option<String>,
    hash: String,
}

impl AppService {
    /// The name a write is attributed to: the logged-in user's, else the principal.
    pub fn shopping_by(&self) -> String {
        self.caller.uid.clone().unwrap_or_else(|| self.caller.principal.clone())
    }

    /// The switch and the defaults: what every shopping call does first.
    pub async fn shopping_ready(&self) -> AppResult<()> {
        self.require_shopping()?;
        self.shopping_defaults().await
    }

    /// Make the defaults once (see the module documentation). Free when this service saw them
    /// made already ([`AppService::shopping_defaults_made`]); else one read when they exist.
    pub async fn shopping_defaults(&self) -> AppResult<()> {
        use std::sync::atomic::Ordering;
        if self.shopping_defaults_made.load(Ordering::Acquire) {
            return Ok(());
        }
        {
            let mut c = db::acquire(&self.pool).await?;
            if q::setting_get(&mut c, q::DEFAULTS_KEY).await?.is_some() {
                self.shopping_defaults_made.store(true, Ordering::Release);
                return Ok(());
            }
        }
        let mut tx = db::begin(&self.pool).await?;
        q::lock_defaults(&mut tx).await?;
        if q::setting_get(&mut tx, q::DEFAULTS_KEY).await?.is_some() {
            drop(tx);
            self.shopping_defaults_made.store(true, Ordering::Release);
            return Ok(());
        }
        let stores = q::stores(&mut tx).await?;
        let store = match stores.first() {
            Some(s) => s.id,
            None => {
                let id = Uuid::new_v4();
                q::insert_store(&mut tx, id, DEFAULT_STORE, 0).await?;
                for (i, name) in shopping::DEFAULT_AISLES.iter().enumerate() {
                    q::insert_aisle(&mut tx, &q::AisleRow { id: Uuid::new_v4(), store_id: id, name: name.to_string(), position: i as i64 + 1 }).await?;
                }
                id
            }
        };
        if q::default_list_id(&mut tx).await?.is_none() {
            q::insert_list(&mut tx, Uuid::new_v4(), DEFAULT_LIST, true, Some(store), &self.shopping_by()).await?;
        }
        q::setting_insert_missing(&mut tx, "skip_staples", "true").await?;
        for s in shopping::default_staples() {
            q::insert_staple_missing(&mut tx, &q::StapleRow { food_key: s.food_key, name: s.name, synonyms: s.synonyms, running_low: false, state: "staple".into() }).await?;
        }
        q::setting_set(&mut tx, q::DEFAULTS_KEY, "1").await?;
        db::commit(tx).await?;
        self.shopping_defaults_made.store(true, Ordering::Release);
        Ok(())
    }

    /// The list `{list}` names (an id or `default`), read on `conn`; `lock` holds its row to the
    /// end of the transaction.
    pub async fn shopping_list_row(&self, conn: &mut Conn, list: &str, lock: bool) -> AppResult<ListRow> {
        let id = if list.trim() == "default" {
            q::default_list_id(conn).await?.ok_or_else(|| AppError::NotFound("there is no default list".into()))?
        } else {
            parse_id("list", list)?
        };
        q::list_get(conn, id, lock).await?.ok_or_else(|| AppError::NotFound(format!("no list {list:?}")))
    }

    /// Start a write: check the key, and answer a stored result when this is a repeat.
    /// `op` names the endpoint, `target` what it acts on, `payload` the request body.
    pub async fn shopping_idem<T: Serialize>(&self, key: Option<&str>, op: &str, target: &str, payload: &T) -> AppResult<(Idem, Option<Value>)> {
        let payload = serde_json::to_value(payload).unwrap_or(Value::Null);
        let hash = super::request_hash(&format!("shopping:{op}"), target, &payload, None);
        let idem = Idem { caller: self.caller.principal.clone(), key: key.map(str::to_string), hash };
        let Some(k) = idem.key.as_deref() else { return Ok((idem, None)) };
        super::validate_idempotency_key(k)?;
        let mut c = db::acquire(&self.pool).await?;
        let stored = q::write_get(&mut c, &idem.caller, k).await?;
        let replay = replay_of(&idem, stored)?;
        Ok((idem, replay))
    }

    /// Finish a write: record its result under the key (if any) and commit. When a request with
    /// the same key committed first, this one is rolled back and that one's result answered.
    pub async fn shopping_finish(&self, mut tx: Tx, idem: &Idem, result: Value) -> AppResult<Value> {
        if let Some(k) = idem.key.as_deref() {
            let text = result.to_string();
            if !q::write_insert(&mut tx, &idem.caller, k, &idem.hash, &text).await? {
                drop(tx);
                let mut c = db::acquire(&self.pool).await?;
                let stored = q::write_get(&mut c, &idem.caller, k).await?;
                return replay_of(idem, stored)?.ok_or_else(|| AppError::Internal("an idempotency record vanished".into()));
            }
        }
        db::commit(tx).await?;
        Ok(result)
    }

    /// Remove outbox rows older than 7 days and idempotency records older than 90 days.
    /// `(outbox rows, records)` removed. The destination dispatcher of `simmer serve` calls it
    /// once an hour (`crate::shopping_sync::dispatcher`).
    pub async fn shopping_prune(&self) -> AppResult<(u64, u64)> {
        Ok((q::prune_outbox(&self.pool, OUTBOX_DAYS).await?, q::prune_writes(&self.pool, WRITE_RECORD_DAYS).await?))
    }

    // ----- lists ---------------------------------------------------------------------------

    /// `GET /api/shopping/lists`.
    pub async fn shopping_lists(&self, archived: bool) -> AppResult<Value> {
        self.shopping_ready().await?;
        let mut c = db::acquire(&self.pool).await?;
        let rows = q::lists(&mut c, archived).await?;
        let ids: Vec<Uuid> = rows.iter().map(|l| l.id).collect();
        let stats = q::list_stats(&mut c, &ids).await?;
        let default_id = q::default_list_id(&mut c).await?;
        let mut lists: Vec<ListSummary> = rows.iter().map(|l| view::summary(l, stats.get(&l.id).copied().unwrap_or_default())).collect();
        destination::fill_summaries(&mut c, &mut lists).await?;
        Ok(json!({"lists": lists, "default_id": default_id.map(|u| u.to_string())}))
    }

    /// `GET /api/shopping/lists/{list}`.
    pub async fn shopping_list_detail(&self, list: &str) -> AppResult<ListDetail> {
        self.shopping_ready().await?;
        let mut c = db::acquire(&self.pool).await?;
        let row = self.shopping_list_row(&mut c, list, false).await?;
        view::detail(&mut c, &row, self.cfg.shopping.unit_hint).await
    }

    /// `GET /api/shopping/lists/{list}/changes?since=N`: one statement on the outbox after the
    /// list is found.
    pub async fn shopping_list_changes(&self, list: &str, since: i64) -> AppResult<Value> {
        self.require_shopping()?;
        let id = if list.trim() == "default" {
            self.shopping_defaults().await?;
            let mut c = db::acquire(&self.pool).await?;
            q::default_list_id(&mut c).await?.ok_or_else(|| AppError::NotFound("there is no default list".into()))?
        } else {
            parse_id("list", list)?
        };
        let change = q::outbox_latest(&self.pool, id).await?;
        Ok(json!({"change": change, "changed": change > since}))
    }

    /// `GET /api/shopping/lists/{list}/text`: the open lines by aisle, as plain text.
    pub async fn shopping_list_text(&self, list: &str) -> AppResult<Value> {
        let d = self.shopping_list_detail(list).await?;
        let aisles: Vec<String> = d.aisles.iter().map(|a| a.name.clone()).collect();
        let lines: Vec<shopping::TextLine> = d.items.iter().map(|i| shopping::TextLine { aisle: i.aisle.clone(), text: i.display_text.clone(), checked: i.checked }).collect();
        Ok(json!({"text": shopping::list_text(&d.list.name, &aisles, &lines, false)}))
    }

    /// `POST /api/shopping/lists`: answers the new list (`ListSummary`).
    pub async fn shopping_list_create(&self, req: &ListCreate, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "list_create", "", req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let name = clean_text("a list's name", &req.name, MAX_NAME_CHARS)?;
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let store = q::stores(&mut tx).await?.first().map(|s| s.id);
        let id = Uuid::new_v4();
        q::insert_list(&mut tx, id, &name, false, store, &by).await?;
        outbox(&mut tx, id, "list_created", &[], &by).await?;
        let row = q::list_get(&mut tx, id, false).await?.ok_or_else(|| AppError::Internal("the new list is not there".into()))?;
        let summary = view::summary_of(&mut tx, &row).await?;
        self.shopping_finish(tx, &idem, serde_json::to_value(summary).unwrap_or(Value::Null)).await
    }

    /// `PATCH /api/shopping/lists/{list}`: answers the list (`ListSummary`).
    pub async fn shopping_list_update(&self, list: &str, req: &ListUpdate, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "list_update", list, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let name = req.name.as_deref().map(|n| clean_text("a list's name", n, MAX_NAME_CHARS)).transpose()?;
        if req.is_default == Some(false) {
            return Err(AppError::BadRequest("a list stops being the default when another list is made the default".into()));
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let row = self.shopping_list_row(&mut tx, list, true).await?;
        check_revision("list", row.id, row.revision, req.expected_revision)?;
        let archived_after = req.archived.unwrap_or(row.archived_at.is_some());
        let default_after = row.is_default || req.is_default == Some(true);
        if archived_after && default_after {
            return Err(AppError::BadRequest(if row.is_default {
                "the default list cannot be archived; make another list the default first".into()
            } else {
                "an archived list cannot be the default; bring it back first".into()
            }));
        }
        if let Some(n) = &name {
            q::set_list_name(&mut tx, row.id, n).await?;
        }
        if let Some(s) = req.store_id.as_deref() {
            let sid = Uuid::parse_str(s.trim()).map_err(|_| AppError::BadRequest(format!("no store {s:?}")))?;
            if !q::stores(&mut tx).await?.iter().any(|st| st.id == sid) {
                return Err(AppError::BadRequest(format!("no store {s:?}")));
            }
            q::set_list_store(&mut tx, row.id, Some(sid)).await?;
        }
        if let Some(a) = req.archived {
            if a != row.archived_at.is_some() {
                q::set_list_archived(&mut tx, row.id, a).await?;
            }
        }
        if req.is_default == Some(true) && !row.is_default {
            q::set_default_list(&mut tx, row.id).await?;
        }
        q::bump_list(&mut tx, row.id).await?;
        outbox(&mut tx, row.id, "list_changed", &[], &by).await?;
        let row = q::list_get(&mut tx, row.id, false).await?.ok_or_else(|| AppError::Internal("the list is not there".into()))?;
        let summary = view::summary_of(&mut tx, &row).await?;
        self.shopping_finish(tx, &idem, serde_json::to_value(summary).unwrap_or(Value::Null)).await
    }

    /// `DELETE /api/shopping/lists/{list}`: `{"deleted": id, "change"}`; 400 for the default list.
    pub async fn shopping_list_delete(&self, list: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "list_delete", list, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let row = self.shopping_list_row(&mut tx, list, true).await?;
        if row.is_default {
            return Err(AppError::BadRequest("the default list cannot be deleted; make another list the default first".into()));
        }
        q::delete_list(&mut tx, row.id).await?;
        let change = outbox(&mut tx, row.id, "list_deleted", &[], &by).await?;
        self.shopping_finish(tx, &idem, json!({"deleted": row.id.to_string(), "change": change})).await
    }
}

/// The stored result of a repeated key: the result with `replayed: true` for the same request,
/// 422 `idempotency_key_reused` for another.
fn replay_of(idem: &Idem, stored: Option<(String, String)>) -> AppResult<Option<Value>> {
    let Some((hash, result)) = stored else { return Ok(None) };
    let key = idem.key.clone().unwrap_or_default();
    if hash != idem.hash {
        return Err(AppError::IdempotencyMismatch { message: "this Idempotency-Key was used for another request; use a new key for a new request".into(), operation_id: key });
    }
    let mut v: Value = serde_json::from_str(&result).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        m.insert("replayed".into(), json!(true));
    }
    Ok(Some(v))
}
