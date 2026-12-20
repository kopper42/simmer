//! Shopping lists and their destination, the service side (docs/SHOPPING_LISTS.md section 6;
//! docs/SHOPPING_API.md, "Destinations"): the administrators' endpoints, the `destination`
//! object of a `ListSummary`, what Simmer would send for each line ([`wanted`]), and the writes
//! a change made in the other app leads to ([`AppService::shopping_apply_remote`]). The engine
//! itself is [`crate::shopping_sync`].
//!
//! # Which destination the state belongs to
//!
//! The mappings (`shopping_list_destination`) and links (`shopping_sync_link`) belong to one
//! destination: the type, address and user of the settings ([`DestinationSettings::identity`]).
//! The identity they were made for is kept in `shopping_setting` (`sync_identity`). When the
//! settings name another one, [`ensure_identity`] drops every mapping and link before anything
//! else reads them: locally only, nothing is deleted in the other app. The dispatcher calls it
//! at every step and the endpoints before they read or map, so a list mapped right after a
//! change of address is not dropped a moment later.
//!
//! # Writes from the other app
//!
//! [`AppService::shopping_apply_remote`] applies the decisions of [`crate::shopping_sync::rules`]
//! for one list in one transaction, which locks the list's row first and then each line's, as
//! every list write does. It records each change in the line's history with origin `remote`,
//! attributed to `sync:<type>`, adds the usual outbox rows (so the browser's polling sees the
//! change; each row also says `"origin": "remote"`), and stores the remote state in the links in
//! the same transaction, so the next comparison finds nothing to send back. Ticks follow the
//! rules of section 4.4 as a tick in Simmer does (the bought snapshot, extra lines joined on
//! untick, a staple running low cleared). A line deleted there is removed here, and a recipe
//! left with no open or ticked line leaves the list as it does when the line is removed in
//! Simmer (`recipes.rs`, "A recipe with no line left"); the `item_removed` row covers it.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::items::{aisle_for_new, store_line};
use super::view::{self, Knowledge};
use super::*;
use crate::db::shopping::{ItemRow, SourceRow};
use crate::db::shopping_sync::{self as sq, DestRow, LinkRow};
use crate::db::{Conn, Pool};
use crate::shopping::Bought;
use crate::shopping_sync::rules::{self, Change, Decision, LinkAfter};
use crate::shopping_sync::{self as sync, Capabilities, DestinationSettings, Direction, ItemOut, RemoteItem};

/// Drop the mappings and links when the settings name another destination than the one they
/// were made for (module documentation). True when they were dropped.
pub async fn ensure_identity(pool: &Pool, s: &DestinationSettings) -> AppResult<bool> {
    let now = s.identity();
    {
        let mut c = db::acquire(pool).await?;
        if q::setting_get(&mut c, sq::IDENTITY_KEY).await?.as_deref() == Some(now.as_str()) {
            return Ok(false);
        }
    }
    let mut tx = db::begin(pool).await?;
    let before = q::setting_get(&mut tx, sq::IDENTITY_KEY).await?;
    if before.as_deref() == Some(now.as_str()) {
        return Ok(false);
    }
    let (lists, links) = sq::forget_all(&mut tx).await?;
    q::setting_set(&mut tx, sq::IDENTITY_KEY, &now).await?;
    db::commit(tx).await?;
    if lists + links > 0 {
        tracing::info!(target: "simmer::shopping", lists, links, "the shopping destination changed: its list mappings and item links were dropped here (nothing was deleted there)");
    }
    Ok(lists + links > 0)
}

/// The type of the destination the mappings belong to, as stored.
async fn stored_type(conn: &mut Conn) -> AppResult<Option<String>> {
    Ok(q::setting_get(conn, sq::IDENTITY_KEY).await?.and_then(|i| i.split_whitespace().next().map(str::to_string)).filter(|t| t != sync::NONE))
}

