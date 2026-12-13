//! The single-recipe write path: revision preconditions against
//! Git, idempotent replay from commit trailers, re-check after a rejected push, outcome
//! reporting, trailer safety and HTTP/MCP parity.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset). Races are
//! injected with git hooks in the application clone (`reference-transaction`, which also
//! runs for `--no-verify` commits and pushes), and index failures with a Postgres trigger
//! that is inert unless a marker row exists.

use axum::http::StatusCode;
use simmer::error::AppError;
use simmer::models::{Caller, MutationResult, Outcome, WriteOptions};
use serde_json::{json, Value};

mod common;
use common::*;

const SOUP: &str = "---\ntitle: Soup\n---\nBoil @water{1%l}.\n";
const SOUP2: &str = "---\ntitle: Soup\n---\nBoil @water{2%l}.\n";
const SOUP3: &str = "---\ntitle: Soup\n---\nBoil @water{3%l} with @salt{}.\n";
const BREAD: &str = "---\ntitle: Bread\n---\nKnead @flour{500%g}.\n";

fn conflict_details(e: &AppError) -> Value {
    match e {
        AppError::StaleWrite { .. } => e.to_json()["error"].clone(),
        other => panic!("expected a stale-write conflict, got {other:?}"),
    }
}

// ----- preconditions -----------------------------------------------------------------------

#[tokio::test]
async fn stale_update_is_a_409_with_the_current_revision_and_the_remote_is_unchanged() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let read_rev = fx.remote_blob("soup.cook");
    fx.external_commit(&[("soup.cook", Some(SOUP2))], "edit in Forgejo");
    let head = fx.remote_head();
    let current = fx.remote_blob("soup.cook");

    let err = fx.svc.update_recipe_opts("soup", cook(SOUP3), rev(&read_rev)).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::CONFLICT);
    let d = conflict_details(&err);
    assert_eq!(d["code"], "conflict");
    assert_eq!(d["reason"], "revision_mismatch");
    assert_eq!(d["path"], "soup.cook");
    assert_eq!(d["expected_revision"], read_rev.as_str());
    assert_eq!(d["current_revision"], current.as_str());
    assert_eq!(fx.remote_head(), head, "nothing may be published");
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP2));

    // with the current revision the update goes through
    let r = fx.svc.update_recipe_opts("soup", cook(SOUP3), rev(&current)).await.unwrap();
    assert!(r.changed);
    assert_eq!(r.outcome, Outcome::SavedIndexed);
    assert_eq!(r.revision.as_deref(), Some(fx.remote_blob("soup.cook").as_str()));
    assert_eq!(r.recipe.as_ref().unwrap().summary.blob_sha, fx.remote_blob("soup.cook"));
}

#[tokio::test]
async fn stale_delete_is_a_409_and_a_deleted_file_reports_deleted() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP), ("bread.cook", BREAD)]);
    let read_rev = fx.remote_blob("soup.cook");
    fx.external_commit(&[("soup.cook", Some(SOUP2))], "edit");
    let head = fx.remote_head();
    let err = fx.svc.delete_recipe_opts("soup.cook", rev(&read_rev)).await.unwrap_err();
    assert_eq!(conflict_details(&err)["reason"], "revision_mismatch");
    assert_eq!(fx.remote_head(), head);
    assert!(fx.remote_file("soup.cook").is_some());

    // revision given, but the file is gone
    let bread_rev = fx.remote_blob("bread.cook");
    fx.external_commit(&[("bread.cook", None)], "rm");
    let err = fx.svc.update_recipe_opts("bread.cook", cook(BREAD), rev(&bread_rev)).await.unwrap_err();
    let d = conflict_details(&err);
    assert_eq!(d["reason"], "deleted");
    assert_eq!(d["current_revision"], Value::Null);
}

