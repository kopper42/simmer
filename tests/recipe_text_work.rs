//! Slow paths on recipe text (security review S10, S23; wave 3): no recipe text of the allowed
//! size makes one request cost minutes of a CPU core. The owner's decision is "no new limits on
//! recipes": no cap on ingredients, tags or list entries, so the code that reads them is made
//! linear (or n log n) instead, and these tests count its work: steps, never wall-clock time
//! (`simmer::cooklang::work`, compiled in for tests only).
//!
//! * a recipe of the largest allowed size through the preview, a save, scaling by weight and a
//!   tag rename (needs `TEST_DATABASE_URL`, skips without it);
//! * the five shapes one by one: ingredient tokens scaled by weight, picture values, malformed
//!   picture tokens in the lint, a name of 1,000 ignorable words, 10,000 duplicate tags;
//! * ingredient-target scaling within the same factor range as the other targets (S23), and
//!   quantities that are not numbers (`inf`, `NaN`, subnormals);
//! * an anonymous preview keeps its request slot until its work on the bounded lane ends, also
//!   when the client hangs up.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use serde_json::{json, Value};
use simmer::cooklang::{self, work};
use simmer::density;
use simmer::metadata_edit::{self as me, TAGS};
use simmer::models::{ScaleRequest, WeightMode};
use simmer::scale;
use tower::ServiceExt;

mod common;
use common::*;

/// The tests of this binary read counters shared by every thread; one at a time.
static WORK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The anonymous preview's limit (`PREVIEW_MAX_BYTES`, default 256 KiB).
const PREVIEW_BYTES: usize = 256 * 1024;
/// The save limit (`MAX_RECIPE_BYTES`, default 1 MiB).
const SAVE_BYTES: usize = 1024 * 1024;

struct Counts {
    parses: u64,
    lookup: u64,
    rows: u64,
    pictures: u64,
    lint: u64,
}

fn counts() -> Counts {
    Counts {
        parses: work::META_PARSES.get(),
        lookup: work::WEIGHT_LOOKUP.get(),
        rows: work::WEIGHT_ROWS.get(),
        pictures: work::PICTURE_DEDUP.get(),
        lint: work::LINT_SCAN.get(),
    }
}

impl Counts {
    fn since(&self, before: &Counts) -> Counts {
        Counts {
            parses: self.parses - before.parses,
            lookup: self.lookup - before.lookup,
            rows: self.rows - before.rows,
            pictures: self.pictures - before.pictures,
            lint: self.lint - before.lint,
        }
    }

    /// Every counter of text work at most `per_byte` times the text's size.
    fn linear_in(&self, bytes: usize, per_byte: u64, what: &str) {
        let n = bytes as u64;
        for (name, v) in [("weight lookup", self.lookup), ("weight rows", self.rows), ("picture de-duplication", self.pictures), ("lint placement", self.lint)] {
            assert!(v <= per_byte * n, "{what}: {name} did {v} steps for {bytes} bytes");
        }
    }
}

/// An ingredient name of `n` words a weight lookup can ignore, then `last`.
fn ignorable_name(n: usize, last: &str) -> String {
    let words = ["finely", "chopped", "sifted", "warm", "lightly", "packed", "about", "of", "the"];
    let mut s: Vec<&str> = (0..n).map(|i| words[i % words.len()]).collect();
    s.push(last);
    s.join(" ")
}

/// A recipe of about `bytes` bytes with every shape at once: thousands of tags (a third of
/// them the same), `>>` tag lines, ingredients with long names of ignorable words, plain
/// ingredient tokens, and (`pictures`) picture values and malformed step picture tokens.
fn big_recipe(bytes: usize, pictures: bool) -> String {
    let mut fm = String::from("---\ntitle: Big\nservings: 4\n");
    let tags: Vec<String> = (0..bytes / 200).map(|i| if i % 3 == 0 { "dup".to_string() } else { format!("tag{i}") }).collect();
    fm.push_str(&format!("tags: [{}]\n", tags.join(", ")));
    if pictures {
        let bad: Vec<String> = (0..bytes / 400).map(|i| format!("images/bad{i}.jpg")).collect();
        fm.push_str(&format!("images: [{}]\n", bad.join(", ")));
        fm.push_str(&format!("source_images: [{}]\n", bad.iter().rev().cloned().collect::<Vec<_>>().join(", ")));
    }
    fm.push_str("---\n\n");
    let mut body = String::new();
    for _ in 0..bytes / 400 {
        body.push_str(">> tags: dup\n");
    }
    body.push('\n');
    let long = ignorable_name(60, "flour");
    let mut k = 0usize;
    while fm.len() + body.len() < bytes {
        k += 1;
        match k % 4 {
            0 => body.push_str(&format!("Mix @{long}{{2%cups}} and @sugar{{1%cup}}.\n\n")),
            1 if pictures => body.push_str("Stir [- image: not-a-path -] well [- image: -] then rest.\n\n"),
            _ => body.push_str("Add @flour{1%cup}, @milk{250%ml}, @salt{1%tsp} and @butter{2%tbsp}.\n\n"),
        }
    }
    let mut s = fm + &body;
    while s.len() > bytes {
        // trim the last paragraph off rather than cut a token in half
        let cut = s[..s.len() - 2].rfind("\n\n").unwrap();
        s.truncate(cut + 2);
    }
    s
}

