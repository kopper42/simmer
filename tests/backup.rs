//! Export backup and Import (docs/BACKUP.md): the archive round trip, match finding with the
//! three choices, one commit per apply, a preview that changes nothing, hostile archives, the
//! accounts part, the access rules and the two commands.

mod common;

use std::io::Write;
use std::path::Path;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use simmer::access::{Group, Level};
use simmer::backup::{Choice, Choices, Source, Staged};
use simmer::models::BulkOptions;
use simmer::service::{AppService, BackupImportReport, BackupImportRequest, ImportRights};
use tower::ServiceExt;

macro_rules! fixture_with {
    ($files:expr, $tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with($files, $tweak).await {
            Some(f) => {
                // shopping lists or a meal plan left by another test file would put a part
                // into every export (tests/shopping_backup.rs and tests/meal_plan_backup.rs
                // test those parts)
                wipe_shopping(&f.svc.pool).await;
                (f, guard)
            }
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

/// Every shopping table and the meal plan's entries emptied, children first.
async fn wipe_shopping(pool: &simmer::db::Pool) {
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
    let tables: Vec<String> = names.iter().map(|n| pool.pick(&format!("user_state.{n}"), &format!("user_state_{n}")).to_string()).collect();
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    simmer::db::testing::truncate(pool, &refs, "CASCADE").await;
}

const ID_SOUP: &str = "11111111-1111-4111-8111-111111111111";
const ID_BREAD: &str = "22222222-2222-4222-8222-222222222222";
const ID_OTHER: &str = "33333333-3333-4333-8333-333333333333";

fn recipe(id: Option<&str>, title: &str, extra: &str, body: &str) -> String {
    let id = id.map(|i| format!("id: {i}\n")).unwrap_or_default();
    format!("---\n{id}title: {title}\n{extra}---\n\n{body}\n")
}

fn soup() -> String {
    recipe(Some(ID_SOUP), "Soup", "", "Boil @water{1%l}.")
}

fn bread() -> String {
    recipe(Some(ID_BREAD), "Bread", "source: https://example.com/recipes/bread\n", "Knead @flour{500%g}.")
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// (repository path of the picture, of its thumbnail)
fn picture_paths() -> (String, String) {
    let hash = hex::encode(Sha256::digest(fixture_bytes("a.jpg")));
    (format!("images/{}/{hash}.jpg", &hash[..2]), format!("images/{}/{hash}.thumb.jpg", &hash[..2]))
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (n, b) in entries {
        w.start_file(*n, o).unwrap();
        w.write_all(b).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut v: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
    v.sort();
    v
}

fn zip_entry(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut e = z.by_name(name).unwrap();
    let mut out = vec![];
    std::io::Read::read_to_end(&mut e, &mut out).unwrap();
    out
}

/// Put files into the staging area as an upload of `svc`'s caller.
async fn upload(svc: &AppService, files: &[(&str, &[u8])]) -> Result<Staged, simmer::error::AppError> {
    let pending = svc.import_staging().begin().unwrap();
    let mut sources = vec![];
    for (i, (name, bytes)) in files.iter().enumerate() {
        let path = pending.raw_path(i);
        std::fs::write(&path, bytes).unwrap();
        sources.push(Source { name: name.to_string(), path });
    }
    svc.stage_import(pending, sources).await
}

fn preview_opts() -> BulkOptions {
    BulkOptions { preview: true, ..Default::default() }
}

async fn preview_of(svc: &AppService, id: &str) -> BackupImportReport {
    svc.backup_import(id, BackupImportRequest::default(), ImportRights::all(), preview_opts()).await.unwrap()
}

async fn apply(svc: &AppService, id: &str, token: &str, choices: Choices) -> BackupImportReport {
    let req = BackupImportRequest { choices, accounts: false };
    svc.backup_import(id, req, ImportRights::all(), with_token(token)).await.unwrap()
}

fn item<'a>(r: &'a BackupImportReport, name: &str) -> &'a simmer::backup::ItemReport {
    r.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("no item {name} in {:?}", r.items))
}

fn staging_entries(svc: &AppService) -> usize {
    std::fs::read_dir(svc.import_staging().dir()).map(|d| d.count()).unwrap_or(0)
}

// ----- round trip -------------------------------------------------------------------------------

#[tokio::test]
async fn an_exported_backup_restores_an_empty_collection_exactly() {
    let (pic, thumb) = picture_paths();
    let with_picture = recipe(Some(ID_BREAD), "Bread", &format!("image: {pic}\n"), "Knead @flour{500%g}.");
    let taxonomy = "{\n  \"version\": 2,\n  \"tags\": [\"quick\"],\n  \"categories\": [\"Dinner\"],\n  \"tag_groups\": [{\"name\": \"Speed\", \"tags\": [\"quick\"]}]\n}\n";
    let seed: Vec<(&str, Vec<u8>)> = vec![
        ("soup.cook", soup().into_bytes()),
        ("baking/bread.cook", with_picture.into_bytes()),
        // not normalised: CRLF line ends and no id
        ("old.cook", b">> title: Old\r\n\r\nStir.\r\n".to_vec()),
        (pic.as_str(), fixture_bytes("a.jpg")),
        (thumb.as_str(), fixture_bytes("a-thumb.jpg")),
        // a picture no recipe uses is not part of the backup
        ("images/00/0000000000000000000000000000000000000000000000000000000000000000.png", fixture_bytes("b.png")),
        ("recipe-taxonomy.json", taxonomy.as_bytes().to_vec()),
    ];
    let (a, _guard) = fixture_with!(&seed, |_| {});
    let archive = a.tmp.path().join("backup.zip");
    let manifest = a.svc.export_backup_to_file(&archive, false).await.unwrap();
    assert_eq!((manifest.counts.recipes, manifest.counts.pictures, manifest.counts.definitions, manifest.accounts), (3, 2, 1, false));
    let bytes = std::fs::read(&archive).unwrap();
    let mut expected = vec![
        "simmer-backup.json".to_string(),
        "recipes/baking/bread.cook".into(),
        "recipes/old.cook".into(),
        "recipes/recipe-taxonomy.json".into(),
        "recipes/soup.cook".into(),
        format!("recipes/{pic}"),
        format!("recipes/{thumb}"),
    ];
    expected.sort();
    assert_eq!(zip_names(&bytes), expected, "no accounts, no history, no unused picture");
    assert_eq!(zip_entry(&bytes, "recipes/old.cook"), b">> title: Old\r\n\r\nStir.\r\n", "files are in the archive as they are");
    let m: Value = serde_json::from_slice(&zip_entry(&bytes, "simmer-backup.json")).unwrap();
    assert_eq!((m["format"].as_str(), m["version"].as_u64(), m["accounts"].as_bool()), (Some("simmer-backup"), Some(simmer::backup::VERSION_WITHOUT_PLAN), Some(false)));
    assert_eq!(std::fs::metadata(&archive).unwrap().permissions().mode_bits() & 0o077, 0, "the archive is private");

    // a fresh, empty collection (the same database, wiped)
    let Some(b) = Fx::new(&[]).await else { return };
    let before = b.commit_count();
    let dry = b.svc.import_file(&archive, BackupImportRequest::default(), true).await.unwrap();
    assert!(dry.preview && dry.commit.is_none());
    assert_eq!((dry.summary.added, dry.summary.failed), (3, 0), "{:?}", dry.items);
    assert_eq!(b.commit_count(), before, "a dry run changes nothing");

    let r = b.svc.import_file(&archive, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!((r.summary.added, r.summary.replaced, r.summary.kept, r.summary.skipped, r.summary.failed), (3, 0, 0, 0, 0), "{:?}", r.items);
    assert_eq!((r.pictures.added, r.pictures.missing), (2, 0));
    assert!(r.definitions.changed && r.definitions.added_tags == ["quick"]);
    assert_eq!(b.commit_count(), before + 1, "one commit");
    assert_eq!(r.upload.kind, "backup");
    for path in ["soup.cook", "baking/bread.cook", pic.as_str(), thumb.as_str()] {
        assert_eq!(a.remote_blob(path), b.remote_blob(path), "{path} is identical");
    }
    assert_eq!(b.remote_file("recipe-taxonomy.json").map(|t| simmer::taxonomy::parse(t.as_bytes()).unwrap()), Some(simmer::taxonomy::parse(taxonomy.as_bytes()).unwrap()));
    // the file without an id got one, like every recipe created through the application
    let old = b.remote_file("old.cook").unwrap();
    assert!(old.contains("title: Old") && old.contains("id: ") && old.contains("Stir."), "{old}");
    assert_eq!(staging_entries(&b.svc), 0, "the command leaves nothing in the staging area");

    // importing the same archive again finds everything present
    let again = b.svc.import_file(&archive, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!((again.summary.added, again.summary.skipped, again.changed), (0, 3, false), "{:?}", again.items);
    assert_eq!(b.commit_count(), before + 1);
}

trait ModeBits {
    fn mode_bits(&self) -> u32;
}
impl ModeBits for std::fs::Permissions {
    fn mode_bits(&self) -> u32 {
        std::os::unix::fs::PermissionsExt::mode(self)
    }
}

// ----- match finding ----------------------------------------------------------------------------

fn match_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        // same id, same text
        ("soup.cook", soup().into_bytes()),
        // same id, different text
        ("bread.cook", recipe(Some(ID_BREAD), "Bread", "", "Knead @flour{600%g} well.").into_bytes()),
        // no id, same title
        ("my-soup.cook", recipe(None, "soup", "", "Boil @stock{1%l}.").into_bytes()),
        // another id, same source link and a title that contains the other
        ("easy-bread.cook", recipe(Some(ID_OTHER), "Easy Bread", "source: https://www.example.com/recipes/bread/\n", "Mix @flour{400%g}.").into_bytes()),
        // nothing like it
        ("cake.cook", recipe(None, "Cake", "", "Bake @eggs{3}.").into_bytes()),
        ("recipe-taxonomy.json", b"{\"version\": 1, \"tags\": [\"Quick\", \"spicy\"], \"categories\": []}".to_vec()),
    ]
}

async fn match_fixture() -> Option<(Fx, Staged)> {
    let seed = [("soup.cook", soup()), ("bread.cook", bread()), ("recipe-taxonomy.json", "{\"version\": 1, \"tags\": [\"quick\"], \"categories\": []}\n".to_string())];
    let fx = Fx::with(&seed, |_| {}).await?;
    let files = match_files();
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let archive = zip_of(&refs);
    let staged = upload(&fx.svc, &[("recipes.zip", &archive)]).await.unwrap();
    Some((fx, staged))
}

#[tokio::test]
async fn the_preview_names_every_match_and_changes_nothing() {
    let _guard = DB_LOCK.lock().await;
    let Some((fx, staged)) = match_fixture().await else { return };
    let (head, commits) = (fx.remote_head(), fx.commit_count());
    let p = preview_of(&fx.svc, &staged.id).await;
    assert!(p.preview && p.commit.is_none() && p.preview_token.is_some() && p.base_commit.as_deref() == Some(head.as_str()));
    assert_eq!((fx.remote_head(), fx.commit_count()), (head, commits), "a preview changes nothing");
    assert!(fx.dirty().is_empty(), "the clone is untouched");

    let s = item(&p, "soup.cook");
    assert_eq!((s.kind, s.result, s.reasons.as_slice()), (Some("identical"), "skipped", &["same_id"][..]));
    assert!(s.choices.is_empty());
    let b = item(&p, "bread.cook");
    assert_eq!((b.kind, b.default_choice, b.choice, b.result), (Some("certain"), Some(Choice::KeepMine), Some(Choice::KeepMine), "kept"));
    assert_eq!(b.existing.as_ref().map(|e| (e.path.as_str(), e.id.to_string())), Some(("bread.cook", ID_BREAD.to_string())));
    assert_eq!(b.choices, Choice::ALL);
    let t = item(&p, "my-soup.cook");
    assert_eq!((t.kind, t.default_choice, t.result, t.reasons.as_slice()), (Some("probable"), Some(Choice::KeepBoth), "added", &["same_title"][..]));
    assert_eq!(t.existing.as_ref().map(|e| e.path.as_str()), Some("soup.cook"));
    assert_eq!(t.id, None, "the server draws the id when it applies");
    let l = item(&p, "easy-bread.cook");
    assert_eq!((l.kind, l.default_choice, l.result, l.reasons.as_slice()), (Some("probable"), Some(Choice::KeepBoth), "added", &["same_source"][..]));
    assert_eq!(l.existing.as_ref().map(|e| e.path.as_str()), Some("bread.cook"));
    let c = item(&p, "cake.cook");
    assert_eq!((c.kind, c.result, c.path.as_deref()), (Some("new"), "added", Some("cake.cook")));
    assert_eq!((p.summary.added, p.summary.kept, p.summary.skipped, p.summary.failed), (3, 1, 1, 0));
    assert_eq!(p.definitions.added_tags, ["spicy"]);
    assert_eq!(p.definitions.conflicts.len(), 1, "Quick / quick is reported, not renamed");
    assert_eq!(p.upload.kind, "files");

    // the uploaded text can be read back for a side by side view
    let (name, text) = fx.svc.staged_recipe_text(&staged.id, b.index.unwrap()).unwrap();
    assert_eq!(name, "bread.cook");
    assert!(text.contains("600%g"));
    // only the uploader sees the upload
    let other = fx.svc.clone().as_caller(simmer::models::Caller::user("someone-else"));
    assert!(other.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), preview_opts()).await.is_err());
    // applying needs the preview's token
    let e = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), BulkOptions::default()).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "revision_required", "{e}");
    fx.svc.discard_import(&staged.id).unwrap();
    assert!(fx.svc.staged_recipe_text(&staged.id, 0).is_err(), "a discarded upload is gone");
}

