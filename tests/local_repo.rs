//! A local bare repository as the recipe store (`REPO_URL=file:///path/recipes.git`): the
//! server creates it, with a first commit, when nothing is there yet, and never touches
//! anything that already exists. The tests that only need git run without a database; the
//! ones that index need `TEST_DATABASE_URL` and skip without it.

mod common;

use std::path::{Path, PathBuf};

use common::{cook, git, git_ok, Fx, DB_LOCK};
use simmer::config::Config;
use simmer::git::{GitRepo, LocalRemote};
use simmer::models::{Caller, ListQuery};
use simmer::service::AppService;
use tempfile::TempDir;

const SOUP: &str = "---\ntitle: Soup\n---\n\nBoil @water{1%l} for ~{10%minutes}.\n";

/// A configuration whose `REPO_URL` is `file://<tmp>/<bare>` and whose clone is `<tmp>/app-clone`.
fn local_cfg(tmp: &TempDir, bare: &str) -> (Config, PathBuf) {
    let path = tmp.path().join(bare);
    let mut cfg = Config::for_tests("postgres://unused");
    cfg.repo_url = format!("file://{}", path.display());
    cfg.repo_dir = tmp.path().join("app-clone");
    (cfg, path)
}

/// What every command that opens the clone does first: clone if needed, under the lock.
async fn ensure_clone(cfg: &Config) -> Result<(), String> {
    let repo = GitRepo::new(cfg.clone());
    let locked = repo.lock().await.map_err(|e| e.to_string())?;
    locked.ensure_clone().await.map_err(|e| e.to_string())
}

fn bare_git(bare: &Path, args: &[&str]) -> String {
    let dir = bare.to_str().unwrap();
    let mut all = vec!["--git-dir", dir];
    all.extend_from_slice(args);
    git(bare.parent().unwrap(), &all).trim().to_string()
}

/// Every file below `dir` with its content, sorted: "nothing was changed" as one comparison.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                out.push((e.path(), std::fs::read(e.path()).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// A bare repository at `bare` with one commit (`files`) on `branch`, made the way a user would.
fn seeded_bare(tmp: &TempDir, bare: &Path, branch: &str, files: &[(&str, &str)]) {
    let root = tmp.path();
    let seed = root.join("seed");
    git(root, &["init", "-q", "--bare", "-b", branch, bare.to_str().unwrap()]);
    git(root, &["init", "-q", "-b", branch, seed.to_str().unwrap()]);
    for (p, c) in files {
        std::fs::write(seed.join(p), c).unwrap();
    }
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "seed"]);
    git(&seed, &["push", "-q", bare.to_str().unwrap(), branch]);
}

