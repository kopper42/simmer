//! The batched index writer (`db::index_recipe`, plan 2.1) writes exactly the rows of the
//! row-by-row writer it replaced (`db::index_legacy`, kept for this test), and a file the
//! database refuses still fails alone.
//!
//! The comparison indexes the same varied corpus into fresh databases, one per writer, in the
//! same steps (new files, changed files, an unchanged file, a deleted file, diagnostics, a
//! forced reindex), and compares every index table row by row, serial ids included, so the
//! order of the inserts is compared too. Only the timestamps differ. Runs on the backend of
//! `TEST_DATABASE_URL` (skips when unset).

use std::collections::HashMap;

use simmer::db::{self, testing, Pool};
use simmer::models::SyncRequest;

mod common;
use common::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Writer {
    /// The row-by-row writer before plan 2.1.
    Legacy,
    /// `index_recipe_in_savepoint`: looks the row up itself.
    Batched,
    /// `index_recipe_in_savepoint_with` and `prior_rows`, as the indexer runs it.
    BatchedWithPrior,
}

fn pic(n: u8, ext: &str) -> String {
    let hash: String = std::iter::repeat_n(format!("{n:02x}"), 32).collect();
    format!("images/{}/{hash}.{ext}", &hash[..2])
}

/// A recipe with many child rows of every kind: more than fit in one SQLite statement.
fn big_recipe(variant: usize) -> String {
    let mut s = String::from("---\ntitle: Banquet\ntags: [");
    let tags: Vec<String> = (0..300).map(|i| format!("label-{i}-{variant}")).collect();
    s.push_str(&tags.join(", "));
    s.push_str("]\ncategories: [Feast, feast, FEAST]\n---\n\n");
    for step in 0..(120 + variant) {
        s.push_str(&format!(
            "Step {step}: add @ingredient {step}{{{q}%g}}(chopped) and @&ingredient {step}{{}} into the #pot {p}{{}} for ~t{step}{{{step}%minutes}}.\n\n",
            q = step + 1,
            p = step % 7
        ));
        if step % 30 == 0 {
            s.push_str(&format!("== Part {} ==\n\n", step / 30));
        }
    }
    s
}

fn corpus_v1() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![
        (
            "a/garlic-pasta.cook".into(),
            format!(
                "---\ntitle: Garlic Pasta\ndescription: Fast and good.\nservings: 2\nprep time: 10 minutes\ncook time: 15 min\nsource: https://example.com/garlic?utm_source=x\nauthor: Ann\ntags: [quick, Quick, weeknight]\ncategory: Dinner\nimage: {}\nimages: [{}, {}, https://example.com/outside.jpg]\n---\n\nBoil the @spaghetti{{200%g}} in a #pot{{}}.\n\nFry @garlic{{2%cloves}}(sliced) in @olive oil{{1%tbsp}} for ~{{3%minutes}}. [- image: {} -]\n\nToss with @?parsley{{}} and @-salt{{}}.\n",
                pic(1, "jpg"),
                pic(2, "png"),
                pic(1, "jpg"),
                pic(3, "webp")
            ),
        ),
        ("b/crème-brûlée.cook".into(), "---\ntitle: Crème Brûlée\ntags: [ÉCLAIR, éclair, Dessert-ish]\ncategories: Dessert\nimage_generated: true\n---\n\n== Custard ==\n\nWhisk @egg yolks{6} with @sugar{1/2%cup}.\n\n== Top ==\n\nTorch the @demerara{1%tbsp} with a #blowtorch{1}.\n".into()),
        ("c/no-front-matter.cook".into(), "Just @water{1%l} in a #kettle{}. Wait ~{2%hours}.\n".into()),
        ("c/empty.cook".into(), String::new()),
        ("d/invalid-id.cook".into(), "---\nid: not-a-uuid\ntitle: Invalid Id\ntags: [quick]\n---\n\nStir @flour{100%g}.\n".into()),
        ("d/persistent-1.cook".into(), "---\nid: 6f9619ff-8b86-d011-b42d-00c04fc964ff\ntitle: Twin\n---\n\nMix @oats{}.\n".into()),
        ("d/persistent-2.cook".into(), "---\nid: 6f9619ff-8b86-d011-b42d-00c04fc964ff\ntitle: Twin copy\n---\n\nMix @oats{} again.\n".into()),
        ("e/timers.cook".into(), "---\ntitle: Timers\ncategories: [Dinner, Lunch]\n---\n\nRest ~rest{99999999999%hours}. Then ~{} and ~named{5}.\n\nBake @bread{1} for ~bake{45%min} in #oven{}.\n".into()),
        ("e/huge-quantity.cook".into(), "---\ntitle: Odd quantities\n---\n\nAdd @salt{a pinch} and @pepper{1-2%tsp} and @milk{1 1/2%cups} and @x{=1%tsp}.\n".into()),
        ("f/step-pictures.cook".into(), format!("---\ntitle: Step pictures\n---\n\nOne. [- image: {} -] [- image: {} -]\n\nTwo.\n\nThree. [- image: {} -]\n", pic(4, "jpg"), pic(5, "jpg"), pic(4, "jpg"))),
        ("g/deleted-later.cook".into(), "---\ntitle: Gone soon\ntags: [ephemeral]\n---\n\nEat @cake{}.\n".into()),
        ("g/unchanged.cook".into(), "---\ntitle: Unchanged\ntags: [stable, quick]\n---\n\nKeep @rice{1%cup}.\n".into()),
        // index format 10: author from a list, links under several keys (one twice)
        ("j/links.cook".into(), "---\ntitle: The Best Links Soup\nAuthor: [Bo, 7, Cy]\nsource: see https://www.example.org/soup?fbclid=1 now\nSource URL: https://example.org/soup\nurl: https://youtu.be/abc123\n---\n\nSimmer @water{}.\n".into()),
    ];
    v.push(("h/banquet.cook".into(), big_recipe(0)));
    v
}