#[tokio::test]
async fn the_default_choices_keep_mine_and_keep_both() {
    let _guard = DB_LOCK.lock().await;
    let Some((fx, staged)) = match_fixture().await else { return };
    let commits = fx.commit_count();
    let p = preview_of(&fx.svc, &staged.id).await;
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap(), Choices::default()).await;
    assert_eq!(fx.commit_count(), commits + 1, "one commit");
    assert!(r.changed && !r.preview && r.commit.as_deref() == Some(fx.remote_head().as_str()));
    assert_eq!((r.summary.added, r.summary.replaced, r.summary.kept, r.summary.skipped, r.summary.failed), (3, 0, 1, 1, 0), "{:?}", r.items);
    // certain match, keep mine: untouched
    assert_eq!(fx.remote_file("bread.cook").unwrap(), bread());
    assert_eq!(fx.remote_file("soup.cook").unwrap(), soup());
    // probable matches, keep both: added next to the existing recipes
    let t = item(&r, "my-soup.cook");
    assert_eq!(t.path.as_deref(), Some("my-soup.cook"));
    let text = fx.remote_file("my-soup.cook").unwrap();
    assert!(text.contains(&format!("id: {}", t.id.unwrap())) && text.contains("@stock"), "{text}");
    // kept beside a recipe of the same title, the copy says in its title which one it is
    assert!(t.title.as_deref().is_some_and(|x| x.ends_with(" (imported)")) && text.contains("(imported)"), "{:?}\n{text}", t.title);
    assert!(!fx.remote_file("soup.cook").unwrap().contains("(imported)"));
    assert!(fx.remote_file("easy-bread.cook").unwrap().contains(ID_OTHER), "an id nobody uses is kept");
    assert!(fx.remote_file("cake.cook").is_some());
    let mut files = fx.last_commit_files();
    files.sort();
    assert_eq!(files, ["cake.cook", "easy-bread.cook", "my-soup.cook", "recipe-taxonomy.json"]);
    let defs = simmer::taxonomy::parse(fx.remote_file("recipe-taxonomy.json").unwrap().as_bytes()).unwrap();
    assert_eq!(defs.tags, ["quick", "spicy"], "definitions are added, never renamed");
    assert!(fx.last_trailers().contains("Recipe-Server-Op-Type: import_merge"), "{}", fx.last_trailers());

    // applying the same upload again: everything is there now
    let p2 = preview_of(&fx.svc, &staged.id).await;
    assert_eq!((p2.summary.added, p2.summary.kept, p2.summary.skipped), (0, 1, 4), "{:?}", p2.items);
}

