//! Tag groups (docs/TAXONOMY.md, "Tag groups"): the `tag_groups` key of the definitions
//! file, its projection into the index, the `tag_groups_set` operation, group membership
//! under tag rename/merge/delete, the `tags` list filter and the facet counts of the Home
//! screen's filter menus.

mod common;

use axum::http::StatusCode;
use common::*;
use simmer::models::*;
use simmer::taxonomy::{TagGroup, ABSENT_REVISION, DEFINITIONS_PATH};
use serde_json::{json, Value};

fn cook(title: &str, tags: &str, category: &str) -> String {
    let mut s = format!("---\ntitle: {title}\n");
    if !tags.is_empty() {
        s.push_str(&format!("tags: [{tags}]\n"));
    }
    if !category.is_empty() {
        s.push_str(&format!("category: {category}\n"));
    }
    s + "---\n\nStep.\n"
}

/// Five recipes: two cuisines, one diet, one tag that is in no group, two categories.
fn recipes() -> Vec<(&'static str, String)> {
    vec![
        ("a.cook", cook("Pasta", "italian, vegetarian, quick", "Dinner")),
        ("b.cook", cook("Burger", "american, quick", "Dinner")),
        ("c.cook", cook("Pizza", "Italian", "Lunch")),
        ("d.cook", cook("Salad", "vegetarian, american", "Lunch")),
        ("e.cook", cook("Plain", "", "")),
    ]
}

fn group(name: &str, tags: &[&str]) -> TagGroup {
    TagGroup { name: name.into(), tags: tags.iter().map(|t| t.to_string()).collect() }
}

fn cuisine_and_diet() -> Vec<TagGroup> {
    vec![group("Cuisine", &["american", "italian", "thai"]), group("Diet", &["vegetarian"])]
}

fn at(rev: &str) -> BulkOptions {
    BulkOptions { expected_revision: Some(rev.into()), ..Default::default() }
}

fn at_key(rev: &str, key: &str) -> BulkOptions {
    BulkOptions { expected_revision: Some(rev.into()), idempotency_key: Some(key.into()), ..Default::default() }
}

fn shown(groups: &[TagGroup]) -> Vec<(String, Vec<String>)> {
    groups.iter().map(|g| (g.name.clone(), g.tags.clone())).collect()
}

fn pairs(spec: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    spec.iter().map(|(n, t)| (n.to_string(), t.iter().map(|x| x.to_string()).collect())).collect()
}

fn group_of(l: &TagListing, tag: &str) -> Option<String> {
    l.items.iter().find(|t| t.name == tag).unwrap_or_else(|| panic!("no tag {tag}")).group.clone()
}

const WITH_GROUPS: &str = "{\"version\": 2, \"tags\": [\"italian\"], \"tag_groups\": [{\"name\": \"Cuisine\", \"tags\": [\"american\", \"italian\", \"thai\"]}, {\"name\": \"Diet\", \"tags\": [\"vegetarian\"]}]}\n";

macro_rules! fx {
    ($extra:expr) => {{
        let owned = recipes();
        let mut files: Vec<(&str, &str)> = owned.iter().map(|(p, c)| (*p, c.as_str())).collect();
        files.extend_from_slice($extra);
        fixture!(&files)
    }};
}

// ----- the operation -----------------------------------------------------------------------------

