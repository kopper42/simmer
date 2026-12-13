//! Integration of stable ids with the multi-file operations and the write contract:
//! imports are creates through the application (new random id, an id
//! in use is a conflict), and every write path keeps ids and carries caller attribution and
//! operation trailers.
//!
//! Throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

mod common;

use std::collections::BTreeMap;

use common::*;
use simmer::git::parse_op_trailers_strict;
use simmer::identity::{self, IdSource};
use simmer::models::*;
use uuid::Uuid;

const X: &str = "5f0c1d2e-3b4a-4c5d-8e6f-7a8b9c0d1e2f";
const Y: &str = "6a1b2c3d-4e5f-4a6b-9c7d-8e9f0a1b2c3d";
const HAS_ID: &str = "---\ntitle: Has id\nid: 5f0c1d2e-3b4a-4c5d-8e6f-7a8b9c0d1e2f\ntags: [old]\n---\n\nBoil @water{1%l}.\n";
const PLAIN: &str = "---\ntitle: Plain\ntags: [old]\n---\n\nFry @egg{1}.\n";

fn file(name: &str, content: &str) -> ImportFile {
    ImportFile { name: name.into(), content: content.into() }
}

/// path -> (effective id, source) of every recipe at the remote head.
fn ids_at_head(fx: &Fx) -> BTreeMap<String, (Uuid, IdSource)> {
    let out = git(&fx.bare, &["ls-tree", "-r", "--name-only", "main"]);
    out.lines()
        .filter(|p| p.ends_with(".cook"))
        .map(|p| (p.to_string(), identity::effective_id(p, &fx.remote_file(p).unwrap())))
        .collect()
}

#[tokio::test]
async fn imports_are_creates_through_the_application() {
    let (_g, fx) = fixture!(&[("has-id.cook", HAS_ID), ("plain.cook", PLAIN)]);
    let before = ids_at_head(&fx);
    let batch = || {
        vec![
            file("new", "---\ntitle: New\n---\n\nStir @milk{1%cup}.\n"),
            file("keeps", &format!("---\ntitle: Keeps\nid: {Y}\n---\n\nWhisk @egg{{2}}.\n")),
            file("copied", &HAS_ID.replace("Boil", "Simmer")),
            file("lines", ">> title: Lines\n>> servings: 2\n\nToast @bread{2%slices}.\n"),
            file("bad-id", "---\ntitle: Bad\nid: not-a-uuid\n---\n\nX.\n"),
        ]
    };

    // the preview cannot show ids the server has not drawn yet; it shows kept ids
    let p = as_preview(fx.svc.import_files_opts(batch(), preview()).await.unwrap());
    let pf = p.files.clone().unwrap();
    let by = |name: &str| pf.iter().find(|f| f.name == name).unwrap().clone();
    assert_eq!((by("new").status.as_str(), by("new").id), ("created", None));
    assert_eq!((by("keeps").status.as_str(), by("keeps").id), ("created", Some(Uuid::parse_str(Y).unwrap())));
    assert_eq!(by("copied").status, "conflict", "{:?}", by("copied"));
    assert!(by("copied").error.unwrap().contains("already used by has-id.cook"));
    assert_eq!(by("bad-id").status, "error");
    assert!(p.targets.iter().filter(|t| t.path == "new.cook" || t.path == "lines.cook").all(|t| t.id.is_none()));

    let opts = BulkOptions { preview_token: Some(p.preview_token.clone()), idempotency_key: Some("k-import-ids".into()), ..Default::default() };
    let rep = as_done(fx.svc.import_files_opts(batch(), opts.clone()).await.unwrap());
    assert_eq!((rep.created, rep.conflicts, rep.errors), (3, 1, 1), "{rep:?}");
    let get = |name: &str| rep.files.iter().find(|f| f.name == name).unwrap().clone();
    // a file without an id gets a random UUID v4, written into its front matter
    let new = fx.remote_file("new.cook").unwrap();
    let (id, src) = identity::effective_id("new.cook", &new);
    assert_eq!(src, IdSource::Persistent, "{new}");
    assert_eq!(id.get_version_num(), 4);
    assert_eq!(get("new").id, Some(id));
    // `>>`-only files are converted to front matter, as for any create
    let lines = fx.remote_file("lines.cook").unwrap();
    assert!(lines.starts_with("---\n") && lines.contains("title: Lines"), "{lines}");
    assert_eq!(identity::effective_id("lines.cook", &lines), (get("lines").id.unwrap(), IdSource::Persistent));
    // an unused id is kept
    assert_eq!(identity::effective_id("keeps.cook", &fx.remote_file("keeps.cook").unwrap()), (Uuid::parse_str(Y).unwrap(), IdSource::Persistent));
    // the conflicting file was not written; existing recipes are untouched (an external file
    // without an id stays un-normalised)
    assert!(fx.remote_file("copied.cook").is_none());
    let after = ids_at_head(&fx);
    for (p, v) in &before {
        assert_eq!(after.get(p), Some(v), "{p}");
    }
    assert_eq!(after["plain.cook"].1, IdSource::Path);
    // the index agrees with the files
    assert_eq!(fx.svc.get_recipe(&id.to_string()).await.unwrap().summary.path, "new.cook");

    // a replay reports the ids that were committed, not new random ones
    let again = as_done(fx.svc.import_files_opts(batch(), opts).await.unwrap());
    assert!(again.replayed);
    for name in ["new", "lines", "keeps"] {
        assert_eq!(again.files.iter().find(|f| f.name == name).unwrap().id, get(name).id, "{name}");
    }

    // importing the same file again (without the id the server added) is `unchanged`; the
    // same content under another name is a duplicate
    let rep = fx
        .svc
        .import_files(vec![file("new", "---\ntitle: New\n---\n\nStir @milk{1%cup}.\n"), file("new-copy", "---\ntitle: New\n---\n\nStir @milk{1%cup}.\n")])
        .await
        .unwrap();
    assert_eq!((rep.unchanged, rep.duplicates, rep.created), (1, 1, 0), "{rep:?}");
    assert_eq!(rep.files[0].id, Some(id));
}

