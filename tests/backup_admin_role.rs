//! The parts of a backup that need the administrator role (docs/ACCESS.md, docs/BACKUP.md),
//! with `access.admin = "user"`: every logged-in user passes the `admin` group then, and is still
//! no administrator. The export with accounts (every password hash), the accounts part of an
//! import (an account of one's own making), and the shopping lists and meal plan beyond what
//! their own groups give, are for the role only. A group switched off is off for the
//! administrator too.
//!
//! Needs TEST_DATABASE_URL (skips without it).

mod common;

use std::io::{Read, Write};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{session, Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{Group, Level};
use simmer::config::Config;
use simmer::db::Pool;
use simmer::service::meal_plan::EntryCreate;
use simmer::service::AppService;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3}.\n";
const LIST: &str = "7b000000-0000-4000-8000-0000000000a1";
const T1: &str = "2026-12-01T10:00:00.000000+00:00";

/// `admin = "user"`; the lists for administrators, the plan's reading off and its writing for
/// administrators: none of them for an ordinary user, whatever the `admin` group says.
fn admin_for_users(c: &mut Config) {
    c.meal_plan.enabled = true;
    c.access = c
        .access
        .clone()
        .with(Group::Admin, Level::User)
        .with(Group::ShoppingRead, Level::Admin)
        .with(Group::ShoppingWrite, Level::Admin)
        .with(Group::MealPlanRead, Level::Off)
        .with(Group::MealPlanWrite, Level::Admin);
}

macro_rules! fixture {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("leek-soup.cook", SOUP)], $tweak).await {
            Some(f) => {
                wipe(&f.svc.pool).await;
                (f, guard)
            }
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.{name}"), &format!("user_state_{name}")).to_string()
}

/// Every shopping table and the meal plan's entries emptied, children first.
async fn wipe(pool: &Pool) {
    let names = [
        "shopping_outbox",
        "shopping_outbox_cursor",
        "shopping_list_write",
        "shopping_item_history",
        "shopping_sync_link",
        "shopping_list_destination",
        "shopping_item_source",
        "shopping_item",
        "shopping_list_recipe",
        "shopping_list_plan_declined",
        "shopping_list",
        "shopping_aisle",
        "shopping_store",
        "shopping_staple",
        "shopping_food_aisle",
        "shopping_food_conversion",
        "shopping_density_confirmed",
        "shopping_setting",
        "meal_plan_entry",
    ];
    let tables: Vec<String> = names.iter().map(|n| t(pool, n)).collect();
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    simmer::db::testing::truncate(pool, &refs, "CASCADE").await;
}

async fn count(pool: &Pool, table: &str) -> i64 {
    simmer::db::testing::int(pool, &format!("SELECT count(*) FROM {}", t(pool, table)), &[]).await
}

/// One shopping list and one meal plan entry.
async fn household(svc: &AppService) {
    let mut list = serde_json::Map::new();
    for (c, k) in simmer::db::shopping_export::LISTS.cols {
        list.insert(c.to_string(), if *k == simmer::db::shopping_export::Kind::Bool { Value::Bool(false) } else { Value::Null });
    }
    for (k, v) in [("id", json!(LIST)), ("name", json!("Groceries")), ("is_default", json!(true)), ("created_at", json!(T1)), ("updated_at", json!(T1)), ("created_by", json!("boss")), ("revision", json!(1))] {
        list.insert(k.to_string(), v);
    }
    let doc = json!({ "format": simmer::user_state::EXPORT_FORMAT, "version": simmer::user_state::EXPORT_VERSION_WITHOUT_PLAN, "exported_at": T1, "shopping": { "lists": [Value::Object(list)] } });
    simmer::user_state::import(&svc.pool, &doc).await.unwrap();
    svc.meal_plan_create(&EntryCreate { day: Some(Some("2026-12-21".into())), note: Some("Eating out".into()), ..Default::default() }, None).await.unwrap();
}

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut v: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
    v.sort();
    v
}