fn scale_request(v: Value) -> ScaleRequest {
    serde_json::from_value(v).unwrap()
}

// ----- the five shapes, one by one -------------------------------------------------------------

/// (e) A name of 1,000 ignorable words: was cubic in its words (14.8 s per lookup).
#[tokio::test]
async fn a_name_of_a_thousand_ignorable_words_is_looked_up_in_linear_work() {
    let _g = WORK.lock().await;
    for n in [1_000usize, 4_000] {
        let only = ignorable_name(n - 1, "chopped");
        let before = work::WEIGHT_LOOKUP.local();
        assert!(density::lookup(&only).is_none());
        let spent = work::WEIGHT_LOOKUP.local() - before;
        assert!(spent <= 40 * n as u64, "{n} words: {spent} steps");

        // a known name after them is still found, as before
        let flour = ignorable_name(n, "flour");
        let before = work::WEIGHT_LOOKUP.local();
        assert!(density::lookup(&flour).is_some_and(|e| e.key.contains("flour")));
        assert!(work::WEIGHT_LOOKUP.local() - before <= 40 * n as u64);
    }
    // the results of ordinary names do not change
    for (name, key) in [("all purpose sifted flour", Some("all-purpose flour")), ("finely chopped flour", Some("flour")), ("flour, sifted", Some("flour")), ("unicorn dust", None)] {
        let got = density::lookup(name).map(|e| e.key);
        assert!(got == key || (key == Some("flour") && got.is_some_and(|k| k.contains("flour"))), "{name}: {got:?}");
    }
}

/// (b) A recipe of the largest size made only of ingredient tokens, scaled by weight: matching
/// every row to its parsed ingredient was quadratic (100,000 tokens, 11.8 s).
#[tokio::test]
async fn a_recipe_of_only_ingredient_tokens_is_converted_to_weights_in_linear_work() {
    let _g = WORK.lock().await;
    let mut text = String::from("---\ntitle: Tokens\n---\n\n");
    while text.len() < SAVE_BYTES - 16 {
        text.push_str("@flour{1%cup} ");
    }
    text.push('\n');
    let tokens = text.matches('@').count();
    assert!(tokens > 70_000, "{tokens}");
    let req = scale_request(json!({"weights": "dry"}));
    let mut result = scale::scale_linear(&text, &req, false).unwrap();
    assert_eq!(result.ingredients.len(), tokens);
    let (rows, lookup) = (work::WEIGHT_ROWS.local(), work::WEIGHT_LOOKUP.local());
    density::apply_weights_small(&mut result, WeightMode::Dry, false, &|n| density::resolve(n, None)).unwrap();
    assert_eq!(work::WEIGHT_ROWS.local() - rows, tokens as u64, "each row matched once");
    assert!(work::WEIGHT_LOOKUP.local() - lookup <= 20 * tokens as u64);
    let w = result.weights.as_ref().unwrap();
    assert_eq!(w.converted, tokens, "every cup of flour became grams");
    assert!(result.ingredients.iter().all(|r| r.scaled_unit.as_deref() == Some("g")));
}