#[tokio::test]
async fn create_requires_the_path_to_be_absent_in_git_even_when_the_index_lags() {
    let (_g, fx) = fixture!(&[]);
    // pushed externally, never indexed
    fx.external_commit(&[("soup.cook", Some(SOUP))], "external create");
    let err = fx.svc.create_recipe(cook(SOUP)).await.unwrap_err();
    let d = conflict_details(&err);
    assert_eq!(d["reason"], "already_exists");
    assert_eq!(d["current_revision"], fx.remote_blob("soup.cook").as_str());
}

#[tokio::test]
async fn missing_revision_is_428_when_required_and_a_logged_warning_when_not() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let head = fx.remote_head();
    let err = fx.svc.update_recipe_opts("soup", cook(SOUP2), WriteOptions::default()).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(err.code(), "revision_required");
    assert!(err.to_string().contains("expected_revision"), "{err}");
    let err = fx.svc.delete_recipe_opts("soup", WriteOptions::default()).await.unwrap_err();
    assert_eq!(err.code(), "revision_required");
    assert_eq!(fx.remote_head(), head);

    let mut cfg = fx.cfg.clone();
    cfg.require_revision = false;
    let lax = fx.service_with(cfg);
    let r = lax.update_recipe_opts("soup", cook(SOUP2), WriteOptions::default()).await.unwrap();
    assert!(r.changed);
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP2));
    let r = lax.delete_recipe_opts("soup", WriteOptions::default()).await.unwrap();
    assert!(r.changed && r.revision.is_none());
    assert!(fx.remote_file("soup.cook").is_none());
}

// ----- re-check after a rejected push -------------------------------------------------------

#[tokio::test]
async fn competing_commit_to_a_different_file_is_rechecked_and_the_write_succeeds() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP), ("bread.cook", BREAD)]);
    let soup_rev = fx.remote_blob("soup.cook");
    fx.prepare_helper_commit(&[("bread.cook", Some("---\ntitle: Bread\n---\nKnead @flour{600%g}.\n"))], "competing edit to bread");
    fx.arm_competing_push();

    let r = fx.svc.update_recipe_opts("soup", cook(SOUP2), key_rev("k-diff-file", &soup_rev)).await.unwrap();
    assert!(fx.hook_fired(), "the competing push must have happened between fetch and push");
    assert!(r.changed);
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP2));
    assert!(fx.remote_file("bread.cook").unwrap().contains("600%g"), "the competing commit stays");
    assert_eq!(fx.commits_with_op("k-diff-file"), 1, "exactly one commit, rebuilt on the new remote head");
    // ours is a fast-forward of theirs (no merge, no rebase of a stale tree)
    let parent = git(&fx.bare, &["rev-parse", "main^"]).trim().to_string();
    assert_eq!(git(&fx.bare, &["log", "-1", "--format=%s", &parent]).trim(), "competing edit to bread");
    assert_eq!(r.outcome, Outcome::SavedIndexed);
    assert_eq!(fx.indexed_head().await.as_deref(), Some(fx.remote_head().as_str()));
}

#[tokio::test]
async fn competing_commit_to_the_same_file_is_a_409_and_nothing_is_published() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let soup_rev = fx.remote_blob("soup.cook");
    fx.prepare_helper_commit(&[("soup.cook", Some(SOUP3))], "competing edit to soup");
    fx.arm_competing_push();

    let err = fx.svc.update_recipe_opts("soup", cook(SOUP2), key_rev("k-same-file", &soup_rev)).await.unwrap_err();
    assert!(fx.hook_fired());
    let d = conflict_details(&err);
    assert_eq!(d["reason"], "revision_mismatch");
    assert_eq!(d["current_revision"], fx.remote_blob("soup.cook").as_str());
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP3), "their edit survives");
    assert_eq!(fx.commits_with_op("k-same-file"), 0, "nothing of ours was published");
    assert_eq!(git(&fx.bare, &["log", "-1", "--format=%s", "main"]).trim(), "competing edit to soup");
}

// ----- idempotency ----------------------------------------------------------------------------