/// `pending`, `error` or `ok` for a mapped list whose newest outbox id is `latest`.
fn status_of(d: &DestRow, latest: i64) -> &'static str {
    if d.last_error.is_some() {
        "error"
    } else if latest > d.pushed_change || d.dirty_change > d.pushed_change || d.pull_now {
        "pending"
    } else {
        "ok"
    }
}

/// The `destination` object of a `ListSummary` (docs/SHOPPING_API.md): null for a list that is
/// not mapped.
fn summary_object(kind: &str, d: &DestRow, latest: i64) -> Value {
    let last_sync = match (d.last_push_at, d.last_pull_at) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    json!({
        "type": kind,
        "remote_name": d.remote_name,
        "status": status_of(d, latest),
        "last_sync_at": last_sync,
        "last_error": d.last_error,
        "retry_at": d.retry_at,
    })
}

/// The `destination` objects of these lists (mapped ones only), read on `conn`.
pub async fn summaries(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashMap<Uuid, Value>> {
    let dests = sq::dests_of(conn, ids).await?;
    if dests.is_empty() {
        return Ok(HashMap::new());
    }
    let Some(kind) = stored_type(conn).await? else { return Ok(HashMap::new()) };
    let mapped: Vec<Uuid> = dests.keys().copied().collect();
    let latest = sq::outbox_latest_of(conn, &mapped).await?;
    Ok(dests.iter().map(|(id, d)| (*id, summary_object(&kind, d, latest.get(id).copied().unwrap_or(0)))).collect())
}

/// Fill `destination` in these summaries.
pub async fn fill_summaries(conn: &mut Conn, lists: &mut [ListSummary]) -> AppResult<()> {
    let ids: Vec<Uuid> = lists.iter().filter_map(|l| Uuid::parse_str(&l.id).ok()).collect();
    let mut found = summaries(conn, &ids).await?;
    for l in lists.iter_mut() {
        if let Some(v) = Uuid::parse_str(&l.id).ok().and_then(|id| found.remove(&id)) {
            l.destination = Some(v);
        }
    }
    Ok(())
}

// ----- what Simmer would send --------------------------------------------------------------

/// One line as Simmer would have it in the destination.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    pub item_id: Uuid,
    pub removed: bool,
    pub checked: bool,
    pub food_key: String,
    pub out: ItemOut,
}

impl Wanted {
    /// The line as the rules see it.
    pub fn local(&self) -> rules::Local {
        rules::Local { removed: self.removed, checked: self.checked, title: self.out.title.clone(), food_key: self.food_key.clone() }
    }
}

/// Every line of a list (removed ones included) as Simmer would send it, and the aisle names
/// of the list's store (for reading an aisle prefix back).
pub async fn wanted(conn: &mut Conn, list: &ListRow, s: &DestinationSettings, caps: &Capabilities, hint: crate::features::UnitHint) -> AppResult<(Vec<Wanted>, Vec<String>)> {
    let items = q::items_of_list(conn, list.id, true).await?;
    let r = view::Render::load(conn, list, &items, hint).await?;
    let sources = q::sources_of_list(conn, list.id).await?;
    let aisles: Vec<String> = r.aisles.iter().map(|a| a.name.clone()).collect();
    let out = items
        .iter()
        .map(|i| {
            let rows = sources.get(&i.id).map(Vec::as_slice).unwrap_or(&[]);
            let shown = r.item(i, rows);
            let line = r.line(i, rows);
            let title = crate::shopping::item_title(&line.title(&i.name), i.override_text.as_deref());
            let title = rules::title_with_aisle(&title, shown.aisle.as_deref(), s.aisle_in_title && !caps.categories);
            let notes: Vec<String> = shown.sources.iter().filter_map(|x| x.note.clone()).collect();
            let recipes: Vec<String> = shown.sources.iter().filter_map(|x| x.recipe_title.clone()).collect();
            let description = rules::description(i.note.as_deref(), &notes, &recipes, s.recipes_in_description && caps.description);
            Wanted {
                item_id: i.id,
                removed: i.removed_at.is_some(),
                checked: i.checked_at.is_some(),
                food_key: i.food_key.clone(),
                out: ItemOut { title, checked: i.checked_at.is_some(), description, category: shown.aisle.clone().filter(|_| caps.categories) },
            }
        })
        .collect();
    Ok((out, aisles))
}

