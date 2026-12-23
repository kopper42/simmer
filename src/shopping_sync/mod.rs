//! Shopping lists in another app: the destinations and the engine that keeps a list in step
//! with one (docs/SHOPPING_LISTS.md section 6; the administrators' endpoints are in
//! docs/SHOPPING_API.md, "Destinations").
//!
//! # The parts
//!
//! * **This module**: the interface every destination type implements ([`Destination`]), the
//!   values that cross it ([`Batch`], [`PushOutcome`], [`Pulled`], ...), the settings of
//!   `[shopping.destination]` ([`DestinationSettings`]), the registry of types and the factory
//!   ([`types`], [`build`]), and the one HTTP client every type uses ([`http_client`]).
//! * [`dispatcher`]: runs in `simmer serve` only. It reads the outbox, works out what to send
//!   by comparing each mapped list with what was last sent, pushes, pulls, and hands what came
//!   back to the rules.
//! * [`rules`]: what a change made in the other app means for a line (section 6.3). Pure code.
//! * [`webhook`]: the Webhook destination. [`fake`]: an in-memory destination for tests.
//! * The statements are in [`crate::db::shopping_sync`]; the service methods of the endpoints
//!   and the writes of the rules in `crate::service::shopping::destination`.
//!
//! # A destination type, for the people adding one
//!
//! A type is a value of [`DestinationType`] (a name, a title, whether it needs an address,
//! and a `build` function from the settings), registered by one line in [`types`]. `build`
//! gets the whole [`DestinationSettings`] (address, user, the one secret, `tls_ca`, ...) and
//! returns the [`Destination`], or a sentence saying what is missing. It must not touch the
//! network: it runs on every settings change and for the status endpoint. A type that talks
//! HTTP gets its client from [`http_client`], which never follows a redirect (so a secret is
//! never sent on to another address), allows private addresses and honours `tls_ca`.
//!
//! The module only talks to its server. It never reads the database: the dispatcher builds
//! each [`Batch`] by comparing the list with its links (`shopping_sync_link`), stores what a
//! push answered, and compares what a pull answered with what it last sent. A module answers
//! per item ([`ItemResult`]), so a batch that half worked is stored half, and the rest is
//! retried by the next comparison.
//!
//! * [`Destination::capabilities`]: what the type can do. `two_way: false` makes the
//!   direction `send_only` whatever the setting says. `lists: false` means "mapping" a list is
//!   switching it on (the webhook): the remote list's id is then the Simmer list's own id.
//! * [`Destination::test`]: connect, and report the product, its version and what was found.
//! * [`Destination::lists`], [`Destination::create_list`]: the remote lists, for the mapping.
//! * [`Destination::push`]: one batch for one remote list: items to create, to update (the
//!   whole item each time: title, ticked, description, category), to delete. The results come
//!   back in the order of the batch. `Gone` (the remote item is not there any more) and
//!   `Conflict` (it changed there since it was read: an ETag that no longer matches) are
//!   answers, not errors: the dispatcher pulls and compares again. An `Err` is the whole batch
//!   failing (the server is down, the secret is refused); it is retried with a growing delay.
//! * [`Destination::pull`]: the items of a remote list now ([`Pulled::Everything`]), or what
//!   changed since `cursor` ([`Pulled::Changes`]), or [`Pulled::Unchanged`] when a cheap check
//!   (a CalDAV ctag or sync-token) says nothing changed. The cursor is opaque to Simmer and is
//!   stored per list. A type without a cheap check answers `Everything` every time.
//! * [`Destination::watch`] (optional): a future that runs while the settings stay the same and
//!   sends [`WatchEvent`]s when a remote list changed (Home Assistant's subscription); the
//!   dispatcher pulls that list at once instead of waiting for `poll_interval_secs`.
//! * The whole list as context: a type whose capabilities say `whole_list` (the webhook) gets
//!   [`Batch::context`] with the list, its lines and its recipes as the web API shows them, the
//!   outbox id and the lines that changed.
//!
//! # The settings and the secret
//!
//! `[shopping.destination]` (docs/SETTINGS.md): `type`, `url`, `user`, `direction`,
//! `poll_interval_secs`, `aisle_in_title`, `recipes_in_description`, `keep_ticked_for_a_day`,
//! `new_lists`, `tls_ca` and one secret (`secret_file`, or `SIMMER_SHOPPING_DESTINATION_SECRET`
//! / `SIMMER_SHOPPING_DESTINATION_SECRET_FILE`): the Home Assistant token, the CalDAV password or
//! the webhook's signing secret, whichever the type needs. One server has one destination, so
//! one secret is enough. Typed into the settings page it is kept in
//! `<data directory>/secrets/shopping-destination` (mode 600) and never shown again; given by a
//! variable it is fixed. All of these change without a restart: the dispatcher reads the
//! current settings at every step.
//!
//! Another type or address is another destination: the mappings and links of the old one are
//! dropped (locally; nothing is deleted there), see
//! `crate::service::shopping::destination::ensure_identity`.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use uuid::Uuid;