async fn assert_replay(fx: &Fx, first: &MutationResult, again: &MutationResult, commits: usize) {
    assert!(again.replayed, "second call must be a replay");
    assert!(!first.replayed);
    assert_eq!(again.operation_id, first.operation_id);
    assert_eq!(again.commit, first.commit);
    assert_eq!(again.revision, first.revision);
    assert_eq!(again.path, first.path);
    assert_eq!(fx.commit_count(), commits, "a replay makes no new commit");
}

#[tokio::test]
async fn retries_with_the_same_key_return_the_original_result_without_a_new_commit() {
    let (_g, fx) = fixture!(&[]);
    let c1 = fx.svc.create_recipe_opts(cook(SOUP), key("k-create")).await.unwrap();
    assert_eq!(c1.operation_id, "k-create");
    assert_eq!(c1.outcome, Outcome::SavedIndexed);
    let n = fx.commit_count();
    let c2 = fx.svc.create_recipe_opts(cook(SOUP), key("k-create")).await.unwrap();
    assert_replay(&fx, &c1, &c2, n).await;
    assert_eq!(c2.outcome, Outcome::SavedIndexed);

    let r0 = c1.revision.clone().unwrap();
    let u1 = fx.svc.update_recipe_opts("soup", cook(SOUP2), key_rev("k-update", &r0)).await.unwrap();
    let n = fx.commit_count();
    // the retry still carries the old revision: replay resolution comes first, so no false conflict
    let u2 = fx.svc.update_recipe_opts("soup", cook(SOUP2), key_rev("k-update", &r0)).await.unwrap();
    assert_replay(&fx, &u1, &u2, n).await;

    let r1 = u1.revision.clone().unwrap();
    let d1 = fx.svc.delete_recipe_opts("soup", key_rev("k-delete", &r1)).await.unwrap();
    let n = fx.commit_count();
    let d2 = fx.svc.delete_recipe_opts("soup", key_rev("k-delete", &r1)).await.unwrap();
    assert_replay(&fx, &d1, &d2, n).await;
    assert!(d2.revision.is_none());

    // trailers carry the operation, caller, type and request hash
    let msg = fx.last_message();
    assert!(msg.contains("Recipe-Server-Op-Id: k-delete\n"), "{msg}");
    assert!(msg.contains("Recipe-Server-Caller: bearer\n"), "{msg}");
    assert!(msg.contains("Recipe-Server-Op-Type: delete\n"), "{msg}");
    assert!(msg.contains("Recipe-Server-Request-Hash: "), "{msg}");
}

#[tokio::test]
async fn replay_still_works_after_the_operation_table_is_emptied() {
    let (_g, fx) = fixture!(&[]);
    let c1 = fx.svc.create_recipe_opts(cook(SOUP), key("k-create-t")).await.unwrap();
    let r0 = c1.revision.clone().unwrap();
    let u1 = fx.svc.update_recipe_opts("soup", cook(SOUP2), key_rev("k-update-t", &r0)).await.unwrap();
    let r1 = u1.revision.clone().unwrap();
    let d1 = fx.svc.delete_recipe_opts("soup", key_rev("k-delete-t", &r1)).await.unwrap();
    let n = fx.commit_count();

    fx.truncate_operations().await;
    let c2 = fx.svc.create_recipe_opts(cook(SOUP), key("k-create-t")).await.unwrap();
    assert_replay(&fx, &c1, &c2, n).await;
    fx.truncate_operations().await;
    let u2 = fx.svc.update_recipe_opts("soup", cook(SOUP2), key_rev("k-update-t", &r0)).await.unwrap();
    assert_replay(&fx, &u1, &u2, n).await;
    fx.truncate_operations().await;
    let d2 = fx.svc.delete_recipe_opts("soup", key_rev("k-delete-t", &r1)).await.unwrap();
    assert_replay(&fx, &d1, &d2, n).await;

    // the Git hit refilled the cache
    let cached = simmer::db::testing::int(&fx.svc.pool, "SELECT count(*) FROM operations WHERE op_id = 'k-delete-t'", &[]).await;
    assert_eq!(cached, 1);
}

