//! The dispatcher: keeps the mapped lists in step with the destination. It runs in
//! `simmer serve` only ([`start`], from `crate::server::background`); `simmer mcp-stdio` and
//! the other commands only write the outbox, and their changes go out from here like any
//! other. Nothing here runs inside a request, so a slow or unreachable destination never
//! delays a tick in the store.
//!
//! # One step ([`Dispatcher::step`])
//!
//! Every second the loop takes the current settings (a change in Settings applies at the next
//! step; the switch off or type `none` makes it idle) and does one step:
//!
//! 1. **The identity.** When the settings name another destination than the one the mappings
//!    were made for, they and the links are dropped here (nothing is deleted there).
//! 2. **The outbox.** The rows after the cursor (consumer `destination`) are read; each mapped
//!    list they name is marked as having changes (`dirty_change`), and a list created while
//!    `new_lists = create` is mapped to a list of the same name made there (a webhook is
//!    switched on for it). Then the cursor moves on. The work is kept per list, so a list that
//!    fails does not hold the cursor, and the others go on.
//! 3. **Each mapped list** whose retry time has come: first a **pull** when it is due (the
//!    destination can be read, and `poll_interval_secs` passed since the last pull, or a
//!    watch event or a person asked), then a **push** when the list has changes not yet sent,
//!    or the pull changed something, or a ticked item's day is over. A destination that can be
//!    read is read in every direction: `send_and_ticks` and `send_only` take less from it, and
//!    a change made there that they do not take is overwritten by the push that follows.
//!
//! A burst of changes is sent together: when the loop sees new outbox rows it waits a moment
//! ([`COALESCE`]) for more before the step.
//!
//! # A push is a comparison, not a replay
//!
//! The list as it is now ([`crate::service::shopping::destination::wanted`]) is compared with
//! its links (what was last sent):
//!
//! * an open line without a link is created there (a ticked line without one is not: there is
//!   nothing to buy);
//! * a linked line whose title (compared as [`rules::same_title`] does), tick or description
//!   differs from what was sent is updated, the whole item;
//! * a link whose line was removed, cleared from the cart or joined into another is deleted
//!   there, when Simmer made the item (`owned`); an adopted item stays, and so does its link;
//! * with `keep_ticked_for_a_day`, an owned item ticked there for a day is deleted there; the
//!   line stays ticked in Simmer. Without it, a ticked item stays there, ticked, until the
//!   cart is cleared.
//!
//! The changes of a list go as one [`crate::shopping_sync::Batch`]. What worked is stored in
//! the links at once; what failed is retried by the next comparison, after a delay that
//! starts at 5 seconds and doubles up to 15 minutes (`failures`, `retry_at`, `last_error` on
//! the list's mapping). A list's changes count as sent (`pushed_change`) only when the whole
//! batch worked.
//!
//! # A pull
//!
//! What the destination answers is compared with the links by [`rules::decide`] and applied by
//! `AppService::shopping_apply_remote` in one transaction, which also stores the remote state
//! in the links, so nothing goes back. In `send_and_ticks` (titles) and `send_only` (titles and
//! ticks) the link takes the remote value without the line taking it, so the comparison that
//! follows finds a difference and sends Simmer's value again. `Gone` or `Conflict` from a push asks for a pull at the
//! next step (a second conflict in a row counts as a failure).
//!
//! # Tests
//!
//! [`Dispatcher::new`] takes where the current service comes from, and [`Clock`] lets a test
//! move time. A test calls [`Dispatcher::step`] (or [`Dispatcher::step_with`]) itself, so it
//! never sleeps.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::rules::{self, LinkAfter};
use super::{Batch, Capabilities, Create, Delete, Destination, DestinationSettings, Direction, ItemResult, ListContext, NewLists, Pulled, SyncError, Update, WatchEvent};
use crate::db::shopping as q;
use crate::db::shopping_sync::{self as sq, DestRow, LinkRow};
use crate::db::{self, Pool};
use crate::error::AppError;
use crate::service::live::Live;
use crate::service::shopping::destination::{ensure_identity, map_list, wanted, RemoteWork};
use crate::service::shopping::view;
use crate::service::AppService;

