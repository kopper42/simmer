//! Multi-file operations: preview, execution against a previewed target
//! set, conflicts when the set changed, rebuild after a rejected push, no partial
//! application, idempotent replay from commit trailers, lossless tag/category and
//! ingredient edits, imports, and HTTP/MCP parity.
//!
//! Throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset). Races are
//! injected with a `reference-transaction` hook in the application clone, as in
//! tests/mutation_flow.rs.

mod common;

use axum::http::StatusCode;
use common::*;
use simmer::error::AppError;
use simmer::models::*;

const A: &str = "---\ntitle: A\ntags: [old, x]\n---\n\nStep a.\n";
const B: &str = ">> title: B\n>> tags: old\n\nStep b.\n";
const C: &str = "---\ntitle: C\ntags: [x]\n---\n\nStep c.\n";
const D_OLD: &str = "---\ntitle: D\ntags: old\n---\n\nStep d.\n";

fn rename(new: &str) -> TagRename {
    TagRename { new_name: new.into() }
}

async fn preview_rename(fx: &Fx) -> BulkPreview {
    as_preview(fx.svc.rename_tag_opts("tag", "old", rename("new"), preview()).await.unwrap())
}

#[tokio::test]
async fn preview_lists_the_target_set_then_execute_applies_it_in_one_commit() {
    let (_g, fx) = fixture!(&[("a.cook", A), ("b.cook", B), ("c.cook", C)]);
    let head = fx.remote_head();
    let p = preview_rename(&fx).await;
    assert!(p.preview);
    assert_eq!(p.commit, head);
    assert_eq!(p.op_type, "tag_rename");
    let paths: Vec<&str> = p.targets.iter().map(|t| t.path.as_str()).collect();
    assert_eq!(paths, ["a.cook", "b.cook"]);
    assert_eq!(p.targets[0].revision.as_deref(), Some(fx.remote_blob("a.cook").as_str()));
    assert_eq!(p.targets[0].id, Some(simmer::db::recipe_id("a.cook")));
    assert_eq!(p.targets[1].occurrences, 1);
    assert!(p.targets[0].summary.contains("old → new"), "{}", p.targets[0].summary);
    assert!(p.preview_token.starts_with(&format!("v1.{head}.")));
    assert_eq!(fx.remote_head(), head, "a preview changes nothing");

    let rep = as_done(fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token(&p.preview_token)).await.unwrap());
    assert!(rep.changed && !rep.replayed);
    assert_eq!(rep.outcome, Some(Outcome::SavedIndexed));
    assert_eq!(rep.paths, ["a.cook", "b.cook"]);
    assert_eq!(rep.changes.iter().map(|c| (c.path.as_str(), c.occurrences)).collect::<Vec<_>>(), [("a.cook", 1), ("b.cook", 1)]);
    assert_eq!(fx.commit_count(), 2, "one commit");
    assert_eq!(fx.last_commit_files(), ["a.cook", "b.cook"]);
    assert_eq!(fx.remote_file("a.cook").unwrap(), "---\ntitle: A\ntags: [new, x]\n---\n\nStep a.\n");
    assert_eq!(fx.remote_file("b.cook").unwrap(), ">> title: B\n>> tags: new\n\nStep b.\n");
    let msg = fx.last_message();
    for t in ["Recipe-Server-Op-Id: ", "Recipe-Server-Caller: bearer", "Recipe-Server-Op-Type: tag_rename", "Recipe-Server-Request-Hash: "] {
        assert!(msg.contains(t), "{t} missing in {msg}");
    }
    let tags = fx.svc.list_tags("tag").await.unwrap();
    assert!(tags.iter().any(|t| t.name == "new" && t.recipes == 2));
    assert!(!tags.iter().any(|t| t.name == "old"));
    assert!(fx.dirty().is_empty());
}

