//! An in-memory destination for tests (only in builds with `cfg(test)` or the `testing`
//! feature, so a server cannot be configured with it).
//!
//! A test makes a [`FakeRemote`] under a name ([`FakeRemote::register`]) and sets
//! `shopping.destination.type = "fake"`, `url = "fake://<name>"`. Every destination built from
//! those settings talks to that remote, and the test holds it to look and to act: its lists and
//! items, edits made "there", failures and delays, and what each push carried.
//!
//! The fake behaves like a careful server: every item has an ETag that changes with each
//! write; an update or delete with an ETag that does not match answers `Conflict`; an item that
//! is not there answers `Gone`. A pull answers `Unchanged` when nothing changed since the
//! cursor (a counter, like a CalDAV ctag) and `Everything` otherwise, or `Changes` when the test
//! asks for that mode.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::{
    Batch, BoxFut, Capabilities, Destination, DestinationSettings, DestinationType, ItemResult, Pulled, PushOutcome, RemoteItem, RemoteList, SyncError, TestReport,
    WatchEvent,
};

pub static TYPE: DestinationType = DestinationType { name: "fake", title: "Fake (tests)", needs_url: true, build };

fn registry() -> &'static Mutex<HashMap<String, Arc<FakeRemote>>> {
    static R: OnceLock<Mutex<HashMap<String, Arc<FakeRemote>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn build(s: &DestinationSettings) -> Result<Arc<dyn Destination>, String> {
    let name = s.url.strip_prefix("fake://").unwrap_or(&s.url).trim_end_matches('/').to_string();
    let remote = registry().lock().unwrap().get(&name).cloned().ok_or_else(|| format!("no fake remote named {name:?}"))?;
    *remote.seen_secret.lock().unwrap() = s.secret.clone();
    Ok(Arc::new(FakeDestination { remote }))
}

/// One item there.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeItem {
    pub id: String,
    pub title: String,
    pub checked: bool,
    pub description: Option<String>,
    pub category: Option<String>,
    pub etag: u64,
}

#[derive(Debug, Default)]
struct State {
    lists: Vec<(String, String)>,
    items: HashMap<String, Vec<FakeItem>>,
    /// Bumped by every change of a list (its "ctag").
    version: HashMap<String, u64>,
    next_id: u64,
    next_etag: u64,
    /// Fail the next N pushes (whole batch).
    fail_pushes: usize,
    /// Fail every write to an item with this title.
    fail_title: Option<String>,
    fail_pulls: usize,
    /// Answer pulls with `Changes` (deleted ids remembered per list) instead of `Everything`.
    changes_mode: bool,
    deleted: HashMap<String, Vec<(u64, String)>>,
    pushes: Vec<Batch>,
    pulls: usize,
}

/// The remote a test controls (see the module documentation).
#[derive(Debug)]
pub struct FakeRemote {
    pub name: String,
    state: Mutex<State>,
    caps: Mutex<Capabilities>,
    delay: Mutex<Duration>,
    seen_secret: Mutex<Option<String>>,
    watchers: Mutex<Vec<tokio::sync::mpsc::Sender<WatchEvent>>>,
}

impl FakeRemote {
    /// A new remote under `name` (replacing one of that name), two-way, with lists and
    /// descriptions, and one list per name in `lists` (its id is `list-<n>`).
    pub fn register(name: &str, lists: &[&str]) -> Arc<FakeRemote> {
        let mut st = State::default();
        for (i, l) in lists.iter().enumerate() {
            let id = format!("list-{}", i + 1);
            st.lists.push((id.clone(), l.to_string()));
            st.items.insert(id, vec![]);
        }
        let caps = Capabilities { two_way: true, lists: true, create_lists: true, categories: false, description: true, push_changes: true, whole_list: false };
        let r = Arc::new(FakeRemote {
            name: name.to_string(),
            state: Mutex::new(st),
            caps: Mutex::new(caps),
            delay: Mutex::new(Duration::ZERO),
            seen_secret: Mutex::new(None),
            watchers: Mutex::new(vec![]),
        });
        registry().lock().unwrap().insert(name.to_string(), r.clone());
        r
    }

    /// The settings URL of this remote.
    pub fn url(&self) -> String {
        format!("fake://{}", self.name)
    }

    pub fn set_capabilities(&self, caps: Capabilities) {
        *self.caps.lock().unwrap() = caps;
    }

    /// Every call waits this long first.
    pub fn set_delay(&self, d: Duration) {
        *self.delay.lock().unwrap() = d;
    }

    /// The secret the last destination was built with.
    pub fn seen_secret(&self) -> Option<String> {
        self.seen_secret.lock().unwrap().clone()
    }

    pub fn fail_next_pushes(&self, n: usize) {
        self.state.lock().unwrap().fail_pushes = n;
    }