#[tokio::test]
async fn setting_the_groups_writes_version_2_in_one_commit_and_lists_them() {
    let (_g, fx) = fx!(&[]);
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert!(l.groups.is_empty());
    assert!(l.items.iter().all(|t| t.group.is_none()));
    assert_eq!(l.definitions.revision, ABSENT_REVISION);
    let n = fx.commit_count();

    let r = as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at(&l.definitions.revision)).await.unwrap());
    assert_eq!(r["groups"][0], json!({ "name": "Cuisine", "tags": ["american", "italian", "thai"] }));
    assert_eq!(r["edit"]["changed"], true);
    assert_eq!(r["edit"]["definitions_changed"], true);
    assert_eq!(r["edit"]["changed_recipes"], 0);
    assert_eq!(fx.commit_count(), n + 1);
    assert_eq!(fx.last_commit_files(), [DEFINITIONS_PATH], "only the definitions file changes");
    assert_eq!(
        fx.remote_file(DEFINITIONS_PATH).unwrap(),
        "{\n  \"version\": 2,\n  \"tags\": [],\n  \"categories\": [],\n  \"tag_groups\": [\n    {\n      \"name\": \"Cuisine\",\n      \"tags\": [\n        \"american\",\n        \"italian\",\n        \"thai\"\n      ]\n    },\n    {\n      \"name\": \"Diet\",\n      \"tags\": [\n        \"vegetarian\"\n      ]\n    }\n  ]\n}\n"
    );
    let msg = fx.last_message();
    assert!(msg.contains("Recipe-Server-Op-Type: tag_groups_set") && msg.contains("Recipe-Server-Op-Id:") && msg.contains("Recipe-Server-Request-Hash:"), "{msg}");
    assert!(fx.dirty().is_empty());

    // the listing: groups in file order, members by display name ("Italian" is the spelling
    // the index shows for the ad-hoc tag), a member no recipe uses is still listed
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(shown(&l.groups), pairs(&[("Cuisine", &["american", "Italian", "thai"]), ("Diet", &["vegetarian"])]));
    assert_eq!(group_of(&l, "Italian").as_deref(), Some("Cuisine"));
    assert_eq!(group_of(&l, "vegetarian").as_deref(), Some("Diet"));
    assert_eq!(group_of(&l, "quick"), None);
    assert!(!l.items.iter().any(|t| t.name == "thai"), "grouping a tag does not define it");
    assert_eq!(l.definitions.revision, fx.remote_blob(DEFINITIONS_PATH));
    // categories have no groups
    let c = fx.svc.tag_listing("category").await.unwrap();
    assert!(c.groups.is_empty() && c.items.iter().all(|t| t.group.is_none()));

    // the same list again changes nothing: no commit
    let again = as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at(&l.definitions.revision)).await.unwrap());
    assert_eq!(again["edit"]["changed"], false);
    assert_eq!(fx.commit_count(), n + 1);

    // removing every group writes version 1 again (readable by the release before groups)
    as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: vec![] }, at(&l.definitions.revision)).await.unwrap());
    assert_eq!(fx.remote_file(DEFINITIONS_PATH).unwrap(), "{\n  \"version\": 1,\n  \"tags\": [],\n  \"categories\": []\n}\n");
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert!(l.groups.is_empty() && l.items.iter().all(|t| t.group.is_none()));
}

#[tokio::test]
async fn setting_the_groups_keeps_the_definitions_and_needs_a_current_revision() {
    let (_g, fx) = fx!(&[(DEFINITIONS_PATH, "{\"version\": 1, \"tags\": [\"keep\"], \"categories\": [\"Dinner\"]}\n")]);
    let rev0 = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at(&rev0)).await.unwrap());
    let text = fx.remote_file(DEFINITIONS_PATH).unwrap();
    assert!(text.contains("\"keep\"") && text.contains("\"Dinner\"") && text.contains("\"version\": 2"), "{text}");
    let head = fx.remote_head();

    // a second client still holding the old revision
    let e = fx.svc.set_tag_groups_opts(TagGroupsSet { groups: vec![group("Other", &["quick"])] }, at(&rev0)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    let j = error_json(&e);
    assert_eq!(j["reason"], "revision_mismatch");
    assert_eq!(j["path"], DEFINITIONS_PATH);
    assert_eq!(j["expected_revision"], rev0.as_str());
    assert_eq!(j["current_revision"], fx.remote_blob(DEFINITIONS_PATH).as_str());
    // neither a revision nor a preview: 428 while revisions are required
    let e = fx.svc.set_tag_groups_opts(TagGroupsSet { groups: vec![] }, BulkOptions::default()).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::PRECONDITION_REQUIRED);
    // a list that breaks the file's rules is a bad request, whatever the revision
    let rev = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    for (bad, why) in [
        (vec![group("A", &["x"]), group("B", &["X"])], "at most one group"),
        (vec![group("A", &[]), group("a", &[])], "more than once"),
        (vec![group("A", &["x", "x"])], "more than once"),
        (vec![group("", &[])], "empty"),
        (vec![group("A", &["x,y"])], "commas"),
    ] {
        let e = fx.svc.set_tag_groups_opts(TagGroupsSet { groups: bad }, at(&rev)).await.unwrap_err();
        assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{e:?}");
        assert!(e.to_string().contains(why), "{e} should mention {why:?}");
    }
    assert_eq!(fx.remote_head(), head, "refused requests commit nothing");

    // preview, then the token
    let p = as_preview(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: vec![group("Other", &["quick"])] }, preview()).await.unwrap());
    assert_eq!(p.op_type, "tag_groups_set");
    assert_eq!(p.targets.iter().map(|t| (t.path.as_str(), t.action.as_str())).collect::<Vec<_>>(), [(DEFINITIONS_PATH, "definitions")]);
    assert_eq!((p.changed_recipes, p.definitions_changed), (0, true));
    assert_eq!(p.detail.clone().unwrap()["tag_groups"], json!([{ "name": "Other", "tags": ["quick"] }]));
    assert_eq!(fx.remote_head(), head, "a preview changes nothing");
    as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: vec![group("Other", &["quick"])] }, with_token(&p.preview_token)).await.unwrap());
    assert_eq!(shown(&fx.svc.tag_listing("tag").await.unwrap().groups), pairs(&[("Other", &["quick"])]));
}