#[tokio::test]
async fn execute_after_a_targeted_file_changed_is_a_409_and_nothing_is_applied() {
    let (_g, fx) = fixture!(&[("a.cook", A), ("b.cook", B)]);
    let p = preview_rename(&fx).await;
    let old_rev = fx.remote_blob("a.cook");
    let head = fx.external_commit(&[("a.cook", Some(&A.replace("Step a.", "Step a, edited.")))], "edit a");
    let e = fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    let j = error_json(&e);
    assert_eq!(j["code"], "conflict");
    assert_eq!(j["reason"], "target_set_changed");
    assert_eq!(j["preview_commit"], p.commit.as_str());
    assert_eq!(j["current_commit"], head.as_str());
    assert_eq!(conflict_paths(&e, "changed"), ["a.cook"]);
    assert_eq!(j["changed"][0]["expected_revision"], old_rev.as_str());
    assert_eq!(j["changed"][0]["current_revision"], fx.remote_blob("a.cook").as_str());
    assert!(conflict_paths(&e, "appeared").is_empty() && conflict_paths(&e, "disappeared").is_empty());
    assert_eq!(fx.remote_head(), head, "nothing applied");
    assert!(fx.remote_file("b.cook").unwrap().contains("tags: old"));
    assert!(fx.dirty().is_empty());
}

#[tokio::test]
async fn execute_after_an_external_commit_added_a_recipe_to_the_set_lists_it() {
    let (_g, fx) = fixture!(&[("a.cook", A), ("c.cook", C)]);
    let p = as_preview(fx.svc.merge_tags_opts("tag", TagMerge { sources: vec!["old".into()], target: "x".into() }, preview()).await.unwrap());
    assert_eq!(p.targets.len(), 1);
    let head = fx.external_commit(&[("d.cook", Some(D_OLD))], "add d using old");
    let e = fx.svc.merge_tags_opts("tag", TagMerge { sources: vec!["old".into()], target: "x".into() }, with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert_eq!(conflict_paths(&e, "appeared"), ["d.cook"]);
    assert_eq!(error_json(&e)["appeared"][0]["revision"], fx.remote_blob("d.cook").as_str());
    assert_eq!(fx.remote_head(), head);
    // previewing again gives the new set, which then executes
    let p2 = as_preview(fx.svc.merge_tags_opts("tag", TagMerge { sources: vec!["old".into()], target: "x".into() }, preview()).await.unwrap());
    assert_eq!(p2.targets.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(), ["a.cook", "d.cook"]);
    let rep = as_done(fx.svc.merge_tags_opts("tag", TagMerge { sources: vec!["old".into()], target: "x".into() }, with_token(&p2.preview_token)).await.unwrap());
    assert_eq!(rep.changed_recipes, 2);
    assert_eq!(fx.remote_file("a.cook").unwrap(), "---\ntitle: A\ntags: [x]\n---\n\nStep a.\n");
}

#[tokio::test]
async fn a_competing_push_to_an_unrelated_file_is_rebuilt_and_succeeds() {
    let (_g, fx) = fixture!(&[("a.cook", A), ("b.cook", B), ("c.cook", C)]);
    let p = preview_rename(&fx).await;
    fx.prepare_helper_commit(&[("c.cook", Some(&C.replace("Step c.", "Step c, edited.")))], "unrelated edit");
    fx.arm_competing_push();
    let rep = as_done(fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token(&p.preview_token)).await.unwrap());
    assert!(fx.hook_fired(), "the competing push did not happen");
    assert!(rep.changed);
    assert_eq!(rep.paths, ["a.cook", "b.cook"]);
    assert_eq!(fx.commit_count(), 3, "seed, the competing commit, ours rebuilt on top");
    assert!(fx.remote_file("c.cook").unwrap().contains("edited"));
    assert!(fx.remote_file("a.cook").unwrap().contains("[new, x]"));
    let parent = common::git(&fx.bare, &["log", "-1", "--format=%s", "main^"]);
    assert_eq!(parent.trim(), "unrelated edit");
}

