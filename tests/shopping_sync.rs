//! The sync engine of shopping lists (docs/SHOPPING_LISTS.md section 6, docs/SHOPPING_API.md
//! "Destinations"), on both backends: mapping and the first push, batching, the remote-event
//! rules of section 6.3 in each direction, no echo of Simmer's own pushes, items Simmer does not
//! own, unmapping, failures with backoff and recovery, `keep_ticked_for_a_day`, clearing the
//! cart, a write from another process, the webhook against a real HTTP listener, and the admin
//! endpoints with their access.
//!
//! The destination is the in-memory fake (`src/shopping_sync/fake.rs`), except for the webhook
//! tests. The dispatcher is driven step by step with a clock the test moves, so nothing waits
//! on real time except the webhook timeout, which the test that waits on it lowers.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the shopping tables.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::Sha256;
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::shopping::destination::MapRequest;
use simmer::service::AppService;
use simmer::service::shopping::{AddRequest, CheckRequest, ItemUpdate, ItemsAdd, ListCreate};
use simmer::shopping_sync::dispatcher::{Clock, Dispatcher, StepOptions, StepReport};
use simmer::shopping_sync::fake::{FakeItem, FakeRemote};
use simmer::shopping_sync::{Capabilities, DestinationSettings, Direction};
use tower::ServiceExt;

const SECRET: &str = "s3cret-Value-never-shown";
const L1: &str = "list-1";

// ----- the rig ---------------------------------------------------------------------------------

/// Every shopping table emptied, children first (SQLite enforces the foreign keys).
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

async fn count(pool: &Pool, table: &str, cond: &str) -> i64 {
    let w = if cond.is_empty() { String::new() } else { format!(" WHERE {cond}") };
    testing::int(pool, &format!("SELECT count(*) FROM {}{w}", t(pool, table)), &[]).await
}

/// The fake destination's settings.
fn fake_settings(remote: &FakeRemote) -> DestinationSettings {
    DestinationSettings { kind: "fake".into(), url: remote.url(), secret: Some(SECRET.into()), ..Default::default() }
}

/// A test's world: the database, the service of the current settings (the dispatcher reads it
/// at every step, as the live settings in `serve`), the dispatcher with its clock, and the fake.
struct Rig {
    fx: Fx,
    cur: Arc<Mutex<AppService>>,
    d: Dispatcher,
    clock: Clock,
    remote: Arc<FakeRemote>,
}

impl Rig {
    async fn new(name: &str, lists: &[&str], tweak: impl FnOnce(&mut DestinationSettings), files: &[(&str, &str)]) -> Option<(Rig, tokio::sync::MutexGuard<'static, ()>)> {
        let guard = DB_LOCK.lock().await;
        let remote = FakeRemote::register(name, lists);
        let mut s = fake_settings(&remote);
        tweak(&mut s);
        let fx = Fx::with::<&str>(files, |c: &mut Config| {
            c.shopping.enabled = true;
            c.shopping_destination = s;
        })
        .await?;
        wipe(&fx.svc.pool).await;
        let cur = Arc::new(Mutex::new(fx.service_with(fx.cfg.clone())));
        let c2 = cur.clone();
        let clock = Clock::fixed(Utc::now());
        let d = Dispatcher::new(Arc::new(move || c2.lock().unwrap().clone())).with_clock(clock.clone());
        Some((Rig { fx, cur, d, clock, remote }, guard))
    }

    fn svc(&self) -> AppService {
        self.cur.lock().unwrap().clone()
    }

    /// Change the settings, as Settings does in a running server.
    fn set(&self, f: impl FnOnce(&mut Config)) {
        let mut cfg = (*self.svc().cfg).clone();
        f(&mut cfg);
        *self.cur.lock().unwrap() = self.fx.service_with(cfg);
    }

    fn dest(&self, f: impl FnOnce(&mut DestinationSettings)) {
        self.set(|c| f(&mut c.shopping_destination));
    }

    async fn step(&self) -> StepReport {
        self.d.step().await.expect("a step")
    }

    /// A step that pulls every mapped list.
    async fn pull(&self) -> StepReport {
        self.d.step_with(StepOptions { pull_all: true, ignore_retry: false }).await.expect("a step")
    }

    fn later(&self, secs: i64) {
        self.clock.advance(chrono::Duration::seconds(secs));
    }

    async fn map(&self, list: &str, remote_list: &str) -> Value {
        self.svc().shopping_destination_map(list, &MapRequest { remote_list: Some(remote_list.into()), ..Default::default() }).await.expect("map")
    }