/// How often the loop looks at the outbox.
pub const TICK: Duration = Duration::from_secs(1);
/// How long the loop waits for more changes after it saw new ones.
pub const COALESCE: Duration = Duration::from_millis(400);
/// The longest one call to the destination may take.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// The first delay after a failure; it doubles up to [`MAX_RETRY`].
pub const FIRST_RETRY: Duration = Duration::from_secs(5);
pub const MAX_RETRY: Duration = Duration::from_secs(15 * 60);
/// How long a ticked item stays there with `keep_ticked_for_a_day`.
pub const KEEP_TICKED: chrono::Duration = chrono::Duration::days(1);
/// How often the old outbox rows and idempotency records are removed.
pub const PRUNE_EVERY: chrono::Duration = chrono::Duration::hours(1);
/// How often the ticked items' day is looked at when nothing else changed.
const EXPIRY_EVERY: chrono::Duration = chrono::Duration::minutes(1);
/// Outbox rows read at a time.
const PAGE: i64 = 500;
/// How long the dispatcher trusts that the stored destination identity is the one of its
/// settings before it reads it again (a user-state import may bring another one).
const IDENTITY_RECHECK: Duration = Duration::from_secs(60);

/// The delay before attempt `failures + 1`.
pub fn backoff(failures: i64) -> Duration {
    let n = failures.clamp(1, 20) as u32 - 1;
    FIRST_RETRY.saturating_mul(2u32.saturating_pow(n)).min(MAX_RETRY)
}

/// The dispatcher's time: the system's, or one a test sets.
#[derive(Clone, Default)]
pub struct Clock(Arc<Mutex<Option<DateTime<Utc>>>>);

impl Clock {
    /// The system's time.
    pub fn system() -> Self {
        Clock::default()
    }

    /// A clock that stands at `t` until it is moved.
    pub fn fixed(t: DateTime<Utc>) -> Self {
        Clock(Arc::new(Mutex::new(Some(t))))
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(Utc::now)
    }

    pub fn set(&self, t: DateTime<Utc>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
    }

    pub fn advance(&self, d: chrono::Duration) {
        let now = self.now();
        self.set(now + d);
    }
}

/// Where the dispatcher gets the current service (and with it the current settings).
pub type Source = Arc<dyn Fn() -> AppService + Send + Sync>;

/// What one step did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepReport {
    /// Why nothing was done: `off` (the switch), `none` (no destination), or why the
    /// destination cannot be built from the settings.
    pub idle: Option<String>,
    /// Outbox rows read.
    pub read: usize,
    /// Lists mapped because `new_lists = create`.
    pub mapped: Vec<Uuid>,
    /// Lists pulled, and pushed (a batch was sent).
    pub pulled: Vec<Uuid>,
    pub pushed: Vec<Uuid>,
    /// Lists that failed, with the sentence stored as their error.
    pub failed: Vec<(Uuid, String)>,
}

/// How a step treats the lists.
#[derive(Debug, Clone, Copy, Default)]
pub struct StepOptions {
    /// Pull every mapped list (whose direction takes something back), due or not.
    pub pull_all: bool,
    /// Do not wait for a list's retry time.
    pub ignore_retry: bool,
}

struct Built {
    settings: DestinationSettings,
    dest: Arc<dyn Destination>,
    watching: Vec<String>,
    watch: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Built {
    fn drop(&mut self) {
        if let Some(w) = self.watch.take() {
            w.abort();
        }
    }
}

/// The dispatcher (module documentation).
pub struct Dispatcher {
    source: Source,
    clock: Clock,
    built: Mutex<Option<Built>>,
    events_tx: mpsc::Sender<WatchEvent>,
    events_rx: Mutex<mpsc::Receiver<WatchEvent>>,
    /// When each list's ticked items were last looked at (`keep_ticked_for_a_day`).
    expiry_checked: Mutex<HashMap<Uuid, DateTime<Utc>>>,
    last_prune: Mutex<Option<DateTime<Utc>>>,
    /// The settings snapshot whose destination identity was last found stored (or stored),
    /// with that identity and when: [`ensure_identity`] is not asked again every second while
    /// the settings stay the same snapshot. Another snapshot (a settings change) asks again.
    identity_seen: Mutex<Option<(Arc<crate::config::Config>, String, std::time::Instant)>>,
    /// The mappings `(list, remote list)` the links were last cleaned for: links of remote lists
    /// no list is mapped to any more are deleted when the mappings change, not every second.
    mapped_seen: Mutex<Option<Vec<(Uuid, String)>>>,
    /// With no destination: the outbox id the cursor is known to stand at, so an idle step
    /// reads only the outbox's newest id.
    idle_cursor: Mutex<Option<i64>>,
}

/// A failure of one list: the sentence stored as its error.
type Fail = String;

fn db_fail(e: AppError) -> Fail {
    format!("the database: {e}")
}

fn sync_fail(e: SyncError) -> Fail {
    e.message
}

async fn timed<T>(f: impl std::future::Future<Output = Result<T, SyncError>>) -> Result<T, Fail> {
    match tokio::time::timeout(CALL_TIMEOUT, f).await {
        Ok(r) => r.map_err(sync_fail),
        Err(_) => Err(format!("the destination did not answer in {} seconds", CALL_TIMEOUT.as_secs())),
    }
}

impl Dispatcher {
    pub fn new(source: Source) -> Self {
        let (events_tx, events_rx) = mpsc::channel(64);
        Dispatcher {
            source,
            clock: Clock::system(),
            built: Mutex::new(None),
            events_tx,
            events_rx: Mutex::new(events_rx),
            expiry_checked: Mutex::new(HashMap::new()),
            last_prune: Mutex::new(None),
            identity_seen: Mutex::new(None),
            mapped_seen: Mutex::new(None),
            idle_cursor: Mutex::new(None),
        }
    }