#[tokio::test]
async fn a_competing_push_that_changes_the_set_is_a_409_and_nothing_is_published() {
    let (_g, fx) = fixture!(&[("a.cook", A), ("b.cook", B)]);
    let p = preview_rename(&fx).await;
    fx.prepare_helper_commit(&[("d.cook", Some(D_OLD))], "add d using old");
    fx.arm_competing_push();
    let e = fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token(&p.preview_token)).await.unwrap_err();
    assert!(fx.hook_fired());
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert_eq!(conflict_paths(&e, "appeared"), ["d.cook"]);
    assert_eq!(fx.commit_count(), 2, "seed + the competing commit only");
    assert_eq!(common::git(&fx.bare, &["log", "-1", "--format=%s", "main"]).trim(), "add d using old");
    assert!(fx.remote_file("a.cook").unwrap().contains("[old, x]"));
    assert!(fx.dirty().is_empty());
}

#[tokio::test]
async fn executing_without_a_preview_is_refused_while_revisions_are_required() {
    let (_g, fx) = fixture!(&[("a.cook", A)]);
    let head = fx.remote_head();
    let e = fx.svc.rename_tag_opts("tag", "old", rename("new"), BulkOptions::default()).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(e.code(), "revision_required");
    assert!(e.to_string().contains("preview"), "{e}");
    assert_eq!(fx.remote_head(), head);
    // a token for a different request is refused
    let p = preview_rename(&fx).await;
    let e = fx.svc.rename_tag_opts("tag", "old", rename("other"), with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fx.remote_head(), head);
}

#[tokio::test]
async fn nothing_is_applied_when_one_file_cannot_be_edited_or_the_push_is_refused() {
    // y.cook carries the tag, but its front matter repeats a key, which the editor refuses
    const Y: &str = "---\ntitle: Y\ntitle: Y again\ntags: [old]\n---\n\nStep y.\n";
    let (_g, fx) = fixture!(&[("a.cook", A), ("y.cook", Y)]);
    let head = fx.remote_head();
    let e = fx.svc.delete_tag_opts("tag", "old", preview()).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{e}");
    assert!(e.to_string().contains("y.cook"), "{e}");
    let e = fx.svc.delete_tag("tag", "old").await.unwrap_err();
    assert!(e.to_string().contains("y.cook") && e.to_string().contains("nothing was changed"), "{e}");
    assert_eq!(fx.remote_head(), head);
    assert!(fx.dirty().is_empty());

    // a push the remote refuses: not saved, nothing published, the clone is clean
    let (_g2, fx) = {
        drop(_g);
        fixture!(&[("a.cook", A), ("b.cook", B)])
    };
    let head = fx.remote_head();
    let p = preview_rename(&fx).await;
    fx.refuse_pushes();
    let e = fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token_key(&p.preview_token, "k-refused")).await.unwrap_err();
    assert_eq!(e.code(), "not_saved", "{e}");
    assert_eq!(fx.remote_head(), head);
    assert!(fx.dirty().is_empty());
    assert_eq!(fx.svc.operation_status("k-refused").await.unwrap().status, "not_saved");
    // retrying with the same key once the remote accepts again applies it exactly once
    fx.accept_pushes();
    let rep = as_done(fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token_key(&p.preview_token, "k-refused")).await.unwrap());
    assert!(rep.changed);
    assert_eq!(fx.commits_with_op("k-refused"), 1);
}

#[tokio::test]
async fn replay_with_the_same_key_before_and_after_the_operations_table_is_emptied() {
    let (_g, fx) = fixture!(&[("a.cook", A), ("b.cook", B)]);
    let p = preview_rename(&fx).await;
    let first = as_done(fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token_key(&p.preview_token, "k-rename")).await.unwrap());
    assert_eq!(first.operation_id.as_deref(), Some("k-rename"));
    let n = fx.commit_count();
    let again = as_done(fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token_key(&p.preview_token, "k-rename")).await.unwrap());
    assert!(again.replayed && again.changed);
    assert_eq!(again.commit, first.commit);
    assert_eq!(again.changes, first.changes, "the report is rebuilt from Git");
    fx.truncate_operations().await;
    let third = as_done(fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token_key(&p.preview_token, "k-rename")).await.unwrap());
    assert!(third.replayed);
    assert_eq!(third.commit, first.commit);
    assert_eq!(third.changes, first.changes);
    assert_eq!(fx.commit_count(), n, "no second commit");
    // the same key for a different request
    let e = fx.svc.delete_tag_opts("tag", "x", BulkOptions { idempotency_key: Some("k-rename".into()), latest: true, ..Default::default() }).await.unwrap_err();
    assert!(matches!(e, AppError::IdempotencyMismatch { .. }), "{e}");
    let st = fx.svc.operation_status("k-rename").await.unwrap();
    assert_eq!((st.status.as_str(), st.op_type.as_deref()), ("saved", Some("tag_rename")));
}