/// (c) Very many `image`, `images` and `source_images` values: de-duplicated with a set,
/// first-seen order kept (80,000 values took 10.8 s with `Vec::contains`).
#[tokio::test]
async fn very_many_picture_values_are_de_duplicated_in_linear_work() {
    let _g = WORK.lock().await;
    let n = 40_000;
    let gallery: Vec<String> = (0..n).map(|i| format!("https://example.invalid/{}.jpg", i % (n / 2))).collect();
    let sources: Vec<String> = (0..n).map(|i| format!("x{}", i % 1000)).collect();
    let text = format!(
        "---\ntitle: P\nimage: [{}]\nimages: [{}]\nsource_images: [{}]\n---\n\nStep.\n",
        gallery.join(", "),
        gallery.iter().rev().cloned().collect::<Vec<_>>().join(", "),
        sources.join(", ")
    );
    let recipe = cooklang::parse(&text);
    let before = work::PICTURE_DEDUP.local();
    let pics = simmer::images::pictures_of(&recipe);
    let spent = work::PICTURE_DEDUP.local() - before;
    assert!(spent <= 3 * n as u64 + 10, "{spent} steps for {} values", 3 * n);
    assert_eq!(pics.external.len(), n / 2);
    assert_eq!(pics.external[..3], ["https://example.invalid/0.jpg", "https://example.invalid/1.jpg", "https://example.invalid/2.jpg"]);
    assert_eq!(pics.sources_other.len(), 1000);
    assert_eq!(pics.sources_other[999], "x999");
    // steps() reads the pictures once per call, not once per step
    let before = work::PICTURE_DEDUP.local();
    let _ = recipe.steps();
    assert!(work::PICTURE_DEDUP.local() - before <= 3 * n as u64 + 10);
}

/// (d) Very many malformed picture tokens and picture values through the lint: each finding
/// was placed by counting lines from the start (20,000 findings, 2.0 s), and each value was
/// found with its own search of the whole text.
#[tokio::test]
async fn very_many_malformed_pictures_are_linted_in_linear_work() {
    let _g = WORK.lock().await;
    let n = 10_000;
    let bad: Vec<String> = (0..n).map(|i| format!("images/bad{i}.jpg")).collect();
    let mut text = format!("---\ntitle: L\nimages: [{}]\nsource_images: [{}]\n---\n\n", bad.join(", "), bad.join(", "));
    for _ in 0..n {
        text.push_str("Stir [- image: nope -] here.\n\n");
    }
    let before = work::LINT_SCAN.local();
    let issues = cooklang::lint(&text);
    let spent = work::LINT_SCAN.local() - before;
    assert!(spent <= 4 * text.len() as u64, "{spent} steps for {} bytes", text.len());
    assert_eq!(issues.len(), cooklang::MAX_LINT_ISSUES + 1, "the cap and its summary");
    // the first findings are the front matter values, at the place they are written
    let line3 = text.lines().nth(2).unwrap();
    assert_eq!((issues[0].line, issues[0].column), (3, 1 + line3[..line3.find("images/bad0.jpg").unwrap()].chars().count()));
    assert!(issues[0].message.contains("images/bad0.jpg"), "{:?}", issues[0]);
    assert_eq!(issues[1].line, 3);
}

/// Each picture value's place is where `find` puts it: its first occurrence in the text.
#[test]
fn picture_value_findings_keep_their_place() {
    let text = "---\ntitle: images/x.jpg twice\nimages: [images/x.jpg, images/xy.jpg]\nsource_images: [/images/q]\n---\n\nStep.\n";
    let issues = cooklang::lint(text);
    let at = |needle: &str| issues.iter().find(|i| i.message.contains(needle)).map(|i| (i.line, i.column)).unwrap();
    assert_eq!(at("\"images/x.jpg\""), (2, 8), "in the title, where find meets it first");
    assert_eq!(at("\"images/xy.jpg\""), (3, 24));
    assert_eq!(at("\"/images/q\""), (4, 17));
}

/// (f) 10,000 duplicate tags removed and renamed: no panic (the loop ended in `unreachable!`),
/// the right result, a bounded number of parses whatever the number of duplicates.
#[tokio::test]
async fn ten_thousand_duplicate_tags_are_removed_and_renamed_in_a_bounded_number_of_parses() {
    let _g = WORK.lock().await;
    let n = 10_000;
    let text = format!("---\ntitle: T\ntags: [{}, keep]\n---\n\n>> tags: dup, other\n\nStep.\n", vec!["dup"; n].join(", "));
    type Edit = fn(&str) -> me::MetaResult<String>;
    let edits: Vec<(&str, Edit, Vec<&str>)> = vec![
        ("remove", |t| me::remove_list_value(t, &TAGS, "dup"), vec!["keep", "other"]),
        ("rename", |t| me::rename_list_value(t, &TAGS, "dup", "single"), vec!["single", "keep", "other"]),
        ("respell", |t| me::rename_list_value(t, &TAGS, "dup", "Dup"), vec!["Dup", "keep", "other"]),
        ("merge", |t| me::rename_list_value(t, &TAGS, "dup", "keep"), vec!["keep", "other"]),
    ];
    for (what, run, want) in edits {
        let before = work::META_PARSES.local();
        let out = run(&text).unwrap_or_else(|e| panic!("{what}: {e}"));
        let parses = work::META_PARSES.local() - before;
        assert!(parses <= 6, "{what}: {parses} parses");
        assert_eq!(me::list(&out, &TAGS).unwrap(), want, "{what}");
        assert!(out.ends_with("\nStep.\n"), "{what}: {out:.200}");
    }
}