// ----- writes from the other app -----------------------------------------------------------

/// What one pull of a list brought: decisions for linked items, and new items to adopt.
#[derive(Debug, Clone, Default)]
pub struct RemoteWork {
    pub decisions: Vec<(LinkRow, Decision)>,
    pub adopt: Vec<RemoteItem>,
}

impl RemoteWork {
    pub fn is_empty(&self) -> bool {
        self.adopt.is_empty() && self.decisions.iter().all(|(old, d)| d.changes.is_empty() && matches!(&d.link, LinkAfter::Keep(l) if l == old))
    }
}

/// What [`AppService::shopping_apply_remote`] did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Applied {
    /// Lines changed, by kind of change.
    pub ticked: Vec<Uuid>,
    pub changed: Vec<Uuid>,
    pub removed: Vec<Uuid>,
    pub added: Vec<Uuid>,
    /// Recipe entries taken off the list because a line removed there was their last live line.
    pub recipes_removed: Vec<Uuid>,
    /// Links stored or dropped.
    pub links: usize,
    /// The newest outbox id written (none when no line changed).
    pub change: Option<i64>,
}

impl Applied {
    /// Lines changed.
    pub fn lines(&self) -> usize {
        self.ticked.len() + self.changed.len() + self.removed.len() + self.added.len()
    }
}