#[tokio::test]
async fn a_tag_in_a_second_key_and_in_meta_lines_is_fully_renamed_and_removed() {
    const T: &str = "---\ntitle: T\ntags: [a, old]\ntag: Old\n---\n\n>> tags: old, b\n\nStep.\n";
    let (_g, fx) = fixture!(&[("t.cook", T)]);
    let rep = fx.svc.rename_tag("tag", "old", rename("new")).await.unwrap();
    assert_eq!(rep.changes[0].occurrences, 3);
    let after = fx.remote_file("t.cook").unwrap();
    assert!(!after.to_lowercase().contains("old"), "{after}");
    assert_eq!(after, "---\ntitle: T\ntags: [a, new]\n---\n\n>> tags: b\n\nStep.\n");
    assert_eq!(fx.svc.get_recipe("t").await.unwrap().summary.tags, ["a", "b", "new"]);

    let rep = fx.svc.delete_tag("tag", "b").await.unwrap();
    assert_eq!(rep.changed_recipes, 1);
    // the `>>` line goes; the blank lines around it are kept as written
    assert_eq!(fx.remote_file("t.cook").unwrap(), "---\ntitle: T\ntags: [a, new]\n---\n\n\nStep.\n");
    // a tag only in the `>>` line of a file with front matter is removed too (it used to be left behind)
    const TWO: &str = "---\ntitle: Two\ntags: a\n---\n\n>> tags: z\n\nStep.\n";
    fx.external_commit(&[("two.cook", Some(TWO))], "two");
    let rep = fx.svc.delete_tag("tag", "z").await.unwrap();
    assert_eq!((rep.changed_recipes, rep.changes[0].occurrences), (1, 1));
    assert_eq!(fx.svc.get_recipe("two").await.unwrap().summary.tags, ["a"]);
    // categories use the same editor: `course` and `categories` keys
    const CAT: &str = "---\ntitle: Cat\ncourse: Main\ncategories:\n  - Dinner\n  - main\n---\n\nStep.\n";
    fx.external_commit(&[("cat.cook", Some(CAT))], "cat");
    let rep = fx.svc.rename_tag("category", "main", rename("Mains")).await.unwrap();
    assert_eq!(rep.changes[0].occurrences, 2);
    assert_eq!(fx.remote_file("cat.cook").unwrap(), "---\ntitle: Cat\ncourse: Mains\ncategories:\n  - Dinner\n---\n\nStep.\n");
}

#[tokio::test]
async fn a_block_list_stays_a_block_list() {
    const BL: &str = "---\ntitle: Block\ntags:\n  - old\n  - keep # comment\n---\n\nStep.\n";
    let (_g, fx) = fixture!(&[("bl.cook", BL)]);
    fx.svc.rename_tag("tag", "old", rename("needs: quoting")).await.unwrap();
    assert_eq!(fx.remote_file("bl.cook").unwrap(), "---\ntitle: Block\ntags:\n  - \"needs: quoting\"\n  - keep # comment\n---\n\nStep.\n");
    fx.svc.delete_tag("tag", "needs: quoting").await.unwrap();
    assert_eq!(fx.remote_file("bl.cook").unwrap(), "---\ntitle: Block\ntags:\n  - keep # comment\n---\n\nStep.\n");
}