#[tokio::test]
async fn use_imported_replaces_the_text_and_keeps_path_and_id() {
    let _guard = DB_LOCK.lock().await;
    let Some((fx, staged)) = match_fixture().await else { return };
    let commits = fx.commit_count();
    let p = preview_of(&fx.svc, &staged.id).await;
    let choices = Choices { on_certain: Some(Choice::UseImported), on_probable: Some(Choice::UseImported), ..Default::default() };
    // the token of the preview with the default choices is good for any choices
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap(), choices).await;
    assert_eq!(fx.commit_count(), commits + 1, "one commit");
    // bread.cook is named by two uploaded files: the first replaces it, the second is refused
    assert_eq!((r.summary.added, r.summary.replaced, r.summary.failed, r.summary.skipped), (1, 2, 1, 1), "{:?}", r.items);
    let b = item(&r, "bread.cook");
    assert_eq!((b.result, b.path.as_deref(), b.id.map(|i| i.to_string())), ("replaced", Some("bread.cook"), Some(ID_BREAD.to_string())));
    let bread_now = fx.remote_file("bread.cook").unwrap();
    assert!(bread_now.contains("600%g") && bread_now.contains(ID_BREAD), "{bread_now}");
    // a probable match: the imported text lands at the existing path with the existing id
    let t = item(&r, "my-soup.cook");
    assert_eq!((t.result, t.path.as_deref(), t.id.map(|i| i.to_string())), ("replaced", Some("soup.cook"), Some(ID_SOUP.to_string())));
    let soup_now = fx.remote_file("soup.cook").unwrap();
    assert!(soup_now.contains("@stock") && soup_now.contains(&format!("id: {ID_SOUP}")), "{soup_now}");
    assert!(fx.remote_file("my-soup.cook").is_none());
    let l = item(&r, "easy-bread.cook");
    assert_eq!(l.result, "failed");
    assert!(l.reason.as_deref().unwrap().contains("already replaces bread.cook"), "{:?}", l.reason);
    // the replaced version stays in the history
    assert!(git(&fx.bare, &["show", "main~1:bread.cook"]).contains("500%g"));

    // per-recipe choices override the two defaults
    let Some((fx, staged)) = match_fixture().await else { return };
    let p = preview_of(&fx.svc, &staged.id).await;
    let mut choices = Choices { on_probable: Some(Choice::KeepMine), ..Default::default() };
    choices.items.insert(item(&p, "easy-bread.cook").index.unwrap(), Choice::UseImported);
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap(), choices).await;
    assert_eq!((item(&r, "my-soup.cook").result, item(&r, "easy-bread.cook").result, item(&r, "bread.cook").result), ("kept", "replaced", "kept"));
    let bread_now = fx.remote_file("bread.cook").unwrap();
    assert!(bread_now.contains("Easy Bread") && bread_now.contains(ID_BREAD) && !bread_now.contains(ID_OTHER), "{bread_now}");
}