#[tokio::test]
async fn the_same_key_with_a_different_request_or_caller_is_rejected() {
    let (_g, fx) = fixture!(&[]);
    fx.svc.create_recipe_opts(cook(SOUP), key("k-mismatch")).await.unwrap();
    let n = fx.commit_count();
    let err = fx.svc.create_recipe_opts(cook(BREAD), key("k-mismatch")).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err.code(), "idempotency_key_reused");
    assert_eq!(err.to_json()["error"]["operation_id"], "k-mismatch");
    // a different operation type with the same key
    let rev0 = fx.remote_blob("soup.cook");
    let err = fx.svc.delete_recipe_opts("soup", key_rev("k-mismatch", &rev0)).await.unwrap_err();
    assert_eq!(err.code(), "idempotency_key_reused");
    // the same request from another principal (keys are bound to the caller)
    let alice = fx.svc.as_caller(Caller::user("alice"));
    let err = alice.create_recipe_opts(cook(SOUP), key("k-mismatch")).await.unwrap_err();
    assert_eq!(err.code(), "idempotency_key_reused");
    // also when the evidence has to come from Git
    fx.truncate_operations().await;
    let err = fx.svc.create_recipe_opts(cook(BREAD), key("k-mismatch")).await.unwrap_err();
    assert_eq!(err.code(), "idempotency_key_reused");
    assert_eq!(fx.commit_count(), n);
    // malformed keys are a 400
    let err = fx.svc.create_recipe_opts(cook(BREAD), key("has space")).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::BAD_REQUEST);
}

// ----- outcomes ------------------------------------------------------------------------------

#[tokio::test]
async fn index_failure_after_push_is_saved_pending_and_a_later_sync_indexes_it_without_a_new_commit() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let before = fx.indexed_head().await;
    fx.break_index().await;
    let res = fx.svc.update_recipe_opts("soup", cook(SOUP2), key_rev("k-pending", &fx.remote_blob("soup.cook"))).await;
    fx.heal_index().await;
    let r = res.expect("a saved write is never an error because indexing failed");
    assert_eq!(r.outcome, Outcome::SavedIndexPending);
    assert!(!r.indexed && r.changed);
    assert!(r.recipe.is_none());
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP2), "saved in Git");
    assert_eq!(fx.indexed_head().await, before, "the index transaction was rolled back");
    let n = fx.commit_count();

    // the status lookup and a replay both say pending
    let st = fx.svc.operation_status("k-pending").await.unwrap();
    assert_eq!((st.status.as_str(), st.outcome.as_str()), ("saved", "saved_index_pending"));

    fx.svc.sync(Default::default()).await.unwrap();
    assert_eq!(fx.commit_count(), n, "reconciliation must not commit");
    assert_eq!(fx.indexed_head().await.as_deref(), Some(fx.remote_head().as_str()));
    let detail = fx.svc.get_recipe("soup").await.unwrap();
    assert!(detail.cook_source.contains("2%l"));
    let st = fx.svc.operation_status("k-pending").await.unwrap();
    assert_eq!(st.outcome, "saved_indexed");
    assert_eq!(st.revision, r.revision);
}

#[tokio::test]
async fn postgres_down_before_the_write_still_saves_and_replays_from_git() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let dead = fx.with_dead_database();
    let soup_rev = fx.remote_blob("soup.cook");
    // update by path and by id, resolved from Git (the index is unreachable)
    let r = dead.update_recipe_opts("soup.cook", cook(SOUP2), key_rev("k-dead", &soup_rev)).await.unwrap();
    assert_eq!(r.outcome, Outcome::SavedIndexPending);
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(SOUP2));
    let n = fx.commit_count();
    let again = dead.update_recipe_opts("soup.cook", cook(SOUP2), key_rev("k-dead", &soup_rev)).await.unwrap();
    assert!(again.replayed);
    assert_eq!(fx.commit_count(), n);

    let id = simmer::db::recipe_id("soup.cook").to_string();
    let rev2 = fx.remote_blob("soup.cook");
    let c = dead.create_recipe_opts(cook(BREAD), key("k-dead-create")).await.unwrap();
    assert_eq!(c.outcome, Outcome::SavedIndexPending);
    let d = dead.delete_recipe_opts(&id, rev(&rev2)).await.unwrap();
    assert!(d.changed);
    assert!(fx.remote_file("soup.cook").is_none());

    // the live service catches up without committing
    let n = fx.commit_count();
    fx.svc.sync(Default::default()).await.unwrap();
    assert_eq!(fx.commit_count(), n);
    assert!(fx.svc.get_recipe("bread").await.is_ok());
    assert!(fx.svc.get_recipe("soup").await.is_err());
}