/// The second commit: changed files (labels, counts, pictures), the unchanged one, new ones.
fn corpus_v2() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![
        ("a/garlic-pasta.cook".into(), "---\ntitle: Garlic Pasta\ntags: [weeknight, Brand New]\ncategory: dinner\n---\n\nBoil @spaghetti{250%g}.\n".into()),
        ("b/crème-brûlée.cook".into(), "---\ntitle: Crème Brûlée\ntags: [éclair]\n---\n\nWhisk @egg yolks{6}, @sugar{100%g}, @cream{500%ml} and @vanilla{1}.\n\nBake ~{40%minutes}.\n\nTorch.\n".into()),
        ("d/invalid-id.cook".into(), "---\nid: 6f9619ff-8b86-d011-b42d-00c04fc964fe\ntitle: Valid Id now\n---\n\nStir @flour{100%g}.\n".into()),
        ("g/unchanged.cook".into(), "---\ntitle: Unchanged\ntags: [stable, quick]\n---\n\nKeep @rice{1%cup}.\n".into()),
        ("j/links.cook".into(), "---\ntitle: Links Soup\nauthor: '  '\nlink: https://example.net/other\nurl: https://example.net/soup/\n---\n\nSimmer @water{}.\n".into()),
        ("i/new.cook".into(), format!("---\ntitle: New One\ntags: [Brand new, zeta]\nimage: {}\n---\n\nFry @tofu{{}}.\n", pic(6, "png"))),
    ];
    v.push(("h/banquet.cook".into(), big_recipe(1)));
    v
}

async fn index_step(pool: &Pool, writer: Writer, files: &[(String, String)], force: bool, commit: &str) -> Vec<String> {
    let mut tx = db::begin(pool).await.unwrap();
    db::lock_index(&mut tx).await.unwrap();
    let paths: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    let prior = db::prior_rows(&mut tx, &paths).await.unwrap();
    let mut outcomes = vec![];
    for (path, source) in files {
        let sha = db::content_hash(source);
        let o = match writer {
            Writer::Legacy => db::index_legacy::index_recipe_legacy(&mut tx, path, source, &sha, Some(commit), force, None).await.unwrap(),
            Writer::Batched => db::index_recipe_in_savepoint(&mut tx, path, source, &sha, Some(commit), force, None).await.unwrap(),
            Writer::BatchedWithPrior => {
                db::index_recipe_in_savepoint_with(&mut tx, path, source, &sha, Some(commit), force, None, prior.get(path), None).await.unwrap()
            }
        };
        outcomes.push(format!("{path}: {o:?}"));
    }
    db::refresh_label_names(&mut tx, false, &[], &[]).await.unwrap();
    db::cleanup_orphan_tags(&mut tx).await.unwrap();
    db::commit(tx).await.unwrap();
    outcomes
}

