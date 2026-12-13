//! Adding a note to a recipe without the editor (`src/recipe_note.rs`, `add_note_opts`,
//! `POST /api/recipes/{id}/notes`, `recipes_add_note`): one commit per note with the writer's
//! name and date in the line, no revision needed, idempotent replay, and nothing saved when the
//! note cannot be added. Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when
//! unset).

mod common;

use axum::http::StatusCode;
use chrono::{Duration, Utc};
use common::*;
use simmer::cooklang::Item;
use simmer::models::{Caller, Outcome, WriteOptions};
use serde_json::{json, Value};

const SOUP: &str = "---\ntitle: Soup\n---\nBoil @water{1%l}.\n";

fn today() -> String {
    Utc::now().date_naive().to_string()
}

#[tokio::test]
async fn a_note_is_one_commit_with_the_date_and_the_writers_name() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let n = fx.commit_count();
    let alice = fx.svc.as_caller(Caller::user("alice"));

    let r = alice.add_note_opts("soup", "  Needs more\nsalt. ", None, WriteOptions::default()).await.unwrap();
    assert!(r.changed);
    assert_eq!(r.outcome, Outcome::SavedIndexed);
    assert_eq!(fx.commit_count(), n + 1);
    let want = format!("{SOUP}\n== Notes ==\n\n> {}, alice: Needs more salt.\n", today());
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(want.as_str()));
    assert_eq!(r.revision.as_deref(), Some(fx.remote_blob("soup.cook").as_str()));
    assert!(fx.last_message().starts_with("Add note to recipe: Soup"), "{}", fx.last_message());
    let trailers = fx.last_trailers();
    assert!(trailers.contains("note_add") && trailers.contains("Created-by: alice"), "{trailers}");

    // the answer carries the recipe with the note as the last item of a Notes section
    let recipe = r.recipe.expect("indexed recipe");
    let last = recipe.sections.last().unwrap();
    assert_eq!(last.name.as_deref(), Some("Notes"));
    assert!(matches!(last.items.last(), Some(Item::Note { text }) if text.ends_with("alice: Needs more salt.")));

    // a second note, by the API token (no name), with the writer's own date, joins the section
    let yesterday = Utc::now().date_naive() - Duration::days(1);
    fx.svc.add_note_opts("soup", "Good cold.", Some(yesterday), WriteOptions::default()).await.unwrap();
    assert_eq!(fx.remote_file("soup.cook").unwrap(), format!("{want}> {yesterday}: Good cold.\n"));
    assert_eq!(fx.commit_count(), n + 2);
}

#[tokio::test]
async fn a_note_follows_an_edit_made_elsewhere_and_a_date_far_off_is_replaced() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let read_rev = fx.remote_blob("soup.cook");
    let edited = "---\ntitle: Soup\n---\nBoil @water{2%l}.\n";
    fx.external_commit(&[("soup.cook", Some(edited))], "edit in Forgejo");

    // no revision: the note goes onto whatever the file is now
    let far = Utc::now().date_naive() - Duration::days(40);
    fx.svc.add_note_opts("soup", "Doubled.", Some(far), WriteOptions::default()).await.unwrap();
    assert_eq!(fx.remote_file("soup.cook").unwrap(), format!("{edited}\n== Notes ==\n\n> {}: Doubled.\n", today()));

    // a revision, when sent, is checked
    let head = fx.remote_head();
    let e = fx.svc.add_note_opts("soup", "Again.", None, rev(&read_rev)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert_eq!(fx.remote_head(), head);
}

#[tokio::test]
async fn the_same_key_adds_the_note_once() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let first = fx.svc.add_note_opts("soup", "Once.", None, key("note-1")).await.unwrap();
    let n = fx.commit_count();
    let again = fx.svc.add_note_opts("soup", "Once.", None, key("note-1")).await.unwrap();
    assert!(again.replayed);
    assert_eq!(again.commit, first.commit);
    assert_eq!(fx.commit_count(), n);
    assert_eq!(fx.remote_file("soup.cook").unwrap().matches("Once.").count(), 1);
    // the key with another note is refused
    let e = fx.svc.add_note_opts("soup", "Twice.", None, key("note-1")).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_note_that_cannot_be_added_saves_nothing() {
    let open = "Mix.\n[- never closed\n";
    let (_g, fx) = fixture!(&[("soup.cook", SOUP), ("open.cook", open)]);
    let n = fx.commit_count();

    for text in ["", " \n ", &"x".repeat(501)] {
        let e = fx.svc.add_note_opts("soup", text, None, WriteOptions::default()).await.unwrap_err();
        assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{e}");
    }
    let e = fx.svc.add_note_opts("open", "Ok.", None, WriteOptions::default()).await.unwrap_err();
    let j = e.to_json();
    assert_eq!((e.status(), &j["error"]["reason"], &j["error"]["path"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("note_not_appendable"), &json!("open.cook")), "{j}");
    let e = fx.svc.add_note_opts("nowhere", "Ok.", None, WriteOptions::default()).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::NOT_FOUND);

    assert_eq!(fx.commit_count(), n);
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP));
    assert_eq!(fx.remote_file("open.cook").as_deref(), Some(open));
    assert_eq!(fx.dirty(), "", "the clone is left clean");
}

#[tokio::test]
async fn notes_over_http_and_mcp() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let app = common::app(&fx.svc);

    // adding a note needs credentials, like every write
    let anonymous = axum::http::Request::builder()
        .method("POST")
        .uri("/api/recipes/soup/notes")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(json!({ "text": "Hi." }).to_string()))
        .unwrap();
    let resp = tower::ServiceExt::oneshot(app.clone(), anonymous).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP));

    let (st, r) = http(&app, "POST", "/api/recipes/soup/notes", &[("idempotency-key", "http-note")], json!({ "text": "Over HTTP.", "date": today() })).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!((r["changed"].as_bool(), r["operation_id"].as_str()), (Some(true), Some("http-note")));
    let notes = |v: &Value| -> Vec<String> {
        let last = v["sections"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(last["name"], "Notes");
        last["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_string()).collect()
    };
    // over HTTP the writer is the logged-in user (the access token is for /mcp only), so the
    // line carries their name; over MCP there is no name
    assert_eq!(notes(&r["recipe"]), vec![format!("{}, tester: Over HTTP.", today())]);

    let (st, e) = http(&app, "POST", "/api/recipes/soup/notes", &[], json!({ "text": "   " })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    let (st, _) = http(&app, "POST", "/api/recipes/soup/notes", &[], json!({ "text": "x", "date": "tomorrow" })).await;
    assert!(st.is_client_error(), "{st}");

    let (is_err, m) = mcp(&app, "recipes_add_note", json!({ "recipe": "soup", "text": "Over MCP." })).await;
    assert!(!is_err, "{m}");
    let (st, got) = http(&app, "GET", "/api/recipes/soup", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(notes(&got), vec![format!("{}, tester: Over HTTP.", today()), format!("{}: Over MCP.", today())]);
}