#[tokio::test]
async fn ingredient_rename_edits_every_token_including_references_and_nothing_else() {
    const F: &str = "---\ntitle: F\n---\n\nMix @flour{ 100 % g }( sifted ) with @water{}.\nAdd more @&flour{} later; flour dust is fine.\n-- @flour in a comment\n";
    let (_g, fx) = fixture!(&[("f.cook", F), ("g.cook", "Knead @Flour.\n")]);
    let p = as_preview(fx.svc.rename_ingredient_opts(IngredientRename { from: "flour".into(), to: "spelt flour".into() }, preview()).await.unwrap());
    assert_eq!(p.targets.iter().map(|t| (t.path.as_str(), t.occurrences)).collect::<Vec<_>>(), [("f.cook", 2), ("g.cook", 1)]);
    let rep = as_done(fx.svc.rename_ingredient_opts(IngredientRename { from: "flour".into(), to: "spelt flour".into() }, with_token(&p.preview_token)).await.unwrap());
    assert_eq!(rep.changed_recipes, 2);
    assert_eq!(
        fx.remote_file("f.cook").unwrap(),
        "---\ntitle: F\n---\n\nMix @spelt flour{ 100 % g }( sifted ) with @water{}.\nAdd more @&spelt flour{} later; flour dust is fine.\n-- @flour in a comment\n"
    );
    assert_eq!(fx.remote_file("g.cook").unwrap(), "Knead @spelt flour{}.\n");
    let ing = fx.svc.list_ingredients(IngredientListQuery::default()).await.unwrap();
    assert!(ing.iter().any(|i| i.name == "spelt flour" && i.uses == 3));
    assert!(!ing.iter().any(|i| i.name.eq_ignore_ascii_case("flour")));
    // merge into an existing name
    let rep = fx.svc.merge_ingredients(IngredientMerge { sources: vec!["water".into()], target: "spelt flour".into() }).await.unwrap();
    assert_eq!(rep.changes[0].occurrences, 1);
    assert!(fx.remote_file("f.cook").unwrap().contains("with @spelt flour{}."));
    // nobody uses it
    let e = fx.svc.rename_ingredient(IngredientRename { from: "saffron".into(), to: "x".into() }).await.unwrap_err();
    assert!(matches!(e, AppError::NotFound(_)));
}

#[tokio::test]
async fn an_import_is_one_operation_and_one_commit_and_replays_by_key() {
    const EXISTING: &str = "---\ntitle: Existing\n---\n\nOld.\n";
    let (_g, fx) = fixture!(&[("existing.cook", EXISTING)]);
    let f = |n: &str, c: &str| ImportFile { name: n.into(), content: c.into() };
    let files = || {
        vec![
            f("one", ">> title: One\n\nStep one.\n"),
            f("two.cook", ">> title: Two\n\nStep two.\n"),
            f("existing", "---\ntitle: Existing\n---\n\nReplaced?\n"),
            f("same", EXISTING),
            f("../evil", "Step.\n"),
            f("bad-id", "---\ntitle: Bad\nid: not-a-uuid\n---\n\nStep.\n"),
        ]
    };
    let p = as_preview(fx.svc.import_files_opts(files(), preview()).await.unwrap());
    assert_eq!(p.targets.iter().map(|t| (t.path.as_str(), t.action.as_str())).collect::<Vec<_>>(), [("one.cook", "create"), ("two.cook", "create")]);
    assert!(p.targets.iter().all(|t| t.revision.is_none()));
    let st: Vec<String> = p.files.as_ref().unwrap().iter().map(|r| r.status.clone()).collect();
    assert_eq!(st, ["created", "created", "conflict", "duplicate", "error", "error"]);

    let n = fx.commit_count();
    let rep = as_done(fx.svc.import_files_opts(files(), with_token_key(&p.preview_token, "k-import")).await.unwrap());
    assert_eq!((rep.created, rep.updated, rep.conflicts, rep.duplicates, rep.errors), (2, 0, 1, 1, 2));
    assert!(rep.files[2].error.as_deref().unwrap().contains("never overwrites"));
    assert_eq!(fx.commit_count(), n + 1, "one commit for the whole import");
    assert_eq!(fx.last_commit_files(), ["one.cook", "two.cook"]);
    assert_eq!(fx.remote_file("existing.cook").unwrap(), EXISTING, "never overwritten");
    assert_eq!(rep.outcome, Some(Outcome::SavedIndexed));

    // the same key: replayed (also after the cache is emptied), no second commit
    let again = as_done(fx.svc.import_files_opts(files(), with_token_key(&p.preview_token, "k-import")).await.unwrap());
    assert!(again.replayed);
    assert_eq!(again.commit, rep.commit);
    assert_eq!(again.created, 2);
    fx.truncate_operations().await;
    let third = as_done(fx.svc.import_files_opts(files(), with_token_key(&p.preview_token, "k-import")).await.unwrap());
    assert!(third.replayed);
    assert_eq!(third.commit, rep.commit);
    assert_eq!(fx.commit_count(), n + 1);
    // re-importing (new key) is idempotent by content
    let r = fx.svc.import_files(files()).await.unwrap();
    assert_eq!((r.created, r.unchanged), (0, 2));
    assert!(r.commit.is_none() && !r.changed);
}