/// The steps of the comparison, the same for every writer: the outcome of every file, and
/// the tables after each step.
async fn scenario(pool: &Pool, writer: Writer) -> (Vec<String>, Vec<HashMap<&'static str, Vec<String>>>) {
    let mut dumps = vec![];
    let mut out = index_step(pool, writer, &corpus_v1(), false, "c1").await;
    dumps.push(dump(pool).await);
    // diagnostics: a warning about the unchanged blob (kept), an error on a file that changes
    // (cleared), an error on a file that does not exist yet (cleared when it is indexed)
    let mut tx = db::begin(pool).await.unwrap();
    db::lock_index(&mut tx).await.unwrap();
    let unchanged = corpus_v1().into_iter().find(|(p, _)| p == "g/unchanged.cook").unwrap().1;
    db::record_warning(&mut tx, "g/unchanged.cook", &db::content_hash(&unchanged), Some("c1"), None, db::DIAG_SEARCH_TRUNCATED, "kept").await.unwrap();
    for path in ["b/crème-brûlée.cook", "i/new.cook"] {
        let f = db::Failure { path, blob_sha: "0ld", class: db::DIAG_PARSE, message: "old failure", raw_source: Some("old") };
        db::record_failure(&mut tx, &f, Some("c1"), None).await.unwrap();
    }
    assert!(db::delete_by_path(&mut tx, "g/deleted-later.cook").await.unwrap());
    db::commit(tx).await.unwrap();
    out.extend(index_step(pool, writer, &corpus_v2(), false, "c2").await);
    dumps.push(dump(pool).await);
    // forced reindex of what is there now
    let mut now = corpus_v1();
    now.retain(|(p, _)| p != "g/deleted-later.cook" && !corpus_v2().iter().any(|(q, _)| q == p));
    now.extend(corpus_v2());
    now.sort();
    out.extend(index_step(pool, writer, &now, true, "c3").await);
    dumps.push(dump(pool).await);
    (out, dumps)
}

/// Every index table, one JSON text per row (timestamps left out), sorted.
async fn dump(pool: &Pool) -> HashMap<&'static str, Vec<String>> {
    // cookware, steps, timers and recipe_images were dropped by migration 0019
    const TABLES: [&str; 6] = ["recipes", "ingredients", "tags", "recipe_tags", "recipe_source_links", "index_diagnostics"];
    const TIMESTAMPS: [&str; 3] = ["created_at", "updated_at", "recorded_at"];
    let mut out = HashMap::new();
    for t in TABLES {
        let cols = testing::strings(
            pool,
            pool.pick(
                "SELECT column_name::text FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1 ORDER BY ordinal_position",
                "SELECT name FROM pragma_table_info($1) ORDER BY cid",
            ),
            &[t],
        )
        .await;
        let cols: Vec<String> = cols.into_iter().filter(|c| !TIMESTAMPS.contains(&c.as_str())).map(|c| format!("\"{c}\"")).collect();
        assert!(cols.len() >= 2, "{t}: {cols:?}");
        let sql = format!("SELECT {}({}){} FROM {t} ORDER BY 1", pool.pick("json_build_array", "json_array"), cols.join(", "), pool.pick("::text", ""));
        out.insert(t, testing::strings(pool, &sql, &[]).await);
    }
    if pool.is_sqlite() {
        out.insert("recipes_fts", testing::strings(pool, "SELECT json_array(rowid, title, labels, body) FROM recipes_fts ORDER BY rowid", &[]).await);
    } else {
        // the serial counters: a label attempt the old writer made and the new one does not
        // would show here even when no later row reveals it
        let seqs = "SELECT json_build_array(sequencename, last_value)::text FROM pg_sequences WHERE schemaname = current_schema() ORDER BY 1";
        out.insert("sequences", testing::strings(pool, seqs, &[]).await);
    }
    out
}