/// Every entry of an archive, `name` replaced by `with` when given.
fn rezip(bytes: &[u8], name: &str, with: &[u8]) -> Vec<u8> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        let n = e.name().unwrap().to_string();
        let mut out = vec![];
        e.read_to_end(&mut out).unwrap();
        w.start_file(n.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(if n == name { with } else { &out }).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn zip_json(bytes: &[u8], name: &str) -> Value {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = vec![];
    z.by_name(name).unwrap().read_to_end(&mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
}

struct Web {
    app: axum::Router,
    login: session::Login,
}

fn web(svc: &AppService, uid: &str, admin: bool) -> Web {
    let (svc, login) = session::offline(svc, uid, admin);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn send(&self, method: &str, uri: &str, content_type: &str, body: Vec<u8>) -> (StatusCode, Vec<u8>) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", content_type);
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        let resp = self.app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
        let status = resp.status();
        (status, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    async fn get(&self, uri: &str) -> (StatusCode, Vec<u8>) {
        self.send("GET", uri, "application/json", vec![]).await
    }

    async fn json(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let (s, b) = self.send(method, uri, "application/json", body.to_string().into_bytes()).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn upload(&self, bytes: &[u8]) -> (StatusCode, Value) {
        let boundary = "simmer-test-boundary-a9r1";
        let mut body = vec![];
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"backup.zip\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let (s, b) = self.send("POST", "/api/backup/import", &format!("multipart/form-data; boundary={boundary}"), body).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }
}

fn error(body: &[u8]) -> (String, String) {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    (v["error"]["code"].as_str().unwrap_or("").to_string(), v["error"]["group"].as_str().unwrap_or("").to_string())
}

#[tokio::test]
async fn with_admin_for_users_a_user_gets_no_password_hashes_and_makes_no_account() {
    let (fx, _guard) = fixture!(admin_for_users);
    let uid = format!("rolecheck{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    simmer::accounts::create(&fx.svc.pool, &uid, "password-of-the-user", "user").await.unwrap();
    let accounts = || async { simmer::accounts::export_rows(&fx.svc.pool).await.unwrap() };
    let hash_of = |rows: Value| rows.as_array().unwrap().iter().find(|r| r["name"] == uid.as_str()).unwrap()["password_hash"].clone();
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);

    // the user passes the `admin` group: the administration features are theirs
    let (s, _) = user.get("/api/admin/densities").await;
    assert_ne!(s, StatusCode::FORBIDDEN, "admin = user lets a user through the admin group");

    // (a) the export with accounts: the role, not the group
    let (s, body) = user.get("/api/backup/export/full").await;
    assert_eq!((s, error(&body)), (StatusCode::FORBIDDEN, ("forbidden".into(), "admin".into())), "{}", String::from_utf8_lossy(&body));
    let (s, full) = admin.get("/api/backup/export/full").await;
    assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&full));
    assert!(zip_names(&full).contains(&"accounts/user-state.json".to_string()), "{:?}", zip_names(&full));
    // the password changes after the backup was made: taking the accounts in would put it back
    simmer::accounts::set_password(&fx.svc.pool, &uid, "password-changed-later").await.unwrap();
    let before = accounts().await;
    assert_ne!(hash_of(before.clone()), hash_of(zip_json(&full, "accounts/user-state.json")["accounts"].clone()));

    // (b) an archive that makes the user's account an administrator and adds `admin` with a
    // password hash the user knows
    let mut part = zip_json(&full, "accounts/user-state.json");
    let rows = part["accounts"].as_array_mut().unwrap();
    let mine = rows.iter_mut().find(|r| r["name"] == uid.as_str()).unwrap();
    mine["role"] = json!("admin");
    let known_hash = mine["password_hash"].clone();
    part["accounts"] = json!([{ "name": uid, "role": "admin", "password_hash": known_hash }, { "name": "admin", "role": "admin", "password_hash": known_hash }]);
    let hostile = rezip(&full, "accounts/user-state.json", part.to_string().as_bytes());

    let (s, p) = user.upload(&hostile).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!((p["accounts"]["present"].as_bool(), p["accounts"]["status"].as_str(), p["can"]["accounts"].as_bool()), (Some(true), Some("not_allowed"), Some(false)), "{p}");
    let uri = format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap());
    let (s, e) = user.json("POST", &uri, json!({ "preview_token": p["preview_token"], "accounts": true })).await;
    assert_eq!((s, e["error"]["code"].as_str(), e["error"]["group"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden"), Some("admin")), "{e}");
    assert_eq!(accounts().await, before, "no account was changed or added");

    // an administrator may (the backup as it was made: the account's earlier password)
    let (s, p) = admin.upload(&full).await;
    assert_eq!((s, p["accounts"]["status"].as_str(), p["can"]["accounts"].as_bool()), (StatusCode::CREATED, Some("available"), Some(true)), "{p}");
    let uri = format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap());
    let (s, r) = admin.json("POST", &uri, json!({ "preview_token": p["preview_token"], "accounts": true })).await;
    assert_eq!((s, r["accounts"]["status"].as_str()), (StatusCode::OK, Some("imported")), "{r}");
    let after = accounts().await;
    assert_eq!(hash_of(after.clone()), hash_of(zip_json(&full, "accounts/user-state.json")["accounts"].clone()), "the backup's password is back");
    assert_ne!(hash_of(after), hash_of(before));
    simmer::accounts::remove(&fx.svc.pool, &uid).await.unwrap();
}

#[tokio::test]
async fn with_admin_for_users_the_household_follows_its_own_groups_or_the_role() {
    let (fx, _guard) = fixture!(admin_for_users);
    household(&fx.svc).await;
    let pool = &fx.svc.pool;
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);

    // (c) export: neither part for the user, both for the administrator
    let (s, plain) = user.get("/api/backup/export").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(zip_names(&plain), ["recipes/leek-soup.cook", "simmer-backup.json"]);
    let (s, all) = admin.get("/api/backup/export").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(zip_names(&all), ["meal-plan/user-state.json", "recipes/leek-soup.cook", "shopping/user-state.json", "simmer-backup.json"]);

    // import: the user may take in the recipes, not the lists or the plan
    wipe(pool).await;
    let (s, p) = user.upload(&all).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!((p["shopping"]["status"].as_str(), p["can"]["shopping"].as_bool()), (Some("not_allowed"), Some(false)), "{p}");
    assert_eq!((p["meal_plan"]["status"].as_str(), p["can"]["meal_plan"].as_bool()), (Some("not_allowed"), Some(false)), "{p}");
    let (s, r) = user.json("POST", &format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap()), json!({ "preview_token": p["preview_token"] })).await;
    assert_eq!((s, r["shopping"]["status"].as_str(), r["meal_plan"]["status"].as_str()), (StatusCode::OK, Some("not_allowed"), Some("not_allowed")), "{r}");
    assert_eq!((count(pool, "shopping_list").await, count(pool, "meal_plan_entry").await), (0, 0), "nothing of the household was written");

    // the administrator may
    let (s, p) = admin.upload(&all).await;
    assert_eq!((s, p["can"]["shopping"].as_bool(), p["can"]["meal_plan"].as_bool()), (StatusCode::CREATED, Some(true), Some(true)), "{p}");
    let (s, r) = admin.json("POST", &format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap()), json!({ "preview_token": p["preview_token"] })).await;
    assert_eq!((s, r["shopping"]["status"].as_str(), r["meal_plan"]["status"].as_str()), (StatusCode::OK, Some("imported"), Some("imported")), "{r}");
    assert_eq!((count(pool, "shopping_list").await, count(pool, "meal_plan_entry").await), (1, 1));

    // where the groups do allow it, a user gets the parts as before
    let open = fx.service_with({
        let mut c = fx.cfg.clone();
        c.access = c.access.clone().with(Group::ShoppingRead, Level::User).with(Group::MealPlanRead, Level::User);
        c
    });
    let (s, both) = web(&open, "tester", false).get("/api/backup/export").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(zip_names(&both), ["meal-plan/user-state.json", "recipes/leek-soup.cook", "shopping/user-state.json", "simmer-backup.json"]);
}

#[tokio::test]
async fn the_export_with_accounts_is_switched_off_with_read_or_admin_off() {
    let (fx, _guard) = fixture!(|_| {});
    for off in [Group::Read, Group::Admin] {
        let svc = fx.service_with({
            let mut c = fx.cfg.clone();
            c.access = c.access.clone().with(off, Level::Off);
            c
        });
        let (s, body) = web(&svc, "boss", true).get("/api/backup/export/full").await;
        assert_eq!((s, error(&body)), (StatusCode::FORBIDDEN, ("switched_off".into(), off.name().to_string())), "{off:?}: {}", String::from_utf8_lossy(&body));
        // and `admin` off: no accounts part in an import either
        if off == Group::Admin {
            let (_, full) = web(&fx.svc, "boss", true).get("/api/backup/export/full").await;
            let (s, p) = web(&svc, "boss", true).upload(&full).await;
            assert_eq!((s, p["accounts"]["status"].as_str(), p["can"]["accounts"].as_bool()), (StatusCode::CREATED, Some("not_allowed"), Some(false)), "{p}");
            let uri = format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap());
            let (s, e) = web(&svc, "boss", true).json("POST", &uri, json!({ "preview_token": p["preview_token"], "accounts": true })).await;
            assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("switched_off")), "{e}");
        }
    }
}