#[tokio::test]
async fn an_import_conflicts_when_a_file_it_would_create_appeared_and_is_atomic_on_a_refused_push() {
    let (_g, fx) = fixture!(&[]);
    let f = |n: &str, c: &str| ImportFile { name: n.into(), content: c.into() };
    let files = || vec![f("one", ">> title: One\n\nStep one.\n"), f("two", ">> title: Two\n\nStep two.\n")];
    let p = as_preview(fx.svc.import_files_opts(files(), preview()).await.unwrap());
    let head = fx.external_commit(&[("two.cook", Some(">> title: Two (theirs)\n\nOther.\n"))], "someone created two");
    let e = fx.svc.import_files_opts(files(), with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert_eq!(conflict_paths(&e, "disappeared"), ["two.cook"]);
    assert_eq!(fx.remote_head(), head);
    assert!(fx.remote_file("one.cook").is_none(), "nothing applied");

    fx.refuse_pushes();
    let e = fx.svc.import_files(vec![f("three", ">> title: Three\n\nStep.\n"), f("four", ">> title: Four\n\nStep.\n")]).await.unwrap_err();
    assert_eq!(e.code(), "not_saved");
    assert_eq!(fx.remote_head(), head);
    assert!(fx.dirty().is_empty());
}


/// Computing the set once when the token's commit is the commit applied to (the usual case)
/// refuses what the second computation refused: a token of another request, a token whose
/// hash was altered, a token of a commit outside the history.
#[tokio::test]
async fn a_token_made_at_the_same_commit_still_binds_its_request() {
    let (_g, fx) = fixture!(&[("a.cook", A), ("b.cook", B), ("c.cook", C)]);
    let head = fx.remote_head();
    let p = preview_rename(&fx).await;
    assert_eq!(p.commit, head);
    // another target name: another request
    let e = fx.svc.rename_tag_opts("tag", "old", rename("other"), with_token(&p.preview_token)).await.unwrap_err();
    assert!(matches!(&e, AppError::BadRequest(m) if m.contains("does not belong")), "{e:?}");
    // the same request, the hash altered
    let (rest, last) = p.preview_token.split_at(p.preview_token.len() - 1);
    let forged = format!("{rest}{}", if last == "0" { "1" } else { "0" });
    let e = fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token(&forged)).await.unwrap_err();
    assert!(matches!(&e, AppError::BadRequest(m) if m.contains("does not belong")), "{e:?}");
    // a commit that is not in the history
    let stale = p.preview_token.replace(&head, &"1".repeat(head.len()));
    let e = fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token(&stale)).await.unwrap_err();
    assert!(format!("{e:?}").contains("preview_stale"), "{e:?}");
    assert_eq!(fx.remote_head(), head, "nothing applied");
    // and the right token still applies
    let rep = as_done(fx.svc.rename_tag_opts("tag", "old", rename("new"), with_token(&p.preview_token)).await.unwrap());
    assert!(rep.changed);
    assert_eq!(rep.paths, ["a.cook", "b.cook"]);
}