use crate::models::Caller;
use crate::service::shopping::ListDetail;

pub mod caldav;
pub mod dispatcher;
#[cfg(any(test, feature = "testing"))]
pub mod fake;
pub mod home_assistant;
pub mod rules;
pub mod webhook;

/// A boxed future, as the trait's methods return (the crate's way of async in a trait object).
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

// ----- the values that cross the interface -------------------------------------------------

/// What a destination type can do. The settings page shows these as tags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    /// The destination can be read (`pull` works), so changes made there can come back.
    /// False: `send_only`, whatever is set, and Simmer never reads it.
    pub two_way: bool,
    /// The destination has lists to pick from ([`Destination::lists`]). False: a list is
    /// switched on for it instead, and its remote list is the Simmer list's own id.
    pub lists: bool,
    /// [`Destination::create_list`] works.
    pub create_lists: bool,
    /// An item has a category (the aisle goes there).
    pub categories: bool,
    /// An item has a description (the recipes and notes go there).
    pub description: bool,
    /// [`Destination::watch`] tells about changes; otherwise only polling finds them.
    pub push_changes: bool,
    /// The module wants the whole list with every batch ([`Batch::context`]).
    pub whole_list: bool,
}

/// What [`Destination::test`] found.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TestReport {
    /// The product that answered ("Home Assistant", "Nextcloud", "a webhook receiver").
    pub product: String,
    pub version: Option<String>,
    /// What was found, one sentence each ("3 to-do lists", "the receiver answered 204").
    pub found: Vec<String>,
}

/// A list in the destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteList {
    pub id: String,
    pub name: String,
    /// Simmer may write to it.
    pub writable: bool,
}

/// An item as Simmer wants it to be in the destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemOut {
    /// [`crate::shopping::item_title`], with the aisle in front when `aisle_in_title` is on
    /// and the type has no categories.
    pub title: String,
    pub checked: bool,
    /// The recipes and the notes, when `recipes_in_description` is on and the type has a
    /// description field.
    pub description: Option<String>,
    /// The aisle, when the type has categories.
    pub category: Option<String>,
}

/// Make this item there.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Create {
    /// The Simmer line (for the module only a key; some use it as the remote item's uid).
    pub item_id: Uuid,
    pub item: ItemOut,
}

/// Make the remote item `remote_id` be `item` (the whole item, not the fields that changed).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Update {
    pub item_id: Uuid,
    pub remote_id: String,
    /// The ETag the remote item had when Simmer last wrote or read it, for a conditional write.
    pub etag: Option<String>,
    pub item: ItemOut,
}

/// Delete the remote item `remote_id` (one Simmer made).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Delete {
    /// The line it belonged to; none when the line is gone.
    pub item_id: Option<Uuid>,
    pub remote_id: String,
    pub etag: Option<String>,
}

/// The whole list, for a type that sends everything (capability `whole_list`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListContext {
    /// The list as `GET /api/shopping/lists/{list}` answers it.
    pub detail: ListDetail,
    /// The newest outbox id this batch covers.
    pub change: i64,
    /// The lines this batch creates, updates or deletes there (ids of Simmer lines).
    pub changed_item_ids: Vec<Uuid>,
}

