//! Import from web addresses (docs/BACKUP.md, "From web addresses"): a list of recipe page
//! addresses is read by the drafter of `POST /api/recipes/draft` (the page's schema.org data
//! without AI, else the AI model) and every recipe found is staged in the Import staging area
//! like a converted recipe (`converted.format` `web-page`), so the preview, the matches, the
//! choices and the apply step are the ones of every other Import.
//!
//! Reading is slow (fetching, and the AI model answers one request at a time), so the web
//! route starts one background task per batch and answers at once; the client polls
//! `GET /api/backup/import/{id}/progress`. Up to [`READERS`] addresses are read at the same
//! time on the whole server, at most [`PER_HOST`] of them from the same host, and only one
//! AI request of an import runs at a time ([`UrlJobs::ai`]): an address whose page has
//! recipe data needs no AI and does not wait for one that does. Results keep the order of the
//! list. When the AI is busy with something else, the address is tried again a few times with
//! growing waits before it is marked as failed. `DELETE /api/backup/import/{id}` aborts the
//! task and removes the directory; a batch not finished within `IMPORT_STAGING_TTL_SECS` of
//! its start is stopped and removed by the sweep, and so is one whose task is gone (the server
//! restarted).
//!
//! The progress of a running batch lives in memory ([`Live`]) and is answered from there by
//! the process that reads the batch; `progress.json` is written from it at most once every
//! [`FLUSH_EVERY`] while it changes, and always at the end. Another process (a second server
//! on the same data directory, `simmer import`) only sees `progress.json`: its owner (written
//! before the batch starts), its start time and its file time (the heartbeat for the sweep's
//! [`crate::backup::READER_GRACE`]).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::AppService;
use crate::backup::{replace_private, Pending, Staged, WebItem, WebRecipe, PROGRESS_FILE};
use crate::draft::fetch::{self, FetchSettings};
use crate::draft::{DraftAnswer, DraftRequest};
use crate::error::{AppError, AppResult};
use crate::images::{self, MediaType, PicturePath};

/// How often an address is tried while the AI answers another request.
const BUSY_TRIES: u32 = 5;
/// The first wait after a busy answer; doubled after each.
const BUSY_FIRST_WAIT: Duration = Duration::from_secs(3);
/// Time limit of the address check (name lookups) before a batch starts, for all lookups
/// together.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Most name lookups at the same time while a list is checked (each takes a thread of the
/// blocking pool until the system resolver answers).
const LOOKUPS: usize = 16;
/// Most addresses read at the same time on the whole server.
pub(crate) const READERS: usize = 5;
/// Most addresses of one host read at the same time on the whole server: one request at a
/// time per address (the page, then its picture), so never more than two requests in flight
/// to one site, which is less than one browser tab loading a page.
pub(crate) const PER_HOST: usize = 2;
/// How often the progress of a running batch is written to `progress.json` (when it changed).
const FLUSH_EVERY: Duration = Duration::from_secs(1);
/// Longest piece of an address quoted in an error message.
const SHOWN_CHARS: usize = 200;
/// The note of an address given twice.
const DUPLICATE: &str = "the same address is in the list more than once; it was read once";

/// The background readers of the batches in progress, by upload id, and what every reader
/// shares: the AI turn, the reader places and the places per host.
pub(crate) struct UrlJobs {
    jobs: Mutex<HashMap<String, Job>>,
    /// One AI request of an import at a time on the whole server (a video address holds it for
    /// the whole address).
    ai: Arc<Semaphore>,
    /// [`READERS`].
    readers: Arc<Semaphore>,
    /// [`PER_HOST`] places per host name; an entry nobody holds or waits for is dropped.
    hosts: Mutex<HashMap<String, Arc<Semaphore>>>,
}

struct Job {
    abort: tokio::task::AbortHandle,
    live: Arc<Live>,
}

impl Default for UrlJobs {
    fn default() -> Self {
        UrlJobs { jobs: Mutex::default(), ai: Arc::new(Semaphore::new(1)), readers: Arc::new(Semaphore::new(READERS)), hosts: Mutex::default() }
    }
}

impl UrlJobs {
    pub(crate) fn is_live(&self, id: &str) -> bool {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).contains_key(id)
    }

    fn live(&self, id: &str) -> Option<Arc<Live>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).get(id).map(|j| j.live.clone())
    }

    /// Stop the reader of `id`, if there is one.
    pub(crate) fn abort(&self, id: &str) {
        let job = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        if let Some(j) = job {
            j.abort.abort();
            // its readers are tasks of their own: stopped now, not when the batch's task is dropped
            j.live.cancel();
        }
    }

    fn finished(&self, id: &str) {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }

    /// A place to read from `host` (waits while [`PER_HOST`] addresses of it are read).
    async fn host_place(&self, host: &str) -> Option<OwnedSemaphorePermit> {
        let sem = {
            let mut hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
            hosts.retain(|_, s| Arc::strong_count(s) > 1);
            hosts.entry(host.to_string()).or_insert_with(|| Arc::new(Semaphore::new(PER_HOST))).clone()
        };
        sem.acquire_owned().await.ok()
    }
}