/// The trailers of the remote's last commit, checked: the application's block, the given
/// caller and operation type, a request hash, `Created-by` for a user, nothing else.
fn assert_trailers(fx: &Fx, caller: &str, uid: Option<&str>, op_type: &str) -> String {
    let msg = fx.last_message();
    let t = parse_op_trailers_strict(&msg).unwrap_or_else(|| panic!("no application trailer block in {msg:?}"));
    assert_eq!(t.caller, caller, "{msg}");
    assert_eq!(t.op_type, op_type, "{msg}");
    assert!(!t.request_hash.is_empty(), "request hash missing: {msg}");
    let trailers = git(&fx.bare, &["log", "-1", "--format=%(trailers:only,unfold)", "main"]);
    for line in trailers.lines().filter(|l| !l.trim().is_empty()) {
        assert!(line.starts_with("Recipe-Server-") || line.starts_with("Created-by: "), "foreign trailer {line:?} in {msg:?}");
    }
    match uid {
        Some(u) => assert!(trailers.contains(&format!("Created-by: {u}")), "{msg}"),
        None => assert!(!trailers.contains("Created-by:"), "{msg}"),
    }
    t.op_id
}

#[tokio::test]
async fn every_write_path_keeps_ids_and_carries_attribution_and_trailers() {
    let (_g, fx) = fixture!(&[("has-id.cook", HAS_ID), ("plain.cook", PLAIN), ("other.cook", "---\ntitle: Other\n---\n\nMix @flour{100%g}.\n")]);
    let alice = fx.svc.as_caller(Caller::user("alice"));
    let (who, uid) = ("user:alice", Some("alice"));
    let x = Uuid::parse_str(X).unwrap();
    let mut expect = ids_at_head(&fx);
    let check_ids = |fx: &Fx, expect: &BTreeMap<String, (Uuid, IdSource)>, what: &str| {
        assert_eq!(&ids_at_head(fx), expect, "ids after {what}");
    };

    // legacy database-only definition, exported later (before the definitions file exists)
    let legacy = fx.svc.pool.pick(
        "INSERT INTO tags (name, kind, declared) VALUES ('Legacy', 'tag', true) ON CONFLICT (kind, lower(name)) DO UPDATE SET declared = true",
        "INSERT INTO tags (name, name_key, kind, declared) VALUES ('Legacy', 'legacy', 'tag', true) ON CONFLICT (kind, name_key) DO UPDATE SET declared = true",
    );
    simmer::db::testing::execute(&fx.svc.pool, legacy, &[]).await;

    // single-recipe create
    let c = alice.create_recipe(RecipeInput { cook: Some("---\ntitle: Bread\n---\nKnead @flour{500%g}.\n".into()), ..Default::default() }).await.unwrap();
    assert_trailers(&fx, who, uid, "create");
    let bread = c.path.clone().unwrap();
    expect.insert(bread.clone(), (c.id.unwrap(), IdSource::Persistent));
    check_ids(&fx, &expect, "create");

    // single-recipe update (whole text without the id line)
    let r = alice
        .update_recipe_opts(X, RecipeInput { cook: Some("---\ntitle: Has id\ntags: [old]\n---\n\nBoil @water{2%l}.\n".into()), ..Default::default() }, WriteOptions {
            expected_revision: Some(fx.remote_blob("has-id.cook")),
            idempotency_key: None,
        })
        .await
        .unwrap();
    assert_eq!(r.id, Some(x));
    assert_trailers(&fx, who, uid, "update");
    check_ids(&fx, &expect, "update");

    // single-recipe tag assignment
    alice.assign_tag(X, "tag", "quick", true).await.unwrap();
    assert_trailers(&fx, who, uid, "tag_assign");
    check_ids(&fx, &expect, "assign");

    // multi-file operation with a preview token
    let p = as_preview(alice.rename_tag_opts("tag", "old", TagRename { new_name: "older".into() }, preview()).await.unwrap());
    assert!(p.targets.iter().any(|t| t.path == "has-id.cook" && t.id == Some(x)), "{p:?}");
    as_done(alice.rename_tag_opts("tag", "old", TagRename { new_name: "older".into() }, with_token(&p.preview_token)).await.unwrap());
    assert_trailers(&fx, who, uid, "tag_rename");
    check_ids(&fx, &expect, "bulk rename");

    // ingredient rename (multi-file, no preview: in-process caller)
    alice.rename_ingredient(IngredientRename { from: "flour".into(), to: "spelt flour".into() }).await.unwrap();
    assert_trailers(&fx, who, uid, "ingredient_rename");
    check_ids(&fx, &expect, "ingredient rename");

    // export-taxonomy (legacy definitions into the file)
    let ex = as_done(alice.export_taxonomy_opts(BulkOptions::latest()).await.unwrap());
    assert!(ex.exported.iter().any(|e| e.name == "Legacy"), "{ex:?}");
    assert_trailers(&fx, who, uid, "taxonomy_export");
    check_ids(&fx, &expect, "export-taxonomy");

    // taxonomy definition change only (no recipes)
    alice.create_tag("tag", TagCreate { name: "someday".into(), recipes: vec![] }).await.unwrap();
    assert_trailers(&fx, who, uid, "tag_create");
    check_ids(&fx, &expect, "taxonomy definition");

    // import
    let rep = alice.import_files(vec![file("soup", "---\ntitle: Soup\n---\n\nHeat @stock{1%l}.\n")]).await.unwrap();
    assert_trailers(&fx, who, uid, "import");
    expect.insert("soup.cook".into(), (rep.files[0].id.unwrap(), IdSource::Persistent));
    check_ids(&fx, &expect, "import");

    // normalise one un-normalised recipe: its id value stays (the path-derived id is written)
    let plain_id = identity::path_id("plain.cook");
    let n = alice.normalize_recipe_id("plain.cook", IdWriteRequest::default(), WriteOptions::default()).await.unwrap();
    assert_eq!(n.files[0].new_id, Some(plain_id));
    assert_trailers(&fx, who, uid, "id_normalize");
    expect.insert("plain.cook".into(), (plain_id, IdSource::Persistent));
    check_ids(&fx, &expect, "normalise");

    // assign-ids: every remaining un-normalised file keeps its id value
    let head = fx.remote_head();
    let dry = alice.assign_ids(AssignIdsRequest { dry_run: true, convert_meta_lines: false }, None).await.unwrap();
    assert_eq!(dry.assigned, 1, "{dry:?}");
    assert_eq!(fx.remote_head(), head, "a dry run commits nothing");
    alice.assign_ids(AssignIdsRequest::default(), Some("k-assign-ids".into())).await.unwrap();
    assert_trailers(&fx, who, uid, "id_assign_all");
    expect.insert("other.cook".into(), (identity::path_id("other.cook"), IdSource::Persistent));
    check_ids(&fx, &expect, "assign-ids");

    // new-id repair: exactly that recipe gets a new random id
    let r = alice.assign_new_recipe_id("other.cook", IdWriteRequest::default(), WriteOptions::default()).await.unwrap();
    let new_id = r.files[0].new_id.unwrap();
    assert_ne!(new_id, identity::path_id("other.cook"));
    assert_trailers(&fx, who, uid, "id_repair");
    expect.insert("other.cook".into(), (new_id, IdSource::Persistent));
    check_ids(&fx, &expect, "new-id");

    // single-recipe delete
    alice.delete_recipe_opts(&bread, WriteOptions { expected_revision: Some(fx.remote_blob(&bread)), idempotency_key: None }).await.unwrap();
    assert_trailers(&fx, who, uid, "delete");
    expect.remove(&bread);
    check_ids(&fx, &expect, "delete");

    // and a non-user caller is attributed by principal only
    fx.svc.assign_tag(X, "tag", "late", true).await.unwrap();
    assert_trailers(&fx, "bearer", None, "tag_assign");
    check_ids(&fx, &expect, "bearer assign");
}