#[tokio::test]
async fn keep_both_adds_a_copy_with_a_new_id_and_a_free_path() {
    let _guard = DB_LOCK.lock().await;
    let Some((fx, staged)) = match_fixture().await else { return };
    let commits = fx.commit_count();
    let p = preview_of(&fx.svc, &staged.id).await;
    let choices = Choices { on_certain: Some(Choice::KeepBoth), on_probable: Some(Choice::KeepMine), ..Default::default() };
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap(), choices.clone()).await;
    assert_eq!(fx.commit_count(), commits + 1, "one commit");
    assert_eq!((r.summary.added, r.summary.kept, r.summary.skipped, r.summary.failed), (2, 2, 1, 0), "{:?}", r.items);
    let b = item(&r, "bread.cook");
    assert_eq!((b.result, b.path.as_deref()), ("added", Some("bread-2.cook")));
    assert_ne!(b.id.unwrap().to_string(), ID_BREAD);
    assert_eq!(fx.remote_file("bread.cook").unwrap(), bread(), "mine is untouched");
    let copy = fx.remote_file("bread-2.cook").unwrap();
    assert!(copy.contains("600%g") && copy.contains(&b.id.unwrap().to_string()) && !copy.contains(ID_BREAD), "{copy}");
    assert_eq!((item(&r, "my-soup.cook").result, item(&r, "easy-bread.cook").result), ("kept", "kept"));

    // a retry with the same key answers with the same commit and writes nothing
    let Some((fx, staged)) = match_fixture().await else { return };
    let p = preview_of(&fx.svc, &staged.id).await;
    let req = || BackupImportRequest { choices: choices.clone(), accounts: false };
    let opts = || with_token_key(p.preview_token.as_deref().unwrap(), "import-key-1");
    let first = fx.svc.backup_import(&staged.id, req(), ImportRights::all(), opts()).await.unwrap();
    let commits = fx.commit_count();
    let second = fx.svc.backup_import(&staged.id, req(), ImportRights::all(), opts()).await.unwrap();
    assert!(second.replayed && second.commit == first.commit);
    assert_eq!(item(&second, "bread.cook").id, item(&first, "bread.cook").id, "the replay reports the id that was written");
    assert_eq!(fx.commit_count(), commits);
    // the same key with other choices is another request
    let other = BackupImportRequest { choices: Choices::default(), accounts: false };
    let e = fx.svc.backup_import(&staged.id, other, ImportRights::all(), opts()).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "idempotency_key_reused", "{e}");
}

#[tokio::test]
async fn a_change_after_the_preview_is_a_conflict() {
    let _guard = DB_LOCK.lock().await;
    let Some((fx, staged)) = match_fixture().await else { return };
    let p = preview_of(&fx.svc, &staged.id).await;
    // someone edits the recipe a certain match points at
    fx.external_commit(&[("bread.cook", Some(&recipe(Some(ID_BREAD), "Bread", "", "Knead @flour{1%kg}.")))], "edit bread");
    let commits = fx.commit_count();
    let req = BackupImportRequest { choices: Choices { on_certain: Some(Choice::UseImported), ..Default::default() }, accounts: false };
    let e = fx.svc.backup_import(&staged.id, req, ImportRights::all(), with_token(p.preview_token.as_deref().unwrap())).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "conflict", "{e}");
    assert_eq!(fx.commit_count(), commits, "nothing was applied");
    // also when the chosen action would not have written that file
    let e = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), with_token(p.preview_token.as_deref().unwrap())).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "conflict", "{e}");
    // a token of another upload is refused
    let other = upload(&fx.svc, &[("x.cook", recipe(None, "X", "", "Stir.").as_bytes())]).await.unwrap();
    let e = fx.svc.backup_import(&other.id, BackupImportRequest::default(), ImportRights::all(), with_token(p.preview_token.as_deref().unwrap())).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "bad_request", "{e}");
}