#[tokio::test]
async fn push_that_lands_while_the_remote_becomes_unreachable_is_unknown_then_resolved() {
    let (_g, fx) = fixture!(&[]);
    fx.arm_push_lands_then_remote_vanishes();
    let err = fx.svc.create_recipe_opts(cook(SOUP), key("k-unknown")).await.unwrap_err();
    assert!(fx.hook_fired());
    assert_eq!(err.code(), "outcome_unknown", "{err}");
    let body = err.to_json();
    assert_eq!(body["error"]["operation_id"], "k-unknown");
    assert_eq!(body["error"]["outcome"], "unknown");

    // while the remote is unreachable the status lookup says unknown
    let st = fx.svc.operation_status("k-unknown").await.unwrap();
    assert_eq!(st.status, "unknown");

    fx.restore_remote();
    let st = fx.svc.operation_status("k-unknown").await.unwrap();
    assert_eq!(st.status, "saved", "{st:?}");
    assert_eq!(st.path.as_deref(), Some("soup.cook"));
    assert_eq!(st.revision.as_deref(), Some(fx.remote_blob("soup.cook").as_str()));

    // the client retries with the same key: the original result, no second recipe
    let n = fx.commit_count();
    let r = fx.svc.create_recipe_opts(cook(SOUP), key("k-unknown")).await.unwrap();
    assert!(r.replayed);
    assert_eq!(fx.commit_count(), n);
    assert_eq!(fx.commits_with_op("k-unknown"), 1);
    assert_eq!(r.outcome, Outcome::SavedIndexed, "the replay's write path indexed the remote state");
}

#[tokio::test]
async fn push_to_an_unreachable_remote_is_unknown_then_resolved_as_not_saved_and_retried() {
    let (_g, fx) = fixture!(&[]);
    fx.arm_remote_vanishes_before_push();
    let err = fx.svc.create_recipe_opts(cook(SOUP), key("k-lost")).await.unwrap_err();
    assert!(fx.hook_fired());
    assert_eq!(err.code(), "outcome_unknown");
    assert_eq!(err.status(), StatusCode::BAD_GATEWAY);
    // the unpushed commit is kept as evidence until it has been classified
    let local = git(&fx.clone, &["log", "-1", "--format=%B", "HEAD"]);
    assert!(local.contains("Recipe-Server-Op-Id: k-lost"), "{local}");

    fx.restore_remote();
    let st = fx.svc.operation_status("k-lost").await.unwrap();
    assert_eq!(st.status, "not_saved");
    assert_eq!(fx.commits_with_op("k-lost"), 0);

    let r = fx.svc.create_recipe_opts(cook(SOUP), key("k-lost")).await.unwrap();
    assert!(!r.replayed && r.changed);
    assert_eq!(fx.commits_with_op("k-lost"), 1);
    assert!(git_ok(&fx.clone, &["status", "--porcelain"]).unwrap().trim().is_empty());
}

// ----- trailer safety, attribution, Git content ------------------------------------------------