/// The changes of one list, sent together.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Batch {
    pub creates: Vec<Create>,
    pub updates: Vec<Update>,
    pub deletes: Vec<Delete>,
    /// Only for a type whose capabilities say `whole_list`.
    pub context: Option<ListContext>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.creates.is_empty() && self.updates.is_empty() && self.deletes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.creates.len() + self.updates.len() + self.deletes.len()
    }

    /// The Simmer lines this batch touches.
    pub fn item_ids(&self) -> Vec<Uuid> {
        let mut v: Vec<Uuid> = self.creates.iter().map(|c| c.item_id).chain(self.updates.iter().map(|u| u.item_id)).chain(self.deletes.iter().filter_map(|d| d.item_id)).collect();
        v.dedup();
        v
    }
}

/// What happened to one item of a batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum ItemResult {
    /// Done. For a create, the new item's id there; for every write, its new ETag if it has one.
    Done { remote_id: String, etag: Option<String> },
    /// The remote item is not there (any more). For a delete this is as good as done.
    Gone,
    /// The remote item changed since Simmer read it (the ETag did not match); nothing written.
    Conflict,
    /// This item failed; the sentence says why. The rest of the batch may have worked.
    Failed(String),
}

/// The answer to a [`Batch`]: one result per item, in the batch's order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PushOutcome {
    pub creates: Vec<ItemResult>,
    pub updates: Vec<ItemResult>,
    pub deletes: Vec<ItemResult>,
}

impl PushOutcome {
    /// Everything done, for a type that takes a batch whole (the webhook): a create's remote
    /// id is the line's own id.
    pub fn all_done(batch: &Batch) -> Self {
        PushOutcome {
            creates: batch.creates.iter().map(|c| ItemResult::Done { remote_id: c.item_id.to_string(), etag: None }).collect(),
            updates: batch.updates.iter().map(|u| ItemResult::Done { remote_id: u.remote_id.clone(), etag: None }).collect(),
            deletes: batch.deletes.iter().map(|d| ItemResult::Done { remote_id: d.remote_id.clone(), etag: None }).collect(),
        }
    }
}

/// An item as the destination has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteItem {
    pub id: String,
    pub title: String,
    pub checked: bool,
    pub description: Option<String>,
    pub etag: Option<String>,
}

/// The answer to [`Destination::pull`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Pulled {
    /// Nothing changed since `cursor` (a cheap check said so); the new cursor, if it moved.
    Unchanged { cursor: Option<String> },
    /// Every item of the list now. An item Simmer has a link for that is not here was deleted.
    Everything { items: Vec<RemoteItem>, cursor: Option<String> },
    /// What changed since `cursor`: items new or changed, and the ids of items deleted.
    Changes { changed: Vec<RemoteItem>, deleted: Vec<String>, cursor: Option<String> },
}

/// Something changed there ([`Destination::watch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// This remote list changed.
    Changed(String),
    /// Something changed; the module cannot say which list.
    Any,
}

/// What kind of failure a call had.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No answer: the address, the network, a timeout.
    Unreachable,
    /// The destination refused (wrong secret, no permission, 4xx).
    Refused,
    /// The destination failed (5xx, an answer that makes no sense).
    Remote,
    /// The settings are not enough (no secret, no address).
    Settings,
    /// The type cannot do this (creating lists on a webhook).
    Unsupported,
}

/// A failed call, in a sentence for the status line. Never holds the secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncError {
    pub kind: ErrorKind,
    pub message: String,
}

impl SyncError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        SyncError { kind, message: message.into() }
    }
    pub fn unreachable(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unreachable, m)
    }
    pub fn refused(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Refused, m)
    }
    pub fn remote(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Remote, m)
    }
    pub fn settings(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Settings, m)
    }
    pub fn unsupported(m: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, m)
    }
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SyncError {}