#[tokio::test]
async fn a_retry_with_the_same_key_replays_and_a_different_request_is_refused() {
    let (_g, fx) = fx!(&[]);
    let rev0 = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    let n = fx.commit_count();
    let first = as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at_key(&rev0, "groups-1")).await.unwrap());
    assert_eq!(first["edit"]["replayed"], false);
    assert_eq!(first["edit"]["operation_id"], "groups-1");
    // the retry carries the revision the client sent the first time, which is stale by now:
    // replay is resolved before the precondition
    let again = as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at_key(&rev0, "groups-1")).await.unwrap());
    assert_eq!(again["edit"]["replayed"], true);
    assert_eq!(again["edit"]["commit"], first["edit"]["commit"]);
    assert_eq!(again["groups"], first["groups"]);
    assert_eq!(fx.commit_count(), n + 1);
    assert_eq!(fx.commits_with_op("groups-1"), 1);
    // from Git alone, with the operations cache emptied
    fx.truncate_operations().await;
    let again = as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at_key(&rev0, "groups-1")).await.unwrap());
    assert_eq!(again["edit"]["replayed"], true);
    assert_eq!(fx.commit_count(), n + 1);
    // the same key for another list
    let e = fx.svc.set_tag_groups_opts(TagGroupsSet { groups: vec![] }, at_key(&rev0, "groups-1")).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(fx.commit_count(), n + 1);
}

#[tokio::test]
async fn the_groups_are_refused_in_legacy_mode_and_while_the_file_is_invalid() {
    let (_g, fx) = fx!(&[]);
    // legacy mode: a definition that exists only in the database, and no file yet
    let legacy = fx.svc.pool.pick(
        "INSERT INTO tags (name, kind, declared) VALUES ('Legacy', 'tag', true)",
        "INSERT INTO tags (name, name_key, kind, declared) VALUES ('Legacy', 'legacy', 'tag', true)",
    );
    simmer::db::testing::execute(&fx.svc.pool, legacy, &[]).await;
    let head = fx.remote_head();
    let e = fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at(ABSENT_REVISION)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert_eq!(error_json(&e)["reason"], "taxonomy_migration_required");
    let e = fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, preview()).await.unwrap_err();
    assert_eq!(error_json(&e)["reason"], "taxonomy_migration_required");
    assert_eq!(fx.remote_head(), head);
    // after the export the same request goes through
    as_done(fx.svc.export_taxonomy_opts(BulkOptions::latest()).await.unwrap());
    let rev = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at(&rev)).await.unwrap());
    assert!(fx.remote_file(DEFINITIONS_PATH).unwrap().contains("\"Legacy\""));

    // an invalid file: refused, and the last valid groups stay (marked stale)
    let good = fx.svc.tag_listing("tag").await.unwrap();
    for (bad, why) in [
        ("{\"version\": 2, \"tag_groups\": [{\"name\": \"A\", \"tags\": [\"x\"]}, {\"name\": \"B\", \"tags\": [\"X\"]}]}\n", "at most one group"),
        ("{\"version\": 1, \"tag_groups\": []}\n", "needs format version 2"),
        ("{\"version\": 3, \"tag_groups\": []}\n", "unsupported format version"),
        ("{\"version\": 2, \"tag_groups\": [{\"name\": \"A\"}, {\"name\": \"a\"}]}\n", "more than once"),
    ] {
        let head = fx.external_commit(&[(DEFINITIONS_PATH, Some(bad))], "break it");
        let rep = fx.svc.sync(SyncRequest::default()).await.unwrap();
        assert_eq!(rep.new_head, head, "indexing is not blocked");
        let l = fx.svc.tag_listing("tag").await.unwrap();
        assert!(l.definitions.stale && !l.definitions.valid, "{:?}", l.definitions);
        assert!(l.definitions.error.as_deref().unwrap().contains(why), "{:?}", l.definitions.error);
        assert_eq!(shown(&l.groups), shown(&good.groups), "the last valid groups stay");
        assert_eq!(group_of(&l, "Italian").as_deref(), Some("Cuisine"));
        let st = fx.svc.sync_status().await.unwrap();
        let diag = st["diagnostics"].as_array().unwrap().iter().find(|d| d["path"] == DEFINITIONS_PATH).cloned().expect("a diagnostic");
        assert_eq!((diag["class"].as_str(), diag["severity"].as_str()), (Some("taxonomy"), Some("error")));
        let e = fx.svc.set_tag_groups_opts(TagGroupsSet { groups: vec![] }, at(&l.definitions.revision)).await.unwrap_err();
        assert_eq!(e.status(), StatusCode::CONFLICT);
        assert_eq!(error_json(&e)["reason"], "definitions_invalid");
        assert_eq!(fx.remote_head(), head);
    }
    // fixed by hand: the groups follow the file again
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 2, \"tag_groups\": [{\"name\": \"Only\", \"tags\": [\"quick\"]}]}\n"))], "fix it");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert!(!l.definitions.stale && l.definitions.valid);
    assert_eq!(shown(&l.groups), pairs(&[("Only", &["quick"])]));
    // the file removed: no groups
    fx.external_commit(&[(DEFINITIONS_PATH, None)], "remove it");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    assert!(fx.svc.tag_listing("tag").await.unwrap().groups.is_empty());
}