#[tokio::test]
async fn a_missing_path_becomes_a_bare_repository_with_one_empty_commit() {
    let tmp = tempfile::tempdir().unwrap();
    // parent directories do not exist either, and the branch is not git's default
    let (mut cfg, bare) = local_cfg(&tmp, "data/store/recipes.git");
    cfg.repo_branch = "trunk".into();
    cfg.author_name = "Kitchen".into();
    cfg.author_email = "kitchen@example.invalid".into();

    ensure_clone(&cfg).await.unwrap();

    assert_eq!(bare_git(&bare, &["rev-parse", "--is-bare-repository"]), "true");
    assert_eq!(bare_git(&bare, &["symbolic-ref", "HEAD"]), "refs/heads/trunk");
    assert_eq!(bare_git(&bare, &["for-each-ref", "--format=%(refname)"]), "refs/heads/trunk");
    assert_eq!(bare_git(&bare, &["rev-list", "--count", "trunk"]), "1");
    assert_eq!(bare_git(&bare, &["ls-tree", "-r", "trunk"]), "", "the first commit holds no file");
    assert_eq!(bare_git(&bare, &["log", "-1", "--format=%an <%ae> / %cn <%ce>", "trunk"]), "Kitchen <kitchen@example.invalid> / Kitchen <kitchen@example.invalid>");

    // the normal clone followed
    let head = bare_git(&bare, &["rev-parse", "trunk"]);
    assert_eq!(git(&cfg.repo_dir, &["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(git(&cfg.repo_dir, &["symbolic-ref", "--short", "HEAD"]).trim(), "trunk");

    // a second start changes nothing
    ensure_clone(&cfg).await.unwrap();
    assert_eq!(bare_git(&bare, &["rev-parse", "trunk"]), head);
    assert_eq!(bare_git(&bare, &["rev-list", "--count", "--all"]), "1");
}

#[tokio::test]
async fn an_empty_directory_at_the_path_is_used() {
    // e.g. the mount point of a new volume
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    std::fs::create_dir(&bare).unwrap();
    ensure_clone(&cfg).await.unwrap();
    assert_eq!(bare_git(&bare, &["rev-list", "--count", "main"]), "1");
}

#[tokio::test]
async fn an_empty_bare_repository_gets_the_first_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    // made by the user, with another initial branch than REPO_BRANCH
    git(tmp.path(), &["init", "-q", "--bare", "-b", "master", bare.to_str().unwrap()]);
    std::fs::write(bare.join("description"), "my recipes\n").unwrap();

    {
        let repo = GitRepo::new(cfg.clone());
        let locked = repo.lock().await.unwrap();
        assert_eq!(locked.bootstrap_local_remote().await.unwrap(), LocalRemote::FirstCommit);
        assert_eq!(locked.bootstrap_local_remote().await.unwrap(), LocalRemote::Unchanged);
    }
    ensure_clone(&cfg).await.unwrap();

    assert_eq!(bare_git(&bare, &["rev-list", "--count", "--all"]), "1");
    assert_eq!(bare_git(&bare, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main");
    assert_eq!(bare_git(&bare, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(bare_git(&bare, &["log", "-1", "--format=%an <%ae>", "main"]), format!("{} <{}>", cfg.author_name, cfg.author_email));
    assert_eq!(std::fs::read_to_string(bare.join("description")).unwrap(), "my recipes\n");
    assert_eq!(git(&cfg.repo_dir, &["rev-parse", "HEAD"]).trim(), bare_git(&bare, &["rev-parse", "main"]));
}

#[tokio::test]
async fn a_repository_that_has_the_branch_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    seeded_bare(&tmp, &bare, "main", &[("soup.cook", SOUP), ("README.md", "mine\n")]);
    let head = bare_git(&bare, &["rev-parse", "main"]);
    let refs = bare_git(&bare, &["for-each-ref"]);
    let head_file = std::fs::read(bare.join("HEAD")).unwrap();

    {
        let repo = GitRepo::new(cfg.clone());
        let locked = repo.lock().await.unwrap();
        assert_eq!(locked.bootstrap_local_remote().await.unwrap(), LocalRemote::Unchanged);
    }
    ensure_clone(&cfg).await.unwrap();

    assert_eq!(bare_git(&bare, &["rev-parse", "main"]), head, "same head commit before and after");
    assert_eq!(bare_git(&bare, &["for-each-ref"]), refs);
    assert_eq!(bare_git(&bare, &["rev-list", "--count", "--all"]), "1");
    assert_eq!(std::fs::read(bare.join("HEAD")).unwrap(), head_file);
    assert_eq!(git(&cfg.repo_dir, &["rev-parse", "HEAD"]).trim(), head);
    assert!(cfg.repo_dir.join("soup.cook").is_file());
}

#[tokio::test]
async fn a_repository_with_commits_on_another_branch_only_is_left_alone_and_fails_as_before() {
    // REPO_BRANCH is probably a typo here; an empty `main` beside the user's branch would hide it
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    seeded_bare(&tmp, &bare, "master", &[("soup.cook", SOUP)]);
    let refs = bare_git(&bare, &["for-each-ref"]);

    let err = ensure_clone(&cfg).await.unwrap_err();
    assert!(err.contains("clone failed"), "{err}");
    assert_eq!(bare_git(&bare, &["for-each-ref"]), refs);
    assert!(!cfg.repo_dir.exists());
}

#[tokio::test]
async fn a_directory_that_is_not_a_repository_is_refused_and_left_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    std::fs::create_dir_all(bare.join("sub")).unwrap();
    std::fs::write(bare.join("notes.txt"), "keep me\n").unwrap();
    std::fs::write(bare.join("sub/HEAD"), "not a git file\n").unwrap();
    let before = snapshot(&bare);

    let err = ensure_clone(&cfg).await.unwrap_err();
    assert!(err.contains(bare.to_str().unwrap()), "names the path: {err}");
    assert!(err.contains("not a git repository"), "{err}");
    assert_eq!(snapshot(&bare), before);
    assert!(bare.join("sub").is_dir());
    assert!(!cfg.repo_dir.exists(), "no clone was made");

    // and it keeps refusing
    assert!(ensure_clone(&cfg).await.is_err());
    assert_eq!(snapshot(&bare), before);
}

#[tokio::test]
async fn a_file_at_the_path_is_refused_and_left_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    std::fs::write(&bare, "this is a file\n").unwrap();

    let err = ensure_clone(&cfg).await.unwrap_err();
    assert!(err.contains(bare.to_str().unwrap()), "names the path: {err}");
    assert!(err.contains("is a file"), "{err}");
    assert_eq!(std::fs::read_to_string(&bare).unwrap(), "this is a file\n");
    assert!(!cfg.repo_dir.exists());

    // a symbolic link to nothing is not "nothing there" either
    let (mut cfg2, _) = local_cfg(&tmp, "dangling.git");
    cfg2.repo_dir = tmp.path().join("clone2");
    let link = tmp.path().join("dangling.git");
    std::os::unix::fs::symlink(tmp.path().join("nowhere"), &link).unwrap();
    let err = ensure_clone(&cfg2).await.unwrap_err();
    assert!(err.contains("symbolic link"), "{err}");
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert!(!tmp.path().join("nowhere").exists());
}

#[tokio::test]
async fn a_repository_that_disappears_later_is_not_created_again() {
    // an unmounted volume must not turn into a new, empty collection behind an existing clone
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    ensure_clone(&cfg).await.unwrap();
    std::fs::rename(&bare, tmp.path().join("moved.git")).unwrap();

    let repo = GitRepo::new(cfg.clone());
    let locked = repo.lock().await.unwrap();
    assert_eq!(locked.bootstrap_local_remote().await.unwrap(), LocalRemote::NotApplicable);
    locked.ensure_clone().await.unwrap();
    assert!(!bare.exists());
    assert!(locked.fetch().await.is_err(), "the missing repository is reported, as any unreachable remote");
}

#[tokio::test]
async fn other_kinds_of_url_with_nothing_behind_them_fail_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("none.git");
    // a plain path, a file:// URL naming another host, and scp-like syntax: none is bootstrapped
    for url in [missing.display().to_string(), format!("file://example.invalid{}", missing.display()), format!("./{}", "none.git")] {
        let mut cfg = Config::for_tests("postgres://unused");
        cfg.repo_url = url.clone();
        cfg.repo_dir = tmp.path().join("app-clone");
        {
            let repo = GitRepo::new(cfg.clone());
            let locked = repo.lock().await.unwrap();
            assert_eq!(locked.bootstrap_local_remote().await.unwrap(), LocalRemote::NotApplicable, "{url}");
        }
        let err = ensure_clone(&cfg).await.unwrap_err();
        assert!(err.contains("clone failed"), "{url}: {err}");
        assert!(!missing.exists(), "{url}");
        assert!(!cfg.repo_dir.join(".git").exists(), "{url}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_start_ups_create_exactly_one_first_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, bare) = local_cfg(&tmp, "recipes.git");
    // Separate GitRepo values share nothing in memory, like separate processes (the service
    // and a CLI command): only the lock file beside the clone orders them.
    let mut tasks = vec![];
    for _ in 0..6 {
        let cfg = cfg.clone();
        tasks.push(tokio::spawn(async move {
            let repo = GitRepo::new(cfg);
            let locked = repo.lock().await.unwrap();
            locked.bootstrap_local_remote().await
        }));
    }
    let mut outcomes = vec![];
    for t in tasks {
        outcomes.push(t.await.unwrap().expect("every start-up succeeds"));
    }
    assert_eq!(outcomes.iter().filter(|o| **o == LocalRemote::Created).count(), 1, "{outcomes:?}");
    assert_eq!(outcomes.iter().filter(|o| **o == LocalRemote::Unchanged).count(), 5, "{outcomes:?}");
    assert_eq!(bare_git(&bare, &["rev-list", "--count", "--all"]), "1");
    assert_eq!(bare_git(&bare, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main");

    // and the same through the whole start-up step
    let head = bare_git(&bare, &["rev-parse", "main"]);
    let (a, b) = tokio::join!(ensure_clone(&cfg), ensure_clone(&cfg));
    a.unwrap();
    b.unwrap();
    assert_eq!(bare_git(&bare, &["rev-parse", "main"]), head);
    assert_eq!(git(&cfg.repo_dir, &["rev-parse", "HEAD"]).trim(), head);
}

/// A service on the test database with a local repository that does not exist yet.
async fn local_service(tmp: &TempDir) -> Option<(Config, PathBuf, AppService)> {
    let url = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty())?;
    let (mut cfg, bare) = local_cfg(tmp, "data/recipes.git");
    cfg.database_url = url;
    // the SSH settings always have a value in production; with a local repository the files
    // they name need not exist
    cfg.git_ssh_key = Some(tmp.path().join("no-such-key"));
    cfg.git_known_hosts = Some(tmp.path().join("no-such-known-hosts"));
    let svc = AppService::connect(cfg.clone()).await.expect("connect + migrate test database");
    Fx::wipe(&svc).await;
    simmer::identity::clear_winner_cache();
    Some((cfg, bare, svc))
}

#[tokio::test]
async fn first_start_indexes_nothing_and_reports_a_healthy_repository() {
    let _guard = DB_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let Some((_cfg, bare, svc)) = local_service(&tmp).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };

    let report = svc.init_repo().await.expect("first start");
    assert_eq!(report.new_head, bare_git(&bare, &["rev-parse", "main"]));
    assert_eq!((report.added, report.updated, report.deleted), (0, 0, 0));
    assert!(!svc.remote_unreachable());

    assert_eq!(svc.list_recipes(ListQuery::default()).await.unwrap().total, 0);
    let status = svc.sync_status().await.unwrap();
    assert_eq!(status["recipes"], 0, "{status}");
    assert_eq!(status["diagnostics"].as_array().map(Vec::len), Some(0), "{status}");
    assert_eq!(status["identity_diagnostics"].as_array().map(Vec::len), Some(0), "{status}");
    assert_eq!(status["remote_reachable"], true, "{status}");
    assert_eq!(status["in_sync"], true, "{status}");

    let (ready, body) = svc.readiness().await;
    assert!(ready, "{body}");
    assert_eq!(body["status"], "ready", "{body}");
    assert_eq!(body["degraded"], false, "{body}");

    // the poll and `sync` (also --full) work and find nothing to do
    for full in [false, true] {
        let r = svc.sync_inner(full, "poll").await.unwrap();
        assert_eq!((r.added, r.updated, r.deleted), (0, 0, 0));
        assert!(!svc.remote_unreachable());
    }
}

#[tokio::test]
async fn a_recipe_written_after_the_first_start_survives_restarts() {
    let _guard = DB_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let Some((cfg, bare, svc)) = local_service(&tmp).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    svc.init_repo().await.expect("first start");
    let first = bare_git(&bare, &["rev-parse", "main"]);

    let writer = svc.as_caller(Caller::bearer());
    let made = writer.create_recipe(cook(SOUP)).await.expect("create");
    let path = made.path.clone().expect("a path");
    assert_eq!(writer.get_recipe("soup").await.unwrap().summary.title, "Soup");
    assert_eq!(bare_git(&bare, &["rev-list", "--count", "main"]), "2");
    assert_eq!(bare_git(&bare, &["rev-parse", "main~1"]), first, "the recipe sits on top of the first commit");
    let stored = git_ok(&bare, &["--git-dir", bare.to_str().unwrap(), "show", &format!("main:{path}")]).expect("the file is in the repository");
    assert!(stored.contains("Boil @water{1%l}"), "{stored}");
    assert_eq!(bare_git(&bare, &["ls-tree", "-r", "--name-only", "main"]), path);

    // a commit made in the repository by someone else is picked up by the poll
    let other = tmp.path().join("other");
    git(tmp.path(), &["clone", "-q", bare.to_str().unwrap(), other.to_str().unwrap()]);
    std::fs::write(other.join("bread.cook"), "---\ntitle: Bread\n---\n\nKnead @flour{500%g}.\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "bread"]);
    git(&other, &["push", "-q", "origin", "HEAD:main"]);
    let r = svc.sync_inner(false, "poll").await.unwrap();
    assert_eq!(r.added, 1);
    assert!(!svc.remote_unreachable());
    let head = bare_git(&bare, &["rev-parse", "main"]);

    // restart on the same directories
    drop(writer);
    drop(svc);
    let svc = AppService::connect(cfg.clone()).await.unwrap();
    let report = svc.init_repo().await.expect("second start");
    assert_eq!(report.new_head, head);
    assert_eq!(bare_git(&bare, &["rev-parse", "main"]), head, "a restart commits nothing");
    assert_eq!(svc.get_recipe("soup").await.unwrap().summary.title, "Soup");
    assert_eq!(svc.list_recipes(ListQuery::default()).await.unwrap().total, 2);
    assert!(!svc.remote_unreachable());

    // restart after the clone and the index were lost (only the repository directory was kept)
    drop(svc);
    std::fs::remove_dir_all(&cfg.repo_dir).unwrap();
    let svc = AppService::connect(cfg.clone()).await.unwrap();
    Fx::wipe(&svc).await;
    simmer::identity::clear_winner_cache();
    let report = svc.init_repo().await.expect("start from the repository alone");
    assert_eq!(report.new_head, head);
    assert_eq!(bare_git(&bare, &["rev-list", "--count", "--all"]), "3");
    assert_eq!(svc.get_recipe("soup").await.unwrap().summary.title, "Soup");
    assert_eq!(svc.list_recipes(ListQuery::default()).await.unwrap().total, 2);
}

#[tokio::test]
async fn start_up_fails_before_anything_else_when_the_path_is_not_a_repository() {
    let _guard = DB_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let Some((_cfg, bare, svc)) = local_service(&tmp).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::write(bare.join("notes.txt"), "keep me\n").unwrap();

    // what `main` runs first, and exits on
    let err = svc.prepare_local_repo().await.unwrap_err().to_string();
    assert!(err.contains("not a git repository"), "{err}");
    assert!(svc.init_repo().await.is_err());
    assert_eq!(snapshot(&bare), vec![(bare.join("notes.txt"), b"keep me\n".to_vec())]);
}