/// A destination: one connection to another list app, built from the settings by its type.
/// See the module documentation for what each method must do.
pub trait Destination: Send + Sync {
    /// The type's name (`webhook`, `home_assistant`, ...).
    fn kind(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    fn test(&self) -> BoxFut<'_, Result<TestReport, SyncError>>;
    fn lists(&self) -> BoxFut<'_, Result<Vec<RemoteList>, SyncError>>;
    fn create_list<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<RemoteList, SyncError>>;
    fn push<'a>(&'a self, remote_list: &'a str, batch: &'a Batch) -> BoxFut<'a, Result<PushOutcome, SyncError>>;
    fn pull<'a>(&'a self, remote_list: &'a str, cursor: Option<&'a str>) -> BoxFut<'a, Result<Pulled, SyncError>>;
    /// Watch these remote lists and send an event when one changes. `None`: the type cannot
    /// (only polling finds changes). The future runs until it ends or the dispatcher drops it
    /// (the settings changed); it should reconnect by itself after a short wait when the
    /// connection drops, and end when `events` is closed.
    fn watch(self: Arc<Self>, lists: Vec<String>, events: tokio::sync::mpsc::Sender<WatchEvent>) -> Option<BoxFut<'static, ()>> {
        let _ = (lists, events);
        None
    }
}

// ----- the settings ------------------------------------------------------------------------

/// `direction`: what comes back from the destination (section 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Everything of section 6.3.
    TwoWay,
    /// Only ticks come back.
    SendAndTicks,
    /// Nothing comes back; a change made there to an item Simmer owns is overwritten when the
    /// destination is next read (or at the next push of the line, for a type that cannot be
    /// read).
    SendOnly,
}

impl Direction {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "two_way" => Ok(Direction::TwoWay),
            "send_and_ticks" => Ok(Direction::SendAndTicks),
            "send_only" => Ok(Direction::SendOnly),
            other => Err(format!("SHOPPING_DESTINATION_DIRECTION={other:?} is not one of two_way, send_and_ticks, send_only")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Direction::TwoWay => "two_way",
            Direction::SendAndTicks => "send_and_ticks",
            Direction::SendOnly => "send_only",
        }
    }

    /// Ticks are taken from the destination.
    pub fn pulls(self) -> bool {
        self != Direction::SendOnly
    }
}

/// `new_lists`: what happens to a list created in Simmer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NewLists {
    /// Nothing; an administrator maps it.
    Ask,
    /// A list of the same name is made there and mapped (where the type can; a webhook is
    /// switched on for it).
    Create,
}

impl NewLists {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "ask" => Ok(NewLists::Ask),
            "create" => Ok(NewLists::Create),
            other => Err(format!("SHOPPING_DESTINATION_NEW_LISTS={other:?} is not one of ask, create")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            NewLists::Ask => "ask",
            NewLists::Create => "create",
        }
    }
}

/// The type of "Simmer only": no destination.
pub const NONE: &str = "none";
/// The smallest polling interval (seconds).
pub const MIN_POLL_SECS: u64 = 15;

/// `[shopping.destination]` (docs/SETTINGS.md). `Debug` never shows the secret.
#[derive(Clone, PartialEq)]
pub struct DestinationSettings {
    /// `none` or the name of a registered type.
    pub kind: String,
    pub url: String,
    pub user: String,
    /// The one secret of the destination (token, password or signing secret).
    pub secret: Option<String>,
    pub direction: Direction,
    pub poll_interval_secs: u64,
    pub aisle_in_title: bool,
    pub recipes_in_description: bool,
    pub keep_ticked_for_a_day: bool,
    pub new_lists: NewLists,
    /// A CA certificate (PEM) for a destination whose certificate a private CA signed.
    pub tls_ca: Option<PathBuf>,
    /// How long one webhook request may take: always [`webhook::TIMEOUT`], it is not a
    /// setting. Tests lower it so they need not wait for a webhook that does not answer.
    pub webhook_timeout: Duration,
    /// The largest answer read from the destination: always [`MAX_ANSWER`], it is not a
    /// setting. Tests lower it so they need not send megabytes to prove the limit.
    pub answer_limit: usize,
}