#[tokio::test]
async fn a_rebuild_from_an_empty_database_reproduces_the_groups() {
    let (_g, fx) = fx!(&[(DEFINITIONS_PATH, WITH_GROUPS)]);
    let before = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(shown(&before.groups), pairs(&[("Cuisine", &["american", "italian", "thai"]), ("Diet", &["vegetarian"])]), "a defined tag shows the file's spelling");
    assert_eq!(group_of(&before, "italian").as_deref(), Some("Cuisine"));
    let stored = simmer::db::testing::opt_string(&fx.svc.pool, "SELECT value FROM repo_state WHERE key = 'taxonomy_groups'", &[]).await;
    assert_eq!(
        serde_json::from_str::<Value>(&stored.unwrap()).unwrap(),
        json!([{ "name": "Cuisine", "tags": ["american", "italian", "thai"] }, { "name": "Diet", "tags": ["vegetarian"] }]),
        "the projection is the file's list, in file order"
    );
    let facets = serde_json::to_value(fx.svc.facets(ListQuery::default()).await.unwrap()).unwrap();

    Fx::wipe(&fx.svc).await;
    assert!(fx.svc.tag_listing("tag").await.unwrap().groups.is_empty(), "nothing is indexed");
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    let after = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(shown(&after.groups), shown(&before.groups));
    assert_eq!(after.items.iter().map(|t| (t.name.clone(), t.group.clone())).collect::<Vec<_>>(), before.items.iter().map(|t| (t.name.clone(), t.group.clone())).collect::<Vec<_>>());
    assert_eq!(serde_json::to_value(fx.svc.facets(ListQuery::default()).await.unwrap()).unwrap(), facets);
    // an incremental sync of a hand edit follows the file too
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 2, \"tag_groups\": [{\"name\": \"Diet\", \"tags\": [\"vegetarian\"]}, {\"name\": \"Empty\", \"tags\": []}]}\n"))], "regroup");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    assert_eq!(shown(&fx.svc.tag_listing("tag").await.unwrap().groups), pairs(&[("Diet", &["vegetarian"]), ("Empty", &[])]));
}

// ----- rename, merge, delete -------------------------------------------------------------------

fn file_groups(fx: &Fx) -> Vec<(String, Vec<String>)> {
    let d = simmer::taxonomy::parse(fx.remote_file(DEFINITIONS_PATH).unwrap().as_bytes()).expect("the written file is valid");
    shown(&d.tag_groups)
}