impl AppService {
    /// Apply what a pull of `remote_list` brought to the list `list_id` (module documentation).
    pub async fn shopping_apply_remote(&self, list_id: Uuid, kind: &str, remote_list: &str, work: &RemoteWork, aisles: &[String], now: DateTime<Utc>) -> AppResult<Applied> {
        let by = sync::caller(kind).principal;
        let mut out = Applied::default();
        let mut tx = db::begin(&self.pool).await?;
        let Some(list) = q::list_get(&mut tx, list_id, true).await? else {
            return Ok(out);
        };
        let mut bump = false;
        for (old, d) in &work.decisions {
            for change in &d.changes {
                let Some(row) = q::item_get(&mut tx, old.item_id, true).await?.filter(|r| r.list_id == list.id && r.removed_at.is_none()) else { continue };
                match change {
                    Change::Tick(true) if row.checked_at.is_none() => {
                        self.remote_tick(&mut tx, &row, &by).await?;
                        q::insert_history(&mut tx, row.id, list.id, &by, "remote", "checked", Some("false"), Some("true")).await?;
                        out.ticked.push(row.id);
                    }
                    Change::Tick(false) if row.checked_at.is_some() => {
                        self.remote_untick(&mut tx, &row).await?;
                        q::insert_history(&mut tx, row.id, list.id, &by, "remote", "checked", Some("true"), Some("false")).await?;
                        out.ticked.push(row.id);
                    }
                    Change::Tick(_) => {}
                    Change::Remove => {
                        q::remove_item(&mut tx, row.id, &by).await?;
                        q::insert_history(&mut tx, row.id, list.id, &by, "remote", "removed", Some("false"), Some("true")).await?;
                        out.removed.push(row.id);
                        bump = true;
                    }
                    Change::Retitle { text, same_food } => {
                        let mut new = row.clone();
                        new.override_text = Some(text.clone());
                        new.changed_remote = !same_food;
                        store_line(&mut tx, new, true).await?;
                        q::insert_history(&mut tx, row.id, list.id, &by, "remote", "override_text", row.override_text.as_deref(), Some(text)).await?;
                        out.changed.push(row.id);
                    }
                    Change::TitleRejected { remote } => {
                        // Simmer's line wins; the remote text is only kept
                        q::insert_history(&mut tx, row.id, list.id, &by, "remote", "remote_title", Some(&old.pushed_title), Some(remote)).await?;
                    }
                }
            }
            match &d.link {
                LinkAfter::Keep(l) if l == old => {}
                LinkAfter::Keep(l) => {
                    sq::link_save(&mut tx, l, now).await?;
                    out.links += 1;
                }
                LinkAfter::Drop => {
                    sq::link_delete_remote(&mut tx, &old.remote_list, &old.remote_id).await?;
                    out.links += 1;
                }
            }
        }
        if !work.adopt.is_empty() {
            let store_aisles = view::store_aisles(&list, &q::aisles(&mut tx).await?);
            for r in &work.adopt {
                let text = rules::strip_aisle(&r.title, aisles);
                let ft = crate::shopping::parse_free_text(text);
                let aisle = aisle_for_new(&mut tx, &store_aisles, &ft.food_key).await?;
                let pos = q::next_position(&mut tx, list.id).await?;
                let item = ItemRow::new(list.id, &ft.food_key, &ft.name, aisle, pos, &by);
                q::insert_item(&mut tx, &item).await?;
                q::insert_source(&mut tx, &remote_source(item.id, &ft)).await?;
                let item = store_line(&mut tx, item, false).await?;
                let link = LinkRow {
                    item_id: item.id,
                    remote_list: remote_list.to_string(),
                    remote_id: r.id.clone(),
                    remote_etag: r.etag.clone(),
                    pushed_title: r.title.trim().to_string(),
                    pushed_checked: false,
                    pushed_note: None,
                    pushed_category: None,
                    remote_checked_at: None,
                    owned: false,
                };
                sq::link_save(&mut tx, &link, now).await?;
                q::insert_history(&mut tx, item.id, list.id, &by, "remote", "added", None, Some(&ft.text)).await?;
                out.added.push(item.id);
                out.links += 1;
                bump = true;
            }
        }
        if !out.removed.is_empty() {
            // a recipe whose last live line went there goes too, as when it goes in Simmer
            out.recipes_removed = super::recipes::prune_empty_recipes(&mut tx, list.id).await?.recipes;
        }
        if bump {
            q::bump_list(&mut tx, list.id).await?;
        } else if !out.ticked.is_empty() || !out.changed.is_empty() {
            q::touch_list(&mut tx, list.id).await?;
        }
        for (k, ids) in [("checked", &out.ticked), ("item_changed", &out.changed), ("item_removed", &out.removed), ("items_added", &out.added)] {
            if ids.is_empty() {
                continue;
            }
            let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
            let change = q::outbox_insert(&mut tx, list.id, &json!({"kind": k, "list_id": list.id.to_string(), "item_ids": ids, "by": by, "origin": "remote"})).await?;
            out.change = Some(change);
        }
        db::commit(tx).await?;
        Ok(out)
    }

    /// Tick a line from the other app: as a tick in Simmer (`items.rs`): who, when, what it
    /// said; a staple running low is no longer.
    async fn remote_tick(&self, conn: &mut Conn, row: &ItemRow, by: &str) -> AppResult<()> {
        let sources = q::sources_of_items(conn, &[row.id]).await?.remove(&row.id).unwrap_or_default();
        let recipes = q::list_recipes(conn, row.list_id).await?.into_iter().map(|r| (r.id, r)).collect();
        let know = Knowledge::load(conn, &[(row.name.clone(), row.food_key.clone())]).await?;
        let line = view::line_of(row, &sources, &recipes, &know);
        let bought = Bought::of(&line);
        let a = bought.amount.as_ref();
        q::tick(conn, row.id, by, &bought.text, a.map(|a| a.min), a.map(|a| a.max), a.map(|a| a.unit.as_str())).await?;
        for s in q::staples(conn).await?.iter().filter(|s| s.running_low && s.state == "staple") {
            let st = crate::shopping::Staple { food_key: s.food_key.clone(), name: s.name.clone(), synonyms: s.synonyms.clone() };
            if st.covers(&row.food_key) {
                q::clear_running_low(conn, &s.food_key).await?;
            }
        }
        Ok(())
    }