    /// The dispatcher of a serving process: the settings of each step are the live ones.
    pub fn for_live(live: Live) -> Self {
        Self::new(Arc::new(move || live.current()))
    }

    /// Use this clock (tests).
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// One step with the default options.
    pub async fn step(&self) -> Result<StepReport, AppError> {
        self.step_with(StepOptions::default()).await
    }

    /// One step (module documentation). An `Err` is the database failing before any list was
    /// looked at; a list's own failure is in the report and stored with the list.
    pub async fn step_with(&self, opts: StepOptions) -> Result<StepReport, AppError> {
        let svc = (self.source)();
        let now = self.clock.now();
        let mut rep = StepReport::default();
        if !svc.cfg.shopping.enabled {
            self.forget();
            rep.idle = Some("off".into());
            return Ok(rep);
        }
        let s = svc.cfg.shopping_destination.clone();
        self.ensure_identity(&svc, &s).await?;
        let dest = match self.destination(&svc, &s) {
            Ok(Some(d)) => d,
            Ok(None) => {
                // Simmer only: nothing to send, now or later
                let mut c = db::acquire(&svc.pool).await?;
                let max = sq::outbox_max(&mut c).await?;
                let known = *self.idle_cursor.lock().unwrap_or_else(|e| e.into_inner());
                if known != Some(max) {
                    if sq::cursor_get(&mut c, sq::CONSUMER).await? != max {
                        sq::cursor_set(&mut c, sq::CONSUMER, max).await?;
                    }
                    *self.idle_cursor.lock().unwrap_or_else(|e| e.into_inner()) = Some(max);
                }
                rep.idle = Some("none".into());
                return Ok(rep);
            }
            Err(e) => {
                self.idle_cursor.lock().unwrap_or_else(|e| e.into_inner()).take();
                rep.idle = Some(e);
                return Ok(rep);
            }
        };
        // the cursor moves from here on: what an idle step knew of it no longer holds
        self.idle_cursor.lock().unwrap_or_else(|e| e.into_inner()).take();
        let caps = dest.capabilities();
        let dir = s.direction_for(&caps);
        self.read_outbox(&svc, &s, &dest, &caps, &mut rep).await?;
        let dests = {
            let mut c = db::acquire(&svc.pool).await?;
            let dests = sq::dests(&mut c).await?;
            // the links of remote lists no list is mapped to any more (a deleted list's mapping
            // goes with the list): only when the mappings changed since the last cleaning (and
            // once an hour, `prune_if_due`)
            let mut now_mapped: Vec<(Uuid, String)> = dests.iter().map(|d| (d.list_id, d.remote_list.clone())).collect();
            now_mapped.sort();
            let changed = self.mapped_seen.lock().unwrap_or_else(|e| e.into_inner()).as_ref() != Some(&now_mapped);
            if changed {
                sq::links_delete_unmapped(&mut c).await?;
                *self.mapped_seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(now_mapped);
            }
            dests
        };
        self.ensure_watch(&dests);
        let (soon, soon_all) = self.take_events();
        let poll = chrono::Duration::seconds(s.poll_interval_secs as i64);
        for d in &dests {
            if !opts.ignore_retry && d.retry_at.is_some_and(|t| t > now) {
                continue;
            }
            let pull_due = caps.two_way && (opts.pull_all || d.pull_now || soon_all || soon.contains(&d.remote_list) || d.last_pull_at.is_none_or(|t| now - t >= poll));
            let push_due = d.dirty_change > d.pushed_change || (s.keep_ticked_for_a_day && self.expiry_due(d.list_id, now));
            if !pull_due && !push_due {
                if d.pull_now {
                    let mut c = db::acquire(&svc.pool).await?;
                    sq::dest_pull_done(&mut c, d.list_id).await?;
                }
                continue;
            }
            match self.sync_one(&svc, dest.as_ref(), &s, &caps, dir, d, pull_due, push_due, now).await {
                Ok((pulled, pushed)) => {
                    if pulled {
                        rep.pulled.push(d.list_id);
                    }
                    if pushed {
                        rep.pushed.push(d.list_id);
                    }
                }
                Err(why) => {
                    let failures = d.failures + 1;
                    let retry = now + chrono::Duration::from_std(backoff(failures)).unwrap_or(KEEP_TICKED);
                    tracing::warn!(target: "simmer::shopping", list = %d.list_id, failures, retry_at = %retry, error = %why, "shopping destination: the list could not be kept in step");
                    let mut c = db::acquire(&svc.pool).await?;
                    sq::dest_failed(&mut c, d.list_id, &why, failures, retry).await?;
                    rep.failed.push((d.list_id, why));
                }
            }
        }
        Ok(rep)
    }