#[tokio::test]
async fn rename_merge_and_delete_keep_group_membership_in_the_same_commit() {
    let (_g, fx) = fx!(&[(DEFINITIONS_PATH, WITH_GROUPS)]);
    // rename: the new name takes the old one's place, in the commit that edits the recipes
    let p = as_preview(fx.svc.rename_tag_opts("tag", "american", TagRename { new_name: "US".into() }, preview()).await.unwrap());
    assert!(p.definitions_changed, "an ad-hoc tag's rename changes the file when the tag is grouped");
    let n = fx.commit_count();
    as_done(fx.svc.rename_tag_opts("tag", "american", TagRename { new_name: "US".into() }, with_token(&p.preview_token)).await.unwrap());
    assert_eq!(fx.commit_count(), n + 1);
    assert_eq!(fx.last_commit_files(), ["b.cook", "d.cook", DEFINITIONS_PATH]);
    assert_eq!(file_groups(&fx), pairs(&[("Cuisine", &["US", "italian", "thai"]), ("Diet", &["vegetarian"])]));
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(group_of(&l, "US").as_deref(), Some("Cuisine"));

    // a member that no recipe uses and nobody defined can be renamed too
    let rep = fx.svc.rename_tag("tag", "thai", TagRename { new_name: "Thai".into() }).await.unwrap();
    assert_eq!((rep.changed_recipes, rep.definitions_changed), (0, true));
    assert_eq!(file_groups(&fx)[0].1, ["US", "italian", "Thai"]);

    // merge into a target that has a group: it keeps its own, the source leaves its group
    fx.svc.merge_tags("tag", TagMerge { sources: vec!["vegetarian".into()], target: "italian".into() }).await.unwrap();
    assert_eq!(fx.last_commit_files(), ["a.cook", "d.cook", DEFINITIONS_PATH]);
    assert_eq!(file_groups(&fx), pairs(&[("Cuisine", &["US", "italian", "Thai"]), ("Diet", &[])]));

    // merge into a target without a group: it takes the source's place
    fx.svc.merge_tags("tag", TagMerge { sources: vec!["US".into()], target: "quick".into() }).await.unwrap();
    assert_eq!(file_groups(&fx), pairs(&[("Cuisine", &["quick", "italian", "Thai"]), ("Diet", &[])]));
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(group_of(&l, "quick").as_deref(), Some("Cuisine"));
    assert!(fx.remote_file("d.cook").unwrap().contains("quick") && !fx.remote_file("d.cook").unwrap().contains("US"));

    // delete: the member goes, with the definition and the recipes' tag
    fx.svc.delete_tag("tag", "italian").await.unwrap();
    assert_eq!(file_groups(&fx), pairs(&[("Cuisine", &["quick", "Thai"]), ("Diet", &[])]));
    let text = fx.remote_file(DEFINITIONS_PATH).unwrap();
    assert!(text.contains("\"version\": 2") && !text.contains("italian"), "{text}");
    // a category of the same name is not a tag: groups are untouched
    let before = fx.remote_file(DEFINITIONS_PATH).unwrap();
    fx.svc.create_tag("category", TagCreate { name: "quick".into(), recipes: vec![] }).await.unwrap();
    fx.svc.delete_tag("category", "quick").await.unwrap();
    assert_eq!(fx.remote_file(DEFINITIONS_PATH).unwrap(), before);
}

// ----- the `tags` filter ---------------------------------------------------------------------------

async fn titles(fx: &Fx, q: ListQuery) -> Vec<String> {
    let l = fx.svc.list_recipes(q).await.unwrap();
    assert_eq!(l.total as usize, l.recipes.len());
    l.recipes.into_iter().map(|r| r.title).collect()
}

fn tags(list: &str) -> ListQuery {
    ListQuery { tags: Some(list.into()), ..Default::default() }
}

