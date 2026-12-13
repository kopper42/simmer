//! Preview tokens and HTTP/MCP consistency of the multi-file operations, plus the
//! single-recipe tag editor on front matter it cannot edit.
//!
//! Skips when TEST_DATABASE_URL is unset. The tests in this file share the test database, so
//! they take a process-wide lock.

#[path = "review_correctness_support.rs"]
mod support;

use simmer::models::*;
use serde_json::Value;
use support::*;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn bulk_opts(token: Option<&str>, key: &str) -> BulkOptions {
    BulkOptions { preview: false, preview_token: token.map(str::to_string), expected_revision: None, idempotency_key: Some(key.into()), latest: false }
}

fn preview() -> BulkOptions {
    BulkOptions { preview: true, preview_token: None, expected_revision: None, idempotency_key: None, latest: false }
}

fn token_of<T: std::fmt::Debug>(r: BulkResponse<T>) -> String {
    match r {
        BulkResponse::Preview(p) => p.preview_token,
        other => panic!("expected a preview, got {other:?}"),
    }
}

/// Put the service into file mode (definitions in recipe-taxonomy.json) and declare `x`.
async fn file_mode(svc: &simmer::service::AppService) {
    let cli = svc.as_caller(Caller::cli());
    if svc.tag_listing("tag").await.unwrap().definitions.source != "file" {
        cli.export_taxonomy_opts(BulkOptions::latest()).await.unwrap();
    }
    cli.create_tag_opts("tag", TagCreate { name: "x".into(), recipes: vec![] }, BulkOptions::latest()).await.unwrap();
}

const A: &str = "---\ntitle: A\ntags: [x]\n---\nBoil @water{1%l}.\n";
const B: &str = "---\ntitle: B\ntags: [x, y]\n---\nFry @egg{1}.\n";
const C: &str = "---\ntitle: C\ntags: [z]\n---\nCut @bread{1}.\n";

#[tokio::test]
async fn preview_tokens_are_bound_to_operation_parameters_and_target_set() {
    let _g = DB_LOCK.lock().await;
    let Some(db) = db_url() else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let remote = Remote::new(&[("a.cook", A), ("b.cook", B), ("c.cook", C)]);
    let svc = fresh_service(remote.config(&db, "clone")).await;
    file_mode(&svc).await;

    let tok = token_of(svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, preview()).await.unwrap());

    // the token does not execute other parameters or other operations (400, nothing written)
    let commits = remote.commit_count();
    let e = svc.rename_tag_opts("tag", "x", TagRename { new_name: "v".into() }, bulk_opts(Some(&tok), "k-other-params")).await.unwrap_err();
    assert!(e.to_string().to_lowercase().contains("token"), "{e}");
    let e = svc.merge_tags_opts("tag", TagMerge { sources: vec!["x".into()], target: "w".into() }, bulk_opts(Some(&tok), "k-merge")).await.unwrap_err();
    assert!(e.to_string().to_lowercase().contains("token"), "{e}");
    let e = svc.delete_tag_opts("tag", "x", bulk_opts(Some(&tok), "k-delete")).await.unwrap_err();
    assert!(e.to_string().to_lowercase().contains("token"), "{e}");
    let e = svc.rename_tag_opts("category", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&tok), "k-cat")).await.unwrap_err();
    assert!(e.to_string().to_lowercase().contains("token"), "{e}");
    // a forged token with the same commit but another hash
    let forged = format!("{}{}", &tok[..tok.len() - 4], "0000");
    assert!(svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&forged), "k-forged")).await.is_err());
    // without any token: 428
    let e = svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(None, "k-none")).await.unwrap_err();
    assert!(format!("{e:?}").to_lowercase().contains("revision"), "{e:?}");
    assert_eq!(remote.commit_count(), commits, "nothing written by refused executions");

    // a recipe that starts using the tag after the preview: appeared -> 409
    remote.external(&[Ext::Write("c.cook", "---\ntitle: C\ntags: [z, x]\n---\nCut @bread{1}.\n")], "external: tag c with x").unwrap();
    let e = svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&tok), "k-appeared")).await.unwrap_err();
    let s = format!("{e:?}");
    assert!(s.contains("target_set_changed") && s.contains("c.cook"), "{s}");

    // definitions file changed externally after the preview (rename target `w` defined there): 409
    let tok = token_of(svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, preview()).await.unwrap());
    let defs = remote.file("recipe-taxonomy.json").unwrap();
    let v: Value = serde_json::from_str(&defs).unwrap();
    let mut v2 = v.clone();
    // add a definition for `w` in whatever shape the file uses for `x`
    let s2 = serde_json::to_string_pretty(&v2).unwrap().replacen("\"x\"", "\"w\"", 1);
    let _ = &mut v2;
    let merged = {
        // keep x and add w: put both texts' entries together by appending w's object
        let with_w: Value = serde_json::from_str(&s2).unwrap();
        fn merge(a: &mut Value, b: &Value) {
            match (a, b) {
                (Value::Object(ma), Value::Object(mb)) => {
                    for (k, vb) in mb {
                        match ma.get_mut(k) {
                            Some(va) => merge(va, vb),
                            None => {
                                ma.insert(k.clone(), vb.clone());
                            }
                        }
                    }
                }
                (Value::Array(aa), Value::Array(ab)) => {
                    for x in ab {
                        if !aa.contains(x) {
                            aa.push(x.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        let mut m = v.clone();
        merge(&mut m, &with_w);
        serde_json::to_string_pretty(&m).unwrap() + "\n"
    };
    assert!(merged.contains("\"w\"") && merged.contains("\"x\""), "{merged}");
    remote.external(&[Ext::Write("recipe-taxonomy.json", &merged)], "external: define w").unwrap();
    let e = svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&tok), "k-defs")).await.unwrap_err();
    let s = format!("{e:?}");
    assert!(s.contains("target_set_changed") && s.contains("recipe-taxonomy.json"), "{s}");

    // rename target collision in a recipe already in the set (a.cook gets `w`): 409
    let tok = token_of(svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, preview()).await.unwrap());
    remote.external(&[Ext::Write("a.cook", "---\ntitle: A\ntags: [x, w]\n---\nBoil @water{1%l}.\n")], "external: a gets w").unwrap();
    let e = svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&tok), "k-collision")).await.unwrap_err();
    assert!(format!("{e:?}").contains("target_set_changed"), "{e:?}");

    // execute, then reuse: same key replays, another key is refused (set has disappeared)
    let tok = token_of(svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, preview()).await.unwrap());
    let BulkResponse::Done(done) = svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&tok), "k-run")).await.unwrap() else { panic!() };
    assert!(done.changed);
    let after = remote.commit_count();
    let BulkResponse::Done(again) = svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&tok), "k-run")).await.unwrap() else { panic!() };
    assert!(again.replayed && again.commit == done.commit);
    let e = svc.rename_tag_opts("tag", "x", TagRename { new_name: "w".into() }, bulk_opts(Some(&tok), "k-run-2")).await.unwrap_err();
    assert!(format!("{e:?}").contains("target_set_changed"), "{e:?}");
    assert_eq!(remote.commit_count(), after);
    for p in ["a.cook", "b.cook", "c.cook"] {
        let f = remote.file(p).unwrap();
        assert!(!f.contains("[x") && !f.contains(", x"), "{p}: {f}");
    }

    // import: a token for one content does not import another content under the same name
    let files = vec![ImportFile { name: "new.cook".into(), content: "---\ntitle: N\n---\nMix @flour{1}.\n".into() }];
    let tok = token_of(svc.import_files_opts(files, preview()).await.unwrap());
    let other = vec![ImportFile { name: "new.cook".into(), content: "---\ntitle: N\n---\nMix @sugar{1}.\n".into() }];
    assert!(svc.import_files_opts(other, bulk_opts(Some(&tok), "k-imp")).await.is_err());
    assert!(remote.file("new.cook").is_none());
}