impl Default for DestinationSettings {
    fn default() -> Self {
        DestinationSettings {
            kind: NONE.into(),
            url: String::new(),
            user: String::new(),
            secret: None,
            direction: Direction::TwoWay,
            poll_interval_secs: 60,
            aisle_in_title: false,
            recipes_in_description: true,
            keep_ticked_for_a_day: false,
            new_lists: NewLists::Ask,
            tls_ca: None,
            webhook_timeout: webhook::TIMEOUT,
            answer_limit: MAX_ANSWER,
        }
    }
}

impl std::fmt::Debug for DestinationSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DestinationSettings")
            .field("kind", &self.kind)
            .field("url", &self.url)
            .field("user", &self.user)
            .field("secret", &self.secret.as_ref().map(|_| "(set)"))
            .field("direction", &self.direction)
            .field("poll_interval_secs", &self.poll_interval_secs)
            .field("aisle_in_title", &self.aisle_in_title)
            .field("recipes_in_description", &self.recipes_in_description)
            .field("keep_ticked_for_a_day", &self.keep_ticked_for_a_day)
            .field("new_lists", &self.new_lists)
            .field("tls_ca", &self.tls_ca)
            .field("webhook_timeout", &self.webhook_timeout)
            .field("answer_limit", &self.answer_limit)
            .finish()
    }
}

fn parse_bool(name: &str, v: &str) -> anyhow::Result<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => anyhow::bail!("{name}={other:?} is not true or false"),
    }
}

impl DestinationSettings {
    /// Read the settings (`get` gives a setting's value by its name, as the loader has it).
    /// An unknown type, a type that needs an address without one, or a polling interval below
    /// 15 seconds is refused here, so `simmer check-config` and a settings change say so.
    pub fn from_lookup(get: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let d = DestinationSettings::default();
        let text = |n: &str| get(n).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let kind = text("SHOPPING_DESTINATION_TYPE").unwrap_or_else(|| NONE.into());
        let url = text("SHOPPING_DESTINATION_URL").unwrap_or_default();
        let poll_interval_secs = match text("SHOPPING_DESTINATION_POLL_INTERVAL_SECS") {
            None => d.poll_interval_secs,
            Some(v) => {
                let n: u64 = v.parse().map_err(|_| anyhow::anyhow!("SHOPPING_DESTINATION_POLL_INTERVAL_SECS={v:?} is not a number of seconds"))?;
                if n < MIN_POLL_SECS {
                    anyhow::bail!("SHOPPING_DESTINATION_POLL_INTERVAL_SECS={n} is below the smallest interval, {MIN_POLL_SECS} seconds");
                }
                n
            }
        };
        let flag = |n: &str, default: bool| -> anyhow::Result<bool> { text(n).map(|v| parse_bool(n, &v)).transpose().map(|v| v.unwrap_or(default)) };
        let out = DestinationSettings {
            kind,
            url,
            user: text("SHOPPING_DESTINATION_USER").unwrap_or_default(),
            secret: get("SHOPPING_DESTINATION_SECRET").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            direction: text("SHOPPING_DESTINATION_DIRECTION").map(|v| Direction::parse(&v)).transpose().map_err(|e| anyhow::anyhow!(e))?.unwrap_or(d.direction),
            poll_interval_secs,
            aisle_in_title: flag("SHOPPING_DESTINATION_AISLE_IN_TITLE", d.aisle_in_title)?,
            recipes_in_description: flag("SHOPPING_DESTINATION_RECIPES_IN_DESCRIPTION", d.recipes_in_description)?,
            keep_ticked_for_a_day: flag("SHOPPING_DESTINATION_KEEP_TICKED_FOR_A_DAY", d.keep_ticked_for_a_day)?,
            new_lists: text("SHOPPING_DESTINATION_NEW_LISTS").map(|v| NewLists::parse(&v)).transpose().map_err(|e| anyhow::anyhow!(e))?.unwrap_or(d.new_lists),
            tls_ca: text("SHOPPING_DESTINATION_TLS_CA").map(PathBuf::from),
            webhook_timeout: d.webhook_timeout,
            answer_limit: d.answer_limit,
        };
        out.check().map_err(|e| anyhow::anyhow!(e))?;
        Ok(out)
    }