#[tokio::test]
async fn the_tags_filter_matches_recipes_that_have_all_of_them() {
    let (_g, fx) = fx!(&[]);
    assert_eq!(titles(&fx, tags("italian")).await, ["Pasta", "Pizza"], "names are compared without regard to case");
    assert_eq!(titles(&fx, tags("ITALIAN")).await, ["Pasta", "Pizza"]);
    assert_eq!(titles(&fx, tags("italian,vegetarian")).await, ["Pasta"], "ALL of them, not any");
    assert_eq!(titles(&fx, tags(" Vegetarian , american ")).await, ["Salad"], "entries are trimmed");
    assert_eq!(titles(&fx, tags("italian,american")).await, Vec::<String>::new());
    assert_eq!(titles(&fx, tags("italian,nosuchtag")).await, Vec::<String>::new());
    assert_eq!(titles(&fx, tags("italian,italian,Italian")).await, ["Pasta", "Pizza"], "a repeated name counts once");
    assert_eq!(titles(&fx, tags("")).await.len(), 5, "an empty list is no filter");
    assert_eq!(titles(&fx, tags(",,")).await.len(), 5);
    // the single `tag` keeps working and combines with `tags`
    assert_eq!(titles(&fx, ListQuery { tag: Some("Quick".into()), ..Default::default() }).await, ["Burger", "Pasta"]);
    assert_eq!(titles(&fx, ListQuery { tag: Some("quick".into()), tags: Some("american".into()), ..Default::default() }).await, ["Burger"]);
    assert_eq!(titles(&fx, ListQuery { tag: Some("quick".into()), tags: Some("american,vegetarian".into()), ..Default::default() }).await, Vec::<String>::new());
    // with the category and the text search
    assert_eq!(titles(&fx, ListQuery { tags: Some("vegetarian".into()), category: Some("lunch".into()), ..Default::default() }).await, ["Salad"]);
    assert_eq!(titles(&fx, ListQuery { tags: Some("italian".into()), q: Some("pizza".into()), ..Default::default() }).await, ["Pizza"]);
    // a category name is not a tag
    assert_eq!(titles(&fx, tags("Dinner")).await, Vec::<String>::new());

    // over HTTP and MCP
    let app = common::app(&fx.svc);
    let (st, l) = http(&app, "GET", "/api/recipes?tags=italian,vegetarian", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!((l["total"].as_i64(), l["recipes"][0]["title"].as_str()), (Some(1), Some("Pasta")));
    let (st, l) = http(&app, "GET", "/api/recipes?tag=quick&tags=american", &[], Value::Null).await;
    assert_eq!((st, l["total"].as_i64(), l["recipes"][0]["title"].as_str()), (StatusCode::OK, Some(1), Some("Burger")));
    let (is_err, l) = mcp(&app, "recipes_search", json!({ "tags": "italian,vegetarian" })).await;
    assert!(!is_err, "{l}");
    assert_eq!((l["total"].as_i64(), l["recipes"][0]["title"].as_str()), (Some(1), Some("Pasta")));
}

// ----- facet counts ----------------------------------------------------------------------------------

fn counts(list: &Value) -> Vec<(String, i64)> {
    list.as_array().unwrap().iter().map(|o| (o["name"].as_str().unwrap().to_string(), o["recipes"].as_i64().unwrap())).collect()
}

fn want(spec: &[(&str, i64)]) -> Vec<(String, i64)> {
    spec.iter().map(|(n, c)| (n.to_string(), *c)).collect()
}

async fn facets(fx: &Fx, q: ListQuery) -> Value {
    let f = serde_json::to_value(fx.svc.facets(q.clone()).await.unwrap()).unwrap();
    // `total` is the recipe list's total for the same query
    assert_eq!(f["total"].as_i64().unwrap(), fx.svc.list_recipes(q).await.unwrap().total, "{f}");
    f
}

#[tokio::test]
async fn facet_counts_ignore_the_selection_of_their_own_menu() {
    let (_g, fx) = fx!(&[]);
    // without groups: only the categories
    let f = facets(&fx, ListQuery::default()).await;
    assert_eq!(f["groups"], json!([]));
    assert_eq!(counts(&f["categories"]), want(&[("Dinner", 2), ("Lunch", 2)]));
    assert_eq!(counts(&f["other"]), want(&[("american", 2), ("Italian", 2), ("quick", 2), ("vegetarian", 2)]), "no group holds any tag");

    let rev = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups: cuisine_and_diet() }, at(&rev)).await.unwrap());

    // nothing selected: plain counts, groups and members in file order, display names, and
    // a member no recipe uses with zero
    let f = facets(&fx, ListQuery::default()).await;
    assert_eq!(f["total"], 5);
    assert_eq!(f["groups"].as_array().unwrap().iter().map(|g| g["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Cuisine", "Diet"]);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("american", 2), ("Italian", 2), ("thai", 0)]));
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("vegetarian", 2)]));
    assert_eq!(counts(&f["categories"]), want(&[("Dinner", 2), ("Lunch", 2)]));
    assert_eq!(counts(&f["other"]), want(&[("quick", 2)]), "the tags that are in no group");

    // one cuisine chosen: the Cuisine menu still counts every cuisine as if none were chosen
    // (so the user can switch); the other menus are narrowed by it
    let f = facets(&fx, tags("italian")).await;
    assert_eq!(f["total"], 2);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("american", 2), ("Italian", 2), ("thai", 0)]));
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("vegetarian", 1)]));
    assert_eq!(counts(&f["categories"]), want(&[("Dinner", 1), ("Lunch", 1)]));
    assert_eq!(counts(&f["other"]), want(&[("quick", 1)]), "narrowed by the other menus");

    // a choice in every menu: each menu ignores only its own
    let all = ListQuery { tags: Some("Italian,vegetarian".into()), category: Some("dinner".into()), ..Default::default() };
    let f = facets(&fx, all).await;
    assert_eq!(f["total"], 1);
    assert_eq!(counts(&f["categories"]), want(&[("Dinner", 1), ("Lunch", 0)]), "counted with both tags, without the category");
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("american", 0), ("Italian", 1), ("thai", 0)]), "vegetarian dinners per cuisine");
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("vegetarian", 1)]), "italian dinners per diet");

    // a selected tag that is in no group narrows every menu but its own, the tags in no
    // group; `tag` counts like `tags`
    for q in [tags("quick"), ListQuery { tag: Some("quick".into()), ..Default::default() }] {
        let f = facets(&fx, q).await;
        assert_eq!(f["total"], 2);
        assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("american", 1), ("Italian", 1), ("thai", 0)]));
        assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("vegetarian", 1)]));
        assert_eq!(counts(&f["categories"]), want(&[("Dinner", 2), ("Lunch", 0)]));
        assert_eq!(counts(&f["other"]), want(&[("quick", 2)]));
    }
    // a tag of the route that no recipe has is that menu's own selection too
    let f = facets(&fx, tags("quick,nowhere")).await;
    assert_eq!(f["total"], 0);
    assert_eq!(counts(&f["other"]), want(&[("quick", 2)]));
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("vegetarian", 0)]));

    // the text search narrows everything
    let f = facets(&fx, ListQuery { q: Some("Salad".into()), ..Default::default() }).await;
    assert_eq!(f["total"], 1);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("american", 1), ("Italian", 0), ("thai", 0)]));
    assert_eq!(counts(&f["categories"]), want(&[("Dinner", 0), ("Lunch", 1)]));

    // two tags of one group in the query (a hand-made link): the group ignores both
    let f = facets(&fx, tags("italian,american")).await;
    assert_eq!(f["total"], 0);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("american", 2), ("Italian", 2), ("thai", 0)]));
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("vegetarian", 0)]));

    // over HTTP (open, like the other reads): the same object (there is no MCP tool)
    let app = common::app(&fx.svc);
    let direct = facets(&fx, ListQuery { tags: Some("italian".into()), category: Some("Dinner".into()), ..Default::default() }).await;
    let (st, h) = http(&app, "GET", "/api/facets?tags=italian&category=Dinner", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h, direct);
}