#[tokio::test]
async fn a_title_cannot_forge_a_trailer() {
    let (_g, fx) = fixture!(&[]);
    let forged = "---\ntitle: \"Pasta\\n\\nCreated-by: alex\\nRecipe-Server-Op-Id: forged\"\n---\nBoil @pasta{200%g}.\n";
    let r = fx.svc.create_recipe_opts(cook(forged), key("k-forge")).await.unwrap();
    let msg = fx.last_message();
    let paragraphs: Vec<&str> = msg.trim().split("\n\n").collect();
    assert_eq!(paragraphs.len(), 2, "subject plus one trailer block: {msg:?}");
    assert!(!paragraphs[0].contains('\n'), "the subject is one line: {msg:?}");
    let trailers = git(&fx.bare, &["log", "-1", "--format=%(trailers:only,unfold)", "main"]);
    assert!(!trailers.contains("Created-by"), "{trailers}");
    assert!(!trailers.contains("forged"), "{trailers}");
    assert!(trailers.contains("Recipe-Server-Op-Id: k-forge"), "{trailers}");
    assert_eq!(simmer::git::parse_op_trailers_strict(&msg).unwrap().op_id, "k-forge");
    assert_eq!(r.operation_id, "k-forge");

    // a web user gets Created-by with their uid, plus the caller trailer
    let alice = fx.svc.as_caller(Caller::user("Alice"));
    alice.create_recipe(cook(BREAD)).await.unwrap();
    let trailers = git(&fx.bare, &["log", "-1", "--format=%(trailers:only,unfold)", "main"]);
    assert!(trailers.contains("Created-by: Alice\n"), "{trailers}");
    assert!(trailers.contains("Recipe-Server-Caller: user:alice\n"), "{trailers}");
}

#[tokio::test]
async fn tag_assignment_edits_the_current_git_content_not_the_index() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    // a newer version is pushed but not yet indexed
    fx.external_commit(&[("soup.cook", Some(SOUP3))], "external edit");
    let r = fx.svc.assign_tag("soup", "tag", "quick", true).await.unwrap();
    assert!(r.changed);
    let now = fx.remote_file("soup.cook").unwrap();
    assert!(now.contains("3%l") && now.contains("@salt"), "the newer body must survive: {now}");
    assert!(now.contains("quick"), "{now}");
    assert!(fx.last_message().contains("Recipe-Server-Op-Type: tag_assign"));
    // with a stale revision it is refused
    let err = fx.svc.assign_tag_opts("soup", "tag", "dinner", true, rev("0000000000000000000000000000000000000000")).await.unwrap_err();
    assert_eq!(conflict_details(&err)["reason"], "revision_mismatch");
}

#[tokio::test]
async fn ambiguous_slugs_are_refused_instead_of_picking_the_first_path() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    std::fs::create_dir_all(fx.helper.join("old")).unwrap();
    fx.external_commit(&[("old/soup.cook", Some(SOUP2))], "second soup");
    let err = fx.svc.delete_recipe_opts("soup", rev(&fx.remote_blob("soup.cook"))).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::CONFLICT);
    assert!(err.to_string().contains("old/soup.cook"), "{err}");
}

// ----- HTTP and MCP parity ----------------------------------------------------------------------

fn without_op_id(mut v: Value) -> Value {
    if let Some(e) = v.get_mut("error").and_then(|e| e.as_object_mut()) {
        e.remove("operation_id");
    }
    v
}