// ----- S23: the factor range of every scaling form ---------------------------------------------

#[test]
fn the_factor_range_is_finite_normal_and_inclusive() {
    assert_eq!((scale::MIN_FACTOR, scale::MAX_FACTOR), (0.05, 20.0));
    for ok in [0.05, 1.0, 20.0, 1.0 / 20.0, 0.1 * 0.5] {
        assert!(scale::factor_in_range(ok), "{ok}");
    }
    for bad in [0.0, -1.0, 0.049, 20.001, 1e300, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 1e-320, f64::MIN_POSITIVE / 2.0] {
        assert!(!scale::factor_in_range(bad), "{bad}");
    }
}

#[test]
fn quantities_that_are_not_numbers_read_as_words() {
    for q in ["inf", "-inf", "infinity", "NaN", "nan", "1e999", "1e-320", "1/inf", "1 NaN", "inf/inf"] {
        assert_eq!(cooklang::parse_quantity(q), None, "{q}");
    }
    for (q, v) in [("0", 0.0), ("1/2", 0.5), ("1 1/2", 1.5), ("1,5", 1.5), ("1e3", 1000.0)] {
        assert_eq!(cooklang::parse_quantity(q), Some(v), "{q}");
    }
    // in recipe text such an amount is kept as written, like any other word, and is not scaled
    let text = "---\ntitle: N\n---\n\nAdd @salt{NaN%g}, @pepper{inf%g} and @sugar{1e-320%g}.\n";
    let r = cooklang::parse(text);
    let ings = r.ingredients();
    assert_eq!(ings.iter().map(|i| (i.quantity.as_deref(), i.quantity_value)).collect::<Vec<_>>(), [(Some("NaN"), None), (Some("inf"), None), (Some("1e-320"), None)]);
    let _ = cooklang::lint(text);
    let out = scale::scale_linear(text, &scale_request(json!({"factor": 2})), false).unwrap();
    assert!(out.cook.contains("@salt{NaN%g}") && out.cook.contains("@pepper{inf%g}"), "{}", out.cook);
    for w in [json!({"weights": "dry"}), json!({"weights": "all"})] {
        let mut r = scale::scale_linear(text, &scale_request(w), false).unwrap();
        density::apply_weights_small(&mut r, WeightMode::All, false, &|n| density::resolve(n, None)).unwrap();
    }
}

const PASTA: &str = "---\ntitle: Pasta\nservings: 2\n---\n\nCook @spaghetti{200%g} with @salt{1%tsp}.\n";