/// A name with a hyphen, an underscore or two words is counted like any other, with and
/// without a filter: the counts match the lowercase name, as the recipe list's filters do.
#[tokio::test]
async fn facet_counts_find_names_with_a_hyphen_an_underscore_or_a_space() {
    let files = [
        ("a.cook", cook("Stew", "make-ahead, one_pot, slow cooker", "Main-Dishes")),
        ("b.cook", cook("Chili", "make-ahead, loose-tag", "Main-Dishes")),
        ("c.cook", cook("Toast", "", "Breakfast")),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, c)| (*p, c.as_str())).collect();
    let (_g, fx) = fixture!(&files);
    let rev = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    let groups = vec![group("Practical", &["make-ahead", "one_pot"]), group("Equipment", &["Slow Cooker"])];
    as_done(fx.svc.set_tag_groups_opts(TagGroupsSet { groups }, at(&rev)).await.unwrap());

    // no filter (the plain counts)
    let f = facets(&fx, ListQuery::default()).await;
    assert_eq!(f["total"], 3);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("make-ahead", 2), ("one_pot", 1)]));
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("slow cooker", 1)]));
    assert_eq!(counts(&f["categories"]), want(&[("Breakfast", 1), ("Main-Dishes", 2)]));
    assert_eq!(counts(&f["other"]), want(&[("loose-tag", 1)]));

    // with a filter (counted from the rows), and what an option counts is what choosing it lists
    let f = facets(&fx, ListQuery { category: Some("main-dishes".into()), ..Default::default() }).await;
    assert_eq!(f["total"], 2);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("make-ahead", 2), ("one_pot", 1)]));
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("slow cooker", 1)]));
    assert_eq!(counts(&f["categories"]), want(&[("Breakfast", 1), ("Main-Dishes", 2)]));
    assert_eq!(counts(&f["other"]), want(&[("loose-tag", 1)]));
    assert_eq!(titles(&fx, tags("make-ahead")).await, ["Chili", "Stew"]);
    let f = facets(&fx, tags("make-ahead")).await;
    assert_eq!(f["total"], 2);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("make-ahead", 2), ("one_pot", 1)]), "the menu's own choice is left out");
    assert_eq!(counts(&f["groups"][1]["tags"]), want(&[("slow cooker", 1)]));
    assert_eq!(counts(&f["other"]), want(&[("loose-tag", 1)]));
    let f = facets(&fx, tags("loose-tag")).await;
    assert_eq!(f["total"], 1);
    assert_eq!(counts(&f["groups"][0]["tags"]), want(&[("make-ahead", 1), ("one_pot", 0)]));
    assert_eq!(counts(&f["categories"]), want(&[("Breakfast", 0), ("Main-Dishes", 1)]));
}