    /// Untick a line from the other app and join its extra lines into it, as in Simmer.
    async fn remote_untick(&self, conn: &mut Conn, row: &ItemRow) -> AppResult<()> {
        q::untick(conn, row.id).await?;
        let extras = q::extra_items(conn, row.id).await?;
        if !extras.is_empty() {
            let mut fresh = q::item_get(conn, row.id, false).await?.unwrap_or_else(|| row.clone());
            for e in &extras {
                q::move_sources(conn, e.id, row.id).await?;
            }
            let ids: Vec<Uuid> = extras.iter().map(|e| e.id).collect();
            q::delete_items(conn, &ids).await?;
            fresh.checked_at = None;
            store_line(conn, fresh, true).await?;
        }
        Ok(())
    }
}

/// The source of a line adopted from the other app: kind `remote`, the text as typed there.
fn remote_source(item: Uuid, ft: &crate::shopping::FreeText) -> SourceRow {
    SourceRow {
        id: Uuid::new_v4(),
        item_id: item,
        kind: "remote".into(),
        list_recipe_id: None,
        base_min: ft.amount.as_ref().map(|a| a.min),
        base_max: ft.amount.as_ref().map(|a| a.max),
        unit: ft.amount.as_ref().map(|a| a.unit.clone()).filter(|u| !u.is_empty()),
        fixed: false,
        optional: false,
        note: ft.note.clone(),
        raw_text: Some(ft.text.clone()),
        name: ft.name.clone(),
        position: 0,
    }
}

// ----- the administrators' endpoints -------------------------------------------------------

/// `POST /api/shopping/destination/test`: settings to try instead of the saved ones (each
/// field optional; the saved value when left out).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationTest {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    /// Used only for this test, never stored. Left out: the saved secret, but only when the
    /// type, address and user are the saved ones.
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub tls_ca: Option<String>,
}

/// `PUT /api/shopping/lists/{list}/destination`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapRequest {
    /// The remote list's id, from `GET /api/shopping/destination/lists`.
    #[serde(default)]
    pub remote_list: Option<String>,
    /// Make a list there instead (where the type can), named `name` or as the Simmer list.
    #[serde(default)]
    pub create: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
}

/// The test settings: the saved ones with the request's over them; the saved secret only for
/// the saved destination (so a test cannot send it to another address).
pub fn test_settings(req: &DestinationTest, saved: &DestinationSettings) -> AppResult<DestinationSettings> {
    let mut s = saved.clone();
    let text = |v: &Option<String>| v.as_deref().map(|x| x.trim().to_string());
    if let Some(k) = text(&req.kind).filter(|k| !k.is_empty()) {
        s.kind = k;
    }
    if let Some(u) = text(&req.url) {
        s.url = u;
    }
    if let Some(u) = text(&req.user) {
        s.user = u;
    }
    if let Some(p) = text(&req.tls_ca) {
        s.tls_ca = Some(std::path::PathBuf::from(p)).filter(|p| !p.as_os_str().is_empty());
    }
    s.secret = match req.secret.as_deref().map(str::trim) {
        Some(x) if !x.is_empty() => Some(x.to_string()),
        _ if s.identity() == saved.identity() => saved.secret.clone(),
        _ => None,
    };
    s.check().map_err(AppError::BadRequest)?;
    Ok(s)
}

/// How long one call of an administrator's endpoint may wait for the destination.
const ADMIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

async fn timed<T>(what: &str, f: impl std::future::Future<Output = Result<T, sync::SyncError>>) -> Result<T, sync::SyncError> {
    match tokio::time::timeout(ADMIN_TIMEOUT, f).await {
        Ok(r) => r,
        Err(_) => Err(sync::SyncError::unreachable(format!("{what}: no answer in {} seconds", ADMIN_TIMEOUT.as_secs()))),
    }
}