/// The ingredient target ("I have N grams of this") is held to 0.05 to 20, like `factor` and
/// `servings`, over HTTP and MCP; amounts that are not numbers are refused.
#[tokio::test]
async fn ingredient_target_scaling_has_the_factor_range_of_the_other_targets() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA)]);
    let _w = WORK.lock().await;
    let app = app(&fx.svc);
    let scale = |body: Value| {
        let app = app.clone();
        async move { http(&app, "POST", "/api/recipes/pasta/scale", &[], body).await }
    };
    // the bounds themselves: 10 g and 4 kg of 200 g
    for (q, f) in [("10", 0.05), ("4000", 20.0), ("4", 0.02 * 1000.0), ("2", 10.0)] {
        let unit = if q == "4" || q == "2" { "kg" } else { "g" };
        let (st, v) = scale(json!({"ingredient": "spaghetti", "quantity": q, "unit": unit})).await;
        assert_eq!(st, StatusCode::OK, "{q} {unit}: {v}");
        assert!((v["factor"].as_f64().unwrap() - f).abs() < 1e-9, "{q} {unit}: {v}");
    }
    // out of range: the same answer as an out-of-range factor
    let (st, factor_err) = scale(json!({"factor": 21})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let range = |v: &Value| v["error"]["message"].as_str().unwrap_or_default().contains("it must be between 0.05 and 20");
    assert!(range(&factor_err), "{factor_err}");
    for q in ["1e300", "9", "4001", "1e-300"] {
        let (st, v) = scale(json!({"ingredient": "spaghetti", "quantity": q, "unit": "g"})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}: {v}");
        assert_eq!(v["error"]["code"], factor_err["error"]["code"], "{q}: {v}");
        assert!(range(&v), "{q}: {v}");
        assert!(v.to_string().len() < 400, "a short message for {q}: {v}");
    }
    // not numbers, a subnormal, a negative number, nothing: refused as well (400)
    for q in ["inf", "NaN", "1e-320", "-5", "0", "1e999"] {
        let (st, v) = scale(json!({"ingredient": "spaghetti", "quantity": q, "unit": "g"})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}: {v}");
        assert_eq!(v["error"]["code"], factor_err["error"]["code"], "{q}: {v}");
    }
    // a subnormal factor or servings is outside the range too
    for body in [json!({"factor": 5e-324}), json!({"servings": 1e-320})] {
        let (st, v) = scale(body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {v}");
    }
    // the MCP tool goes the same way
    let (err, r) = mcp(&app, "recipes_scale", json!({"id": "pasta", "ingredient": "spaghetti", "quantity": "1e300", "unit": "g"})).await;
    assert!(err, "{r}");
    assert!(r.to_string().contains("between 0.05 and 20"), "{r}");
    let (err, r) = mcp(&app, "recipes_scale", json!({"id": "pasta", "ingredient": "spaghetti", "quantity": "inf", "unit": "g"})).await;
    assert!(err, "{r}");
    let (err, r) = mcp(&app, "recipes_scale", json!({"id": "pasta", "ingredient": "spaghetti", "quantity": "4000", "unit": "g"})).await;
    assert!(!err, "{r}");
}

// ----- (a) the largest recipe through every path -----------------------------------------------

/// A recipe of the largest allowed size through the anonymous preview, a save, scaling by
/// weight and a tag rename: the check that "no caps" is safe. Every counted step stays linear
/// in the size of the text, and the metadata editor parses the text a bounded number of times.
#[tokio::test]
async fn the_largest_recipe_goes_through_preview_save_weights_and_a_rename_in_linear_work() {
    let (_g, fx) = fixture!(&[("seed.cook", PASTA)]);
    let _w = WORK.lock().await;

    // the anonymous preview, at its limit (the JSON body), with every picture shape
    let mut text = big_recipe(PREVIEW_BYTES, true);
    let body = |t: &str| json!({"cook": t}).to_string();
    while body(&text).len() > PREVIEW_BYTES {
        let cut = text[..text.len() - 2].rfind("\n\n").unwrap();
        text.truncate(cut + 2);
    }
    assert!(body(&text).len() > PREVIEW_BYTES - 1024);
    let open = simmer::routes::api_router(fx.svc.clone());
    let before = counts();
    let req = Request::builder().method("POST").uri("/api/recipes/preview").header("content-type", "application/json").body(Body::from(body(&text))).unwrap();
    let resp = open.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let preview: Value = serde_json::from_slice(&http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes()).unwrap();
    assert!(preview["ingredients"].as_array().unwrap().len() > 1000, "{:.300}", preview.to_string());
    assert!(preview["errors"].as_array().unwrap().iter().any(|e| e["message"].as_str().unwrap_or_default().contains("is not a picture path")), "{:.300}", preview["errors"]);
    let spent = counts().since(&before);
    spent.linear_in(text.len(), 8, "preview");
    assert!(spent.parses <= 20, "preview: {} metadata parses", spent.parses);

    // a save at the save limit, then scaling it by weight
    let text = big_recipe(SAVE_BYTES - 4096, false);
    let app = app(&fx.svc);
    let before = counts();
    let (st, v) = http(&app, "POST", "/api/recipes", &[], json!({"cook": text})).await;
    assert!(st.is_success(), "{st} {:.300}", v.to_string());
    let id = "big";
    let spent = counts().since(&before);
    spent.linear_in(text.len(), 8, "save");
    assert!(spent.parses <= 40, "save: {} metadata parses", spent.parses);

    let before = counts();
    let (st, v) = http(&app, "POST", &format!("/api/recipes/{id}/scale"), &[], json!({"weights": "dry"})).await;
    assert_eq!(st, StatusCode::OK, "{:.300}", v.to_string());
    assert!(v["weights"]["converted"].as_u64().unwrap() > 1000, "{}", v["weights"]);
    let spent = counts().since(&before);
    spent.linear_in(text.len(), 8, "scale by weight");

    // renaming the tag it carries thousands of times, in front matter and in `>>` lines
    let before = counts();
    let (st, p) = http(&app, "PUT", "/api/tags/dup", &[], json!({"new_name": "single", "preview": true})).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    let (st, v) = http(&app, "PUT", "/api/tags/dup", &[], json!({"new_name": "single", "preview_token": p["preview_token"]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let spent = counts().since(&before);
    assert!(spent.parses <= 60, "rename: {} metadata parses", spent.parses);
    let (st, r) = http(&app, "GET", &format!("/api/recipes/{id}"), &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    let tags: Vec<&str> = r["tags"].as_array().or(r["summary"]["tags"].as_array()).unwrap().iter().filter_map(|t| t.as_str()).collect();
    assert!(tags.contains(&"single") && !tags.contains(&"dup"), "{tags:?}");
}

// ----- the preview keeps its slot until its work ends ------------------------------------------

/// Wave 2 runs a POST on an ordinary route in a task of its own that holds the request's slot
/// (`overload::cut_off`); the preview's work now waits for and runs on the bounded lane
/// `COMPUTE`. A client that hangs up mid-work does not give the slot back early: it is taken
/// until the work has run, and free afterwards.
#[tokio::test]
async fn an_anonymous_preview_keeps_its_slot_until_its_work_ends_when_the_client_hangs_up() {
    let _w = WORK.lock().await;
    let dead = "postgres://nobody:nothing@127.0.0.1:1/none";
    let tmp = tempfile::tempdir().unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(dead).unwrap().into();
    let mut cfg = simmer::config::Config::for_tests(dead);
    cfg.repo_dir = tmp.path().join("repo");
    cfg.data_dir = tmp.path().join("data");
    let svc = simmer::service::AppService::from_parts(pool, cfg);
    let limits = simmer::overload::Limits::new(8, 4, Duration::from_millis(200));
    let (total, anonymous) = (limits.total.clone(), limits.anonymous.clone());
    let app = simmer::routes::app_live_with(simmer::service::live::Live::new(svc), limits);

    let text = "---\ntitle: Held\n---\n\nStir [- image: nope -] well.\n";
    let preview = || {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/recipes/preview")
            .header("content-type", "application/json")
            .body(Body::from(json!({"cook": text}).to_string()))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo("192.168.1.20:50000".parse::<SocketAddr>().unwrap()));
        req
    };
    // first, a preview that runs: its lint is counted
    let lint_before = work::LINT_SCAN.get();
    let resp = app.clone().oneshot(preview()).await.unwrap();
    let status = resp.status();
    let bytes = http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    assert!(work::LINT_SCAN.get() > lint_before, "the preview's lint is counted: {}", String::from_utf8_lossy(&bytes));

    // both permits of the lane taken, so the preview's work cannot run yet
    let mut gates = vec![];
    let mut holders = vec![];
    for _ in 0..simmer::blocking::COMPUTE.available() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        holders.push(simmer::blocking::start(&simmer::blocking::COMPUTE, move || rx.recv().ok()).await.unwrap());
        gates.push(tx);
    }
    assert_eq!(simmer::blocking::COMPUTE.available(), 0);

    let client = tokio::spawn(app.clone().oneshot(preview()));
    let free = |t: &Arc<tokio::sync::Semaphore>| t.available_permits();
    tokio::time::timeout(Duration::from_secs(10), async {
        while free(&total) == 8 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the preview was admitted");
    let lint_before = work::LINT_SCAN.get();

    // the client hangs up while the work waits for the lane
    client.abort();
    let _ = client.await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!((free(&total), free(&anonymous)), (7, 3), "the slot stays taken while the work has not run");
    assert_eq!(work::LINT_SCAN.get(), lint_before, "the work has not run yet");

    // the lane frees up: the work runs, then the slot is given back
    drop(gates);
    for h in holders {
        h.join().await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        while free(&total) != 8 || free(&anonymous) != 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the slot is free after the work");
    assert!(work::LINT_SCAN.get() > lint_before, "the preview's lint ran before the slot was given back");
}