    /// Drop the built destination (and its watch).
    fn forget(&self) {
        self.built.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.idle_cursor.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    /// [`ensure_identity`], read again only when the settings snapshot changed (or after
    /// [`IDENTITY_RECHECK`]): the step of an unchanged server reads no setting for it.
    async fn ensure_identity(&self, svc: &AppService, s: &DestinationSettings) -> Result<(), AppError> {
        let id = s.identity();
        {
            let seen = self.identity_seen.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cfg, known, at)) = seen.as_ref() {
                if Arc::ptr_eq(cfg, &svc.cfg) && *known == id && at.elapsed() < IDENTITY_RECHECK {
                    return Ok(());
                }
            }
        }
        if ensure_identity(&svc.pool, s).await? {
            // every mapping and link is gone
            self.mapped_seen.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        *self.identity_seen.lock().unwrap_or_else(|e| e.into_inner()) = Some((svc.cfg.clone(), id, std::time::Instant::now()));
        Ok(())
    }

    /// The destination of these settings, built once per settings (the service's shared one,
    /// [`AppService::shopping_dest`], so the endpoints and the dispatcher use one HTTP client).
    fn destination(&self, svc: &AppService, s: &DestinationSettings) -> Result<Option<Arc<dyn Destination>>, String> {
        let mut b = self.built.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(x) = b.as_ref().filter(|x| x.settings == *s) {
            return Ok(Some(x.dest.clone()));
        }
        b.take();
        match svc.shopping_dest.get(s)? {
            Some(d) => {
                *b = Some(Built { settings: s.clone(), dest: d.clone(), watching: vec![], watch: None });
                Ok(Some(d))
            }
            None => Ok(None),
        }
    }

    /// Watch the mapped remote lists when the type can tell about changes; again when the
    /// mapped lists change.
    fn ensure_watch(&self, dests: &[DestRow]) {
        let mut b = self.built.lock().unwrap_or_else(|e| e.into_inner());
        let Some(x) = b.as_mut() else { return };
        if !x.dest.capabilities().push_changes {
            return;
        }
        let mut lists: Vec<String> = dests.iter().map(|d| d.remote_list.clone()).collect();
        lists.sort();
        if lists == x.watching && (lists.is_empty() || x.watch.as_ref().is_some_and(|w| !w.is_finished())) {
            return;
        }
        if let Some(w) = x.watch.take() {
            w.abort();
        }
        x.watching = lists.clone();
        if lists.is_empty() {
            return;
        }
        if let Some(fut) = x.dest.clone().watch(lists, self.events_tx.clone()) {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                x.watch = Some(rt.spawn(fut));
            }
        }
    }