fn sync_error(e: sync::SyncError) -> AppError {
    match e.kind {
        sync::ErrorKind::Unsupported | sync::ErrorKind::Settings => AppError::BadRequest(e.message),
        _ => AppError::Unavailable(e.message),
    }
}

impl AppService {
    /// The destination of the current settings, or why there is none.
    /// Built once per settings and shared ([`AppService::shopping_dest`]), so these endpoints
    /// reuse one HTTP client and its pooled connections.
    fn shopping_destination(&self) -> AppResult<std::sync::Arc<dyn sync::Destination>> {
        match self.shopping_dest.get(&self.cfg.shopping_destination) {
            Ok(Some(d)) => Ok(d),
            Ok(None) => Err(AppError::BadRequest("no destination is set (shopping.destination.type is none)".into())),
            Err(e) => Err(AppError::BadRequest(e)),
        }
    }

    /// `GET /api/shopping/destination`. `secret_fixed`: a variable gives the secret.
    pub async fn shopping_destination_status(&self, secret_fixed: bool) -> AppResult<Value> {
        self.shopping_ready().await?;
        let s = &self.cfg.shopping_destination;
        ensure_identity(&self.pool, s).await?;
        // the shared destination: no HTTP client is made for a status read
        let built = self.shopping_dest.get(s);
        let (configured, caps, problem) = match &built {
            Ok(Some(d)) => (true, Some(d.capabilities()), None),
            Ok(None) => (false, None, None),
            Err(e) => (false, None, Some(e.clone())),
        };
        let mut c = db::acquire(&self.pool).await?;
        let dests = sq::dests(&mut c).await?;
        let ids: Vec<Uuid> = dests.iter().map(|d| d.list_id).collect();
        let latest = sq::outbox_latest_of(&mut c, &ids).await?;
        let names: HashMap<Uuid, String> = q::lists(&mut c, true).await?.into_iter().map(|l| (l.id, l.name)).collect();
        let lists: Vec<Value> = dests
            .iter()
            .map(|d| {
                json!({
                    "list_id": d.list_id.to_string(),
                    "name": names.get(&d.list_id),
                    "remote_list": d.remote_list,
                    "remote_name": d.remote_name,
                    "status": status_of(d, latest.get(&d.list_id).copied().unwrap_or(0)),
                    "last_push_at": d.last_push_at,
                    "last_pull_at": d.last_pull_at,
                    "last_error": d.last_error,
                    "retry_at": d.retry_at,
                })
            })
            .collect();
        let status = if s.is_none() {
            "none"
        } else if problem.is_some() {
            "error"
        } else if dests.iter().any(|d| d.last_error.is_some()) {
            "error"
        } else if dests.iter().any(|d| status_of(d, latest.get(&d.list_id).copied().unwrap_or(0)) == "pending") {
            "pending"
        } else {
            "ok"
        };
        let direction = caps.as_ref().map(|c| s.direction_for(c)).unwrap_or(s.direction);
        Ok(json!({
            "type": s.kind,
            "title": sync::type_named(&s.kind).map(|t| t.title).unwrap_or("Simmer only"),
            "configured": configured,
            "problem": problem,
            "capabilities": caps,
            "direction": direction.as_str(),
            "secret": {"set": s.secret.is_some(), "fixed": secret_fixed},
            "status": status,
            "types": std::iter::once(json!({"name": sync::NONE, "title": "Simmer only"})).chain(sync::types().iter().map(|t| json!({"name": t.name, "title": t.title}))).collect::<Vec<_>>(),
            "lists": lists,
        }))
    }