    /// The checks of [`DestinationSettings::from_lookup`] that concern the type and the address
    /// (also for the unsaved settings of a test).
    pub fn check(&self) -> Result<(), String> {
        let kind = &self.kind;
        if *kind != NONE && type_named(kind).is_none() {
            let names: Vec<&str> = std::iter::once(NONE).chain(types().iter().map(|t| t.name)).collect();
            return Err(format!("SHOPPING_DESTINATION_TYPE={kind:?} is not a destination this server has; it has: {}", names.join(", ")));
        }
        let url = self.url.trim();
        if let Some(t) = type_named(kind) {
            if t.needs_url && url.is_empty() {
                return Err(format!("SHOPPING_DESTINATION_URL is needed for the destination type {kind} ({})", t.title));
            }
        }
        if !url.is_empty() {
            let u = url::Url::parse(url).map_err(|e| format!("SHOPPING_DESTINATION_URL={url:?} is not an address: {e}"))?;
            if !matches!(u.scheme(), "http" | "https") && !(kind == "fake" && u.scheme() == "fake") {
                return Err(format!("SHOPPING_DESTINATION_URL={url:?} must start with https:// or http://"));
            }
            if !u.username().is_empty() || u.password().is_some() {
                return Err("SHOPPING_DESTINATION_URL must not hold a user name or password; use shopping.destination.user and the secret".into());
            }
        }
        Ok(())
    }

    /// "Simmer only".
    pub fn is_none(&self) -> bool {
        self.kind == NONE
    }

    /// Which destination the links and mappings belong to: the type, the address and the
    /// user. Another identity is another destination.
    pub fn identity(&self) -> String {
        if self.is_none() {
            return NONE.into();
        }
        format!("{} {} {}", self.kind, self.url.trim_end_matches('/'), self.user)
    }

    /// The direction in effect: `send_only` for a type that cannot take changes back.
    pub fn direction_for(&self, caps: &Capabilities) -> Direction {
        if caps.two_way { self.direction } else { Direction::SendOnly }
    }
}

// ----- the registry and the factory --------------------------------------------------------

/// One destination type (see the module documentation).
pub struct DestinationType {
    /// The value of `shopping.destination.type`.
    pub name: &'static str,
    /// For people ("Webhook", "Home Assistant").
    pub title: &'static str,
    /// `shopping.destination.url` must be set.
    pub needs_url: bool,
    /// Make the destination from the settings, without touching the network. An `Err` says
    /// what is missing, in a sentence.
    pub build: fn(&DestinationSettings) -> Result<Arc<dyn Destination>, String>,
}

/// Every type this build has. A new type adds one line here.
pub fn types() -> Vec<&'static DestinationType> {
    #[allow(unused_mut)]
    let mut v: Vec<&'static DestinationType> = vec![&webhook::TYPE];
    v.push(&home_assistant::TYPE);
    v.push(&caldav::TYPE);
    #[cfg(any(test, feature = "testing"))]
    v.push(&fake::TYPE);
    v
}

/// The type of this name.
pub fn type_named(name: &str) -> Option<&'static DestinationType> {
    types().into_iter().find(|t| t.name == name)
}

/// The destination of the settings: `Ok(None)` for "Simmer only", `Err` with a sentence when
/// the type cannot be built from them.
pub fn build(s: &DestinationSettings) -> Result<Option<Arc<dyn Destination>>, String> {
    if s.is_none() {
        return Ok(None);
    }
    let t = type_named(&s.kind).ok_or_else(|| format!("this server has no destination type {:?}", s.kind))?;
    (t.build)(s).map(Some)
}

/// The destination of the current settings, built once and shared (the service keeps one,
/// `AppService::shopping_dest`), so the administrators' endpoints and the dispatcher reuse one
/// HTTP client and its pooled connections instead of making a client per request.
///
/// Keyed by the whole settings: other settings build anew. Only a destination that was built
/// is kept; a settings problem (`Err`) is found again at every call, so a CA certificate file
/// that is fixed later is read again without a settings change. "Simmer only" builds nothing.
#[derive(Default)]
pub struct DestinationCache {
    built: std::sync::Mutex<Option<(DestinationSettings, Arc<dyn Destination>)>>,
}

