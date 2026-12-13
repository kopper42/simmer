//! The Home Assistant destination against a real Home Assistant, for manual checks only (every
//! test is ignored). `dev/ha-live.sh` starts a throwaway Home Assistant container, sets it up,
//! adds a Local To-do list "Groceries" (`todo.groceries`; the Shopping list integration's
//! `todo.shopping_list` comes with the setup), runs this file and removes the container:
//!
//! ```text
//! dev/ha-live.sh
//! ```
//!
//! By hand: `HA_LIVE_URL` and `HA_LIVE_TOKEN`, or the file `target/ha-live.env` with those two
//! lines (`KEY=value`; `dev/cargo.sh` passes no variables into its container), then
//! `cargo test --test shopping_ha_live -- --ignored --nocapture --test-threads=1`. Never point
//! it at a household's Home Assistant: it adds and deletes items.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use simmer::shopping_sync::{self as sync, Batch, Create, Delete, Destination, DestinationSettings, ErrorKind, ItemOut, ItemResult, Pulled, Update, WatchEvent};

const LIST: &str = "todo.groceries";
const PLAIN: &str = "todo.shopping_list";

fn live() -> (String, String) {
    let mut vars: HashMap<String, String> = HashMap::new();
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ha-live.env");
    if let Ok(text) = std::fs::read_to_string(&file) {
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                vars.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    let get = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty()).or_else(|| vars.get(k).cloned()).unwrap_or_else(|| panic!("set {k} (or run dev/ha-live.sh)"));
    (get("HA_LIVE_URL"), get("HA_LIVE_TOKEN"))
}

fn dest(url: &str, token: &str) -> Arc<dyn Destination> {
    let s = DestinationSettings { kind: "home_assistant".into(), url: url.into(), secret: Some(token.into()), ..Default::default() };
    sync::build(&s).unwrap().unwrap()
}

fn create(title: &str, description: Option<&str>) -> Create {
    Create { item_id: uuid::Uuid::new_v4(), item: ItemOut { title: title.into(), checked: false, description: description.map(str::to_string), category: None } }
}

fn done(r: &ItemResult) -> String {
    match r {
        ItemResult::Done { remote_id, .. } => remote_id.clone(),
        other => panic!("{other:?}"),
    }
}

async fn items(d: &Arc<dyn Destination>, list: &str) -> Vec<sync::RemoteItem> {
    match d.pull(list, None).await.unwrap() {
        Pulled::Everything { items, .. } => items,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs a throwaway Home Assistant: dev/ha-live.sh"]
async fn live_home_assistant() {
    let (url, token) = live();
    let d = dest(&url, &token);
    let rep = d.test().await.unwrap();
    println!("test: {rep:?}");
    assert_eq!(rep.product, "Home Assistant");
    let lists = d.lists().await.unwrap();
    println!("lists: {lists:?}");
    assert!(lists.iter().any(|l| l.id == LIST && l.writable), "{lists:?}");

    // clean start
    let old: Vec<Delete> = items(&d, LIST).await.into_iter().map(|i| Delete { item_id: None, remote_id: i.id, etag: None }).collect();
    d.push(LIST, &Batch { deletes: old, ..Default::default() }).await.unwrap();

    // the watch: subscribe before writing
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let watch = tokio::spawn(d.clone().watch(vec![LIST.to_string()], tx).expect("a watch"));
    tokio::time::sleep(Duration::from_secs(2)).await;

    // creates, with two identical titles and a description
    let o = d.push(LIST, &Batch { creates: vec![create("milk", Some("For: Pancakes")), create("milk", None), create("2 lemons", None)], ..Default::default() }).await.unwrap();
    let ids: Vec<String> = o.creates.iter().map(done).collect();
    println!("created: {ids:?}");
    assert!(ids[0] != ids[1]);
    let got = items(&d, LIST).await;
    println!("items: {got:?}");
    assert_eq!(got.len(), 3);
    assert_eq!(got.iter().find(|i| i.id == ids[0]).unwrap().description.as_deref(), Some("For: Pancakes"));
    let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("a watch event within 5 s").unwrap();
    assert_eq!(ev, WatchEvent::Changed(LIST.into()));
    println!("watch event: {ev:?}");

    // tick, rename, clear the description, delete, and the answers for items not there
    let up = |rid: &str, title: &str, checked: bool| Update {
        item_id: uuid::Uuid::new_v4(),
        remote_id: rid.into(),
        etag: None,
        item: ItemOut { title: title.into(), checked, description: None, category: None },
    };
    let o = d
        .push(
            LIST,
            &Batch {
                updates: vec![up(&ids[0], "2 l milk", true), up("no-such-uid", "x", false)],
                deletes: vec![Delete { item_id: None, remote_id: ids[1].clone(), etag: None }, Delete { item_id: None, remote_id: "no-such-uid".into(), etag: None }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    println!("update/delete: {o:?}");
    assert_eq!(o.updates[1], ItemResult::Gone);
    assert_eq!(o.deletes[1], ItemResult::Gone);
    let got = items(&d, LIST).await;
    println!("items: {got:?}");
    let milk = got.iter().find(|i| i.id == ids[0]).unwrap();
    assert!(milk.checked && milk.title == "2 l milk" && milk.description.is_none(), "{milk:?}");
    assert!(got.iter().all(|i| i.id != ids[1]));

    // the Shopping list integration's list has no description
    let o = d.push(PLAIN, &Batch { creates: vec![create("bread", Some("For: Toast"))], ..Default::default() }).await.unwrap();
    let bread = done(&o.creates[0]);
    let got = items(&d, PLAIN).await;
    println!("shopping list: {got:?}");
    assert!(got.iter().any(|i| i.id == bread && i.description.is_none()));
    d.push(PLAIN, &Batch { deletes: vec![Delete { item_id: None, remote_id: bread, etag: None }], ..Default::default() }).await.unwrap();

    // a wrong token
    let e = dest(&url, "not-the-token").test().await.unwrap_err();
    println!("wrong token: {e:?}");
    assert_eq!(e.kind, ErrorKind::Refused);
    assert!(!e.message.contains(&token));
    watch.abort();
}