#[tokio::test]
async fn loose_files_and_path_clashes() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    // a .cook file whose name is taken by a different recipe gets a free name
    let other = recipe(None, "Stew", "", "Simmer @beef{1%kg}.");
    let staged = upload(&fx.svc, &[("soup.cook", other.as_bytes()), ("notes.txt", b"hello"), ("stew.cook", other.as_bytes())]).await.unwrap();
    let p = preview_of(&fx.svc, &staged.id).await;
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap(), Choices::default()).await;
    let s = item(&r, "soup.cook");
    assert_eq!((s.kind, s.result, s.path.as_deref()), (Some("new"), "added", Some("soup-2.cook")), "{s:?}");
    assert_eq!(item(&r, "stew.cook").result, "skipped", "the same text twice in one upload");
    assert_eq!(item(&r, "notes.txt").result, "skipped");
    assert_eq!(fx.remote_file("soup.cook").unwrap(), soup());
    assert!(fx.remote_file("soup-2.cook").unwrap().contains("Stew"));
    // a file without an id that is already there (with the id the server gave it) is present
    let again = upload(&fx.svc, &[("stew.cook", other.as_bytes())]).await.unwrap();
    let p = preview_of(&fx.svc, &again.id).await;
    assert_eq!((item(&p, "stew.cook").kind, item(&p, "stew.cook").reasons.as_slice()), (Some("identical"), &["same_content"][..]));
}

// ----- hostile archives -------------------------------------------------------------------------

#[tokio::test]
async fn hostile_archives_are_reported_or_refused_and_write_nothing_outside() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |c: &mut simmer::config::Config| {
        c.security.import_archive_max_entries = 12;
        c.security.import_unpacked_max_bytes = 200_000;
    });
    let good = recipe(None, "Good", "", "Stir @rice{1%cup}.");
    let (pic, _) = picture_paths();
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (name, bytes) in [
        ("../escape.cook", good.as_bytes()),
        ("a/../../escape2.cook", good.as_bytes()),
        ("/tmp/simmer-absolute.cook", good.as_bytes()),
        ("C:\\temp\\drive.cook", good.as_bytes()),
        ("notes.txt", b"not a recipe".as_slice()),
        ("binary.cook", &[0xff, 0xfe, 0x00, 0x80][..]),
        ("nul.cook", b"---\ntitle: Nul\n---\n\nStir\0.\n".as_slice()),
        // a picture whose content is not what its name says
        (pic.as_str(), b"not a jpeg".as_slice()),
        ("good.cook", good.as_bytes()),
    ] {
        w.start_file(name, o).unwrap();
        w.write_all(bytes).unwrap();
    }
    w.add_symlink("link.cook", "/etc/passwd", o).unwrap();
    let archive = w.finish().unwrap().into_inner();
    let staged = upload(&fx.svc, &[("hostile.zip", &archive)]).await.unwrap();
    assert_eq!(staged.recipes.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["nul.cook", "good.cook"]);
    let p = preview_of(&fx.svc, &staged.id).await;
    for name in ["../escape.cook", "a/../../escape2.cook", "/tmp/simmer-absolute.cook", "C:\\temp\\drive.cook", "link.cook", "binary.cook", "nul.cook"] {
        assert_eq!(item(&p, name).result, "failed", "{name}: {:?}", item(&p, name));
    }
    assert!(item(&p, "link.cook").reason.as_deref().unwrap().contains("symbolic link"));
    assert!(item(&p, "binary.cook").reason.as_deref().unwrap().contains("UTF-8"));
    assert_eq!(item(&p, "notes.txt").result, "skipped");
    assert_eq!(p.pictures.failed.len(), 1, "{:?}", p.pictures);
    assert_eq!((p.summary.added, p.summary.failed, p.summary.skipped), (1, 7, 1));
    let commits = fx.commit_count();
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap(), Choices::default()).await;
    assert_eq!(fx.commit_count(), commits + 1, "the good file is not stopped by the others");
    assert_eq!(fx.last_commit_files(), ["good.cook"]);
    assert_eq!(item(&r, "good.cook").result, "added");
    // nothing escaped: not next to the staging area, the clone or the remote, and not in /tmp
    for p in [fx.tmp.path().join("escape.cook"), fx.tmp.path().join("escape2.cook"), fx.clone.join("../escape.cook"), Path::new("/tmp/simmer-absolute.cook").to_path_buf()] {
        assert!(!p.exists(), "{}", p.display());
    }
    let listed = git(&fx.bare, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(!listed.contains("escape") && !listed.contains("link") && !listed.contains("drive"), "{listed}");

    // more entries than allowed: the whole upload is refused
    let many: Vec<(String, Vec<u8>)> = (0..13).map(|i| (format!("r{i}.cook"), recipe(None, &format!("R{i}"), "", "Stir.").into_bytes())).collect();
    let refs: Vec<(&str, &[u8])> = many.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    let before = staging_entries(&fx.svc);
    let e = upload(&fx.svc, &[("many.zip", &zip_of(&refs))]).await.unwrap_err();
    assert!(e.to_string().contains("IMPORT_ARCHIVE_MAX_ENTRIES"), "{e}");
    // an archive bomb: little on the wire, more than the limit unpacked
    let big = format!("---\ntitle: Big\n---\n\n{}\n", "Stir and stir. ".repeat(4000));
    let bomb: Vec<(String, Vec<u8>)> = (0..6).map(|i| (format!("b{i}.cook"), format!("{big}{i}\n").into_bytes())).collect();
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (n, b) in &bomb {
        w.start_file(n.as_str(), deflated).unwrap();
        w.write_all(b).unwrap();
    }
    let bomb = w.finish().unwrap().into_inner();
    assert!(bomb.len() < 20_000, "the bomb is small on the wire ({} bytes)", bomb.len());
    let e = upload(&fx.svc, &[("bomb.zip", &bomb)]).await.unwrap_err();
    assert!(e.to_string().contains("IMPORT_UNPACKED_MAX_BYTES"), "{e}");
    assert_eq!(staging_entries(&fx.svc), before, "a refused upload leaves nothing behind");
    // something that only calls itself a zip
    let e = upload(&fx.svc, &[("broken.zip", b"PK\x03\x04 this is not a zip archive at all")]).await.unwrap_err();
    assert!(e.to_string().contains("not a readable zip"), "{e}");
    // an archive from a newer format version
    let newer = zip_of(&[("simmer-backup.json", br#"{"format":"simmer-backup","version":99,"created_at":"2026-01-01T00:00:00Z","simmer_version":"9.0.0","counts":{"recipes":0,"pictures":0,"definitions":0},"accounts":false}"#)]);
    let e = upload(&fx.svc, &[("newer.zip", &newer)]).await.unwrap_err();
    assert!(e.to_string().contains("version 99"), "{e}");
    assert_eq!(fx.commit_count(), commits + 1);
}

#[tokio::test]
async fn expired_uploads_are_swept() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    let staged = upload(&fx.svc, &[("x.cook", recipe(None, "X", "", "Stir.").as_bytes())]).await.unwrap();
    assert_eq!(fx.svc.sweep_import_staging(), 0, "a fresh upload stays");
    // make it expire
    let index = fx.svc.import_staging().file(&staged.id, "upload.json");
    let mut s: Staged = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    s.expires_at = chrono::Utc::now() - chrono::Duration::seconds(1);
    std::fs::write(&index, serde_json::to_vec(&s).unwrap()).unwrap();
    let e = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), preview_opts()).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "not_found", "{e}");
    let again = upload(&fx.svc, &[("x.cook", recipe(None, "X", "", "Stir.").as_bytes())]).await.unwrap();
    let index = fx.svc.import_staging().file(&again.id, "upload.json");
    let mut s: Staged = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    s.expires_at = chrono::Utc::now() - chrono::Duration::seconds(1);
    std::fs::write(&index, serde_json::to_vec(&s).unwrap()).unwrap();
    assert_eq!(fx.svc.sweep_import_staging(), 1);
    assert_eq!(staging_entries(&fx.svc), 0);
}