    /// `POST /api/shopping/destination/test`: connect with these settings (or the saved ones).
    pub async fn shopping_destination_test(&self, req: &DestinationTest) -> AppResult<Value> {
        self.shopping_ready().await?;
        let s = test_settings(req, &self.cfg.shopping_destination)?;
        let dest = match sync::build(&s) {
            Ok(Some(d)) => d,
            Ok(None) => return Err(AppError::BadRequest("choose a destination type to test".into())),
            Err(e) => return Ok(json!({"ok": false, "error": e, "kind": "settings"})),
        };
        match timed("the destination", dest.test()).await {
            Ok(r) => Ok(json!({"ok": true, "product": r.product, "version": r.version, "found": r.found, "capabilities": dest.capabilities()})),
            Err(e) => Ok(json!({"ok": false, "error": e.message, "kind": e.kind})),
        }
    }

    /// `GET /api/shopping/destination/lists`: the remote lists, each with the Simmer list mapped
    /// to it.
    pub async fn shopping_destination_lists(&self) -> AppResult<Value> {
        self.shopping_ready().await?;
        ensure_identity(&self.pool, &self.cfg.shopping_destination).await?;
        let dest = self.shopping_destination()?;
        let caps = dest.capabilities();
        let remote = timed("the destination", dest.lists()).await.map_err(sync_error)?;
        let mut c = db::acquire(&self.pool).await?;
        let by_remote: HashMap<String, Uuid> = sq::dests(&mut c).await?.into_iter().map(|d| (d.remote_list, d.list_id)).collect();
        let lists: Vec<Value> = remote
            .iter()
            .map(|r| json!({"id": r.id, "name": r.name, "writable": r.writable, "mapped_to": by_remote.get(&r.id).map(Uuid::to_string)}))
            .collect();
        Ok(json!({"lists": lists, "capabilities": caps}))
    }

    /// `PUT /api/shopping/lists/{list}/destination`: map a list to a remote list, or make one
    /// there. Answers the list's `destination` object.
    pub async fn shopping_destination_map(&self, list: &str, req: &MapRequest) -> AppResult<Value> {
        self.shopping_ready().await?;
        let s = &self.cfg.shopping_destination;
        ensure_identity(&self.pool, s).await?;
        let dest = self.shopping_destination()?;
        let caps = dest.capabilities();
        let row = {
            let mut c = db::acquire(&self.pool).await?;
            self.shopping_list_row(&mut c, list, false).await?
        };
        let (remote_list, remote_name) = if !caps.lists {
            // the webhook: switching it on for the list
            (row.id.to_string(), Some(row.name.clone()))
        } else if req.create == Some(true) {
            if !caps.create_lists {
                return Err(AppError::BadRequest(format!("the destination ({}) cannot make lists; pick one of its lists", s.kind)));
            }
            let name = clean_text("the remote list's name", req.name.as_deref().unwrap_or(&row.name), MAX_NAME_CHARS)?;
            let made = timed("the destination", dest.create_list(&name)).await.map_err(sync_error)?;
            (made.id, Some(made.name))
        } else {
            let want = req.remote_list.as_deref().map(str::trim).filter(|r| !r.is_empty()).ok_or_else(|| AppError::BadRequest("send \"remote_list\" (an id from GET /api/shopping/destination/lists) or \"create\": true".into()))?;
            let found = timed("the destination", dest.lists()).await.map_err(sync_error)?.into_iter().find(|r| r.id == want).ok_or_else(|| AppError::BadRequest(format!("the destination has no list {want:?}")))?;
            if !found.writable {
                return Err(AppError::BadRequest(format!("Simmer may not write to the list {:?} there", found.name)));
            }
            (found.id, Some(found.name))
        };
        map_list(&self.pool, row.id, &remote_list, remote_name.as_deref()).await?;
        let mut c = db::acquire(&self.pool).await?;
        Ok(summaries(&mut c, &[row.id]).await?.remove(&row.id).unwrap_or(Value::Null))
    }