impl DestinationCache {
    /// [`build`] of these settings, from the cache when they are the ones it was built from.
    pub fn get(&self, s: &DestinationSettings) -> Result<Option<Arc<dyn Destination>>, String> {
        if s.is_none() {
            return Ok(None);
        }
        if let Some((_, d)) = self.built.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(k, _)| k == s) {
            return Ok(Some(d.clone()));
        }
        // built outside the lock: reading a CA file or making a client must not hold it
        let built = build(s)?;
        if let Some(d) = &built {
            let mut b = self.built.lock().unwrap_or_else(|e| e.into_inner());
            match b.as_ref().filter(|(k, _)| k == s) {
                // another caller built it meanwhile: use that one, so one client is shared
                Some((_, other)) => return Ok(Some(other.clone())),
                None => *b = Some((s.clone(), d.clone())),
            }
        }
        Ok(built)
    }
}

impl std::fmt::Debug for DestinationCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = self.built.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(s, _)| s.kind.clone());
        f.debug_struct("DestinationCache").field("built", &kind).finish()
    }
}

/// The caller a change from the destination is attributed to: `sync:<type>`.
pub fn caller(kind: &str) -> Caller {
    Caller { principal: format!("sync:{kind}"), uid: None }
}

/// The HTTP client of a destination: `timeout` for a whole request, no redirects followed
/// (a 3xx answer is an error, so a token or password is never sent on to another address),
/// private addresses allowed (an administrator set the address), and the CA certificate of
/// `tls_ca` trusted besides the system's.
pub fn http_client(s: &DestinationSettings, timeout: Duration) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        .user_agent(concat!("Simmer/", env!("CARGO_PKG_VERSION")));
    if let Some(path) = &s.tls_ca {
        let pem = std::fs::read(path).map_err(|e| format!("cannot read the destination's CA certificate {}: {e}", path.display()))?;
        let cert = reqwest::Certificate::from_pem(&pem).map_err(|e| format!("the destination's CA certificate {} is not a PEM certificate: {e}", path.display()))?;
        b = b.add_root_certificate(cert);
    }
    b.build().map_err(|e| format!("cannot make the HTTP client of the destination: {e}"))
}

/// The largest answer Simmer reads from a destination: a whole list (a CalDAV multistatus,
/// Home Assistant's items or states). The server is the administrator's, but a broken or
/// hostile one must not make Simmer hold an endless answer in memory. A list larger than this
/// cannot be synced; no shopping list comes near it.
pub const MAX_ANSWER: usize = 8 << 20;
/// The part of an error answer that is read: enough for a message, the rest is not read.
pub const MAX_ERROR_ANSWER: usize = 64 << 10;

/// A size for a message: "8 MiB", "64 KiB", or bytes.
pub fn size_text(n: usize) -> String {
    if n >= 1 << 20 && n % (1 << 20) == 0 {
        format!("{} MiB", n >> 20)
    } else if n >= 1 << 10 && n % (1 << 10) == 0 {
        format!("{} KiB", n >> 10)
    } else {
        format!("{n} bytes")
    }
}

/// The body of an answer, at most `cap` bytes. A larger `Content-Length` is refused before
/// anything is read, and reading stops as soon as the cap is passed. Over the cap is a
/// `remote` error that names the limit, never the body.
pub async fn read_answer(what: &str, resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, SyncError> {
    match crate::llm::read_capped(resp, cap).await {
        Ok(b) => Ok(b),
        Err(crate::llm::BodyError::TooLarge) => Err(SyncError::remote(format!("the answer of {what} is larger than {}", size_text(cap)))),
        Err(crate::llm::BodyError::Read(e)) => Err(transport_error(what, &e)),
    }
}

/// The body of an error answer, for its message: at most [`MAX_ERROR_ANSWER`] (or `cap`, if
/// smaller). A longer body, or one that breaks off, gives an empty one: the status still says
/// what happened.
pub async fn read_error_answer(resp: reqwest::Response, cap: usize) -> Vec<u8> {
    crate::llm::read_capped(resp, cap.min(MAX_ERROR_ANSWER)).await.unwrap_or_default()
}

/// A text from the destination, fit for a status line that people who can read the list see:
/// one line, no control or direction-changing characters (which could disguise the rest),
/// spaces collapsed, at most `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let kept: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !matches!(*c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        .collect();
    let mut t = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > max {
        t = t.chars().take(max).collect::<String>() + "…";
    }
    t
}