// ----- over HTTP: access rules and the accounts part -------------------------------------------

struct Web {
    app: axum::Router,
    login: session::Login,
}

fn web(svc: &AppService, uid: &str, admin: bool) -> Web {
    let (svc, login) = session::offline(svc, uid, admin);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn send(&self, method: &str, uri: &str, content_type: &str, body: Vec<u8>) -> (StatusCode, Vec<u8>, Option<String>) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", content_type);
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        let resp = self.app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
        let status = resp.status();
        let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_string);
        (status, resp.into_body().collect().await.unwrap().to_bytes().to_vec(), ct)
    }

    async fn json(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let (s, b, _) = self.send(method, uri, "application/json", if body.is_null() { vec![] } else { body.to_string().into_bytes() }).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn upload(&self, files: &[(&str, &[u8])]) -> (StatusCode, Value) {
        let boundary = "simmer-test-boundary-7d1c";
        let mut body = vec![];
        for (name, bytes) in files {
            body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let (s, b, _) = self.send("POST", "/api/backup/import", &format!("multipart/form-data; boundary={boundary}"), body).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }
}

fn find<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["items"].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap_or_else(|| panic!("no item {name} in {report}"))
}

#[tokio::test]
async fn the_accounts_part_is_for_administrators_only() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    let uid = format!("backup{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    // a local account: its password hash tells whether the accounts part was taken in
    simmer::accounts::create(&fx.svc.pool, &uid, "password-first", "user").await.unwrap();
    let stored = || async {
        let rows = simmer::accounts::export_rows(&fx.svc.pool).await.unwrap();
        rows.as_array().unwrap().iter().find(|r| r["name"] == uid.as_str()).unwrap()["password_hash"].as_str().unwrap().to_string()
    };
    let first = stored().await;
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);

    // export: recipes for whoever may read; the accounts part for an administrator
    let (s, plain, ct) = user.send("GET", "/api/backup/export", "application/json", vec![]).await;
    assert_eq!((s, ct.as_deref()), (StatusCode::OK, Some("application/zip")));
    assert!(!zip_names(&plain).iter().any(|n| n.starts_with("accounts")), "{:?}", zip_names(&plain));
    let (s, body, _) = user.send("GET", "/api/backup/export/full", "application/json", vec![]).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{}", String::from_utf8_lossy(&body));
    let (s, full, _) = admin.send("GET", "/api/backup/export/full", "application/json", vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(zip_names(&full).contains(&"accounts/user-state.json".to_string()));
    let state: Value = serde_json::from_slice(&zip_entry(&full, "accounts/user-state.json")).unwrap();
    assert!(state["accounts"].as_array().unwrap().iter().any(|r| r["name"] == uid.as_str()), "{state}");
    assert!(state.get("user_preferences").is_none(), "{state}");
    let text = String::from_utf8_lossy(&zip_entry(&full, "accounts/user-state.json")).to_string() + &String::from_utf8_lossy(&zip_entry(&full, "simmer-backup.json"));
    for secret in ["test-token", "test-secret", "test-session-secret"] {
        assert!(!text.contains(secret), "no secret of the configuration is in the archive");
    }

    // the password changes after the backup was made
    simmer::accounts::set_password(&fx.svc.pool, &uid, "password-second").await.unwrap();
    let second = stored().await;
    assert_ne!(first, second);

    // an ordinary user: the recipes are offered, the accounts part is not
    let (s, p) = user.upload(&[("backup.zip", &full)]).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!((p["accounts"]["present"].as_bool(), p["accounts"]["status"].as_str(), p["can"]["accounts"].as_bool()), (Some(true), Some("not_allowed"), Some(false)));
    assert_eq!(p["upload"]["kind"], "backup");
    assert_eq!((p["shopping"]["status"].as_str(), p["can"]["shopping"].as_bool()), (Some("absent"), Some(false)), "no lists, no shopping part");
    let id = p["upload"]["id"].as_str().unwrap().to_string();
    let (s, e) = user.json("POST", &format!("/api/backup/import/{id}"), json!({ "preview_token": p["preview_token"], "accounts": true })).await;
    assert_eq!((s, e["error"]["code"].as_str(), e["error"]["group"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden"), Some("admin")), "{e}");
    assert_eq!(stored().await, second, "nothing was taken in");
    // without the accounts part the same user may apply
    let (s, r) = user.json("POST", &format!("/api/backup/import/{id}"), json!({ "preview_token": p["preview_token"] })).await;
    assert_eq!((s, r["accounts"]["status"].as_str()), (StatusCode::OK, Some("not_allowed")), "{r}");
    assert_eq!(stored().await, second);
    // another user cannot use that upload
    let (s, _) = admin.json("POST", &format!("/api/backup/import/{id}"), json!({ "preview": true })).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // an administrator: offered, and taken only when asked for
    let (s, p) = admin.upload(&[("backup.zip", &full)]).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!((p["accounts"]["status"].as_str(), p["can"]["accounts"].as_bool()), (Some("available"), Some(true)));
    let id = p["upload"]["id"].as_str().unwrap().to_string();
    let (s, r) = admin.json("POST", &format!("/api/backup/import/{id}"), json!({ "preview_token": p["preview_token"] })).await;
    assert_eq!((s, r["accounts"]["status"].as_str()), (StatusCode::OK, Some("available")), "{r}");
    assert_eq!(stored().await, second, "not taken without the explicit choice");
    let (s, r) = admin.json("POST", &format!("/api/backup/import/{id}"), json!({ "preview_token": p["preview_token"], "accounts": true })).await;
    assert_eq!((s, r["accounts"]["status"].as_str()), (StatusCode::OK, Some("imported")), "{r}");
    assert!(r["accounts"]["report"]["accounts"].as_u64().unwrap() >= 1);
    assert_eq!(stored().await, first, "the backup's password is back");
    // an upload without that part cannot be asked for it
    let (_, p) = admin.upload(&[("backup.zip", &plain)]).await;
    assert_eq!(p["accounts"]["status"], "absent");
    let (s, _) = admin.json("POST", &format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap()), json!({ "preview_token": p["preview_token"], "accounts": true })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn import_follows_add_and_use_imported_also_needs_modify() {
    let seed = [("soup.cook", soup()), ("bread.cook", bread())];
    let (fx, _guard) = fixture_with!(&seed, |c: &mut simmer::config::Config| {
        c.access = c.access.clone().with(Group::Modify, Level::Admin);
    });
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);
    let changed = recipe(Some(ID_BREAD), "Bread", "", "Knead @flour{600%g} well.");
    let defs = b"{\"version\": 1, \"tags\": [\"spicy\"], \"categories\": []}";
    let files: [(&str, &[u8]); 3] = [("bread.cook", changed.as_bytes()), ("cake.cook", b"---\ntitle: Cake\n---\n\nBake @eggs{3}.\n"), ("recipe-taxonomy.json", defs)];
    let archive = zip_of(&files);

    // not logged in: adding needs a login on this server
    let anonymous = Web { app: simmer::routes::app(fx.svc.clone()), login: session::Login { cookie: String::new(), csrf: String::new() } };
    let (s, e) = anonymous.upload(&[("recipes.zip", &archive)]).await;
    assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("unauthorized")), "{e}");

    let commits = fx.commit_count();
    let (s, p) = user.upload(&[("recipes.zip", &archive)]).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(fx.commit_count(), commits, "the upload is a preview");
    assert_eq!((p["can"]["use_imported"].as_bool(), p["can"]["definitions"].as_bool()), (Some(false), Some(false)));
    assert_eq!(find(&p, "bread.cook")["match"], "certain");
    assert!(p["definitions"]["skipped"].as_str().unwrap().contains("modify"), "{p}");
    let id = p["upload"]["id"].as_str().unwrap().to_string();
    let index = find(&p, "bread.cook")["index"].as_u64().unwrap().to_string();
    let uri = format!("/api/backup/import/{id}");
    // the uploaded text of one recipe
    let (s, text, ct) = user.send("GET", &format!("{uri}/recipes/{index}"), "application/json", vec![]).await;
    assert_eq!((s, ct.as_deref()), (StatusCode::OK, Some("text/plain; charset=utf-8")));
    assert_eq!(String::from_utf8(text).unwrap(), changed);
    for body in [json!({ "preview_token": p["preview_token"], "choices": { index.clone(): "use_imported" } }), json!({ "preview_token": p["preview_token"], "on_certain": "use_imported" })] {
        let (s, e) = user.json("POST", &uri, body).await;
        assert_eq!((s, e["error"]["group"].as_str()), (StatusCode::FORBIDDEN, Some("modify")), "{e}");
    }
    assert_eq!(fx.commit_count(), commits);
    let (s, e) = user.json("POST", &uri, json!({ "choices": { "x": "keep_mine" } })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let (s, e) = user.json("POST", &uri, json!({ "choices": { index.clone(): "delete" } })).await;
    assert!(s.is_client_error(), "{e}");
    // without a token nothing is applied
    let (s, e) = user.json("POST", &uri, json!({})).await;
    assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::PRECONDITION_REQUIRED, Some("revision_required")), "{e}");
    // the defaults need add only
    let (s, r) = user.json("POST", &uri, json!({ "preview_token": p["preview_token"] })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!((r["summary"]["added"].as_u64(), r["summary"]["kept"].as_u64()), (Some(1), Some(1)), "{r}");
    assert_eq!(fx.commit_count(), commits + 1);
    assert_eq!(fx.last_commit_files(), ["cake.cook"], "no definitions without the modify group");
    assert!(fx.last_trailers().contains("user:tester"), "{}", fx.last_trailers());
    // discarding
    let (s, _) = user.json("DELETE", &uri, Value::Null).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = user.json("POST", &uri, json!({ "preview": true })).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // an administrator may replace, and the definitions come along
    let (s, p) = admin.upload(&[("recipes.zip", &archive)]).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["can"]["use_imported"], true);
    let uri = format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap());
    // a second preview with the choices shows what they would do
    let (s, p2) = admin.json("POST", &uri, json!({ "preview": true, "on_certain": "use_imported" })).await;
    assert_eq!((s, find(&p2, "bread.cook")["result"].as_str(), p2["preview"].as_bool()), (StatusCode::OK, Some("replaced"), Some(true)), "{p2}");
    assert_eq!(p2["preview_token"], p["preview_token"], "the token does not depend on the choices");
    let (s, r) = admin.json("POST", &uri, json!({ "preview_token": p["preview_token"], "on_certain": "use_imported" })).await;
    assert_eq!((s, find(&r, "bread.cook")["result"].as_str()), (StatusCode::OK, Some("replaced")), "{r}");
    assert_eq!(fx.remote_file("bread.cook").unwrap(), changed);
    assert_eq!(fx.last_commit_files(), ["bread.cook", "recipe-taxonomy.json"]);
}