// ----- HTTP and MCP ----------------------------------------------------------------------------------

#[tokio::test]
async fn the_groups_over_http_and_mcp() {
    let (_g, fx) = fx!(&[]);
    let app = common::app(&fx.svc);
    let (st, l) = http(&app, "GET", "/api/tags", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(l["groups"], json!([]));
    assert!(l["items"].as_array().unwrap().iter().all(|t| t["group"].is_null()), "{l}");
    let rev = l["definitions"]["revision"].as_str().unwrap().to_string();
    let body = json!({ "groups": [{ "name": "Cuisine", "tags": ["american", "italian"] }], "expected_revision": rev });

    // writing needs credentials, like creating a tag
    let anonymous = axum::http::Request::builder().method("PUT").uri("/api/tag-groups").header("content-type", "application/json").body(axum::body::Body::from(body.to_string())).unwrap();
    let resp = tower::ServiceExt::oneshot(app.clone(), anonymous).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let (st, r) = http(&app, "PUT", "/api/tag-groups", &[("idempotency-key", "http-groups")], body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["edit"]["operation_id"], "http-groups");
    assert_eq!(r["edit"]["op_type"], "tag_groups_set");
    let (st, again) = http(&app, "PUT", "/api/tag-groups", &[("idempotency-key", "http-groups")], body.clone()).await;
    assert_eq!((st, again["edit"]["replayed"].as_bool()), (StatusCode::OK, Some(true)));
    // the old revision without the key: stale
    let (st, e) = http(&app, "PUT", "/api/tag-groups", &[], body).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(e["error"]["reason"], "revision_mismatch");
    // a broken list
    let (st, _) = http(&app, "PUT", "/api/tag-groups", &[], json!({ "groups": [{ "name": "A", "tags": ["x"] }, { "name": "B", "tags": ["x"] }], "expected_revision": rev })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = http(&app, "PUT", "/api/tag-groups", &[], json!({ "groups": [{ "name": "A", "colour": "red" }], "expected_revision": rev })).await;
    assert!(st.is_client_error(), "unknown keys in a group are refused: {st}");

    let (st, l) = http(&app, "GET", "/api/tags", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(l["groups"], json!([{ "name": "Cuisine", "tags": ["american", "Italian"] }]));
    let item = |name: &str| l["items"].as_array().unwrap().iter().find(|t| t["name"] == name).cloned().unwrap();
    assert_eq!(item("Italian")["group"], "Cuisine");
    assert!(item("quick")["group"].is_null());

    // MCP: the same listing, and the same operation
    let (is_err, m) = mcp(&app, "labels_list", json!({ "kind": "tag" })).await;
    assert!(!is_err);
    assert_eq!(m["groups"], l["groups"]);
    let rev = m["definitions"]["revision"].as_str().unwrap().to_string();
    let (is_err, e) = mcp(&app, "tag_groups_set", json!({ "groups": [] })).await;
    assert!(is_err, "no revision and no preview: {e}");
    let (is_err, p) = mcp(&app, "tag_groups_set", json!({ "groups": [{ "name": "Diet", "tags": ["vegetarian"] }], "preview": true })).await;
    assert!(!is_err, "{p}");
    assert_eq!(p["targets"][0]["path"], DEFINITIONS_PATH);
    let (is_err, r) = mcp(&app, "tag_groups_set", json!({ "groups": [{ "name": "Diet", "tags": ["vegetarian"] }], "expected_revision": rev, "idempotency_key": "mcp-groups" })).await;
    assert!(!is_err, "{r}");
    assert_eq!(r["edit"]["changed"], true);
    assert!(fx.last_message().contains("Recipe-Server-Op-Type: tag_groups_set"));
    let (_, m) = mcp(&app, "labels_list", json!({ "kind": "tag" })).await;
    assert_eq!(m["groups"], json!([{ "name": "Diet", "tags": ["vegetarian"] }]));
}
