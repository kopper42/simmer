//! Lock-free history reads that stop reading the log once they have their answer (performance
//! plan 4.1): every answer of `recipe_history`, `recipe_version` and `recipe_version_diff`
//! (entries, order, cursors, `has_more`, bytes, diffs, errors) is compared with the
//! implementation they replaced (`recipe_*_full_log`, test builds only: the whole
//! `git log --follow` under the repository lock) on a history with a root commit, renames,
//! a merge whose parents both changed the file, a deletion and re-creation, commits outside
//! the recipe's history, and several pages. Also: the reads finish while another task holds
//! the repository lock, the git processes they start, and that a read stopped early leaves no
//! git process behind.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

mod common;

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use common::*;
use simmer::error::AppError;
use simmer::git::spawn_counter;
use simmer::models::HistoryQuery;

/// Long enough that a small edit keeps git's rename detection (50 % similarity).
fn body(title: &str, n: usize) -> String {
    let mut s = format!("---\ntitle: {title}\nservings: 2\n---\n\n");
    for i in 0..30 {
        s.push_str(&format!("Step {i}: stir @water{{{i}%ml}} into the pot and wait a moment.\n\n"));
    }
    s.push_str(&format!("Version {n}.\n"));
    s
}

fn write(dir: &Path, path: &str, text: &str) {
    std::fs::write(dir.join(path), text).unwrap();
}