#[tokio::test]
async fn the_batched_writer_writes_the_rows_of_the_row_by_row_writer() {
    let _guard = DB_LOCK.lock().await;
    let Some(base) = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let mut results = vec![];
    for writer in [Writer::Legacy, Writer::Batched, Writer::BatchedWithPrior] {
        let Some(tmp) = testing::TempDatabase::create(&base, "index_batch").await else { return };
        let pool = db::connect_and_migrate(&tmp.url).await.unwrap();
        let (outcomes, tables) = scenario(&pool, writer).await;
        pool.close().await;
        tmp.remove().await;
        results.push((writer, outcomes, tables));
    }
    let (_, legacy_outcomes, legacy_steps) = &results[0];
    // the corpus reaches what it is meant to: chunks on SQLite, every outcome, diagnostics
    let (first, second) = (&legacy_steps[0], &legacy_steps[1]);
    assert!(first["ingredients"].len() > 250 && first["tags"].len() > 300, "corpus too small");
    assert!(first["recipe_source_links"].len() >= 3 && second["recipe_source_links"] != first["recipe_source_links"], "source links: {first:?}");
    for o in ["Created", "Updated", "Unchanged"] {
        assert!(legacy_outcomes.iter().any(|x| x.ends_with(o)), "no {o} in {legacy_outcomes:?}");
    }
    assert_eq!(second["index_diagnostics"].len(), 1, "the warning about the unchanged blob is kept: {:?}", second["index_diagnostics"]);
    for (writer, outcomes, steps) in &results[1..] {
        assert_eq!(outcomes, legacy_outcomes, "{writer:?}: outcomes");
        for (step, (legacy, tables)) in legacy_steps.iter().zip(steps).enumerate() {
            let mut names: Vec<_> = legacy.keys().collect();
            names.sort();
            for t in names {
                let (a, b) = (&legacy[t], &tables[t]);
                for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
                    assert_eq!(x, y, "{writer:?}: step {step}, table {t}, row {i}");
                }
                assert_eq!(a.len(), b.len(), "{writer:?}: step {step}, rows of {t}");
            }
        }
    }
}

/// An ingredient the database refuses (a trigger the test adds): the file fails with a
/// `database` diagnostic, inside its savepoint, and the files after it are indexed.
async fn refuse_poison(pool: &Pool, on: bool) {
    if pool.is_sqlite() {
        testing::execute(pool, "DROP TRIGGER IF EXISTS index_batch_poison", &[]).await;
        if on {
            let sql = "CREATE TRIGGER index_batch_poison BEFORE INSERT ON ingredients WHEN NEW.name = 'index-batch-poison'
                       BEGIN SELECT RAISE(ABORT, 'poison refused'); END";
            testing::execute(pool, sql, &[]).await;
        }
        return;
    }
    testing::execute(pool, "DROP TRIGGER IF EXISTS index_batch_poison ON ingredients", &[]).await;
    if on {
        testing::execute(
            pool,
            "CREATE OR REPLACE FUNCTION index_batch_poison() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'poison refused' USING ERRCODE = 'check_violation'; END $$",
            &[],
        )
        .await;
        testing::execute(
            pool,
            "CREATE TRIGGER index_batch_poison BEFORE INSERT ON ingredients FOR EACH ROW
             WHEN (NEW.name = 'index-batch-poison') EXECUTE FUNCTION index_batch_poison()",
            &[],
        )
        .await;
    }
}