    /// The remote lists a watch said changed since the last step (and whether it could not say
    /// which).
    fn take_events(&self) -> (HashSet<String>, bool) {
        let mut rx = self.events_rx.lock().unwrap_or_else(|e| e.into_inner());
        let mut set = HashSet::new();
        let mut all = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                WatchEvent::Changed(l) => {
                    set.insert(l);
                }
                WatchEvent::Any => all = true,
            }
        }
        (set, all)
    }

    fn expiry_due(&self, list: Uuid, now: DateTime<Utc>) -> bool {
        let mut m = self.expiry_checked.lock().unwrap_or_else(|e| e.into_inner());
        match m.get(&list) {
            Some(t) if now - *t < EXPIRY_EVERY => false,
            _ => {
                m.insert(list, now);
                true
            }
        }
    }

    /// Read the outbox after the cursor: mark the mapped lists, map new lists when asked to.
    async fn read_outbox(&self, svc: &AppService, s: &DestinationSettings, dest: &Arc<dyn Destination>, caps: &Capabilities, rep: &mut StepReport) -> Result<(), AppError> {
        let mut c = db::acquire(&svc.pool).await?;
        let mut cursor = sq::cursor_get(&mut c, sq::CONSUMER).await?;
        loop {
            let rows = sq::outbox_after(&mut c, cursor, PAGE).await?;
            let Some(last) = rows.last().map(|r| r.0) else { break };
            let mut per_list: HashMap<Uuid, i64> = HashMap::new();
            let mut created: Vec<Uuid> = vec![];
            for (id, list, change) in &rows {
                let e = per_list.entry(*list).or_default();
                *e = (*e).max(*id);
                if change["kind"] == "list_created" {
                    created.push(*list);
                }
            }
            if s.new_lists == NewLists::Create {
                for l in created {
                    match self.map_new(&svc.pool, dest.as_ref(), caps, l).await {
                        Ok(true) => rep.mapped.push(l),
                        Ok(false) => {}
                        Err(e) => tracing::warn!(target: "simmer::shopping", list = %l, error = %e, "shopping destination: a new list could not be made there"),
                    }
                }
            }
            for (list, id) in per_list {
                sq::dest_mark_dirty(&mut c, list, id).await?;
            }
            sq::cursor_set(&mut c, sq::CONSUMER, last).await?;
            cursor = last;
            rep.read += rows.len();
            if (rows.len() as i64) < PAGE {
                break;
            }
        }
        Ok(())
    }

    /// Map a list created in Simmer (`new_lists = create`). False when the type cannot make
    /// lists, or the list is gone or mapped already.
    async fn map_new(&self, pool: &Pool, dest: &dyn Destination, caps: &Capabilities, list_id: Uuid) -> Result<bool, String> {
        let list = {
            let mut c = db::acquire(pool).await.map_err(|e| e.to_string())?;
            if sq::dest_get(&mut c, list_id).await.map_err(|e| e.to_string())?.is_some() {
                return Ok(false);
            }
            match q::list_get(&mut c, list_id, false).await.map_err(|e| e.to_string())? {
                Some(l) => l,
                None => return Ok(false),
            }
        };
        let (remote, name) = if !caps.lists {
            (list.id.to_string(), list.name.clone())
        } else if caps.create_lists {
            let made = timed(dest.create_list(&list.name)).await?;
            (made.id, made.name)
        } else {
            return Ok(false);
        };
        map_list(pool, list.id, &remote, Some(&name)).await.map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// Pull and push one list. `(pulled, pushed)`.
    #[allow(clippy::too_many_arguments)]
    async fn sync_one(
        &self,
        svc: &AppService,
        dest: &dyn Destination,
        s: &DestinationSettings,
        caps: &Capabilities,
        dir: Direction,
        d: &DestRow,
        pull_due: bool,
        mut push_due: bool,
        now: DateTime<Utc>,
    ) -> Result<(bool, bool), Fail> {
        if pull_due && self.pull_list(svc, dest, s, caps, dir, d, now).await? {
            push_due = true;
        }
        let pushed = if push_due { self.push_list(svc, dest, s, caps, dir, d, now).await? } else { false };
        Ok((pull_due, pushed))
    }

    /// Pull one list and apply what changed there. True when anything was applied.
    #[allow(clippy::too_many_arguments)]
    async fn pull_list(&self, svc: &AppService, dest: &dyn Destination, s: &DestinationSettings, caps: &Capabilities, dir: Direction, d: &DestRow, now: DateTime<Utc>) -> Result<bool, Fail> {
        let pulled = timed(dest.pull(&d.remote_list, d.sync_cursor.as_deref())).await?;
        let mut c = db::acquire(&svc.pool).await.map_err(db_fail)?;
        let (changed, deleted, everything, cursor) = match pulled {
            Pulled::Unchanged { cursor } => {
                sq::dest_pulled(&mut c, d.list_id, cursor.as_deref().or(d.sync_cursor.as_deref()), now).await.map_err(db_fail)?;
                return Ok(false);
            }
            Pulled::Everything { items, cursor } => (items, vec![], true, cursor),
            Pulled::Changes { changed, deleted, cursor } => (changed, deleted, false, cursor),
        };
        let Some(list) = q::list_get(&mut c, d.list_id, false).await.map_err(db_fail)? else { return Ok(false) };
        let (lines, aisles) = wanted(&mut c, &list, s, caps, svc.cfg.shopping.unit_hint).await.map_err(db_fail)?;
        let local: HashMap<Uuid, rules::Local> = lines.iter().map(|w| (w.item_id, w.local())).collect();
        let links = sq::links_of(&mut c, &d.remote_list).await.map_err(db_fail)?;
        drop(c);
        let by_remote: HashMap<&str, &LinkRow> = links.iter().map(|l| (l.remote_id.as_str(), l)).collect();
        let mut work = RemoteWork::default();
        let mut decide = |l: &LinkRow, r: Option<&super::RemoteItem>| {
            let dec = rules::decide(l, r, local.get(&l.item_id), dir, &aisles, now);
            work.decisions.push((l.clone(), dec));
        };
        if everything {
            let remote: HashMap<&str, &super::RemoteItem> = changed.iter().map(|r| (r.id.as_str(), r)).collect();
            for l in &links {
                decide(l, remote.get(l.remote_id.as_str()).copied());
            }
        } else {
            for r in &changed {
                if let Some(l) = by_remote.get(r.id.as_str()) {
                    decide(l, Some(r));
                }
            }
            for id in &deleted {
                if let Some(l) = by_remote.get(id.as_str()) {
                    decide(l, None);
                }
            }
        }
        work.adopt = changed.iter().filter(|r| !by_remote.contains_key(r.id.as_str()) && rules::adopt(r, dir)).cloned().collect();
        let applied = if work.is_empty() {
            Default::default()
        } else {
            svc.shopping_apply_remote(d.list_id, dest.kind(), &d.remote_list, &work, &aisles, now).await.map_err(db_fail)?
        };
        let mut c = db::acquire(&svc.pool).await.map_err(db_fail)?;
        sq::dest_pulled(&mut c, d.list_id, cursor.as_deref(), now).await.map_err(db_fail)?;
        // a link dropped (deleted there, not taken back) may need its line made there again; a
        // link that took a remote edit Simmer does not take back needs Simmer's state sent again
        let dropped = work.decisions.iter().any(|(_, dec)| dec.link == LinkAfter::Drop);
        let overwrite = dir != Direction::TwoWay
            && work.decisions.iter().any(|(old, dec)| matches!(&dec.link, LinkAfter::Keep(n) if n.pushed_title != old.pushed_title || n.pushed_checked != old.pushed_checked));
        Ok(applied.lines() > 0 || dropped || overwrite)
    }

    /// Compare one list with its links and send what differs. True when a batch was sent.
    #[allow(clippy::too_many_arguments)]
    async fn push_list(&self, svc: &AppService, dest: &dyn Destination, s: &DestinationSettings, caps: &Capabilities, dir: Direction, d: &DestRow, now: DateTime<Utc>) -> Result<bool, Fail> {
        let mut c = db::acquire(&svc.pool).await.map_err(db_fail)?;
        // what this push covers: the changes seen until now
        let target = sq::dest_get(&mut c, d.list_id).await.map_err(db_fail)?.map(|x| x.dirty_change).unwrap_or(d.dirty_change);
        let Some(list) = q::list_get(&mut c, d.list_id, false).await.map_err(db_fail)? else { return Ok(false) };
        let (lines, _) = wanted(&mut c, &list, s, caps, svc.cfg.shopping.unit_hint).await.map_err(db_fail)?;
        let links = sq::links_of(&mut c, &d.remote_list).await.map_err(db_fail)?;
        let mut batch = diff(&lines, &links, s.keep_ticked_for_a_day, now);
        let sends_anyway = caps.whole_list && target > d.pushed_change;
        if batch.is_empty() && !sends_anyway {
            sq::dest_pushed(&mut c, d.list_id, target, None).await.map_err(db_fail)?;
            return Ok(false);
        }
        if caps.whole_list {
            let detail = view::detail(&mut c, &list, svc.cfg.shopping.unit_hint).await.map_err(db_fail)?;
            batch.context = Some(ListContext { detail, change: target, changed_item_ids: batch.item_ids() });
        }
        drop(c);
        let outcome = timed(dest.push(&d.remote_list, &batch)).await?;
        // store what worked, in one transaction
        let mut errors: Vec<String> = vec![];
        let mut need_pull = false;
        let mut again = false;
        let failed = |r: Option<&ItemResult>| r.cloned().unwrap_or(ItemResult::Failed("the destination gave no answer for this item".into()));
        let mut tx = db::begin(&svc.pool).await.map_err(db_fail)?;
        for (i, c) in batch.creates.iter().enumerate() {
            match failed(outcome.creates.get(i)) {
                ItemResult::Done { remote_id, etag } => {
                    let l = LinkRow {
                        item_id: c.item_id,
                        remote_list: d.remote_list.clone(),
                        remote_id,
                        remote_etag: etag,
                        pushed_title: c.item.title.clone(),
                        pushed_checked: c.item.checked,
                        pushed_note: c.item.description.clone(),
                        pushed_category: c.item.category.clone(),
                        remote_checked_at: c.item.checked.then_some(now),
                        owned: true,
                    };
                    sq::link_save(&mut tx, &l, now).await.map_err(db_fail)?;
                }
                ItemResult::Failed(m) => errors.push(format!("{:?}: {m}", c.item.title)),
                other => errors.push(format!("{:?}: the destination answered {other:?} to a new item", c.item.title)),
            }
        }
        let by_item: HashMap<Uuid, &LinkRow> = links.iter().map(|l| (l.item_id, l)).collect();
        for (i, u) in batch.updates.iter().enumerate() {
            let Some(old) = by_item.get(&u.item_id) else { continue };
            match failed(outcome.updates.get(i)) {
                ItemResult::Done { etag, .. } => {
                    let mut l = (*old).clone();
                    l.remote_etag = etag.or(l.remote_etag);
                    l.pushed_title = u.item.title.clone();
                    l.pushed_note = u.item.description.clone();
                    l.pushed_category = u.item.category.clone();
                    l.remote_checked_at = if u.item.checked { old.remote_checked_at.filter(|_| old.pushed_checked).or(Some(now)) } else { None };
                    l.pushed_checked = u.item.checked;
                    sq::link_save(&mut tx, &l, now).await.map_err(db_fail)?;
                }
                ItemResult::Gone if dir == Direction::TwoWay => need_pull = true,
                ItemResult::Gone => {
                    // deleted there and not taken back: made again at the next comparison
                    sq::link_delete(&mut tx, u.item_id).await.map_err(db_fail)?;
                    again = true;
                }
                ItemResult::Conflict => need_pull = true,
                ItemResult::Failed(m) => errors.push(format!("{:?}: {m}", u.item.title)),
            }
        }
        for (i, x) in batch.deletes.iter().enumerate() {
            match failed(outcome.deletes.get(i)) {
                ItemResult::Done { .. } | ItemResult::Gone => {
                    sq::link_delete_remote(&mut tx, &d.remote_list, &x.remote_id).await.map_err(db_fail)?;
                }
                ItemResult::Conflict => need_pull = true,
                ItemResult::Failed(m) => errors.push(format!("{}: {m}", x.remote_id)),
            }
        }
        db::commit(tx).await.map_err(db_fail)?;
        let mut c = db::acquire(&svc.pool).await.map_err(db_fail)?;
        if let Some(first) = errors.first() {
            let more = if errors.len() > 1 { format!(" (and {} more)", errors.len() - 1) } else { String::new() };
            sq::dest_pushed_partly(&mut c, d.list_id, now).await.map_err(db_fail)?;
            return Err(format!("{} of {} changes failed: {first}{more}", errors.len(), batch.len()));
        }
        if need_pull {
            if d.pull_now {
                return Err("an item changed there while Simmer was sending; Simmer reads it again".into());
            }
            sq::dest_request(&mut c, d.list_id, target).await.map_err(db_fail)?;
            sq::dest_pushed_partly(&mut c, d.list_id, now).await.map_err(db_fail)?;
            return Ok(true);
        }
        if again {
            sq::dest_pushed_partly(&mut c, d.list_id, now).await.map_err(db_fail)?;
            return Ok(true);
        }
        sq::dest_pushed(&mut c, d.list_id, target, Some(now)).await.map_err(db_fail)?;
        Ok(true)
    }

    /// Remove old outbox rows and idempotency records (of the lists and the meal plan), and the
    /// meal plan's removed entries, once an hour, whether or not shopping lists are on.
    pub async fn prune_if_due(&self, svc: &AppService) {
        let now = self.clock.now();
        {
            let mut last = self.last_prune.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|t| now - t < PRUNE_EVERY) {
                return;
            }
            *last = Some(now);
        }
        match svc.shopping_prune().await {
            Ok((rows, records)) if rows + records > 0 => tracing::debug!(target: "simmer::shopping", rows, records, "shopping: old outbox rows and write records removed"),
            Ok(_) => {}
            Err(e) => tracing::warn!(target: "simmer::shopping", error = %e, "shopping: old outbox rows could not be removed"),
        }
        // the meal plan's entries removed more than a day ago (its write records are pruned
        // with the lists' above: they share the table); whether or not the plan is on
        match svc.meal_plan_prune().await {
            Ok(n) if n > 0 => tracing::debug!(target: "simmer::meal_plan", entries = n, "meal plan: removed entries deleted"),
            Ok(_) => {}
            Err(e) => tracing::warn!(target: "simmer::meal_plan", error = %e, "meal plan: removed entries could not be deleted"),
        }
        // links left behind by a write that raced a list's deletion (the step cleans them only
        // when the mappings change)
        let swept = match db::acquire(&svc.pool).await {
            Ok(mut c) => sq::links_delete_unmapped(&mut c).await,
            Err(e) => Err(e),
        };
        if let Err(e) = swept {
            tracing::warn!(target: "simmer::shopping", error = %e, "shopping: links of unmapped lists could not be removed");
        }
    }

    /// The loop of a serving process (module documentation). Never ends.
    pub async fn run(&self) {
        let mut seen: Option<i64> = None;
        let mut last_error: Option<String> = None;
        loop {
            tokio::time::sleep(TICK).await;
            let svc = (self.source)();
            self.prune_if_due(&svc).await;
            if svc.cfg.shopping.enabled && !svc.cfg.shopping_destination.is_none() {
                // a burst of changes goes together: wait a moment after new rows
                if let Ok(mut c) = db::acquire(&svc.pool).await {
                    if let Ok(max) = sq::outbox_max(&mut c).await {
                        if seen.is_some_and(|s| s != max) {
                            drop(c);
                            tokio::time::sleep(COALESCE).await;
                        }
                        seen = Some(max);
                    }
                }
            }
            let problem = match self.step().await {
                Ok(rep) => rep.idle.filter(|i| i != "off" && i != "none"),
                Err(e) => Some(format!("the database: {e}")),
            };
            if problem != last_error {
                if let Some(p) = &problem {
                    tracing::warn!(target: "simmer::shopping", error = %p, "shopping destination: nothing can be sent");
                }
                last_error = problem;
            }
        }
    }
}