#[tokio::test]
async fn an_upload_larger_than_the_limit_is_refused() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |c: &mut simmer::config::Config| {
        c.security.import_upload_max_bytes = 2000;
    });
    let user = web(&fx.svc, "tester", false);
    let big = vec![b'x'; 5000];
    let (s, e) = user.upload(&[("big.cook", &big)]).await;
    assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("payload_too_large")), "{e}");
    assert_eq!(staging_entries(&fx.svc), 0);
    let (s, e) = user.upload(&[]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    // loose .cook files in one upload
    let (s, p) = user.upload(&[("a.cook", b"---\ntitle: A\n---\n\nStir.\n"), ("b.cook", b"---\ntitle: B\n---\n\nMix.\n")]).await;
    assert_eq!((s, p["summary"]["added"].as_u64(), p["upload"]["kind"].as_str()), (StatusCode::CREATED, Some(2), Some("files")), "{p}");
}

// ----- the commands -----------------------------------------------------------------------------

fn cli(fx: &Fx, args: &[&str]) -> std::process::Output {
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    std::process::Command::new(env!("CARGO_BIN_EXE_simmer"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", fx.tmp.path())
        .env("SIMMER_DATA_DIR", fx.tmp.path().join("data"))
        .env("SIMMER_DATABASE_URL", url)
        .env("SIMMER_REPO_URL", format!("file://{}", fx.bare.display()))
        .env("SIMMER_REPO_DIR", &fx.clone)
        .env("RUST_LOG", "warn")
        .output()
        .unwrap()
}

#[tokio::test]
async fn the_commands_export_and_import_with_a_dry_run() {
    let seed = [("soup.cook", soup()), ("bread.cook", bread())];
    let (fx, _guard) = fixture_with!(&seed, |_| {});
    let archive = fx.tmp.path().join("out.zip");
    let out = cli(&fx, &["export-backup", archive.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let manifest: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((manifest["counts"]["recipes"].as_u64(), manifest["accounts"].as_bool(), manifest["shopping"].as_bool()), (Some(2), Some(false), Some(false)), "no shopping part without lists");
    assert_eq!(manifest["version"], simmer::backup::VERSION_WITHOUT_PLAN, "no plan: the version the release before reads");
    assert!(manifest.get("meal_plan").is_none(), "{manifest}");
    assert_eq!(zip_names(&std::fs::read(&archive).unwrap()), ["recipes/bread.cook", "recipes/soup.cook", "simmer-backup.json"]);
    let out = cli(&fx, &["export-backup", archive.to_str().unwrap(), "--with-accounts"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(zip_names(&std::fs::read(&archive).unwrap()).contains(&"accounts/user-state.json".to_string()));

    // an edited copy of bread and a new recipe
    let files: [(&str, &[u8]); 2] = [("bread.cook", &recipe(Some(ID_BREAD), "Bread", "", "Knead @flour{600%g} well.").into_bytes()), ("cake.cook", b"---\ntitle: Cake\n---\n\nBake @eggs{3}.\n")];
    let incoming = fx.tmp.path().join("incoming.zip");
    std::fs::write(&incoming, zip_of(&files)).unwrap();
    let commits = fx.commit_count();
    let out = cli(&fx, &["import", incoming.to_str().unwrap(), "--on-certain", "use-imported", "--dry-run"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let dry: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((dry["preview"].as_bool(), dry["summary"]["added"].as_u64(), dry["summary"]["replaced"].as_u64()), (Some(true), Some(1), Some(1)), "{dry}");
    assert_eq!(fx.commit_count(), commits, "--dry-run changes nothing");
    assert_eq!(fx.remote_file("bread.cook").unwrap(), bread());

    let out = cli(&fx, &["import", incoming.to_str().unwrap(), "--on-certain", "use-imported"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let done: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((done["preview"].as_bool(), done["summary"]["added"].as_u64(), done["summary"]["replaced"].as_u64()), (Some(false), Some(1), Some(1)), "{done}");
    assert_eq!(dry["items"].as_array().unwrap().len(), done["items"].as_array().unwrap().len(), "the same report");
    assert_eq!(fx.commit_count(), commits + 1, "one commit");
    assert!(fx.remote_file("bread.cook").unwrap().contains("600%g"));
    assert!(fx.last_trailers().contains("cli:"), "{}", fx.last_trailers());

    // one .cook file; the default for a certain match keeps mine
    let single = fx.tmp.path().join("bread.cook");
    std::fs::write(&single, bread()).unwrap();
    let out = cli(&fx, &["import", single.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let kept: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((kept["summary"]["kept"].as_u64(), kept["changed"].as_bool()), (Some(1), Some(false)), "{kept}");
    assert_eq!(fx.commit_count(), commits + 1);
    let out = cli(&fx, &["import", single.to_str().unwrap(), "--on-certain", "replace"]);
    assert!(!out.status.success(), "an unknown choice is refused");
    // the older commands still work
    let out = cli(&fx, &["export-user-state"]);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("\"accounts\""));
}