/// A sentence for an HTTP status a destination answered with, for an [`SyncError`].
pub fn status_error(what: &str, status: reqwest::StatusCode, location: Option<&str>) -> SyncError {
    if status.is_redirection() {
        // the address comes from the answer: shortened and cleaned like any other text of it
        let to = location.map(|l| format!(" to {}", one_line(l, 200))).unwrap_or_default();
        return SyncError::refused(format!("{what} answered with a redirect{to} ({status}); Simmer does not follow redirects, set the address it points to"));
    }
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return SyncError::refused(format!("{what} refused the secret ({status}); check shopping.destination.secret"));
    }
    if status.is_client_error() {
        return SyncError::refused(format!("{what} refused the request ({status})"));
    }
    SyncError::remote(format!("{what} failed ({status})"))
}

/// A sentence for a request that got no answer.
pub fn transport_error(what: &str, e: &reqwest::Error) -> SyncError {
    let why = if e.is_timeout() {
        "no answer in time".to_string()
    } else if e.is_connect() {
        "cannot connect".to_string()
    } else {
        // the error's text names the address, never a header
        e.to_string()
    };
    SyncError::unreachable(format!("{what}: {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(pairs: &[(&str, &str)]) -> anyhow::Result<DestinationSettings> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        DestinationSettings::from_lookup(&|n: &str| m.get(n).cloned())
    }

    #[test]
    fn defaults_and_refusals() {
        let d = load(&[]).unwrap();
        assert_eq!(d, DestinationSettings::default());
        assert!(d.is_none());
        assert!(load(&[("SHOPPING_DESTINATION_TYPE", "grocy")]).unwrap_err().to_string().contains("not a destination this server has"));
        assert!(load(&[("SHOPPING_DESTINATION_TYPE", "webhook")]).unwrap_err().to_string().contains("SHOPPING_DESTINATION_URL is needed"));
        assert!(load(&[("SHOPPING_DESTINATION_TYPE", "webhook"), ("SHOPPING_DESTINATION_URL", "ftp://example.org/")]).is_err());
        assert!(load(&[("SHOPPING_DESTINATION_TYPE", "webhook"), ("SHOPPING_DESTINATION_URL", "https://u:p@example.org/")]).is_err());
        assert!(load(&[("SHOPPING_DESTINATION_POLL_INTERVAL_SECS", "5")]).unwrap_err().to_string().contains("below"));
        assert!(load(&[("SHOPPING_DESTINATION_DIRECTION", "both")]).is_err());
        let w = load(&[("SHOPPING_DESTINATION_TYPE", "webhook"), ("SHOPPING_DESTINATION_URL", "http://192.0.2.7:5678/hook"), ("SHOPPING_DESTINATION_SECRET", "s3cret")]).unwrap();
        assert_eq!(w.identity(), "webhook http://192.0.2.7:5678/hook ");
        assert!(!format!("{w:?}").contains("s3cret"), "Debug never shows the secret");
        assert_eq!(w.direction_for(&Capabilities::default()), Direction::SendOnly);
    }

    #[test]
    fn texts_from_a_destination_are_one_clean_line() {
        assert_eq!(one_line("a\n\tb\x1b[31m c\u{202E}d\u{7}", 100), "a b[31m cd");
        assert_eq!(one_line(&"x".repeat(20), 5), "xxxxx…");
        assert_eq!(size_text(MAX_ANSWER), "8 MiB");
        assert_eq!(size_text(MAX_ERROR_ANSWER), "64 KiB");
        assert_eq!(size_text(1000), "1000 bytes");
    }
}