    pub fn fail_next_pulls(&self, n: usize) {
        self.state.lock().unwrap().fail_pulls = n;
    }

    /// Every write of an item with this title fails (none: stop).
    pub fn fail_title(&self, title: Option<&str>) {
        self.state.lock().unwrap().fail_title = title.map(str::to_string);
    }

    pub fn set_changes_mode(&self, on: bool) {
        self.state.lock().unwrap().changes_mode = on;
    }

    /// The items of a list there, in the order made.
    pub fn items(&self, list: &str) -> Vec<FakeItem> {
        self.state.lock().unwrap().items.get(list).cloned().unwrap_or_default()
    }

    /// The item of this title (case ignored), if there is one.
    pub fn find(&self, list: &str, title: &str) -> Option<FakeItem> {
        self.items(list).into_iter().find(|i| i.title.eq_ignore_ascii_case(title))
    }

    /// The batches pushed so far.
    pub fn pushes(&self) -> Vec<Batch> {
        self.state.lock().unwrap().pushes.clone()
    }

    pub fn pulls(&self) -> usize {
        self.state.lock().unwrap().pulls
    }

    pub fn lists(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().lists.clone()
    }

    fn touch(st: &mut State, list: &str) {
        *st.version.entry(list.to_string()).or_default() += 1;
    }

    fn notify(&self, list: &str) {
        for w in self.watchers.lock().unwrap().iter() {
            let _ = w.try_send(WatchEvent::Changed(list.to_string()));
        }
    }

    /// A person adds an item there. Its id.
    pub fn add(&self, list: &str, title: &str, checked: bool) -> String {
        let id = {
            let mut st = self.state.lock().unwrap();
            st.next_id += 1;
            st.next_etag += 1;
            let item = FakeItem { id: format!("r{}", st.next_id), title: title.into(), checked, description: None, category: None, etag: st.next_etag };
            let id = item.id.clone();
            st.items.entry(list.to_string()).or_default().push(item);
            Self::touch(&mut st, list);
            id
        };
        self.notify(list);
        id
    }

    /// A person changes an item there (`title`, `checked`, each when given).
    pub fn edit(&self, list: &str, id: &str, title: Option<&str>, checked: Option<bool>) {
        {
            let mut st = self.state.lock().unwrap();
            st.next_etag += 1;
            let etag = st.next_etag;
            let it = st.items.get_mut(list).and_then(|v| v.iter_mut().find(|i| i.id == id)).expect("the fake item exists");
            if let Some(t) = title {
                it.title = t.to_string();
            }
            if let Some(c) = checked {
                it.checked = c;
            }
            it.etag = etag;
            Self::touch(&mut st, list);
        }
        self.notify(list);
    }

    /// A person deletes an item there.
    pub fn delete(&self, list: &str, id: &str) {
        {
            let mut st = self.state.lock().unwrap();
            if let Some(v) = st.items.get_mut(list) {
                v.retain(|i| i.id != id);
            }
            let ver = st.version.get(list).copied().unwrap_or(0) + 1;
            st.deleted.entry(list.to_string()).or_default().push((ver, id.to_string()));
            Self::touch(&mut st, list);
        }
        self.notify(list);
    }

    async fn wait(&self) {
        let d = *self.delay.lock().unwrap();
        if !d.is_zero() {
            tokio::time::sleep(d).await;
        }
    }
}

struct FakeDestination {
    remote: Arc<FakeRemote>,
}

fn remote_item(i: &FakeItem) -> RemoteItem {
    RemoteItem { id: i.id.clone(), title: i.title.clone(), checked: i.checked, description: i.description.clone(), etag: Some(i.etag.to_string()) }
}