/// Unregisters a batch's reader however its task ends (finished, failed, aborted, panicked).
struct Unregister(Arc<UrlJobs>, String);

impl Drop for Unregister {
    fn drop(&mut self) {
        self.0.finished(&self.1);
    }
}

/// The progress of a batch being read in this process: what `url_import_progress` answers
/// here, and what is written to `progress.json`.
struct Live {
    principal: String,
    progress: Mutex<UrlProgress>,
    /// Counts the changes, so the writer knows whether there is something new to write.
    changes: AtomicU64,
    /// The tasks reading its addresses; `None` once the batch is cancelled.
    readers: Mutex<Option<HashMap<tokio::task::Id, tokio::task::AbortHandle>>>,
    /// The reading ended and the batch is being staged. Staging that fails removes the
    /// directory before the failed progress is written back into it: in between, a missing
    /// `progress.json` does not mean that another process discarded the batch.
    finishing: AtomicBool,
}

impl Live {
    fn new(principal: String, progress: UrlProgress) -> Self {
        Live { principal, progress: Mutex::new(progress), changes: AtomicU64::new(0), readers: Mutex::new(Some(HashMap::new())), finishing: AtomicBool::new(false) }
    }

    /// A reader started (stopped at once when the batch is cancelled already).
    fn reader_started(&self, h: tokio::task::AbortHandle) {
        match self.readers.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            Some(m) => {
                m.insert(h.id(), h);
            }
            None => h.abort(),
        }
    }

    fn reader_ended(&self, id: tokio::task::Id) {
        if let Some(m) = self.readers.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            m.remove(&id);
        }
    }

    /// Stop every reader, and any started later.
    fn cancel(&self) {
        let readers = self.readers.lock().unwrap_or_else(|e| e.into_inner()).take();
        for h in readers.into_iter().flat_map(|m| m.into_values()) {
            h.abort();
        }
    }

    fn update<R>(&self, f: impl FnOnce(&mut UrlProgress) -> R) -> R {
        let mut p = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let r = f(&mut p);
        self.changes.fetch_add(1, Ordering::SeqCst);
        r
    }

    fn snapshot(&self) -> UrlProgress {
        self.progress.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Write the progress to `path`, off the async workers. An error (the directory was
    /// removed) is ignored: the reader notices at its next address.
    async fn write(&self, path: &Path) {
        let (principal, p, path) = (self.principal.clone(), self.snapshot(), path.to_path_buf());
        let _ = tokio::task::spawn_blocking(move || save(&path, &principal, &p)).await;
    }
}

/// What the drafter does differently while it reads an address of a batch (see
/// [`import_read`]): it takes the import's AI turn before every AI request, computes no
/// preview (the batch does not use it), and keeps the page's picture here instead of in the
/// pending area.
pub(crate) struct ImportRead {
    /// Taken before each AI request; `None` when the reader holds it already (a video).
    ai: Option<Arc<Semaphore>>,
    /// The page's picture (path and bytes) when the collection does not have it yet.
    picture: Mutex<Option<(PicturePath, Vec<u8>)>>,
}

tokio::task_local! {
    static IMPORT_READ: Arc<ImportRead>;
}

/// The batch reading the current address, when the drafter runs for one.
pub(crate) fn import_read() -> Option<Arc<ImportRead>> {
    IMPORT_READ.try_with(Arc::clone).ok()
}

impl ImportRead {
    /// Wait for the import's AI turn (nothing when the reader holds it already).
    pub(crate) async fn ai_turn(&self) -> AppResult<Option<OwnedSemaphorePermit>> {
        match &self.ai {
            Some(s) => s.clone().acquire_owned().await.map(Some).map_err(|_| AppError::Unavailable("the server is shutting down".into())),
            None => Ok(None),
        }
    }
}

impl AppService {
    /// The picture of a page read for a batch: the checks of an upload (`images::check_upload`:
    /// not empty, `IMAGE_MAX_BYTES`, the type by its magic number, a readable header) on the
    /// fetched bytes, without the base64 round trip and without the pending area. Kept with
    /// the batch unless the collection has it already (then the reference stays, as for an
    /// upload). Returns the repository path.
    pub(crate) async fn import_picture(&self, read: &ImportRead, mt: MediaType, bytes: Vec<u8>) -> AppResult<String> {
        let max = self.cfg.images.max_bytes;
        if bytes.is_empty() {
            return Err(AppError::BadRequest("picture is empty".into()));
        }
        if bytes.len() > max {
            return Err(AppError::PayloadTooLarge(format!("picture is {} bytes; the limit is {max} bytes", bytes.len())));
        }
        let (bytes, hash) = tokio::task::spawn_blocking(move || -> AppResult<(Vec<u8>, String)> {
            match images::sniff(&bytes) {
                Some(found) if found == mt => {}
                Some(found) => return Err(AppError::BadRequest(format!("picture: declared {} but the file is {}", mt.mime(), found.mime()))),
                None => return Err(AppError::BadRequest("picture: the data is not a JPEG, PNG or WebP picture".into())),
            }
            images::dimensions(&bytes).ok_or_else(|| AppError::BadRequest("picture: the picture's header cannot be read (width and height)".into()))?;
            // like an upload: stored without its hidden data, named after the cleaned file
            let bytes = images::without_hidden_data(bytes, "picture")?;
            let hash = images::content_hash(&bytes);
            Ok((bytes, hash))
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;
        let path = PicturePath::full(&hash, mt);
        let repo_path = path.repo_path();
        if crate::db::image_file(&self.pool, &repo_path).await?.is_none() {
            *read.picture.lock().unwrap_or_else(|e| e.into_inner()) = Some((path, bytes));
        }
        Ok(repo_path)
    }
}

/// One address of a batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlItem {
    pub url: String,
    /// `waiting`, `reading`, `done` or `failed`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `structured_data` or `ai`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The progress of a batch (`GET /api/backup/import/{id}/progress`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlProgress {
    /// `reading`, `ready` (staged: go on with `POST /api/backup/import/{id}`), `failed` or
    /// `cancelled`.
    pub state: String,
    /// Addresses finished (read or failed), in any order.
    pub done: usize,
    pub total: usize,
    /// An address being read (the first of the list among those being read); `null` when none
    /// is.
    pub current: Option<String>,
    pub items: Vec<UrlItem>,
    /// Addresses given more than once (read once; skipped items in the report).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub duplicates: Vec<String>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    /// Why the batch failed (`state: failed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl UrlProgress {
    fn new(urls: &[String], duplicates: Vec<String>) -> Self {
        UrlProgress {
            state: "reading".into(),
            done: 0,
            total: urls.len(),
            current: None,
            items: urls.iter().map(|u| UrlItem { url: u.clone(), status: "waiting".into(), title: None, method: None, reason: None }).collect(),
            duplicates,
            started_at: Utc::now(),
            finished_at: None,
            error: None,
        }
    }

    /// Item `i` is being read.
    fn started(&mut self, i: usize) {
        self.items[i].status = "reading".into();
        self.name_current();
    }

    /// Item `i` is finished (its status set): count it.
    fn finished(&mut self, i: usize) {
        debug_assert!(self.items[i].status == "done" || self.items[i].status == "failed");
        self.done += 1;
        self.name_current();
    }

    /// `current`: the first address of the list among those being read.
    fn name_current(&mut self) {
        self.current = self.items.iter().find(|x| x.status == "reading").map(|x| x.url.clone());
    }
}

/// `progress.json`: the progress and who started the batch (only they may see it).
#[derive(Debug, Serialize, Deserialize)]
struct ProgressFile {
    principal: String,
    #[serde(flatten)]
    progress: UrlProgress,
}

fn save(path: &Path, principal: &str, p: &UrlProgress) -> std::io::Result<()> {
    let f = ProgressFile { principal: principal.to_string(), progress: p.clone() };
    let bytes = serde_json::to_vec(&f).map_err(std::io::Error::other)?;
    replace_private(path, &bytes)
}

fn shown(u: &str) -> String {
    let s: String = u.chars().take(SHOWN_CHARS).collect();
    if s.len() < u.len() { format!("{s}...") } else { s }
}

/// The reason of an address that needs the AI model, in a batch started by a visitor without
/// the `ai` group ([`crate::features::AiSwitches::drafts_withheld`]).
const NEEDS_AI_GROUP: &str = "this address can only be read with the AI model, which you may not use on this server (access group ai)";

/// An error of one address as the reason of its failed item.
fn reason_of(e: &AppError) -> String {
    let m = e.to_string();
    let m = m.trim();
    if m.is_empty() { "the page could not be read".into() } else { m.to_string() }
}

/// What the address check looks up once: a host and a port.
type HostKey = (url::Host<String>, u16);

fn host_key(u: &str) -> Option<HostKey> {
    let url = url::Url::parse(u).ok()?;
    let host = url.host()?.to_owned();
    Some((host, url.port_or_known_default().unwrap_or(80)))
}

/// Check every key once with `lookup` (`Some(message)`: refused), at most [`LOOKUPS`] at a
/// time, all within `limit`; a key without an answer in time has no verdict (like a host that
/// does not resolve, it is left to the fetcher's own check while the batch is read). Returns
/// the refusals.
async fn refusals<F, Fut>(keys: Vec<HostKey>, limit: Duration, lookup: F) -> HashMap<HostKey, String>
where
    F: Fn(HostKey) -> Fut,
    Fut: Future<Output = Option<String>> + Send + 'static,
{
    let deadline = tokio::time::Instant::now() + limit;
    let mut set = tokio::task::JoinSet::new();
    let mut of_task = HashMap::new();
    let mut out = HashMap::new();
    let mut keys = keys.into_iter();
    loop {
        while set.len() < LOOKUPS {
            let Some(k) = keys.next() else { break };
            let h = set.spawn(lookup(k.clone()));
            of_task.insert(h.id(), k);
        }
        match tokio::time::timeout_at(deadline, set.join_next_with_id()).await {
            Ok(Some(Ok((id, Some(message))))) => {
                if let Some(k) = of_task.remove(&id) {
                    out.insert(k, message);
                }
            }
            Ok(Some(_)) => {}
            // all answered, or out of time (the lookups still running are dropped with the set)
            Ok(None) | Err(_) => break,
        }
    }
    out
}

/// The refusal of the first address (in the list's order) whose host was refused.
fn first_refused(urls: &[String], refused: &HashMap<HostKey, String>) -> Option<AppError> {
    urls.iter().find_map(|u| {
        let m = refused.get(&host_key(u)?)?;
        Some(AppError::UrlNotAllowed(format!("{}: {m}", shown(u))))
    })
}

impl AppService {
    /// Most addresses in one batch: `IMPORT_URLS_MAX`, and never more than `IMPORT_MAX_FILES`.
    pub fn import_urls_max(&self) -> usize {
        self.cfg.security.import_urls_max.min(self.cfg.security.import_max_files)
    }

    /// Check a list of addresses before anything starts: each one's syntax (the drafter's
    /// rules), duplicates removed (returned apart), the count, and that no host resolves to
    /// an address the fetcher would refuse. Each host (and port) is looked up once, at most
    /// [`LOOKUPS`] at a time, all within [`LOOKUP_TIMEOUT`]; the first refused address of the
    /// list is named. A host that does not resolve (or not in time) is left to fail while the
    /// batch is read.
    pub async fn check_import_urls(&self, raw: &[String], fetch: &FetchSettings) -> AppResult<(Vec<String>, Vec<String>)> {
        let max = self.import_urls_max();
        let mut seen = HashSet::new();
        let (mut urls, mut duplicates) = (vec![], vec![]);
        for r in raw {
            let t = r.trim();
            if t.is_empty() {
                continue;
            }
            let u = fetch::check_url(t).map_err(|e| match e {
                AppError::BadRequest(m) => AppError::BadRequest(format!("{}: {m}", shown(t))),
                AppError::UrlNotAllowed(m) => AppError::UrlNotAllowed(format!("{}: {m}", shown(t))),
                e => e,
            })?;
            if seen.insert(u.to_string()) {
                urls.push(t.to_string());
            } else {
                duplicates.push(t.to_string());
            }
        }
        if urls.is_empty() {
            return Err(AppError::BadRequest("no web addresses given: send {\"urls\": [\"https://...\", ...]}".into()));
        }
        if urls.len() > max {
            return Err(AppError::BadRequest(format!("{} addresses were given; at most {max} are read in one batch (IMPORT_URLS_MAX)", urls.len())));
        }
        let mut keys = vec![];
        let mut seen_keys = HashSet::new();
        for k in urls.iter().filter_map(|u| host_key(u)) {
            if seen_keys.insert(k.clone()) {
                keys.push(k);
            }
        }
        let refused = refusals(keys, LOOKUP_TIMEOUT, |(host, port)| {
            let fetch = fetch.clone();
            async move {
                let allowed = |ip| fetch.allowed(ip);
                let host = match &host {
                    url::Host::Domain(d) => url::Host::Domain(d.as_str()),
                    url::Host::Ipv4(a) => url::Host::Ipv4(*a),
                    url::Host::Ipv6(a) => url::Host::Ipv6(*a),
                };
                match fetch::check_host(host, port, &allowed, "DRAFT_URL_ALLOW_PRIVATE").await {
                    Err(AppError::UrlNotAllowed(m)) => Some(m),
                    _ => None,
                }
            }
        })
        .await;
        if let Some(e) = first_refused(&urls, &refused) {
            return Err(e);
        }
        Ok((urls, duplicates))
    }

    /// `POST /api/backup/import/urls`: check the addresses, start the background reader and
    /// answer at once with the upload's id and the first progress.
    pub async fn start_url_import(&self, urls: Vec<String>) -> AppResult<Value> {
        self.start_url_import_with(urls, FetchSettings::from_config(&self.cfg.drafts)).await
    }

    /// [`Self::start_url_import`] with explicit fetch settings (tests pin the allowed addresses).
    #[doc(hidden)]
    pub async fn start_url_import_with(&self, raw: Vec<String>, fetch: FetchSettings) -> AppResult<Value> {
        let (urls, duplicates) = self.check_import_urls(&raw, &fetch).await?;
        let pending = self.begin_import_staging().await?;
        let progress = UrlProgress::new(&urls, duplicates.clone());
        let principal = self.caller.principal.clone();
        let path = pending.path().join(PROGRESS_FILE);
        // written before the answer: the owner and the start time, for every process
        let first = {
            let (path, principal, p) = (path.clone(), principal.clone(), progress.clone());
            tokio::task::spawn_blocking(move || save(&path, &principal, &p)).await.map_err(|e| AppError::Internal(format!("staging area: {e}")))?
        };
        if let Err(e) = first {
            pending.discard();
            return Err(e.into());
        }
        let id = pending.id.clone();
        let expires_at = progress.started_at + chrono::Duration::seconds(self.cfg.security.import_staging_ttl_secs as i64);
        tracing::info!(upload = %id, addresses = urls.len(), duplicates = duplicates.len(), "import: reading web addresses");
        {
            // registered before the task can finish and unregister itself
            let mut jobs = self.url_jobs.jobs.lock().unwrap_or_else(|e| e.into_inner());
            let svc = self.clone();
            let live = Arc::new(Live::new(principal, progress.clone()));
            let l2 = live.clone();
            let h = tokio::spawn(async move { svc.run_url_batch(pending, urls, fetch, l2).await });
            jobs.insert(id.clone(), Job { abort: h.abort_handle(), live });
        }
        Ok(json!({ "upload": { "id": id, "kind": "urls", "expires_at": expires_at }, "progress": progress }))
    }

    /// A new upload directory, after a sweep and the room check.
    async fn begin_import_staging(&self) -> AppResult<Pending> {
        let svc = self.clone();
        tokio::task::spawn_blocking(move || {
            svc.sweep_import_staging();
            let staging = svc.import_staging();
            staging.check_room(0)?;
            staging.begin()
        })
        .await
        .map_err(|e| AppError::Internal(format!("staging area: {e}")))?
    }

    /// The background reader of one batch. Next to the reading, the progress is written to
    /// `progress.json` at most every [`FLUSH_EVERY`] when it changed, and the file is touched
    /// when nothing was written for [`crate::backup::READER_HEARTBEAT`] (the sweep of another
    /// process takes its time as the sign that the reader is alive, see
    /// [`crate::backup::READER_GRACE`]). Both stop with this task.
    async fn run_url_batch(self, pending: Pending, urls: Vec<String>, fetch: FetchSettings, live: Arc<Live>) {
        let id = pending.id.clone();
        let _unregister = Unregister(self.url_jobs.clone(), id.clone());
        let dir = pending.path().to_path_buf();
        let path = dir.join(PROGRESS_FILE);
        let writer = async {
            let mut tick = tokio::time::interval(FLUSH_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut written = live.changes.load(Ordering::SeqCst);
            let mut touched = tokio::time::Instant::now();
            loop {
                tick.tick().await;
                let changes = live.changes.load(Ordering::SeqCst);
                if changes != written {
                    written = changes;
                    live.write(&path).await;
                    touched = tokio::time::Instant::now();
                } else if touched.elapsed() >= crate::backup::READER_HEARTBEAT {
                    let p = path.clone();
                    let _ = tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(&p).and_then(|f| f.set_modified(std::time::SystemTime::now()))).await;
                    touched = tokio::time::Instant::now();
                }
            }
        };
        let reading = self.read_url_batch(&urls, &fetch, &pending, &live, Some(&dir), |_, _, _| {});
        let items = tokio::select! {
            items = reading => items,
            _ = writer => unreachable!("the writer runs until the reading ends"),
        };
        // the directory was removed (discarded, swept): nothing to write
        let Some(items) = items else { return };
        live.finishing.store(true, Ordering::SeqCst);
        let staged = self.stage_url_batch(pending, items, live.snapshot().total).await;
        // The end of the batch goes to `progress.json` first and is shown by this process
        // after that: whoever is told `ready` or `failed` here finds the same in the file.
        let mut end = live.snapshot();
        end.current = None;
        end.finished_at = Some(Utc::now());
        match &staged {
            Ok(s) => {
                end.state = "ready".into();
                tracing::info!(upload = %id, recipes = s.recipes.len(), "import: web addresses read");
            }
            Err(e) => {
                tracing::warn!(upload = %id, error = %e, "import: staging the web addresses failed");
                end.state = "failed".into();
                end.error = Some(reason_of(e));
            }
        }
        // failed staging removed the directory; it is made again to keep the progress, so the
        // client learns why
        let again = staged.is_err();
        let (principal, p) = (live.principal.clone(), end.clone());
        let _ = tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::DirBuilderExt;
            if !again || std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).is_ok() {
                let _ = save(&path, &principal, &p);
            }
        })
        .await;
        live.update(|p| *p = end);
    }

    /// Read the addresses, up to [`READERS`] at a time, updating `live` as each one starts
    /// and ends; `each(item, done, total)` is called with each finished item (in the order
    /// they end). Before
    /// each address starts and after each one ends, `dir` (when given) must still exist; when
    /// it is gone (the batch was discarded or swept) the reading stops (the addresses being
    /// read are dropped) and the answer is `None`. Otherwise the items in the list's order,
    /// with the duplicates appended as skipped items.
    async fn read_url_batch(&self, urls: &[String], fetch: &FetchSettings, pending: &Pending, live: &Arc<Live>, dir: Option<&Path>, each: impl Fn(&UrlItem, usize, usize)) -> Option<Vec<WebItem>> {
        let gone = || async move {
            match dir {
                Some(d) => !tokio::fs::try_exists(d).await.unwrap_or(true),
                None => false,
            }
        };
        let mut results: Vec<Option<WebItem>> = vec![None; urls.len()];
        let mut set = tokio::task::JoinSet::new();
        let mut of_task = HashMap::new();
        let mut next = 0;
        loop {
            while set.len() < READERS && next < urls.len() {
                if gone().await {
                    return None;
                }
                let i = next;
                next += 1;
                let (svc, url, fetch, raw, l) = (self.clone(), urls[i].clone(), fetch.clone(), pending.raw_path(i), live.clone());
                let h = set.spawn(async move { svc.read_one_url(&url, &fetch, raw, move || l.update(|p| p.started(i))).await });
                of_task.insert(h.id(), i);
                live.reader_started(h);
            }
            let Some(joined) = set.join_next_with_id().await else { break };
            let (i, outcome) = match joined {
                Ok((id, r)) => {
                    live.reader_ended(id);
                    (of_task.remove(&id), r)
                }
                Err(e) if e.is_cancelled() => return None,
                Err(e) => {
                    live.reader_ended(e.id());
                    tracing::warn!(error = %e, "import: reading an address ended without an answer");
                    (of_task.remove(&e.id()), Err("the page could not be read".to_string()))
                }
            };
            let Some(i) = i else { continue };
            let url = &urls[i];
            let (item, told) = match outcome {
                Ok((recipe, method)) => {
                    let title = recipe.title.clone();
                    let told = live.update(|p| {
                        let it = &mut p.items[i];
                        it.status = "done".into();
                        it.title = Some(title);
                        it.method = Some(method.into());
                        p.finished(i);
                        (p.items[i].clone(), p.done, p.total)
                    });
                    (WebItem::Read(recipe), told)
                }
                Err(reason) => {
                    let r = reason.clone();
                    let told = live.update(|p| {
                        let it = &mut p.items[i];
                        it.status = "failed".into();
                        it.reason = Some(r);
                        p.finished(i);
                        (p.items[i].clone(), p.done, p.total)
                    });
                    (WebItem::Failed { url: url.clone(), reason }, told)
                }
            };
            results[i] = Some(item);
            each(&told.0, told.1, told.2);
            if gone().await {
                return None;
            }
        }
        let duplicates = live.snapshot().duplicates;
        let mut out: Vec<WebItem> = results.into_iter().flatten().collect();
        out.extend(duplicates.into_iter().map(|u| WebItem::Skipped { url: u, reason: DUPLICATE.into() }));
        Some(out)
    }

    async fn stage_url_batch(&self, pending: Pending, items: Vec<WebItem>, total: usize) -> AppResult<Staged> {
        let limits = self.import_limits();
        let principal = self.caller.principal.clone();
        tokio::task::spawn_blocking(move || pending.stage_web(items, total, &principal, &limits))
            .await
            .map_err(|e| AppError::Internal(format!("staging the recipes: {e}")))?
    }

    /// Read one address with the drafter, as `source: "url"` without `choices`: the recipe as
    /// Cooklang, its picture written to `raw` (the upload's `raw/<n>`), and the method. Waits
    /// for a place of its host and a reader place first (then calls `started`); only an AI
    /// request waits for the import's AI turn, except for a video address, which holds the
    /// turn throughout (reading a video is as heavy). `Err`: the reason it failed.
    async fn read_one_url(&self, url: &str, fetch: &FetchSettings, raw: PathBuf, started: impl FnOnce()) -> Result<(WebRecipe, &'static str), String> {
        let shutting_down = || "the server is shutting down".to_string();
        let parsed = url::Url::parse(url).ok();
        let host = parsed.as_ref().and_then(|u| u.host_str()).unwrap_or_default().to_string();
        let video = parsed.as_ref().is_some_and(|u| crate::draft::video::video_ref(u).is_some());
        let jobs = &self.url_jobs;
        let mut started = Some(started);
        let mut wait = BUSY_FIRST_WAIT;
        let mut tries = 1;
        let (answer, picture) = loop {
            let read = Arc::new(ImportRead { ai: (!video).then(|| jobs.ai.clone()), picture: Mutex::new(None) });
            let answer = {
                let _host = jobs.host_place(&host).await.ok_or_else(shutting_down)?;
                let _reader = jobs.readers.clone().acquire_owned().await.map_err(|_| shutting_down())?;
                let _turn = if video { Some(jobs.ai.clone().acquire_owned().await.map_err(|_| shutting_down())?) } else { None };
                if let Some(s) = started.take() {
                    s();
                }
                let req = DraftRequest { source: "url".into(), url: Some(url.to_string()), ..Default::default() };
                IMPORT_READ.scope(read.clone(), self.draft_recipe_with(req, fetch.clone())).await
            };
            match answer {
                Err(AppError::Busy(_)) if tries < BUSY_TRIES => {
                    tracing::info!(wait_secs = wait.as_secs(), "import: the AI is busy; trying the address again");
                    tokio::time::sleep(wait).await;
                    wait *= 2;
                    tries += 1;
                }
                other => break (other, read.picture.lock().unwrap_or_else(|e| e.into_inner()).take()),
            }
        };
        let resp = match answer {
            Ok(DraftAnswer::Draft(r)) => r,
            Ok(DraftAnswer::Choose(_)) => return Err("the page holds several recipes and none was drafted".into()),
            Err(AppError::Busy(_)) => return Err(format!("the AI model was busy with other requests; tried {BUSY_TRIES} times. Import this address again later")),
            Err(AppError::SwitchedOff { code: crate::features::WITHHELD, .. }) => return Err(NEEDS_AI_GROUP.into()),
            Err(e) => return Err(reason_of(&e)),
        };
        let draft = resp.draft;
        let mut warnings = resp.warnings;
        warnings.push(if resp.method == "ai" { "Read with the AI model.".into() } else { "Read from the page's recipe data without AI.".into() });
        // without bytes the collection has the picture already; the reference stays
        let mut kept = None;
        if let Some((pp, bytes)) = picture
            && draft.image.as_deref() == Some(pp.repo_path().as_str())
        {
            let file = raw.clone();
            if tokio::task::spawn_blocking(move || replace_private(&file, &bytes)).await.is_ok_and(|r| r.is_ok()) {
                kept = Some((pp.repo_path(), raw));
            }
        }
        let text = super::build_source(&draft.to_input()).map_err(|e| format!("the recipe cannot be written as a Cooklang file ({e})"))?;
        let method = if resp.method == "ai" { "ai" } else { "structured_data" };
        Ok((WebRecipe { url: url.to_string(), title: draft.title, text, picture: kept, warnings }, method))
    }

    /// `GET /api/backup/import/{id}/progress`: the progress of a batch, for the one who
    /// started it. A batch read by this process is answered from memory; any other from its
    /// `progress.json`, where a batch still marked `reading` whose reader is not in this
    /// process (the server restarted) is reported as `failed`.
    pub async fn url_import_progress_async(&self, id: &str) -> AppResult<UrlProgress> {
        // the answer may stat the batch directory and read and parse its `progress.json`:
        // blocking file calls, run on the blocking pool
        let (svc, id) = (self.clone(), id.to_string());
        crate::blocking::unbounded(move || svc.url_import_progress(&id)).await?
    }

    /// [`Self::url_import_progress_async`], on the calling thread (blocking file calls).
    pub fn url_import_progress(&self, id: &str) -> AppResult<UrlProgress> {
        let gone = || AppError::NotFound("no such batch of web addresses: it was discarded, or it expired; start again".into());
        let path = self.import_staging().progress_path(id).ok_or_else(gone)?;
        if let Some(live) = self.url_jobs.live(id) {
            // removed by another process: gone here too (the reader stops at its next address);
            // not while it is staged, where a failure removes the directory for a moment
            if live.principal != self.caller.principal || (!path.exists() && !live.finishing.load(Ordering::SeqCst)) {
                return Err(gone());
            }
            return Ok(live.snapshot());
        }
        let f: ProgressFile = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(gone)?;
        if f.principal != self.caller.principal {
            return Err(gone());
        }
        let mut p = f.progress;
        if p.state == "reading" && !self.url_jobs.is_live(id) {
            p.state = "failed".into();
            p.current = None;
            p.error = Some("the server stopped while the addresses were being read; start again".into());
        }
        Ok(p)
    }

    /// Does this caller own a batch of web addresses with this id (finished or not)?
    pub(crate) fn owns_url_batch(&self, id: &str) -> bool {
        self.import_staging()
            .progress_path(id)
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<ProgressFile>(&b).ok())
            .is_some_and(|f| f.principal == self.caller.principal)
    }

    /// `simmer import --urls`: read the addresses in this process (no background task, no
    /// `progress.json`) and stage them; `each(item, done, total)` is told about every address
    /// as it ends (in the order they end), with the finished item itself.
    pub async fn stage_url_import_now(&self, raw: Vec<String>, each: impl Fn(&UrlItem, usize, usize)) -> AppResult<Staged> {
        let fetch = FetchSettings::from_config(&self.cfg.drafts);
        self.stage_url_import_now_with(raw, fetch, each).await
    }

    /// [`Self::stage_url_import_now`] with explicit fetch settings (tests pin the allowed addresses).
    #[doc(hidden)]
    pub async fn stage_url_import_now_with(&self, raw: Vec<String>, fetch: FetchSettings, each: impl Fn(&UrlItem, usize, usize)) -> AppResult<Staged> {
        let (urls, duplicates) = self.check_import_urls(&raw, &fetch).await?;
        let pending = self.begin_import_staging().await?;
        let progress = UrlProgress::new(&urls, duplicates);
        let total = progress.total;
        let live = Arc::new(Live::new(self.caller.principal.clone(), progress));
        let items = self.read_url_batch(&urls, &fetch, &pending, &live, None, each).await.unwrap_or_default();
        self.stage_url_batch(pending, items, total).await
    }

    /// `simmer import --urls FILE`: read the addresses (one per line; empty lines and lines
    /// starting with `#` are passed over), stage them, and preview (`dry_run`) or apply.
    /// Progress goes to standard error.
    pub async fn import_urls(&self, text: &str, req: super::BackupImportRequest, dry_run: bool) -> AppResult<super::BackupImportReport> {
        let urls: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect();
        let staged = self
            .stage_url_import_now(urls, |item, done, total| {
                let what = match (&item.title, &item.reason) {
                    (Some(t), _) => format!("{t} ({})", item.method.as_deref().unwrap_or("")),
                    (None, Some(r)) => format!("failed: {r}"),
                    _ => String::new(),
                };
                eprintln!("[{done}/{total}] {}: {what}", item.url);
            })
            .await?;
        let opts = if dry_run { crate::models::BulkOptions { preview: true, ..Default::default() } } else { crate::models::BulkOptions::latest() };
        let res = self.backup_import(&staged.id, req, super::ImportRights::all(), opts).await;
        self.import_staging().remove(&staged.id);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn key(h: &str) -> HostKey {
        (url::Host::Domain(h.to_string()), 80)
    }

    #[tokio::test]
    async fn every_host_is_looked_up_once_and_the_first_refused_address_is_named() {
        let hosts = ["a.test", "b.test", "c.test"];
        let urls: Vec<String> = (0..1000).map(|i| format!("http://{}/r/{i}", hosts[i % 3])).collect();
        let mut keys = vec![];
        for k in urls.iter().filter_map(|u| host_key(u)) {
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
        assert_eq!(keys, vec![key("a.test"), key("b.test"), key("c.test")]);
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let refused = refusals(keys, Duration::from_secs(5), move |(h, _)| {
            c.fetch_add(1, Ordering::SeqCst);
            async move { (h.to_string() != "a.test").then(|| format!("{h} resolves to a private address")) }
        })
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 3, "one lookup per host");
        // b.test's first address is the second of the list, before any c.test address
        let e = first_refused(&urls, &refused).unwrap();
        assert_eq!(e.to_string(), AppError::UrlNotAllowed("http://b.test/r/1: b.test resolves to a private address".into()).to_string());
        // a port is a different key; the same host and port is not
        assert_ne!(host_key("http://a.test/x"), host_key("http://a.test:8080/x"));
        assert_eq!(host_key("http://a.test/x"), host_key("http://A.test:80/y"));
        assert_eq!(first_refused(&urls[..1], &refused).map(|e| e.to_string()), None);
    }

    #[tokio::test]
    async fn lookups_run_at_most_sixteen_at_a_time_and_a_slow_one_has_no_verdict() {
        let keys: Vec<HostKey> = (0..100).map(|i| key(&format!("h{i}.test"))).collect();
        let (now, max) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (n, m) = (now.clone(), max.clone());
        let refused = refusals(keys, Duration::from_secs(2), move |(h, _)| {
            let (n, m) = (n.clone(), m.clone());
            async move {
                let at = n.fetch_add(1, Ordering::SeqCst) + 1;
                m.fetch_max(at, Ordering::SeqCst);
                if h.to_string() == "h7.test" {
                    tokio::time::sleep(Duration::from_secs(60)).await; // hangs
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
                n.fetch_sub(1, Ordering::SeqCst);
                Some("refused".to_string())
            }
        })
        .await;
        assert!(max.load(Ordering::SeqCst) <= LOOKUPS, "at most {LOOKUPS} at once: {}", max.load(Ordering::SeqCst));
        assert_eq!(refused.len(), 99, "every host but the hanging one has its verdict");
        assert!(!refused.contains_key(&key("h7.test")));
    }

    #[test]
    fn current_names_an_address_being_read() {
        let urls: Vec<String> = ["a", "b", "c"].iter().map(|s| format!("https://x.test/{s}")).collect();
        let mut p = UrlProgress::new(&urls, vec![]);
        p.started(0);
        p.started(1);
        assert_eq!(p.current.as_deref(), Some("https://x.test/a"));
        // b ends first
        p.items[1].status = "done".into();
        p.finished(1);
        assert_eq!((p.done, p.current.as_deref()), (1, Some("https://x.test/a")));
        p.started(2);
        assert_eq!(p.current.as_deref(), Some("https://x.test/a"), "the first of the list among those being read");
        p.items[0].status = "failed".into();
        p.finished(0);
        assert_eq!((p.done, p.current.as_deref()), (2, Some("https://x.test/c")));
        p.items[2].status = "done".into();
        p.finished(2);
        assert_eq!((p.done, p.current), (3, None));
    }
}