/// labels_assign / POST /api/recipes/{id}/tags on front matter the editor cannot
/// handle used to answer success with `changed: false`. Fixed: the single-recipe
/// editor is the lossless metadata editor the bulk path uses, and its typed error is a 422
/// `unprocessable` (`reason: metadata_not_editable`) naming the problem; nothing is committed.
#[tokio::test]
async fn single_tag_assign_on_unparseable_front_matter_is_a_422_naming_the_problem() {
    let _g = DB_LOCK.lock().await;
    let Some(db) = db_url() else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let bad = include_str!("fixtures/metadata/21-malformed-bad-yaml.cook");
    let unclosed = include_str!("fixtures/metadata/20-malformed-unclosed-front-matter.cook");
    let dup = include_str!("fixtures/metadata/duplicate-keys.cook");
    let remote = Remote::new(&[("bad.cook", bad), ("unclosed.cook", unclosed), ("dup.cook", dup)]);
    let svc = fresh_service(remote.config(&db, "clone")).await;
    let commits = remote.commit_count();
    for (path, add, name) in [("bad.cook", true, "brand-new"), ("unclosed.cook", true, "brand-new"), ("dup.cook", true, "brand-new"), ("bad.cook", false, "b")] {
        let e = svc.assign_tag_opts(path, "tag", name, add, WriteOptions::default()).await.unwrap_err();
        // FIXED: a clear error instead of a silent no-op
        assert_eq!((e.status().as_u16(), e.code()), (422, "unprocessable"), "{path} add={add}: {e}");
        let j = e.to_json();
        assert_eq!(j["error"]["reason"], serde_json::json!("metadata_not_editable"), "{j}");
        assert_eq!(j["error"]["path"], serde_json::json!(path), "{j}");
        assert!(e.to_string().contains(path) && e.to_string().contains("Nothing was changed"), "{e}");
    }
    assert_eq!(remote.commit_count(), commits);
    assert!(!remote.file("bad.cook").unwrap().contains("brand-new"));
}