    /// Add lines to a list; the ids of the lines added or merged into.
    async fn add_to(&self, list: &str, text: &str) -> Vec<String> {
        let v = self.svc().shopping_items_add(list, &ItemsAdd { text: Some(text.into()), lines: None }, None).await.expect("add");
        v["added"].as_array().map(|a| a.iter().map(|i| i["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default()
    }

    async fn add(&self, text: &str) -> Vec<String> {
        self.add_to("default", text).await
    }

    async fn detail(&self, list: &str) -> Value {
        serde_json::to_value(self.svc().shopping_list_detail(list).await.expect("detail")).unwrap()
    }

    /// The open or ticked line whose food key contains `needle`.
    async fn line(&self, needle: &str) -> Option<Value> {
        self.detail("default").await["items"].as_array().unwrap().iter().find(|i| i["food_key"].as_str().unwrap().contains(needle)).cloned()
    }

    async fn tick(&self, name: &str, checked: bool) {
        let req = CheckRequest { items: None, names: Some(vec![name.into()]), checked: Some(checked) };
        self.svc().shopping_check("default", &req, None).await.expect("tick");
    }

    /// The remote item of list-1 whose title contains `needle` (case ignored).
    fn there(&self, needle: &str) -> Option<FakeItem> {
        self.remote.items(L1).into_iter().find(|i| i.title.to_lowercase().contains(needle))
    }

    /// The `destination` object of the default list.
    async fn summary(&self) -> Value {
        self.detail("default").await["list"]["destination"].clone()
    }
}

macro_rules! rig {
    ($name:expr) => {
        rig!($name, &[L1_NAME], |_s: &mut DestinationSettings| {})
    };
    ($name:expr, $lists:expr, $tweak:expr) => {
        rig!($name, $lists, $tweak, &[])
    };
    ($name:expr, $lists:expr, $tweak:expr, $files:expr) => {
        match Rig::new($name, $lists, $tweak, $files).await {
            Some(r) => r,
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

const L1_NAME: &str = "Groceries there";

/// Whole seconds, rounded (the database keeps microseconds).
fn secs(d: chrono::Duration) -> i64 {
    (d.num_milliseconds() as f64 / 1000.0).round() as i64
}

// ----- mapping and pushing ---------------------------------------------------------------------

#[tokio::test]
async fn mapping_pushes_the_whole_list_in_one_batch_and_then_only_changes() {
    let (r, _g) = rig!("sync-first-push");
    r.add("2 lemons\nmilk\n3 eggs").await;
    // nothing is sent while the list is not mapped, and the outbox is read anyway
    let rep = r.step().await;
    assert!(rep.pushed.is_empty() && r.remote.pushes().is_empty(), "{rep:?}");
    assert!(r.summary().await.is_null(), "an unmapped list has no destination object");

    let obj = r.map("default", L1).await;
    assert_eq!((obj["type"].as_str(), obj["remote_name"].as_str(), obj["status"].as_str()), (Some("fake"), Some(L1_NAME), Some("pending")), "{obj}");
    let rep = r.step().await;
    assert_eq!(rep.pushed.len(), 1, "{rep:?}");
    let pushes = r.remote.pushes();
    assert_eq!(pushes.len(), 1, "one batch for the whole list");
    assert_eq!(pushes[0].creates.len(), 3);
    assert_eq!(r.remote.items(L1).len(), 3);
    assert!(r.there("lemon").is_some() && r.there("milk").is_some() && r.there("egg").is_some(), "{:?}", r.remote.items(L1));
    assert_eq!(count(&r.fx.svc.pool, "sync_link", "").await, 3);
    let s = r.summary().await;
    assert_eq!((s["status"].as_str(), s["last_error"].as_str()), (Some("ok"), None), "{s}");
    assert!(s["last_sync_at"].is_string());
    // the list summaries carry it too
    let lists = r.svc().shopping_lists(false).await.unwrap();
    assert_eq!(lists["lists"][0]["destination"]["status"], "ok", "{lists}");

    // nothing changed: nothing sent
    r.step().await;
    assert_eq!(r.remote.pushes().len(), 1);

    // three writes between two steps go in one batch
    r.add("butter").await;
    r.add("bread").await;
    r.tick("milk", true).await;
    r.step().await;
    let pushes = r.remote.pushes();
    assert_eq!(pushes.len(), 2, "one batch for the three writes");
    assert_eq!((pushes[1].creates.len(), pushes[1].updates.len()), (2, 1), "{:?}", pushes[1]);
    assert!(r.there("milk").unwrap().checked);

    // a local change of text goes there
    let id = r.line("lemon").await.unwrap()["id"].as_str().unwrap().to_string();
    r.svc().shopping_item_update(&id, &ItemUpdate { amount: Some("5".into()), ..Default::default() }, None).await.unwrap();
    r.step().await;
    assert!(r.there("lemon").unwrap().title.contains('5'), "{:?}", r.there("lemon"));
    // removing a line deletes the item there
    r.svc().shopping_item_remove(&id, None).await.unwrap();
    r.step().await;
    assert!(r.there("lemon").is_none());
}

#[tokio::test]
async fn a_list_can_be_made_there_and_new_lists_can_be_mapped_by_themselves() {
    let (r, _g) = rig!("sync-create", &[L1_NAME], |s: &mut DestinationSettings| s.new_lists = simmer::shopping_sync::NewLists::Create);
    let obj = r.svc().shopping_destination_map("default", &MapRequest { create: Some(true), name: Some("Weekly".into()), ..Default::default() }).await.unwrap();
    assert_eq!(obj["remote_name"], "Weekly", "{obj}");
    assert!(r.remote.lists().iter().any(|(_, n)| n == "Weekly"));
    // the same remote list cannot be mapped twice
    let again = r.svc().shopping_destination_map("default", &MapRequest { remote_list: Some(L1.into()), ..Default::default() }).await;
    assert!(again.is_err(), "the list is mapped already: {again:?}");

    // new_lists = create: a list made in Simmer gets its own list there at the next step
    let made = r.svc().shopping_list_create(&ListCreate { name: "Costco".into() }, None).await.unwrap();
    let rep = r.step().await;
    assert_eq!(rep.mapped.len(), 1, "{rep:?}");
    assert_eq!(rep.mapped[0].to_string(), made["id"].as_str().unwrap());
    assert!(r.remote.lists().iter().any(|(_, n)| n == "Costco"), "{:?}", r.remote.lists());
}

// ----- remote events, two-way ------------------------------------------------------------------

#[tokio::test]
async fn two_way_takes_ticks_titles_deletes_and_new_items_without_echo() {
    let (r, _g) = rig!("sync-two-way");
    r.add("2 lemons\nmilk\n3 eggs\nbutter").await;
    r.map("default", L1).await;
    r.step().await;
    let base = r.remote.pushes().len();

    // no echo: Simmer's own push, tidied there (case, spaces), is no change
    let lemon = r.there("lemon").unwrap();
    r.remote.edit(L1, &lemon.id, Some(&format!("  {}  ", lemon.title.to_uppercase().replace(' ', "   "))), None);
    let rep = r.pull().await;
    assert_eq!(rep.pulled.len(), 1, "{rep:?}");
    let l = r.line("lemon").await.unwrap();
    assert!(l["override_text"].is_null() && l["changed_remote"] == false, "{l}");
    assert_eq!(r.remote.pushes().len(), base, "nothing is pushed back");

    // ticked there: ticked here; unticked: unticked
    let milk = r.there("milk").unwrap();
    r.remote.edit(L1, &milk.id, None, Some(true));
    r.later(61);
    r.step().await;
    let m = r.line("milk").await.unwrap();
    assert_eq!(m["checked"], true, "{m}");
    assert_eq!(m["checked_by"], "sync:fake");
    r.remote.edit(L1, &milk.id, None, Some(false));
    r.pull().await;
    assert_eq!(r.line("milk").await.unwrap()["checked"], false);
    assert_eq!(r.remote.pushes().len(), base, "a tick taken from there is not pushed back");

    // retitled there with the same food: the new amount becomes the override
    r.remote.edit(L1, &lemon.id, Some("4 lemons"), None);
    r.pull().await;
    let l = r.line("lemon").await.unwrap();
    assert_eq!(l["override_text"], "4 lemons", "{l}");
    assert_eq!(l["changed_remote"], false);
    // retitled to another food: kept as typed, marked as changed there
    let eggs = r.there("egg").unwrap();
    r.remote.edit(L1, &eggs.id, Some("Rye flour"), None);
    r.pull().await;
    let e = r.line("egg").await.unwrap();
    assert_eq!((e["override_text"].as_str(), e["changed_remote"].as_bool()), (Some("Rye flour"), Some(true)), "{e}");

    // both sides changed the title: the local line wins and goes back there
    let butter = r.there("butter").unwrap();
    let id = r.line("butter").await.unwrap()["id"].as_str().unwrap().to_string();
    r.svc().shopping_item_update(&id, &ItemUpdate { amount: Some("250 g".into()), ..Default::default() }, None).await.unwrap();
    r.remote.edit(L1, &butter.id, Some("salted butter"), None);
    r.pull().await;
    let b = r.line("butter").await.unwrap();
    assert!(b["display_text"].as_str().unwrap().contains("250"), "{b}");
    let there = r.there("butter").unwrap();
    assert!(there.title.contains("250"), "the local text went back there: {there:?}");
    let hist = testing::int(&r.fx.svc.pool, &format!("SELECT count(*) FROM {} WHERE field = 'remote_title' AND origin = 'remote'", t(&r.fx.svc.pool, "item_history")), &[]).await;
    assert_eq!(hist, 1, "the remote text is kept in the history");

    // deleted there: removed here, and it does not come back
    r.remote.delete(L1, &milk.id);
    r.pull().await;
    assert!(r.line("milk").await.is_none(), "the line is removed");
    r.step().await;
    assert!(r.there("milk").is_none(), "and not sent again");

    // a new item there: a hand-added line of kind remote
    r.remote.add(L1, "2 limes", false);
    r.remote.add(L1, "already ticked", true);
    r.pull().await;
    let lime = r.line("lime").await.expect("the new item is a line");
    assert_eq!(lime["added_by"], "sync:fake", "{lime}");
    assert!(r.line("ticked").await.is_none(), "an item ticked there already is not taken");
    // the adopted line is not pushed as a new item
    r.step().await;
    assert_eq!(r.remote.items(L1).iter().filter(|i| i.title.to_lowercase().contains("lime")).count(), 1);

    // every remote change is in the outbox with origin remote
    let origins = testing::strings(&r.fx.svc.pool, &format!("SELECT change FROM {}", t(&r.fx.svc.pool, "outbox")), &[]).await;
    assert!(origins.iter().any(|c| c.contains("\"origin\":\"remote\"")), "{origins:?}");
}

#[tokio::test]
async fn a_recipe_whose_last_line_is_deleted_there_leaves_the_list() {
    const STEW: &str = "---\ntitle: Onion stew\nservings: 2\n---\n\nFry @onions{2} with @flour{500%g}.\n";
    let (r, _g) = rig!("sync-recipe-gone", &[L1_NAME], |_s: &mut DestinationSettings| {}, &[("onion-stew.cook", STEW)]);
    let svc = r.svc();
    let req: AddRequest = serde_json::from_value(json!({"recipes": [{"recipe": "onion-stew"}]})).unwrap();
    let p = svc.shopping_preview("default", &req).await.expect("preview");
    let commit = AddRequest { preview_token: Some(p.preview_token.clone()), learned: Some(p.learned.clone()), ..req };
    svc.shopping_recipes_add("default", &commit, None).await.expect("add");
    r.add("milk").await;
    r.map("default", L1).await;
    r.step().await;
    // one line of the recipe deleted there: the recipe stays for the other
    r.remote.delete(L1, &r.there("onion").unwrap().id);
    r.pull().await;
    assert_eq!(r.detail("default").await["recipes"].as_array().unwrap().len(), 1);
    // its last line deleted there: the recipe goes, and its removed lines with it
    r.remote.delete(L1, &r.there("flour").unwrap().id);
    r.pull().await;
    let d = r.detail("default").await;
    assert_eq!(d["recipes"], json!([]), "{d}");
    assert_eq!(count(&r.fx.svc.pool, "item", "").await, 1, "only the milk is left");
    assert!(r.line("milk").await.is_some());
    r.step().await;
    assert!(r.there("milk").is_some() && r.there("flour").is_none(), "nothing else changes there");
}

#[tokio::test]
async fn changes_mode_pulls_work_the_same() {
    let (r, _g) = rig!("sync-changes-mode");
    r.remote.set_changes_mode(true);
    r.add("milk\nbread").await;
    r.map("default", L1).await;
    r.step().await;
    let milk = r.there("milk").unwrap();
    r.remote.edit(L1, &milk.id, None, Some(true));
    let bread = r.there("bread").unwrap();
    r.remote.delete(L1, &bread.id);
    r.pull().await;
    assert_eq!(r.line("milk").await.unwrap()["checked"], true);
    assert!(r.line("bread").await.is_none());
    // an unchanged remote answers Unchanged, and nothing happens
    let before = r.detail("default").await["list"]["revision"].clone();
    r.pull().await;
    assert_eq!(r.detail("default").await["list"]["revision"], before);
}

// ----- remote events, the other directions -----------------------------------------------------

#[tokio::test]
async fn send_and_ticks_takes_only_ticks() {
    let (r, _g) = rig!("sync-send-ticks", &[L1_NAME], |s: &mut DestinationSettings| s.direction = Direction::SendAndTicks);
    r.add("milk\n2 lemons\nbread").await;
    r.map("default", L1).await;
    r.step().await;
    let milk = r.there("milk").unwrap();
    r.remote.edit(L1, &milk.id, None, Some(true));
    let lemon = r.there("lemon").unwrap();
    r.remote.edit(L1, &lemon.id, Some("9 lemons"), None);
    let bread = r.there("bread").unwrap();
    r.remote.delete(L1, &bread.id);
    r.remote.add(L1, "chocolate", false);
    r.pull().await;
    assert_eq!(r.line("milk").await.unwrap()["checked"], true, "ticks come back");
    assert!(r.line("lemon").await.unwrap()["override_text"].is_null(), "titles do not");
    assert!(!r.there("lemon").unwrap().title.contains('9'), "and the text there is Simmer's again: {:?}", r.remote.items(L1));
    assert!(r.line("bread").await.is_some(), "a delete there removes nothing here");
    assert!(r.line("chocolate").await.is_none(), "new items there are not taken");
    // the deleted item is made again
    r.step().await;
    assert!(r.there("bread").is_some(), "{:?}", r.remote.items(L1));
}

#[tokio::test]
async fn send_only_takes_nothing_and_puts_simmers_state_back() {
    let (r, _g) = rig!("sync-send-only", &[L1_NAME], |s: &mut DestinationSettings| s.direction = Direction::SendOnly);
    r.add("milk\n2 lemons\nbread").await;
    r.map("default", L1).await;
    r.step().await;
    let milk = r.there("milk").unwrap();
    r.remote.edit(L1, &milk.id, Some("cream"), Some(true));
    let bread = r.there("bread").unwrap();
    r.remote.delete(L1, &bread.id);
    r.remote.add(L1, "chocolate", false);
    let before = r.detail("default").await["list"]["revision"].clone();
    r.pull().await;
    assert_eq!(r.detail("default").await["list"]["revision"], before, "nothing comes back");
    let m = r.line("milk").await.unwrap();
    assert_eq!((m["checked"].as_bool(), m["override_text"].as_str()), (Some(false), None), "{m}");
    assert!(r.line("chocolate").await.is_none());
    assert!(r.line("bread").await.is_some());
    // the same step put Simmer's state back there
    let there = r.remote.items(L1);
    let m = r.there("milk").expect("the text is Simmer's again");
    assert!(!m.checked, "{there:?}");
    assert!(r.there("cream").is_none(), "{there:?}");
    assert!(r.there("bread").is_some(), "the deleted item is made again: {there:?}");
    assert!(r.there("chocolate").is_some(), "an item Simmer did not make stays");
    // and nothing more to do
    let n = r.remote.pushes().len();
    r.pull().await;
    assert_eq!(r.remote.pushes().len(), n);
}

// ----- items Simmer does not own, unmapping ----------------------------------------------------

#[tokio::test]
async fn items_there_before_mapping_are_never_deleted_and_unmapping_keeps_everything_there() {
    let (r, _g) = rig!("sync-not-owned");
    r.remote.add(L1, "Toilet paper", false);
    r.add("milk").await;
    r.map("default", L1).await;
    r.step().await;
    let tp = r.line("toilet").await.expect("an item there before mapping is taken once, two-way");
    assert_eq!(r.remote.items(L1).len(), 2, "{:?}", r.remote.items(L1));
    // removing the adopted line here does not delete the item there
    r.svc().shopping_item_remove(tp["id"].as_str().unwrap(), None).await.unwrap();
    r.step().await;
    assert!(r.there("toilet").is_some(), "Simmer deletes only items it made");
    r.pull().await;
    assert!(r.line("toilet").await.is_none(), "and it is not taken again");

    // unmapping: the links go, the items there stay, later writes are not sent
    let v = r.svc().shopping_destination_unmap("default").await.unwrap();
    assert_eq!(v["unmapped"], true);
    assert_eq!(count(&r.fx.svc.pool, "sync_link", "").await, 0);
    assert_eq!(r.remote.items(L1).len(), 2);
    let n = r.remote.pushes().len();
    r.add("bread").await;
    r.svc().shopping_item_remove(r.line("milk").await.unwrap()["id"].as_str().unwrap(), None).await.unwrap();
    r.step().await;
    assert_eq!(r.remote.pushes().len(), n);
    assert!(r.there("milk").is_some());
    assert!(r.summary().await.is_null());
}

#[tokio::test]
async fn changing_the_destination_drops_the_mappings_and_keeps_the_items_there() {
    let (r, _g) = rig!("sync-identity");
    r.add("milk").await;
    r.map("default", L1).await;
    r.step().await;
    let other = FakeRemote::register("sync-identity-2", &["Other"]);
    r.dest(|s| s.url = other.url());
    r.step().await;
    assert_eq!(count(&r.fx.svc.pool, "list_destination", "").await, 0);
    assert_eq!(count(&r.fx.svc.pool, "sync_link", "").await, 0);
    assert!(r.there("milk").is_some());
    assert!(other.pushes().is_empty());
}

// ----- failures --------------------------------------------------------------------------------

#[tokio::test]
async fn a_failing_list_backs_off_recovers_and_does_not_block_another() {
    let (r, _g) = rig!("sync-failures", &[L1_NAME, "Costco there"], |_s: &mut DestinationSettings| {});
    let costco = r.svc().shopping_list_create(&ListCreate { name: "Costco".into() }, None).await.unwrap()["id"].as_str().unwrap().to_string();
    r.map("default", L1).await;
    r.map(&costco, "list-2").await;
    r.step().await;
    r.remote.fail_title(Some("milk"));
    r.add("milk").await;
    r.add_to(&costco, "paper towels").await;
    let rep = r.step().await;
    assert_eq!(rep.failed.len(), 1, "{rep:?}");
    assert!(rep.pushed.iter().any(|id| id.to_string() == costco), "the other list went on: {rep:?}");
    assert!(r.remote.items("list-2").iter().any(|i| i.title.contains("towel")));
    let s = r.summary().await;
    assert_eq!(s["status"], "error", "{s}");
    assert!(s["last_error"].as_str().unwrap().contains("milk") || !s["last_error"].as_str().unwrap().is_empty());
    let first_retry = chrono::DateTime::parse_from_rfc3339(s["retry_at"].as_str().unwrap()).unwrap();
    assert_eq!(secs(first_retry.with_timezone(&Utc) - r.clock.now()), 5, "the first retry is after 5 s");

    // before the retry time nothing is tried
    let n = r.remote.pushes().len();
    r.later(3);
    r.step().await;
    assert_eq!(r.remote.pushes().len(), n);
    // after it, again; still failing doubles the wait
    r.later(3);
    let rep = r.step().await;
    assert_eq!(rep.failed.len(), 1);
    let s = r.summary().await;
    let retry = chrono::DateTime::parse_from_rfc3339(s["retry_at"].as_str().unwrap()).unwrap();
    assert_eq!(secs(retry.with_timezone(&Utc) - r.clock.now()), 10);
    let fails = testing::int(&r.fx.svc.pool, &format!("SELECT CAST(failures AS bigint) FROM {} WHERE remote_list = '{L1}'", t(&r.fx.svc.pool, "list_destination")), &[]).await;
    assert_eq!(fails, 2);
    assert!(!s["last_error"].as_str().unwrap().contains(SECRET));

    // it works again: the error is gone, the item is there
    r.remote.fail_title(None);
    r.later(11);
    let rep = r.step().await;
    assert!(rep.failed.is_empty(), "{rep:?}");
    assert!(r.there("milk").is_some());
    let s = r.summary().await;
    assert_eq!((s["status"].as_str(), s["last_error"].as_str(), s["retry_at"].as_str()), (Some("ok"), None, None), "{s}");

    // a whole failed batch, then a failed pull: both recover the same way
    r.remote.fail_next_pushes(1);
    r.add("bread").await;
    assert_eq!(r.step().await.failed.len(), 1);
    r.later(6);
    r.step().await;
    assert!(r.there("bread").is_some());
    r.remote.fail_next_pulls(1);
    r.later(61);
    let rep = r.step().await;
    assert!(!rep.failed.is_empty(), "{rep:?}");
    r.later(6);
    assert!(r.step().await.failed.is_empty());

    // the backoff stops growing at 15 minutes
    assert_eq!(simmer::shopping_sync::dispatcher::backoff(1), Duration::from_secs(5));
    assert_eq!(simmer::shopping_sync::dispatcher::backoff(3), Duration::from_secs(20));
    assert_eq!(simmer::shopping_sync::dispatcher::backoff(40), Duration::from_secs(15 * 60));
}

#[tokio::test]
async fn the_sync_request_skips_the_retry_wait() {
    let (r, _g) = rig!("sync-request");
    r.map("default", L1).await;
    r.remote.fail_next_pushes(1);
    r.add("milk").await;
    assert_eq!(r.step().await.failed.len(), 1);
    // the request returns at once with wait 0; the dispatcher then goes without waiting
    let v = r.svc().shopping_list_sync("default", Duration::ZERO).await.unwrap();
    assert_eq!(v["destination"]["status"], "error", "{v}");
    let rep = r.step().await;
    assert!(rep.failed.is_empty() && !rep.pushed.is_empty(), "{rep:?}");
    assert!(r.there("milk").is_some());
    // done when the dispatcher has done it
    let svc = r.svc();
    let waiter = tokio::spawn(async move { svc.shopping_list_sync("default", Duration::from_secs(5)).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.step().await;
    let v = waiter.await.unwrap();
    assert_eq!(v["done"], true, "{v}");
    assert_eq!(v["destination"]["status"], "ok");
    // a list without a destination is refused
    let costco = r.svc().shopping_list_create(&ListCreate { name: "Costco".into() }, None).await.unwrap()["id"].as_str().unwrap().to_string();
    assert!(r.svc().shopping_list_sync(&costco, Duration::ZERO).await.is_err());
}

// ----- ticked items, the cart ------------------------------------------------------------------

#[tokio::test]
async fn ticked_items_stay_a_day_there_when_asked_and_clearing_the_cart_deletes_them() {
    let (r, _g) = rig!("sync-ticked", &[L1_NAME], |s: &mut DestinationSettings| s.keep_ticked_for_a_day = true);
    r.add("milk\nbread\nbutter").await;
    r.map("default", L1).await;
    r.step().await;
    r.tick("milk", true).await;
    r.step().await;
    assert!(r.there("milk").unwrap().checked);
    r.later(23 * 3600);
    r.step().await;
    assert!(r.there("milk").is_some(), "kept for a day");
    r.later(2 * 3600);
    r.step().await;
    assert!(r.there("milk").is_none(), "then deleted there");
    assert_eq!(r.line("milk").await.unwrap()["checked"], true, "and still ticked here");

    // clearing the cart deletes what Simmer made there
    r.tick("bread", true).await;
    r.step().await;
    assert!(r.there("bread").unwrap().checked);
    r.svc().shopping_clear_checked("default", None).await.unwrap();
    r.step().await;
    assert!(r.there("bread").is_none(), "{:?}", r.remote.items(L1));
    assert!(r.there("butter").is_some());

    // without the option a ticked item stays there, ticked
    r.dest(|s| s.keep_ticked_for_a_day = false);
    r.tick("butter", true).await;
    r.step().await;
    r.later(3 * 24 * 3600);
    r.step().await;
    assert!(r.there("butter").unwrap().checked);
}

// ----- another process -------------------------------------------------------------------------

#[tokio::test]
async fn a_write_made_by_another_process_reaches_the_destination() {
    let (r, _g) = rig!("sync-other-process");
    r.map("default", L1).await;
    r.step().await;
    // a second service with its own connection pool, as `simmer mcp` would be
    let other = AppService::connect((*r.svc().cfg).clone()).await.expect("a second service").as_caller(simmer::models::Caller::bearer());
    other.shopping_items_add("default", &ItemsAdd { text: Some("2 lemons".into()), lines: None }, None).await.unwrap();
    r.step().await;
    assert!(r.there("lemon").is_some());
}

// ----- the switch and the identity of the destination ------------------------------------------

#[tokio::test]
async fn nothing_happens_while_the_lists_are_off_or_there_is_no_destination() {
    let (r, _g) = rig!("sync-off");
    r.add("milk").await;
    r.map("default", L1).await;
    r.set(|c| c.shopping.enabled = false);
    let rep = r.step().await;
    assert_eq!(rep.idle.as_deref(), Some("off"));
    assert!(r.remote.pushes().is_empty());
    r.set(|c| {
        c.shopping.enabled = true;
        c.shopping_destination = DestinationSettings::default();
    });
    let rep = r.step().await;
    assert_eq!(rep.idle.as_deref(), Some("none"));
    assert_eq!(count(&r.fx.svc.pool, "list_destination", "").await, 0, "no destination: the mappings are dropped");
}

// ----- the webhook -----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Hook {
    got: Arc<Mutex<Vec<(HeaderMap, Vec<u8>)>>>,
    slow: Arc<Mutex<bool>>,
}

/// A local HTTP listener that records every request; slow: answer after 12 s, later than any
/// webhook timeout.
async fn hook_listener() -> (Hook, String) {
    let hook = Hook::default();
    let h = hook.clone();
    let app = Router::new().route(
        "/hook",
        axum::routing::post(move |headers: HeaderMap, body: axum::body::Bytes| {
            let h = h.clone();
            async move {
                let slow = *h.slow.lock().unwrap();
                if slow {
                    tokio::time::sleep(Duration::from_secs(12)).await;
                }
                h.got.lock().unwrap().push((headers, body.to_vec()));
                StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (hook, format!("http://{addr}/hook"))
}

fn hmac_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

#[tokio::test]
async fn the_webhook_sends_the_signed_whole_list() {
    let (hook, url) = hook_listener().await;
    let (r, _g) = rig!("sync-webhook-unused", &[], |s: &mut DestinationSettings| {
        s.kind = "webhook".into();
        s.url = url.clone();
    });
    // the webhook is switched on per list: no lists there to pick
    let lists = r.svc().shopping_destination_lists().await.unwrap();
    assert_eq!(lists["lists"], json!([]));
    let test = r.svc().shopping_destination_test(&Default::default()).await.unwrap();
    assert_eq!(test["ok"], true, "{test}");
    assert_eq!(hook.got.lock().unwrap().len(), 1, "the test sends one event");
    let obj = r.svc().shopping_destination_map("default", &MapRequest::default()).await.unwrap();
    assert_eq!(obj["type"], "webhook", "{obj}");
    hook.got.lock().unwrap().clear();

    r.add("2 lemons\nmilk").await;
    let rep = r.step().await;
    assert!(rep.failed.is_empty(), "{rep:?}");
    let got = hook.got.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    let (headers, body) = &got[0];
    let sig = headers.get("x-simmer-signature").unwrap().to_str().unwrap();
    assert_eq!(sig, hmac_hex(SECRET, body), "the signature is the HMAC-SHA256 of the body");
    assert_eq!(headers.get("x-hub-signature-256").unwrap().to_str().unwrap(), format!("sha256={sig}"));
    assert_eq!(headers.get("x-simmer-event").unwrap(), "list_changed");
    assert!(headers.get("x-simmer-delivery").is_some());
    let text = String::from_utf8(body.clone()).unwrap();
    assert!(!text.contains(SECRET));
    let v: Value = serde_json::from_slice(body).unwrap();
    assert_eq!(v["event"], "list_changed");
    let detail = r.detail("default").await;
    assert_eq!(v["list"]["id"], detail["list"]["id"], "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 2, "the whole list: {v}");
    assert!(v["revision"].is_i64() && v["change"].is_i64() && v["changed_item_ids"].is_array() && v["removed_item_ids"].is_array() && v["sent_at"].is_string(), "{v}");
    assert!(v["recipes"].is_array());

    // a tick sends the whole list again, with the line changed named
    r.tick("milk", true).await;
    r.step().await;
    let got = hook.got.lock().unwrap().clone();
    assert_eq!(got.len(), 2);
    let v: Value = serde_json::from_slice(&got[1].1).unwrap();
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    assert_eq!(v["changed_item_ids"].as_array().unwrap().len(), 1, "{v}");

    // no secret: nothing is sent, and the list says why
    r.dest(|s| s.secret = None);
    r.add("bread").await;
    let rep = r.step().await;
    assert_eq!(rep.failed.len(), 1, "{rep:?}");
    assert!(rep.failed[0].1.contains("secret"), "{rep:?}");
    assert_eq!(hook.got.lock().unwrap().len(), 2, "nothing was sent");
}

#[tokio::test]
async fn a_webhook_that_does_not_answer_times_out_and_is_tried_again() {
    // 10 s in a server; long enough here that the retry's request, which is answered, is not
    // cut off on a busy machine
    let timeout = Duration::from_millis(500);
    assert_eq!(DestinationSettings::default().webhook_timeout, Duration::from_secs(10));
    let (hook, url) = hook_listener().await;
    let (r, _g) = rig!("sync-webhook-slow-unused", &[], |s: &mut DestinationSettings| {
        s.kind = "webhook".into();
        s.url = url.clone();
        s.webhook_timeout = timeout;
    });
    r.svc().shopping_destination_map("default", &MapRequest::default()).await.unwrap();
    *hook.slow.lock().unwrap() = true;
    r.add("milk").await;
    let started = std::time::Instant::now();
    let rep = r.step().await;
    let took = started.elapsed();
    assert_eq!(rep.failed.len(), 1, "{rep:?}");
    assert!(took >= timeout && took < Duration::from_secs(5), "the webhook waits for its timeout, {timeout:?}: {took:?}");
    *hook.slow.lock().unwrap() = false;
    let before = hook.got.lock().unwrap().len();
    r.later(6);
    let rep = r.step().await;
    assert!(rep.failed.is_empty(), "{rep:?}");
    assert!(hook.got.lock().unwrap().len() > before);
    assert_eq!(r.summary().await["status"], "ok");
}

// ----- the endpoints ---------------------------------------------------------------------------

struct Web {
    app: Router,
    login: Login,
}

fn web(svc: &AppService, admin: bool) -> Web {
    let (svc, login) = session::offline(svc, session::USER, admin);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value, String) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let resp = self.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).to_string();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), text)
    }
}

#[tokio::test]
async fn the_admin_endpoints_answer_administrators_and_never_show_the_secret() {
    let (r, _g) = rig!("sync-endpoints");
    r.add("milk").await;
    let admin = web(&r.svc(), true);
    let user = web(&r.svc(), false);

    let (s, v, text) = admin.call("GET", "/api/shopping/destination", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["type"].as_str(), v["configured"].as_bool(), v["status"].as_str()), (Some("fake"), Some(true), Some("ok")), "{v}");
    assert_eq!(v["secret"], json!({"set": true, "fixed": false}));
    assert_eq!(v["direction"], "two_way");
    assert!(v["types"].as_array().unwrap().iter().any(|t| t["name"] == "webhook"));
    assert!(!text.contains(SECRET));

    let (s, v, text) = admin.call("POST", "/api/shopping/destination/test", Value::Null).await;
    assert_eq!((s, v["ok"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    assert!(!text.contains(SECRET));
    assert_eq!(r.remote.seen_secret().as_deref(), Some(SECRET), "the saved secret is used for the saved destination");
    // another address: the saved secret is not sent there
    let other = FakeRemote::register("sync-endpoints-other", &["x"]);
    let (_, v, _) = admin.call("POST", "/api/shopping/destination/test", json!({"type": "fake", "url": other.url()})).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(other.seen_secret(), None);
    let (s, v, _) = admin.call("POST", "/api/shopping/destination/test", json!({"type": "nope"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{v}");
    let (s, v, _) = admin.call("POST", "/api/shopping/destination/test", json!({"type": "fake", "url": "fake://nobody-registered"})).await;
    assert_eq!((s, v["ok"].as_bool(), v["kind"].as_str()), (StatusCode::OK, Some(false), Some("settings")), "{v}");

    let (s, v, _) = admin.call("GET", "/api/shopping/destination/lists", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["lists"][0], json!({"id": L1, "name": L1_NAME, "writable": true, "mapped_to": null}));

    let (s, v, _) = admin.call("PUT", "/api/shopping/lists/default/destination", json!({"remote_list": "nope"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v, _) = admin.call("PUT", "/api/shopping/lists/default/destination", json!({"remote_list": L1})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["remote_name"], L1_NAME);
    let (_, v, _) = admin.call("GET", "/api/shopping/destination/lists", Value::Null).await;
    assert!(v["lists"][0]["mapped_to"].is_string(), "{v}");
    let (_, v, _) = admin.call("GET", "/api/shopping/destination", Value::Null).await;
    assert_eq!(v["lists"][0]["remote_list"], L1, "{v}");
    assert_eq!(v["status"], "pending");

    // an ordinary user may ask for a sync, and nothing else here
    let (s, v, _) = user.call("POST", "/api/shopping/lists/default/sync?wait=0", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["done"], false);
    for (m, uri) in [
        ("GET", "/api/shopping/destination"),
        ("POST", "/api/shopping/destination/test"),
        ("GET", "/api/shopping/destination/lists"),
        ("PUT", "/api/shopping/lists/default/destination"),
        ("DELETE", "/api/shopping/lists/default/destination"),
    ] {
        let (s, v, _) = user.call(m, uri, json!({})).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {uri}: {v}");
    }

    let (s, v, _) = admin.call("DELETE", "/api/shopping/lists/default/destination", Value::Null).await;
    assert_eq!((s, v["unmapped"].as_bool()), (StatusCode::OK, Some(true)), "{v}");

    // a failure's sentence never carries the secret
    r.map("default", L1).await;
    r.remote.fail_next_pushes(1);
    r.step().await;
    let (_, _, text) = admin.call("GET", "/api/shopping/destination", Value::Null).await;
    assert!(text.contains("error") && !text.contains(SECRET), "{text}");
    let (_, _, text) = admin.call("GET", "/api/shopping/lists", Value::Null).await;
    assert!(!text.contains(SECRET));
    assert!(!format!("{:?}", r.svc().cfg.shopping_destination).contains(SECRET), "Debug hides the secret");

    // switched off: feature_off
    r.set(|c| c.shopping.enabled = false);
    let admin = web(&r.svc(), true);
    for (m, uri) in [
        ("GET", "/api/shopping/destination"),
        ("POST", "/api/shopping/destination/test"),
        ("GET", "/api/shopping/destination/lists"),
        ("PUT", "/api/shopping/lists/default/destination"),
        ("DELETE", "/api/shopping/lists/default/destination"),
        ("POST", "/api/shopping/lists/default/sync?wait=0"),
    ] {
        let (s, v, _) = admin.call(m, uri, json!({})).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("feature_off")), "{m} {uri}: {v}");
    }
}

#[tokio::test]
async fn a_destination_that_cannot_make_lists_or_is_not_writable_is_refused() {
    let (r, _g) = rig!("sync-refusals");
    r.remote.set_capabilities(Capabilities { two_way: true, lists: true, create_lists: false, categories: false, description: true, push_changes: true, whole_list: false });
    let made = r.svc().shopping_destination_map("default", &MapRequest { create: Some(true), ..Default::default() }).await;
    assert!(made.is_err(), "{made:?}");
    let none = r.svc().shopping_destination_map("default", &MapRequest::default()).await;
    assert!(none.is_err(), "a remote list is needed: {none:?}");
}