    /// `DELETE /api/shopping/lists/{list}/destination`: unmap. The links are dropped; the items
    /// there stay.
    pub async fn shopping_destination_unmap(&self, list: &str) -> AppResult<Value> {
        self.shopping_ready().await?;
        let mut tx = db::begin(&self.pool).await?;
        let row = self.shopping_list_row(&mut tx, list, true).await?;
        let was = sq::dest_delete(&mut tx, row.id).await?;
        let links = match &was {
            Some(r) => sq::links_delete_list(&mut tx, r).await?,
            None => 0,
        };
        db::commit(tx).await?;
        Ok(json!({"unmapped": was.is_some(), "list_id": row.id.to_string(), "links_dropped": links}))
    }

    /// `POST /api/shopping/lists/{list}/sync`: ask the dispatcher of `simmer serve` to push and
    /// pull this list now (no waiting for a retry), then wait up to `wait` for it to have done
    /// so. Answers the list's `destination` object and whether it was done in time.
    pub async fn shopping_list_sync(&self, list: &str, wait: std::time::Duration) -> AppResult<Value> {
        self.shopping_ready().await?;
        let id = {
            let mut c = db::acquire(&self.pool).await?;
            self.shopping_list_row(&mut c, list, false).await?.id
        };
        {
            let mut tx = db::begin(&self.pool).await?;
            let latest = sq::outbox_latest_of(&mut tx, &[id]).await?.get(&id).copied().unwrap_or(0);
            let before = sq::dest_get(&mut tx, id).await?.ok_or_else(|| AppError::BadRequest("this list is not kept in step with a destination".into()))?;
            sq::dest_request(&mut tx, id, latest.max(before.pushed_change + 1)).await?;
            db::commit(tx).await?;
        }
        let deadline = tokio::time::Instant::now() + wait;
        let mut done = false;
        loop {
            let mut c = db::acquire(&self.pool).await?;
            let Some(d) = sq::dest_get(&mut c, id).await? else { break };
            if !d.pull_now && (d.pushed_change >= d.dirty_change || d.last_error.is_some()) {
                done = true;
                break;
            }
            drop(c);
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        let mut c = db::acquire(&self.pool).await?;
        let destination = summaries(&mut c, &[id]).await?.remove(&id).unwrap_or(Value::Null);
        Ok(json!({"done": done, "destination": destination}))
    }
}

/// Map a list (the dispatcher's `new_lists = create` too). Stale links of that remote list are
/// dropped first. 409 when the list or the remote list is mapped already.
pub async fn map_list(pool: &Pool, list_id: Uuid, remote_list: &str, remote_name: Option<&str>) -> AppResult<()> {
    let mut tx = db::begin(pool).await?;
    if let Some(d) = sq::dest_get(&mut tx, list_id).await? {
        if d.remote_list == remote_list {
            return Ok(());
        }
        return Err(AppError::Conflict("this list is kept in step with another list there already; unmap it first".into()));
    }
    if sq::dest_by_remote(&mut tx, remote_list).await?.is_some() {
        return Err(AppError::Conflict("that list there is kept in step with another Simmer list already".into()));
    }
    sq::links_delete_list(&mut tx, remote_list).await?;
    let latest = sq::outbox_latest_of(&mut tx, &[list_id]).await?.get(&list_id).copied().unwrap_or(0);
    if !sq::dest_insert(&mut tx, list_id, remote_list, remote_name, latest).await? {
        return Err(AppError::Conflict("the list was mapped meanwhile".into()));
    }
    db::commit(tx).await
}

/// The ids of lists whose remote list is in `set` (for the watch events).
pub fn lists_of_remote(dests: &[DestRow], set: &HashSet<String>) -> Vec<Uuid> {
    dests.iter().filter(|d| set.contains(&d.remote_list)).map(|d| d.list_id).collect()
}

/// The direction in effect, for a type's capabilities.
pub fn direction(s: &DestinationSettings, caps: &Capabilities) -> Direction {
    s.direction_for(caps)
}