/// Commit everything in the helper clone with a fixed committer time (`t` seconds after a base),
/// so commit order does not depend on how fast the test runs.
fn commit(dir: &Path, msg: &str, t: u64) {
    git(dir, &["add", "-A"]);
    let date = format!("{} +0000", 1_700_000_000 + t);
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", msg])
        .env("GIT_AUTHOR_NAME", "external")
        .env("GIT_AUTHOR_EMAIL", "external@example.invalid")
        .env("GIT_COMMITTER_NAME", "external")
        .env("GIT_COMMITTER_EMAIL", "external@example.invalid")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn merge(dir: &Path, branch: &str, msg: &str, t: u64) {
    let date = format!("{} +0000", 1_700_000_000 + t);
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false", "merge", "-q", "--no-ff", "-m", msg, branch])
        .env("GIT_AUTHOR_NAME", "external")
        .env("GIT_AUTHOR_EMAIL", "external@example.invalid")
        .env("GIT_COMMITTER_NAME", "external")
        .env("GIT_COMMITTER_EMAIL", "external@example.invalid")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Build the history in the helper clone and push it: pasta.cook (seeded in the root commit),
/// edits, an unrelated commit, a rename to noodles.cook, a merge whose two parents both changed
/// it, its deletion and re-creation, more edits, a rename to spaghetti.cook and more edits.
async fn varied_history(fx: &Fx) {
    let h = &fx.helper;
    git(h, &["pull", "-q", "--rebase", "origin", "main"]);
    let mut t = 10;
    let mut n = 1;
    let mut step = |h: &Path, path: &str, title: &str, msg: &str, t: &mut u64| {
        n += 1;
        *t += 10;
        write(h, path, &body(title, n));
        commit(h, msg, *t);
    };
    for i in 0..4 {
        step(h, "pasta.cook", "Pasta", &format!("edit pasta {i}"), &mut t);
    }
    write(h, "other.cook", ">> title: Other\n\nStir well.\n");
    t += 10;
    commit(h, "other only", t);
    git(h, &["mv", "pasta.cook", "noodles.cook"]);
    t += 10;
    commit(h, "rename to noodles", t);
    // a merge: both parents change noodles.cook (different lines)
    git(h, &["checkout", "-q", "-b", "side"]);
    let text = std::fs::read_to_string(h.join("noodles.cook")).unwrap();
    write(h, "noodles.cook", &text.replace("Step 3:", "Step three:"));
    t += 10;
    commit(h, "side edit", t);
    write(h, "side.txt", "side\n");
    t += 10;
    commit(h, "side other", t);
    git(h, &["checkout", "-q", "main"]);
    let text = std::fs::read_to_string(h.join("noodles.cook")).unwrap();
    write(h, "noodles.cook", &text.replace("Step 25:", "Step twenty-five:"));
    t += 10;
    commit(h, "main edit", t);
    t += 10;
    merge(h, "side", "merge side", t);
    // delete and re-create
    git(h, &["rm", "-q", "noodles.cook"]);
    t += 10;
    commit(h, "delete noodles", t);
    write(h, "z.txt", "z\n");
    t += 10;
    commit(h, "unrelated z", t);
    // the first of these re-creates it
    for i in 0..5 {
        step(h, "noodles.cook", "Noodles", &format!("edit noodles {i}"), &mut t);
    }
    git(h, &["mv", "noodles.cook", "spaghetti.cook"]);
    t += 10;
    commit(h, "rename to spaghetti", t);
    for i in 0..3 {
        step(h, "spaghetti.cook", "Spaghetti", &format!("edit spaghetti {i}"), &mut t);
        write(h, &format!("o{i}.txt"), "o\n");
        t += 10;
        commit(h, &format!("unrelated {i}"), t);
    }
    git(h, &["push", "-q", "origin", "HEAD:main"]);
    fx.svc.sync_inner(false, "test").await.unwrap();
}

/// A long history: `edits` commits on the file (renamed after `rename_at` of them) among
/// `others` unrelated commits, made with `git fast-import` (one process).
async fn long_history(fx: &Fx, edits: usize, others_per_edit: usize, rename_at: usize) {
    let h = &fx.helper;
    git(h, &["pull", "-q", "--rebase", "origin", "main"]);
    let parent = git(h, &["rev-parse", "HEAD"]).trim().to_string();
    let mut s = String::new();
    let mut mark = 0;
    let mut t = 1_700_000_000u64;
    let mut path = "long.cook".to_string();
    for e in 0..edits {
        let mut emit = |s: &mut String, msg: &str, change: &str| {
            mark += 1;
            t += 10;
            s.push_str(&format!("commit refs/heads/main\nmark :{mark}\ncommitter external <external@example.invalid> {t} +0000\n"));
            let message = format!("{msg}\n\n{}", "A body line that makes the log output longer than a pipe buffer. ".repeat(4));
            s.push_str(&format!("data {}\n{message}\n", message.len()));
            if mark == 1 {
                s.push_str(&format!("from {parent}\n"));
            }
            s.push_str(change);
        };
        if e == rename_at {
            let to = "long-renamed.cook".to_string();
            emit(&mut s, "rename long", &format!("R {path} {to}\n"));
            path = to;
        }
        let text = body("Long", e);
        emit(&mut s, &format!("edit long {e}"), &format!("M 100644 inline {path}\ndata {}\n{text}\n", text.len()));
        for o in 0..others_per_edit {
            let f = format!("other/{e}-{o}.txt");
            emit(&mut s, &format!("other {e}-{o}"), &format!("M 100644 inline {f}\ndata 2\no\n\n"));
        }
    }
    s.push_str("done\n");
    let mut child = std::process::Command::new("git")
        .arg("-C")
        .arg(h)
        .args(["fast-import", "--quiet", "--done"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    git(h, &["reset", "-q", "--hard", "main"]);
    git(h, &["push", "-q", "origin", "HEAD:main"]);
    fx.svc.sync_inner(false, "test").await.unwrap();
}

fn same<T: serde::Serialize>(what: &str, new: Result<T, AppError>, old: Result<T, AppError>) {
    match (new, old) {
        (Ok(a), Ok(b)) => assert_eq!(serde_json::to_value(&a).unwrap(), serde_json::to_value(&b).unwrap(), "{what}"),
        (Err(a), Err(b)) => assert_eq!((a.code(), a.to_string()), (b.code(), b.to_string()), "{what}"),
        (a, b) => panic!("{what}: new {:?} / old {:?}", a.map(|v| serde_json::to_value(&v).unwrap()), b.map(|v| serde_json::to_value(&v).unwrap())),
    }
}

/// Every commit of the clone (all refs), every abbreviation length that matters, and names that
/// are not commits of the history.
fn commit_names(fx: &Fx) -> Vec<String> {
    let all = git(&fx.clone, &["rev-list", "--all"]);
    let mut v: Vec<String> = vec![];
    for c in all.lines() {
        v.push(c.to_string());
        v.push(c[..8].to_string());
    }
    v.extend(["HEAD", "main", "zzzz", "--all", "0000000000", "abc", ""].map(String::from));
    v
}

/// Compare old and new for every page size and cursor, every version and every diff.
async fn compare_everything(fx: &Fx, reference: &str, limits: &[usize]) {
    let names = commit_names(fx);
    for &limit in limits {
        same(
            &format!("first page, limit {limit}"),
            fx.svc.recipe_history(reference, HistoryQuery { limit: Some(limit), before: None }).await,
            fx.svc.recipe_history_full_log(reference, HistoryQuery { limit: Some(limit), before: None }).await,
        );
        for b in &names {
            let q = || HistoryQuery { limit: Some(limit), before: Some(b.clone()) };
            same(&format!("limit {limit} before {b:?}"), fx.svc.recipe_history(reference, q()).await, fx.svc.recipe_history_full_log(reference, q()).await);
        }
    }
    for c in &names {
        same(&format!("version {c:?}"), fx.svc.recipe_version(reference, c).await, fx.svc.recipe_version_full_log(reference, c).await);
        same(&format!("diff {c:?}"), fx.svc.recipe_version_diff(reference, c).await, fx.svc.recipe_version_diff_full_log(reference, c).await);
    }
}

/// Walk all pages with `before` cursors: no omission, no duplicate, the same list as one page.
async fn walk_pages(fx: &Fx, reference: &str, limit: usize) -> Vec<String> {
    let all: Vec<String> = fx.svc.recipe_history(reference, HistoryQuery { limit: Some(200), before: None }).await.unwrap().versions.into_iter().map(|e| e.commit).collect();
    let mut seen = vec![];
    let mut before = None;
    loop {
        let p = fx.svc.recipe_history(reference, HistoryQuery { limit: Some(limit), before: before.clone() }).await.unwrap();
        assert!(p.versions.len() <= limit);
        seen.extend(p.versions.iter().map(|e| e.commit.clone()));
        if !p.has_more {
            break;
        }
        before = Some(p.versions.last().unwrap().commit.clone());
    }
    assert_eq!(seen, all, "pages of {limit}");
    assert_eq!(seen.iter().collect::<HashSet<_>>().len(), seen.len(), "no duplicates");
    all
}

#[tokio::test]
async fn answers_match_the_full_log_on_a_varied_history() {
    let (_g, fx) = fixture!(&[("pasta.cook", body("Pasta", 1).as_str())]);
    varied_history(&fx).await;
    let h = fx.svc.recipe_history("spaghetti", HistoryQuery { limit: Some(200), before: None }).await.unwrap();
    let paths: Vec<&str> = h.versions.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"spaghetti.cook") && paths.contains(&"noodles.cook"), "renames are followed: {paths:?}");
    let subjects: Vec<&str> = h.versions.iter().map(|e| e.subject.as_str()).collect();
    assert!(!subjects.contains(&"other only") && !subjects.contains(&"delete noodles"), "{subjects:?}");
    for s in ["seed", "edit pasta 0", "rename to noodles", "side edit", "main edit", "edit noodles 0", "rename to spaghetti", "edit spaghetti 2"] {
        assert!(subjects.contains(&s), "{s} in {subjects:?}");
    }
    // why the log is not cut with `--max-count`: git counts the deletion as one of the
    // commits it shows, the history leaves it out, so a page ending next to it would come
    // back one version short and with the wrong `has_more`
    let raw = git(&fx.clone, &["log", "--follow", "--format=%s", "HEAD", "--", "spaghetti.cook"]);
    assert!(raw.lines().any(|l| l == "delete noodles"), "{raw}");
    let all = walk_pages(&fx, "spaghetti", 1).await;
    for limit in [2, 3, 4, 7] {
        assert_eq!(walk_pages(&fx, "spaghetti", limit).await, all);
    }
    compare_everything(&fx, "spaghetti", &[1, 2, 3, 4, 5, 7, 50]).await;
    // a recipe whose file has one commit (the root) and one outside it
    compare_everything(&fx, "other", &[1, 2]).await;
}

#[tokio::test]
async fn answers_match_the_full_log_on_a_long_history_with_a_rename_on_a_later_page() {
    let (_g, fx) = fixture!(&[("seed.cook", ">> title: Seed\n\nStir.\n")]);
    long_history(&fx, 120, 2, 40).await;
    let all = walk_pages(&fx, "long-renamed", 50).await;
    assert_eq!(all.len(), 121, "120 edits and the rename");
    let h = fx.svc.recipe_history("long-renamed", HistoryQuery { limit: Some(50), before: Some(all[49].clone()) }).await.unwrap();
    assert!(h.versions.iter().any(|e| e.path == "long.cook"), "the second page crosses the rename");
    let names: Vec<String> = all.iter().step_by(7).cloned().chain([all[79].clone(), all[80].clone(), all[81].clone()]).collect();
    for limit in [1, 50, 79, 80, 81, 200] {
        same(
            &format!("first page {limit}"),
            fx.svc.recipe_history("long-renamed", HistoryQuery { limit: Some(limit), before: None }).await,
            fx.svc.recipe_history_full_log("long-renamed", HistoryQuery { limit: Some(limit), before: None }).await,
        );
        for b in &names {
            let q = || HistoryQuery { limit: Some(limit), before: Some(b.clone()) };
            same(&format!("{limit} before {b}"), fx.svc.recipe_history("long-renamed", q()).await, fx.svc.recipe_history_full_log("long-renamed", q()).await);
        }
    }
    for c in &names {
        same(&format!("version {c}"), fx.svc.recipe_version("long-renamed", c).await, fx.svc.recipe_version_full_log("long-renamed", c).await);
        same(&format!("diff {c}"), fx.svc.recipe_version_diff("long-renamed", c).await, fx.svc.recipe_version_diff_full_log("long-renamed", c).await);
    }
    // an unrelated commit: the same 404
    let other = git(&fx.clone, &["log", "-1", "--format=%H", "--grep=other 3-1"]).trim().to_string();
    same("unrelated", fx.svc.recipe_version("long-renamed", &other).await, fx.svc.recipe_version_full_log("long-renamed", &other).await);
    same(
        "unrelated cursor",
        fx.svc.recipe_history("long-renamed", HistoryQuery { limit: None, before: Some(other.clone()) }).await,
        fx.svc.recipe_history_full_log("long-renamed", HistoryQuery { limit: None, before: Some(other) }).await,
    );

    // a read stopped early (the log here is far larger than a pipe buffer) leaves no git
    // process behind, neither running nor a zombie
    for _ in 0..3 {
        fx.svc.recipe_history("long-renamed", HistoryQuery { limit: Some(1), before: None }).await.unwrap();
        fx.svc.recipe_version("long-renamed", &all[2]).await.unwrap();
    }
    assert_eq!(git_children(), Vec::<String>::new(), "no git child process is left");
}

/// Git processes whose parent is this test process (`pid state` for each), ignoring the
/// blob pool's own idle `git cat-file --batch` workers (`S` state) which stay alive for reuse.
fn git_children() -> Vec<String> {
    let me = std::process::id().to_string();
    let mut v = vec![];
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else { continue };
        let comm = &stat[open + 1..close];
        let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        if comm == "git" && rest.get(1) == Some(&me.as_str()) {
            let state = rest[0];
            if state != "Z" {
                let cmdline = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
                let args: Vec<&[u8]> = cmdline.split(|&b| b == 0).collect();
                if args.windows(2).any(|w| w == [b"cat-file".as_slice(), b"--batch".as_slice()]) {
                    continue;
                }
            }
            v.push(format!("{} {}", e.file_name().to_string_lossy(), state));
        }
    }
    v
}

#[tokio::test]
async fn history_reads_do_not_wait_for_the_repository_lock() {
    let (_g, fx) = fixture!(&[("pasta.cook", body("Pasta", 1).as_str())]);
    varied_history(&fx).await;
    let first = fx.svc.recipe_history("spaghetti", HistoryQuery::default()).await.unwrap();
    let c = first.versions[3].commit.clone();
    let held = fx.svc.git.lock().await.unwrap();
    let t = Duration::from_secs(20);
    let h = tokio::time::timeout(t, fx.svc.recipe_history("spaghetti", HistoryQuery::default())).await.expect("the history does not wait for the lock").unwrap();
    assert_eq!(h.versions.len(), first.versions.len());
    let page2 = HistoryQuery { limit: Some(2), before: Some(c.clone()) };
    tokio::time::timeout(t, fx.svc.recipe_history("spaghetti", page2)).await.expect("a later page does not wait").unwrap();
    tokio::time::timeout(t, fx.svc.recipe_version("spaghetti", &c)).await.expect("a version does not wait").unwrap();
    tokio::time::timeout(t, fx.svc.recipe_version_diff("spaghetti", &c)).await.expect("a diff does not wait").unwrap();
    drop(held);

    // without an indexed commit that resolves, the tip is HEAD, read under the lock as before
    let mut conn = simmer::db::acquire(&fx.svc.pool).await.unwrap();
    simmer::db::set_state(&mut conn, "indexed_head", "0123456789abcdef0123456789abcdef01234567").await.unwrap();
    drop(conn);
    let held = fx.svc.git.lock().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(300), fx.svc.recipe_history("spaghetti", HistoryQuery::default())).await.is_err(),
        "HEAD is only read under the lock"
    );
    drop(held);
    same(
        "HEAD as the tip",
        fx.svc.recipe_history("spaghetti", HistoryQuery { limit: Some(3), before: Some(c.clone()) }).await,
        fx.svc.recipe_history_full_log("spaghetti", HistoryQuery { limit: Some(3), before: Some(c.clone()) }).await,
    );
    same("HEAD as the tip, version", fx.svc.recipe_version("spaghetti", &c).await, fx.svc.recipe_version_full_log("spaghetti", &c).await);
}