impl Destination for FakeDestination {
    fn kind(&self) -> &'static str {
        TYPE.name
    }

    fn capabilities(&self) -> Capabilities {
        *self.remote.caps.lock().unwrap()
    }

    fn test(&self) -> BoxFut<'_, Result<TestReport, SyncError>> {
        Box::pin(async move {
            self.remote.wait().await;
            let n = self.remote.lists().len();
            Ok(TestReport { product: "Fake".into(), version: Some("1".into()), found: vec![format!("{n} lists")] })
        })
    }

    fn lists(&self) -> BoxFut<'_, Result<Vec<RemoteList>, SyncError>> {
        Box::pin(async move {
            self.remote.wait().await;
            Ok(self.remote.lists().into_iter().map(|(id, name)| RemoteList { id, name, writable: true }).collect())
        })
    }

    fn create_list<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<RemoteList, SyncError>> {
        Box::pin(async move {
            self.remote.wait().await;
            let mut st = self.remote.state.lock().unwrap();
            let id = format!("list-{}", st.lists.len() + 1);
            st.lists.push((id.clone(), name.to_string()));
            st.items.insert(id.clone(), vec![]);
            Ok(RemoteList { id, name: name.to_string(), writable: true })
        })
    }

    fn push<'a>(&'a self, remote_list: &'a str, batch: &'a Batch) -> BoxFut<'a, Result<PushOutcome, SyncError>> {
        Box::pin(async move {
            self.remote.wait().await;
            let mut st = self.remote.state.lock().unwrap();
            if st.fail_pushes > 0 {
                st.fail_pushes -= 1;
                return Err(SyncError::unreachable("the fake remote is down"));
            }
            st.pushes.push(batch.clone());
            if !st.items.contains_key(remote_list) {
                return Err(SyncError::refused(format!("no list {remote_list}")));
            }
            let fail = st.fail_title.clone();
            let mut out = PushOutcome::default();
            for c in &batch.creates {
                if fail.as_deref() == Some(c.item.title.as_str()) {
                    out.creates.push(ItemResult::Failed("the fake remote refused this title".into()));
                    continue;
                }
                st.next_id += 1;
                st.next_etag += 1;
                let item = FakeItem {
                    id: format!("r{}", st.next_id),
                    title: c.item.title.clone(),
                    checked: c.item.checked,
                    description: c.item.description.clone(),
                    category: c.item.category.clone(),
                    etag: st.next_etag,
                };
                out.creates.push(ItemResult::Done { remote_id: item.id.clone(), etag: Some(item.etag.to_string()) });
                st.items.get_mut(remote_list).unwrap().push(item);
            }
            for u in &batch.updates {
                if fail.as_deref() == Some(u.item.title.as_str()) {
                    out.updates.push(ItemResult::Failed("the fake remote refused this title".into()));
                    continue;
                }
                st.next_etag += 1;
                let etag = st.next_etag;
                let Some(it) = st.items.get_mut(remote_list).unwrap().iter_mut().find(|i| i.id == u.remote_id) else {
                    out.updates.push(ItemResult::Gone);
                    continue;
                };
                if u.etag.as_deref().is_some_and(|e| e != it.etag.to_string()) {
                    out.updates.push(ItemResult::Conflict);
                    continue;
                }
                it.title = u.item.title.clone();
                it.checked = u.item.checked;
                it.description = u.item.description.clone();
                it.category = u.item.category.clone();
                it.etag = etag;
                out.updates.push(ItemResult::Done { remote_id: u.remote_id.clone(), etag: Some(etag.to_string()) });
            }
            for d in &batch.deletes {
                let v = st.items.get_mut(remote_list).unwrap();
                match v.iter().position(|i| i.id == d.remote_id) {
                    None => out.deletes.push(ItemResult::Gone),
                    Some(p) if d.etag.as_deref().is_some_and(|e| e != v[p].etag.to_string()) => out.deletes.push(ItemResult::Conflict),
                    Some(p) => {
                        v.remove(p);
                        out.deletes.push(ItemResult::Done { remote_id: d.remote_id.clone(), etag: None });
                    }
                }
            }
            FakeRemote::touch(&mut st, remote_list);
            Ok(out)
        })
    }

    fn pull<'a>(&'a self, remote_list: &'a str, cursor: Option<&'a str>) -> BoxFut<'a, Result<Pulled, SyncError>> {
        Box::pin(async move {
            self.remote.wait().await;
            let mut st = self.remote.state.lock().unwrap();
            if st.fail_pulls > 0 {
                st.fail_pulls -= 1;
                return Err(SyncError::unreachable("the fake remote is down"));
            }
            st.pulls += 1;
            let Some(items) = st.items.get(remote_list).cloned() else {
                return Err(SyncError::refused(format!("no list {remote_list}")));
            };
            let version = st.version.get(remote_list).copied().unwrap_or(0);
            let new_cursor = Some(version.to_string());
            let since: Option<u64> = cursor.and_then(|c| c.parse().ok());
            if since == Some(version) {
                return Ok(Pulled::Unchanged { cursor: new_cursor });
            }
            match (st.changes_mode, since) {
                (true, Some(since)) => {
                    // the fake keeps no per-item versions: every item counts as changed
                    let deleted = st.deleted.get(remote_list).into_iter().flatten().filter(|(v, _)| *v > since).map(|(_, id)| id.clone()).collect();
                    Ok(Pulled::Changes { changed: items.iter().map(remote_item).collect(), deleted, cursor: new_cursor })
                }
                _ => Ok(Pulled::Everything { items: items.iter().map(remote_item).collect(), cursor: new_cursor }),
            }
        })
    }

    fn watch(self: Arc<Self>, _lists: Vec<String>, events: tokio::sync::mpsc::Sender<WatchEvent>) -> Option<BoxFut<'static, ()>> {
        if !self.capabilities().push_changes {
            return None;
        }
        self.remote.watchers.lock().unwrap().push(events.clone());
        Some(Box::pin(async move {
            events.closed().await;
        }))
    }
}