#[tokio::test]
async fn a_file_the_database_refuses_does_not_stop_the_files_after_it() {
    const GOOD: &str = "---\ntitle: Good\ntags: [fine]\n---\n\nBoil @water{1%l}.\n";
    let bad = |n: u32| format!("---\ntitle: Bad {n}\ntags: [doomed]\n---\n\nAdd @water{{{n}%l}} and @index-batch-poison{{1%drop}}.\n");
    let (_guard, fx) = fixture!(&[("a-bad.cook", "---\ntitle: Bad\n---\n\nAdd @water{1%l}.\n"), ("b-good.cook", GOOD), ("c-good.cook", GOOD)]);
    let pool = fx.svc.pool.clone();
    refuse_poison(&pool, true).await;

    // incremental: a changed file that fails (its old row stays, stale), a new file that fails
    // (no row), and good files sorted after both
    let good2 = GOOD.replace("1%l", "2%l");
    let good3 = "---\ntitle: Newcomer\n---\n\nFry @tofu{}.\n";
    let (bad2, bad3) = (bad(2), bad(3));
    fx.external_commit(
        &[("a-bad.cook", Some(bad2.as_str())), ("aa-new-bad.cook", Some(bad3.as_str())), ("b-good.cook", Some(good2.as_str())), ("d-new-good.cook", Some(good3))],
        "poison",
    );
    let rep = fx.svc.sync(SyncRequest { full: false }).await.unwrap();
    assert_eq!((rep.added, rep.updated, rep.failed), (1, 1, 2), "{rep:?}");
    let paths = testing::strings(&pool, "SELECT path FROM recipes ORDER BY path", &[]).await;
    assert_eq!(paths, ["a-bad.cook", "b-good.cook", "c-good.cook", "d-new-good.cook"]);
    assert!(testing::flag(&pool, "SELECT stale FROM recipes WHERE path = 'a-bad.cook'", &[]).await);
    assert_eq!(testing::int(&pool, "SELECT count(*) FROM ingredients WHERE recipe_path = 'b-good.cook' AND quantity = '2'", &[]).await, 1);
    assert_eq!(testing::int(&pool, "SELECT count(*) FROM tags WHERE name = 'doomed'", &[]).await, 0);
    let diags = testing::strings(&pool, "SELECT path || ' ' || class FROM index_diagnostics ORDER BY path", &[]).await;
    assert_eq!(diags, ["a-bad.cook database", "aa-new-bad.cook database"]);

    // a forced full reindex: the same, and every good file rewritten
    let rep = fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    assert_eq!((rep.updated, rep.failed), (3, 2), "{rep:?}");
    let diags = testing::strings(&pool, "SELECT path || ' ' || class FROM index_diagnostics ORDER BY path", &[]).await;
    assert_eq!(diags, ["a-bad.cook database", "aa-new-bad.cook database"]);
    assert_eq!(testing::int(&pool, "SELECT count(*) FROM recipes WHERE NOT stale", &[]).await, 3);
    // (a trigger left behind by a failed assertion refuses only this test's ingredient)
    refuse_poison(&pool, false).await;
}

/// The Git history lookups for files that lost their persistent id (`git log -G`, one per
/// file) run before the index transaction (plan 2.1 item 6), and the diagnostic is the same.
/// The order is read from the test-only spawn log: the blob batch (`cat-file --batch`) is
/// read before the transaction, and the taxonomy hook's first `rev-parse` is the first git
/// process inside it; no `log` may follow.
#[tokio::test]
async fn lost_id_lookups_run_before_the_index_transaction() {
    let id_a = db::recipe_id("a.cook").to_string();
    let a_text = format!("---\ntitle: A\nid: {id_a}\n---\n\nStep.\n");
    let b_text = format!("---\ntitle: B\nid: {}\n---\n\nStep.\n", db::recipe_id("b.cook"));
    let (_guard, fx) = fixture!(&[("a.cook", a_text.as_str()), ("b.cook", b_text.as_str())]);
    fx.external_commit(&[("a.cook", Some("---\ntitle: A edited by the old release\n---\n\nStep.\n"))], "Update recipe: A");
    let before = simmer::git::spawn_counter::count(&fx.clone);
    let rep = fx.svc.sync(SyncRequest::default()).await.unwrap();
    let log = simmer::git::spawn_counter::log(&fx.clone)[before..].to_vec();
    assert!(rep.errors.iter().any(|e| e.starts_with("a.cook: warning:") && e.contains(&id_a)), "{:?}", rep.errors);
    let batch = log.iter().position(|c| c == "cat-file --batch").unwrap_or_else(|| panic!("{log:?}"));
    let lookup = log.iter().rposition(|c| c == "log").unwrap_or_else(|| panic!("no history lookup: {log:?}"));
    let in_tx = batch + 1 + log[batch + 1..].iter().position(|c| c == "rev-parse").unwrap_or_else(|| panic!("{log:?}"));
    assert!(batch < lookup && lookup < in_tx, "the lookup runs after the blobs are read and before the transaction: {log:?}");
}