#[tokio::test]
async fn git_processes_of_a_history_read() {
    let (_g, fx) = fixture!(&[("seed.cook", ">> title: Seed\n\nStir.\n")]);
    long_history(&fx, 60, 1, 30).await;
    let all: Vec<String> = fx.svc.recipe_history("long-renamed", HistoryQuery { limit: Some(200), before: None }).await.unwrap().versions.into_iter().map(|e| e.commit).collect();
    let counted = |before: usize| spawn_counter::log(&fx.clone)[before..].to_vec();

    let n = spawn_counter::count(&fx.clone);
    fx.svc.recipe_history("long-renamed", HistoryQuery::default()).await.unwrap();
    assert_eq!(counted(n), ["rev-parse", "log"], "first page: the tip and one log");
    let n = spawn_counter::count(&fx.clone);
    fx.svc.recipe_history_full_log("long-renamed", HistoryQuery::default()).await.unwrap();
    assert_eq!(counted(n), ["rev-parse", "log"], "the same processes as before");

    let page2 = || HistoryQuery { limit: Some(10), before: Some(all[20].clone()) };
    let n = spawn_counter::count(&fx.clone);
    fx.svc.recipe_history("long-renamed", page2()).await.unwrap();
    assert_eq!(counted(n), ["rev-parse", "rev-parse", "merge-base", "log"], "a later page: tip, cursor, ancestry, one log");
    let n = spawn_counter::count(&fx.clone);
    fx.svc.recipe_history_full_log("long-renamed", page2()).await.unwrap();
    assert_eq!(counted(n), ["rev-parse", "log", "rev-parse", "merge-base"]);

    let n = spawn_counter::count(&fx.clone);
    fx.svc.recipe_version("long-renamed", &all[40]).await.unwrap();
    // the version's blob (named by the log) is read through the shared `cat-file --batch`
    // workers, which this counter does not see
    assert_eq!(counted(n), ["rev-parse", "rev-parse", "merge-base", "log"], "one version");
    let n = spawn_counter::count(&fx.clone);
    fx.svc.recipe_version_diff("long-renamed", &all[40]).await.unwrap();
    assert_eq!(counted(n), ["rev-parse", "rev-parse", "merge-base", "log", "rev-parse", "diff"], "one diff");
}
