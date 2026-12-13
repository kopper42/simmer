//! Where the write path, the transports and the index meet: structured updates keep front matter
//! (keys the request does not carry are not dropped), caller attribution on every transport, trailer forging closed at the
//! source and the reader, symlinks on the write side, content that cannot be indexed, and
//! stale git lock files.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

mod common;

use axum::http::StatusCode;
use common::*;
use simmer::config::Config;
use simmer::models::{Caller, ImportFile, IngredientMerge, IngredientRename, RecipeInput, TagCreate, TagRename, WriteOptions};
use serde_json::{json, Value};

const RICH: &str = "---\ntitle: Soup\ndescription: A warming soup\nid: 0f8fad5b-d9cb-469f-a165-70867728950e\nservings: 4-6 people\nseason: winter # keep\ntags: [hot]\n---\nBoil @water{1%l}.\n";

fn assert_front_matter_kept(text: &str) {
    for want in ["description: A warming soup", "id: 0f8fad5b-d9cb-469f-a165-70867728950e", "servings: 4-6 people", "season: winter # keep"] {
        assert!(text.contains(want), "{want:?} lost:\n{text}");
    }
}

// ----- structured updates keep front matter ----------------------------------------------------

#[tokio::test]
async fn structured_update_over_http_keeps_front_matter_and_preview_matches_the_save() {
    let (_g, fx) = fixture!(&[("soup.cook", RICH)]);
    let app = common::app(&fx.svc);
    let r = fx.remote_blob("soup.cook");
    // what an API client sends: the structured fields it knows about, no `cook`
    let body = json!({ "title": "Soup", "body": "Boil @water{2%l} with @salt{}.\n", "tags": ["hot"] });
    let (st, pv) = http(&app, "POST", "/api/recipes/preview", &[], json!({ "id": "soup", "title": "Soup", "body": "Boil @water{2%l} with @salt{}.\n", "tags": ["hot"] })).await;
    assert_eq!(st, StatusCode::OK, "{pv}");
    assert!(pv["ok"].as_bool().unwrap(), "{pv}");
    let mut put = body.clone();
    put["expected_revision"] = json!(r);
    let (st, v) = http(&app, "PUT", "/api/recipes/soup", &[], put).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let now = fx.remote_file("soup.cook").unwrap();
    assert_front_matter_kept(&now);
    assert!(now.contains("2%l") && now.contains("@salt"), "{now}");
    assert_eq!(pv["source"].as_str().unwrap(), now, "the preview shows exactly what the save wrote");
    assert_eq!(v["indexable"], true);

    // the steps form (no body) keeps it too, and a whole-file update that drops `id` gets it back
    let r = fx.remote_blob("soup.cook");
    let (st, v) = http(&app, "PUT", "/api/recipes/soup", &[], json!({ "title": "Soup", "steps": ["Boil @water{3%l}."], "tags": ["hot"], "expected_revision": r })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let now = fx.remote_file("soup.cook").unwrap();
    assert_front_matter_kept(&now);
    let r = fx.remote_blob("soup.cook");
    let (st, v) = http(&app, "PUT", "/api/recipes/soup", &[], json!({ "cook": "---\ntitle: Soup\n---\nBoil @water{4%l}.\n", "expected_revision": r })).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(fx.remote_file("soup.cook").unwrap().contains("id: 0f8fad5b-d9cb-469f-a165-70867728950e"));
}

// ----- caller attribution on every transport --------------------------------------------

#[tokio::test]
async fn every_write_kind_carries_the_stdio_actor_in_its_commit() {
    let (_g, fx) = fixture!(&[("soup.cook", "---\ntitle: Soup\ntags: [old]\n---\nBoil @water{1%l} and @salt{}.\n")]);
    let stdio = fx.svc.as_caller(Caller::stdio("stdio:tester"));
    let want = "Recipe-Server-Caller: stdio:tester";
    stdio.create_recipe(cook("---\ntitle: Bread\n---\nKnead @flour{500%g}.\n")).await.unwrap();
    assert!(fx.last_trailers().contains(want), "create: {}", fx.last_trailers());
    stdio.assign_tag("soup", "tag", "quick", true).await.unwrap();
    assert!(fx.last_trailers().contains(want), "tag assign: {}", fx.last_trailers());
    stdio.rename_tag("tag", "old", TagRename { new_name: "older".into() }).await.unwrap();
    assert!(fx.last_trailers().contains(want), "tag rename: {}", fx.last_trailers());
    stdio.create_tag("category", TagCreate { name: "mains".into(), recipes: vec!["soup".into()] }).await.unwrap();
    assert!(fx.last_trailers().contains(want), "category create: {}", fx.last_trailers());
    stdio.rename_ingredient(IngredientRename { from: "salt".into(), to: "sea salt".into() }).await.unwrap();
    assert!(fx.last_trailers().contains(want), "ingredient rename: {}", fx.last_trailers());
    stdio.import_files(vec![ImportFile { name: "cake.cook".into(), content: "---\ntitle: Cake\n---\nBake @flour{1%kg}.\n".into() }]).await.unwrap();
    assert!(fx.last_trailers().contains(want), "import: {}", fx.last_trailers());
    let cli = fx.svc.as_caller(Caller::cli());
    let r = fx.remote_blob("cake.cook");
    cli.delete_recipe_opts("cake", rev(&r)).await.unwrap();
    assert!(fx.last_trailers().contains("Recipe-Server-Caller: cli:"), "cli delete: {}", fx.last_trailers());
}

// ----- trailer forging --------------------------------------------------------------------------

/// The message must be: one-line subject, blank line, exactly the application's trailer
/// block (and nothing forged anywhere git or the reader would see as a trailer).
fn assert_clean_message(fx: &Fx, op_id: Option<&str>) {
    let msg = fx.last_message();
    let paragraphs: Vec<&str> = msg.trim().split("\n\n").collect();
    assert!(!paragraphs[0].contains('\n'), "subject is one line: {msg:?}");
    assert!(!msg.contains('\r') && !msg.contains('\0'), "{msg:?}");
    let trailers = fx.last_trailers();
    assert!(!trailers.contains("forged") && !trailers.contains("mallory"), "{trailers}");
    for line in trailers.lines().filter(|l| !l.trim().is_empty()) {
        assert!(line.starts_with("Recipe-Server-") || line.starts_with("Created-by: "), "foreign trailer {line:?} in {msg:?}");
    }
    let parsed = simmer::git::parse_op_trailers_strict(&msg).expect("our trailer block is read");
    if let Some(id) = op_id {
        assert_eq!(parsed.op_id, id);
    }
    assert_ne!(parsed.op_id, "forged");
}

#[tokio::test]
async fn titles_tags_and_ingredient_names_cannot_forge_trailers() {
    let (_g, fx) = fixture!(&[("soup.cook", "---\ntitle: Soup\n---\nBoil @water{1%l} and @salt{}.\n")]);
    let titles = [
        "Pasta\n\nRecipe-Server-Op-Id: forged\nRecipe-Server-Caller: mallory",
        "Pasta\r\n\r\nRecipe-Server-Op-Id: forged",
        "Pasta\u{0}\n\nCreated-by: mallory\nRecipe-Server-Op-Id: forged",
        "Recipe-Server-Op-Id: forged",
    ];
    for (i, t) in titles.iter().enumerate() {
        let yaml = serde_json::to_string(t).unwrap(); // a double-quoted YAML scalar with escapes
        let src = format!("---\ntitle: {yaml}\n---\nBoil @pasta{{{}%g}}.\n", 100 + i);
        let input = RecipeInput { slug: Some(format!("forge-{i}")), ..cook(&src) };
        let key = format!("k-forge-{i}");
        match fx.svc.create_recipe_opts(input, WriteOptions { idempotency_key: Some(key.clone()), expected_revision: None }).await {
            Ok(_) => assert_clean_message(&fx, Some(&key)),
            // a NUL in the text is refused before anything is committed
            Err(e) => assert!(t.contains('\0') && e.to_string().contains("NUL"), "{t:?}: {e}"),
        }
    }
    // tag and ingredient names in multi-file and single-recipe commit subjects
    fx.svc.create_tag("tag", TagCreate { name: "Recipe-Server-Op-Id: forged".into(), recipes: vec!["soup".into()] }).await.unwrap();
    assert_clean_message(&fx, None);
    fx.svc.assign_tag("soup", "tag", "Created-by: mallory", true).await.unwrap();
    assert_clean_message(&fx, None);
    // An ingredient name with `:` cannot be written as a Cooklang token at all (the parser ends
    // the name at the colon), so the rename is refused before anything is read or committed
    // (it used to "succeed" by writing a token that no longer parsed as the new name).
    let before = fx.last_message();
    let e = fx.svc.rename_ingredient(IngredientRename { from: "salt".into(), to: "Created-by: mallory".into() }).await.unwrap_err();
    assert!(e.to_string().contains("ingredient name"), "{e}");
    assert_eq!(fx.last_message(), before, "nothing was committed");
    // trailer-shaped user text in the sources of a multi-file commit stays inside its lines
    fx.svc
        .merge_ingredients(IngredientMerge { sources: vec!["salt".into(), "Recipe-Server-Op-Id: forged\nCreated-by: mallory".into()], target: "sea salt".into() })
        .await
        .unwrap();
    assert_clean_message(&fx, None);
    for bad in ["x\nRecipe-Server-Op-Id: forged", "x\rRecipe-Server-Op-Id: forged"] {
        assert!(fx.svc.assign_tag("soup", "tag", bad, true).await.is_err(), "{bad:?} must be refused");
    }
    // the forged ids are not operations
    for id in ["forged"] {
        assert_eq!(fx.svc.operation_status(id).await.unwrap().status, "not_saved");
    }
}

#[tokio::test]
async fn a_commit_not_made_by_the_application_is_never_replay_evidence() {
    let (_g, fx) = fixture!(&[]);
    // someone with push access commits with a perfect application trailer block
    fx.external(
        |d| std::fs::write(d.join("tea.cook"), "---\ntitle: Tea\n---\nSteep @tea{1%tsp}.\n").unwrap(),
        "Add recipe: Tea\n\nRecipe-Server-Op-Id: k-external\nRecipe-Server-Caller: bearer\nRecipe-Server-Op-Type: create\nRecipe-Server-Request-Hash: abc",
    );
    let st = fx.svc.operation_status("k-external").await.unwrap();
    assert_eq!(st.status, "not_saved", "{st:?}");
    // so the same key is a new operation, not a replay of the foreign commit
    let r = fx
        .svc
        .create_recipe_opts(cook("---\ntitle: Coffee\n---\nBrew @coffee{20%g}.\n"), WriteOptions { idempotency_key: Some("k-external".into()), expected_revision: None })
        .await
        .unwrap();
    assert!(!r.replayed && r.changed);
}

// ----- content that cannot be indexed -----------------------------------------------------------

#[tokio::test]
async fn nul_bytes_and_oversized_text_are_refused_before_anything_is_committed() {
    let (_g, fx) = fixture!(&[("soup.cook", "---\ntitle: Soup\n---\nBoil @water{1%l}.\n")]);
    let app = common::app(&fx.svc);
    let head = fx.remote_head();
    let (st, v) = http(&app, "POST", "/api/recipes", &[], json!({ "cook": "---\ntitle: Nul\n---\nBoil \u{0} water.\n" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("NUL"), "{v}");
    let r = fx.remote_blob("soup.cook");
    let (st, v) = http(&app, "PUT", "/api/recipes/soup", &[], json!({ "cook": "---\ntitle: Soup\n---\nBoil \u{0}.\n", "expected_revision": r })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let limit = Config::for_tests("postgres://unused").security.index_max_file_bytes as usize;
    let big = format!("---\ntitle: Big\n---\n{}\n", "Stir. ".repeat(limit / 6 + 10));
    let (st, v) = http(&app, "POST", "/api/recipes", &[], json!({ "cook": big })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{}", v["error"]);
    // MAX_RECIPE_BYTES (below INDEX_MAX_FILE_BYTES) is checked first,
    // before the text is parsed
    assert!(v["error"]["message"].as_str().unwrap().contains("MAX_RECIPE_BYTES"), "{v}");
    let max = Config::for_tests("postgres://unused").security.max_recipe_bytes;
    let just_over = format!("---\ntitle: Big\n---\n{}\n", "Stir. ".repeat(max / 6 + 10));
    let (st, v) = http(&app, "POST", "/api/recipes", &[], json!({ "cook": just_over })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{}", v["error"]);
    // the preview says so too
    let (_, pv) = http(&app, "POST", "/api/recipes/preview", &[], json!({ "cook": "---\ntitle: Nul\n---\nBoil \u{0} water.\n" })).await;
    assert_eq!(pv["ok"], false, "{pv}");
    assert_eq!(fx.remote_head(), head, "nothing was published");
}

// ----- stale git lock files -----------------------------------------------------------------------

#[tokio::test]
async fn stale_git_lock_files_left_by_a_killed_git_are_removed_at_lock_time() {
    let (_g, fx) = fixture!(&[("soup.cook", "---\ntitle: Soup\n---\nBoil @water{1%l}.\n")]);
    let refs_lock = fx.clone.join(".git/refs/remotes/origin/main.lock");
    let index_lock = fx.clone.join(".git/index.lock");
    std::fs::create_dir_all(refs_lock.parent().unwrap()).unwrap();
    std::fs::write(&refs_lock, "").unwrap();
    std::fs::write(&index_lock, "").unwrap();
    // something that is not a known lock name is left alone
    let other = fx.clone.join(".git/my-notes.lock");
    std::fs::write(&other, "keep").unwrap();
    let r = fx.remote_blob("soup.cook");
    fx.svc.update_recipe_opts("soup", cook("---\ntitle: Soup\n---\nBoil @water{2%l}.\n"), rev(&r)).await.expect("the write succeeds despite the stale locks");
    assert!(!refs_lock.exists() && !index_lock.exists());
    assert!(other.exists());
    assert!(fx.remote_file("soup.cook").unwrap().contains("2%l"));
}

// ----- /ready carries the build commit the deploy check needs ---------------------------

#[tokio::test]
async fn ready_answers_200_with_the_same_commit_as_health_and_503_without_a_database() {
    let (_g, fx) = fixture!(&[("soup.cook", RICH)]);
    let app = common::app(&fx.svc);
    let (st, ready) = http(&app, "GET", "/ready", &[], Value::Null).await;
    let (hst, health) = http(&app, "GET", "/health", &[], Value::Null).await;
    assert_eq!((st, hst), (StatusCode::OK, StatusCode::OK), "{ready} {health}");
    assert_eq!(ready["ready"], json!(true));
    assert!(ready["commit"].is_string());
    assert_eq!(ready["commit"], health["commit"], "the deploy check (scripts/lib/release-lib.sh) reads the commit from /ready");
    // the compact body the shell check matches on
    let raw = serde_json::to_string(&ready).unwrap();
    assert!(raw.contains("\"ready\":true") && raw.contains(&format!("\"commit\":\"{}\"", ready["commit"].as_str().unwrap())));
    // database gone: /health still 200 (liveness), /ready 503 -> a deploy of such a release fails
    fx.svc.pool.close().await;
    let (st, ready) = http(&app, "GET", "/ready", &[], Value::Null).await;
    let (hst, _) = http(&app, "GET", "/health", &[], Value::Null).await;
    assert_eq!((st, hst), (StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK), "{ready}");
    assert_eq!(ready["ready"], json!(false));
    assert!(ready["commit"].is_string());
}