/// What to send for one list: the comparison of the module documentation.
pub fn diff(lines: &[crate::service::shopping::destination::Wanted], links: &[LinkRow], keep_ticked_for_a_day: bool, now: DateTime<Utc>) -> Batch {
    let by_item: HashMap<Uuid, &LinkRow> = links.iter().map(|l| (l.item_id, l)).collect();
    let mut batch = Batch::default();
    let mut live: HashSet<Uuid> = HashSet::new();
    for w in lines.iter().filter(|w| !w.removed) {
        live.insert(w.item_id);
        match by_item.get(&w.item_id) {
            None if !w.checked => batch.creates.push(Create { item_id: w.item_id, item: w.out.clone() }),
            None => {}
            Some(l) => {
                let day_over = l.pushed_checked && l.remote_checked_at.is_some_and(|t| now - t >= KEEP_TICKED);
                if keep_ticked_for_a_day && w.checked && l.owned && day_over {
                    batch.deletes.push(Delete { item_id: Some(w.item_id), remote_id: l.remote_id.clone(), etag: l.remote_etag.clone() });
                } else if !rules::same_title(&w.out.title, &l.pushed_title) || w.checked != l.pushed_checked || w.out.description != l.pushed_note
                    // the aisle of an item Simmer made (an adopted item's category is left alone until something else changes)
                    || (l.owned && w.out.category != l.pushed_category)
                {
                    batch.updates.push(Update { item_id: w.item_id, remote_id: l.remote_id.clone(), etag: l.remote_etag.clone(), item: w.out.clone() });
                }
            }
        }
    }
    for l in links.iter().filter(|l| l.owned && !live.contains(&l.item_id)) {
        let item_id = lines.iter().any(|w| w.item_id == l.item_id).then_some(l.item_id);
        batch.deletes.push(Delete { item_id, remote_id: l.remote_id.clone(), etag: l.remote_etag.clone() });
    }
    batch
}

/// Start the dispatcher of this serving process (once; a second call does nothing).
pub fn start(live: &Live) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let d = Arc::new(Dispatcher::for_live(live.clone()));
    tokio::spawn(async move { d.run().await });
    tracing::debug!(target: "simmer::shopping", "shopping destination dispatcher started");
}