#[tokio::test]
async fn http_and_mcp_give_identical_validation_conflict_and_replay_results() {
    let (_g, fx) = fixture!(&[("soup.cook", SOUP)]);
    let app = common::app(&fx.svc);
    let read_rev = fx.remote_blob("soup.cook");
    fx.external_commit(&[("soup.cook", Some(SOUP2))], "external edit");
    let head = fx.remote_head();

    // update with a stale revision
    let (st, h) = http(&app, "PUT", "/api/recipes/soup", &[], json!({ "cook": SOUP3, "expected_revision": read_rev })).await;
    assert_eq!(st, StatusCode::CONFLICT, "{h}");
    let (is_err, m) = mcp(&app, "recipes_update", json!({ "id": "soup", "cook": SOUP3, "expected_revision": read_rev })).await;
    assert!(is_err);
    assert_eq!(without_op_id(h.clone()), without_op_id(m), "same conflict object over both transports");
    assert_eq!(h["error"]["reason"], "revision_mismatch");
    assert_eq!(h["error"]["current_revision"], fx.remote_blob("soup.cook").as_str());

    // the same revision through If-Match
    let quoted = format!("\"{read_rev}\"");
    let (st, h2) = http(&app, "PUT", "/api/recipes/soup", &[("if-match", &quoted)], json!({ "cook": SOUP3 })).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(without_op_id(h2), without_op_id(h));

    // missing revision
    let (st, h) = http(&app, "PUT", "/api/recipes/soup", &[], json!({ "cook": SOUP3 })).await;
    assert_eq!(st, StatusCode::PRECONDITION_REQUIRED);
    let (is_err, m) = mcp(&app, "recipes_update", json!({ "id": "soup", "cook": SOUP3 })).await;
    assert!(is_err);
    assert_eq!(h, m);
    let (st, h) = http(&app, "DELETE", "/api/recipes/soup", &[], Value::Null).await;
    assert_eq!(st, StatusCode::PRECONDITION_REQUIRED);
    let (_, m) = mcp(&app, "recipes_delete", json!({ "id": "soup" })).await;
    assert_eq!(h, m);
    assert_eq!(fx.remote_head(), head);

    // create with a key over HTTP. A key belongs to its caller: over HTTP that is the logged-in
    // user, over MCP the token's holder (the token is for /mcp only, so the two transports no
    // longer share a caller). The same key from the other caller is refused and writes nothing;
    // the first caller's retry gets the original result.
    let (st, c1) = http(&app, "POST", "/api/recipes", &[("idempotency-key", "k-parity")], json!({ "cook": BREAD })).await;
    assert_eq!(st, StatusCode::CREATED, "{c1}");
    assert_eq!(c1["operation_id"], "k-parity");
    assert_eq!(c1["outcome"], "saved_indexed");
    assert_eq!(c1["replayed"], false);
    let n = fx.commit_count();
    let (is_err, c2) = mcp(&app, "recipes_create", json!({ "cook": BREAD, "idempotency_key": "k-parity" })).await;
    assert!(is_err, "{c2}");
    assert_eq!(c2["error"]["code"], "idempotency_key_reused");
    let (st, c3) = http(&app, "POST", "/api/recipes", &[("idempotency-key", "k-parity")], json!({ "cook": BREAD })).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(c3["replayed"], true);
    for f in ["operation_id", "commit", "revision", "path", "id", "outcome"] {
        assert_eq!(c1[f], c3[f], "field {f}");
    }
    assert_eq!(fx.commit_count(), n);

    // the same key with a different payload: the same 422 object over both
    let (st, h) = http(&app, "POST", "/api/recipes", &[("idempotency-key", "k-parity")], json!({ "cook": SOUP })).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (is_err, m) = mcp(&app, "recipes_create", json!({ "cook": SOUP, "idempotency_key": "k-parity" })).await;
    assert!(is_err);
    assert_eq!(h, m);

    // operation status over both
    let (st, h) = http(&app, "GET", "/api/operations/k-parity", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    let (_, m) = mcp(&app, "operations_get", json!({ "id": "k-parity" })).await;
    assert_eq!(h, m);
    assert_eq!(h["status"], "saved");

    // a successful update with the current revision over MCP, then an MCP retry with the same
    // key: the replay has the same shape as over HTTP above
    let cur = fx.remote_blob("soup.cook");
    let (is_err, u1) = mcp(&app, "recipes_update", json!({ "id": "soup", "cook": SOUP3, "expected_revision": cur, "idempotency_key": "k-parity-u" })).await;
    assert!(!is_err, "{u1}");
    assert_eq!(u1["replayed"], false);
    let (_, u2) = mcp(&app, "recipes_update", json!({ "id": "soup", "cook": SOUP3, "expected_revision": cur, "idempotency_key": "k-parity-u" })).await;
    assert_eq!(u2["replayed"], true);
    assert_eq!(u1["revision"], u2["revision"]);
    assert_eq!(u1["commit"], u2["commit"]);
}
