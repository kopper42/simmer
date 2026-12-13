//! Performance benchmark of the service, the database queries and the image route.
//!
//! It builds a synthetic recipe collection in a temporary directory (a bare "remote" repository
//! with N Cooklang recipes and P pictures), points a real `AppService` at it on a database of its
//! own, and times the operations the performance plan is about: clone and index, full reindex,
//! no-op poll, list/search/facets, detail, live preview, history, a single save, and image
//! requests through the full router with the auth gate. dev/BENCHMARKS.md says how to run it,
//! what each row measures and how far the numbers can be trusted.
//!
//! ```text
//! DEV_DB=perf_bench dev/cargo.sh run -q --release --example perf_bench -- [options]
//! DEV_BACKEND=sqlite DEV_DB=perf_bench dev/cargo.sh run -q --release --example perf_bench -- [options]
//! dev/cargo.sh run -q --release --example perf_bench -- compare <old.json> <new.json>
//!
//! --recipes N        number of recipes            (env PERF_RECIPES,  default 500)
//! --pictures N       number of pictures           (env PERF_PICTURES, default 100)
//! --analyze          PostgreSQL: run ANALYZE after the full reindex, before the read
//!                    measurements (fresh statistics; the default)
//! --no-analyze       PostgreSQL: do not (statistics never gathered)   (env PERF_ANALYZE=0|1)
//! --json FILE        write one JSON object with the settings and results (env PERF_JSON)
//! --label TEXT       free text stored in the JSON, e.g. "before 1.1"  (env PERF_LABEL)
//! --no-git-count     skip the extra untimed calls that count git subprocesses
//! --no-plans         skip the EXPLAIN output at the end
//! --write-fixture DIR  only write the collection as a bare repository to DIR and exit
//! ```
//!
//! The two positional numbers of the original harness (`-- 2500 100`) still work.
//!
//! Databases: on PostgreSQL the harness creates `<DEV_DB>_bench_<random>` next to the database
//! that `TEST_DATABASE_URL` names (so it starts with no rows and no statistics), switches
//! autovacuum off on its tables (so no background ANALYZE runs in the middle of a measurement)
//! and drops it at the end. Leftover `<DEV_DB>_bench_*` databases from an interrupted run are
//! dropped at the start. On SQLite the database is a file in a temporary directory.
//!
//! Git subprocesses are counted without instrumenting the server: every `git` the server runs
//! is found through `PATH`, and the harness puts a directory of its own first in `PATH` whose
//! `git` is a symbolic link to the real one. For counting, the link is switched to a small shell
//! script that logs its arguments and then runs the real git; the counted call is an extra,
//! untimed call after the timed ones, so the script's cost is never in a timing.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{AccessConfig, Preset};
use simmer::auth::{self, SessionSource};
use simmer::config::Config;
use simmer::db;
use simmer::models::*;
use simmer::routes;
use simmer::service::duplicates::{normalize_url, TitleKey};
use simmer::service::{AppService, BackupImportRequest, ImportRights};
use tower::ServiceExt;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// Settings

#[derive(Clone, Debug)]
struct Settings {
    recipes: usize,
    pictures: usize,
    analyze: bool,
    json: Option<PathBuf>,
    label: Option<String>,
    git_count: bool,
    plans: bool,
    write_fixture: Option<PathBuf>,
    /// tokio worker threads (0: one per CPU, tokio's default)
    workers: usize,
    /// run only sections 1 and 12 (the background-load rows)
    only_load: bool,
}

const USAGE: &str = "usage: perf_bench [--recipes N] [--pictures N] [--analyze|--no-analyze] [--json FILE] \
[--label TEXT] [--no-git-count] [--no-plans] [--write-fixture DIR] [--workers N] [--only-load] [RECIPES [PICTURES]]\n       perf_bench compare OLD.json NEW.json";

fn env_flag(key: &str) -> Option<bool> {
    let v = std::env::var(key).ok()?;
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => die(&format!("{key} must be 0 or 1, not {v:?}")),
    }
}

fn env_num(key: &str) -> Option<usize> {
    let v = std::env::var(key).ok()?;
    Some(v.trim().parse().unwrap_or_else(|_| die(&format!("{key} must be a number, not {v:?}"))))
}

fn die(msg: &str) -> ! {
    eprintln!("perf_bench: {msg}\n{USAGE}");
    std::process::exit(2)
}

fn parse_settings(args: &[String]) -> Settings {
    let mut s = Settings {
        recipes: env_num("PERF_RECIPES").unwrap_or(500),
        pictures: env_num("PERF_PICTURES").unwrap_or(100),
        analyze: env_flag("PERF_ANALYZE").unwrap_or(true),
        json: std::env::var("PERF_JSON").ok().filter(|v| !v.is_empty()).map(PathBuf::from),
        label: std::env::var("PERF_LABEL").ok().filter(|v| !v.is_empty()),
        git_count: true,
        plans: true,
        write_fixture: None,
        workers: env_num("PERF_WORKERS").unwrap_or(0),
        only_load: false,
    };
    let mut positional = Vec::new();
    let mut it = args.iter();
    let num = |v: Option<&String>, flag: &str| -> usize {
        v.and_then(|v| v.parse().ok()).unwrap_or_else(|| die(&format!("{flag} needs a number")))
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--recipes" => s.recipes = num(it.next(), a),
            "--pictures" => s.pictures = num(it.next(), a),
            "--analyze" => s.analyze = true,
            "--no-analyze" => s.analyze = false,
            "--json" => s.json = Some(PathBuf::from(it.next().unwrap_or_else(|| die("--json needs a file")))),
            "--label" => s.label = Some(it.next().unwrap_or_else(|| die("--label needs a text")).clone()),
            "--no-git-count" => s.git_count = false,
            "--no-plans" => s.plans = false,
            "--workers" => s.workers = num(it.next(), a),
            "--only-load" => s.only_load = true,
            "--write-fixture" => s.write_fixture = Some(PathBuf::from(it.next().unwrap_or_else(|| die("--write-fixture needs a directory")))),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0)
            }
            _ if a.starts_with('-') => die(&format!("unknown option {a}")),
            _ => positional.push(a.parse::<usize>().unwrap_or_else(|_| die(&format!("not a number: {a}")))),
        }
    }
    match positional.as_slice() {
        [] => {}
        [r] => s.recipes = *r,
        [r, p] => (s.recipes, s.pictures) = (*r, *p),
        _ => die("at most two positional numbers (recipes, pictures)"),
    }
    if s.recipes == 0 {
        die("--recipes must be at least 1");
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Git subprocess counting (see the module comment)

struct GitShim {
    dir: PathBuf,
    real: PathBuf,
    script: PathBuf,
    log: PathBuf,
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

impl GitShim {
    fn install(root: &Path) -> GitShim {
        let real = find_in_path("git").unwrap_or_else(|| die("git is not in PATH"));
        let real = std::fs::canonicalize(&real).unwrap_or(real);
        let dir = root.join("bin");
        std::fs::create_dir_all(&dir).unwrap();
        let log = root.join("git-calls.log");
        let script = root.join("git-count");
        // One record per call: the arguments separated by 0x1f, ended by 0x1e, written with a
        // single printf so that concurrent calls do not interleave.
        let body = format!(
            "#!/bin/sh\nrec=''\nus=$(printf '\\037')\nfor a in \"$@\"; do rec=\"$rec$a$us\"; done\nprintf '%s\\036' \"$rec\" >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            real.display()
        );
        std::fs::write(&script, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let shim = GitShim { dir, real, script, log };
        shim.set(false);
        shim
    }

    /// Point `bin/git` at the counting script (true) or straight at the real git (false).
    fn set(&self, counting: bool) {
        let tmp = self.dir.join("git.new");
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(if counting { &self.script } else { &self.real }, &tmp).unwrap();
        std::fs::rename(&tmp, self.dir.join("git")).unwrap();
    }

    fn take(&self) -> Vec<Vec<String>> {
        let raw = std::fs::read(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        String::from_utf8_lossy(&raw)
            .split('\u{1e}')
            .filter(|r| !r.is_empty())
            .map(|r| r.split('\u{1f}').filter(|a| !a.is_empty()).map(str::to_string).collect())
            .collect()
    }
}

/// The git subcommand of one call: the first argument that is not a global option.
fn subcommand(args: &[String]) -> String {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--exec-path" => {
                it.next();
            }
            _ if a.starts_with('-') => {}
            _ => return a.clone(),
        }
    }
    "?".into()
}

#[derive(Clone, Debug)]
struct GitCount {
    total: usize,
    by_cmd: BTreeMap<String, usize>,
}

impl GitCount {
    fn of(calls: &[Vec<String>]) -> GitCount {
        let mut by_cmd = BTreeMap::new();
        for c in calls {
            *by_cmd.entry(subcommand(c)).or_insert(0) += 1;
        }
        GitCount { total: calls.len(), by_cmd }
    }
    fn json(&self) -> Value {
        json!({ "total": self.total, "by_command": self.by_cmd })
    }
    fn short(&self) -> String {
        let parts: Vec<String> = self.by_cmd.iter().map(|(k, v)| format!("{k}×{v}")).collect();
        format!("git={} [{}]", self.total, parts.join(" "))
    }
}

// ---------------------------------------------------------------------------------------------
// Statistics and the result recorder

/// Nearest-rank percentile of sorted durations: the smallest value with at least `p` of the
/// samples at or below it.
fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn fmt_ms(d: Duration) -> String {
    format!("{:.2} ms", ms(d))
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

struct Bench {
    shim: Option<GitShim>,
    results: Vec<Value>,
}

impl Bench {
    /// Print and keep one repeated measurement.
    fn record(&mut self, section: &str, name: &str, warmup: usize, mut times: Vec<Duration>, git: Option<GitCount>, queries: Option<u64>) {
        times.sort();
        let n = times.len();
        let avg = times.iter().copied().sum::<Duration>() / n as u32;
        let (p50, p95) = (percentile(&times, 0.50), percentile(&times, 0.95));
        let mut git_txt = git.as_ref().map(|g| format!("  {}", g.short())).unwrap_or_default();
        if let Some(q) = queries {
            git_txt.push_str(&format!("  db={q}"));
        }
        println!(
            "  {name:<46} avg={:>10}  p50={:>10}  p95={:>10}  n={n:<3}{git_txt}",
            fmt_ms(avg),
            fmt_ms(p50),
            fmt_ms(p95)
        );
        self.results.push(json!({
            "section": section, "name": name, "kind": "repeated", "warmup": warmup, "n": n,
            "avg_ms": round3(ms(avg)), "p50_ms": round3(ms(p50)), "p95_ms": round3(ms(p95)),
            "min_ms": round3(ms(times[0])), "max_ms": round3(ms(times[n - 1])),
            "git": git.map(|g| g.json()),
            "db_queries": queries,
        }));
    }

    /// Print and keep a single run (no warm-up, n = 1).
    fn record_once(&mut self, section: &str, name: &str, d: Duration, git: Option<GitCount>, extra: Value) {
        let git_txt = git.as_ref().map(|g| format!("  {}", g.short())).unwrap_or_default();
        println!("  {name:<46} {:>10}  (single run){git_txt}", fmt_ms(d));
        self.results.push(json!({
            "section": section, "name": name, "kind": "single", "warmup": 0, "n": 1,
            "ms": round3(ms(d)), "git": git.map(|g| g.json()), "extra": extra,
        }));
    }

    /// Run `f` once with git counting on, untimed. `None` when counting is off.
    async fn count_git<F, Fut, T>(&self, f: F) -> Option<GitCount>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let shim = self.shim.as_ref()?;
        shim.take();
        shim.set(true);
        let _ = f().await;
        shim.set(false);
        Some(GitCount::of(&shim.take()))
    }

    /// One warm-up call, `iters` timed calls, then one untimed counted call.
    async fn bench<F, Fut, T>(&mut self, section: &str, name: &str, iters: usize, mut f: F) -> T
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _ = f().await;
        let mut times = Vec::with_capacity(iters);
        let mut last = None;
        for _ in 0..iters {
            let t0 = Instant::now();
            last = Some(f().await);
            times.push(t0.elapsed());
        }
        let git = self.count_git(&mut f).await;
        let queries = count_queries(&mut f).await;
        self.record(section, name, 1, times, git, Some(queries));
        last.unwrap()
    }
}

// ---------------------------------------------------------------------------------------------
// Database statement counter

/// While `QUERY_COUNTING` is on, every statement sqlx finishes (its `sqlx::query` event) adds
/// one to `QUERIES`. Installed as the global tracing subscriber; every other callsite is
/// never enabled, and the sqlx callsite costs one atomic load per statement while counting is
/// off, so it does not change the timings.
static QUERY_COUNTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static QUERIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct QueryCounter;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for QueryCounter {
    fn register_callsite(&self, meta: &'static tracing::Metadata<'static>) -> tracing::subscriber::Interest {
        if meta.target() == "sqlx::query" { tracing::subscriber::Interest::sometimes() } else { tracing::subscriber::Interest::never() }
    }
    fn enabled(&self, meta: &tracing::Metadata<'_>, _: tracing_subscriber::layer::Context<'_, S>) -> bool {
        meta.target() == "sqlx::query" && QUERY_COUNTING.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn on_event(&self, _: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        QUERIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Run `f` once, untimed, and count the database statements it ran (nothing else runs then).
async fn count_queries<F, Fut, T>(f: F) -> u64
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    use std::sync::atomic::Ordering;
    QUERIES.store(0, Ordering::SeqCst);
    QUERY_COUNTING.store(true, Ordering::SeqCst);
    let _ = f().await;
    QUERY_COUNTING.store(false, Ordering::SeqCst);
    QUERIES.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------------------------------------
// Fixture helpers

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", "bench")
        .env("GIT_AUTHOR_EMAIL", "bench@example.invalid")
        .env("GIT_COMMITTER_NAME", "bench")
        .env("GIT_COMMITTER_EMAIL", "bench@example.invalid")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git");
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn make_jpeg(w: u32, h: u32, seed: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([
            ((x.wrapping_mul(7).wrapping_add(seed as u32 * 13)) % 256) as u8,
            ((y.wrapping_mul(11).wrapping_add(seed as u32 * 5)) % 256) as u8,
            (((x ^ y).wrapping_mul(3).wrapping_add(seed as u32 * 17)) % 256) as u8,
        ])
    });
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Jpeg).expect("jpeg");
    buf.into_inner()
}

fn gzip_len(bytes: &[u8]) -> usize {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(bytes).unwrap();
    enc.finish().unwrap().len()
}

/// `VmHWM` (peak resident set) and `VmRSS` of this process, in KiB.
fn memory_kib() -> (Option<u64>, Option<u64>) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
    };
    (field("VmHWM:"), field("VmRSS:"))
}

fn loadavg() -> String {
    std::fs::read_to_string("/proc/loadavg").map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" ")).unwrap_or_default()
}

fn checkout_commit() -> (String, bool) {
    let run = |args: &[&str]| Command::new("git").args(args).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let sha = run(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty = run(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    (sha, dirty)
}

/// The database name at the end of a PostgreSQL URL.
fn pg_db_name(url: &str) -> String {
    url.rsplit('/').next().unwrap_or_default().split('?').next().unwrap_or_default().to_string()
}

/// Drop `<base>_bench_*` databases left behind by an interrupted run of this harness.
async fn drop_leftover_bench_dbs(base_url: &str) {
    let base = pg_db_name(base_url);
    let Ok(admin) = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(base_url).await else { return };
    let pattern = format!("{}\\_bench\\_%", base.replace('_', "\\_"));
    let names: Vec<String> = sqlx::query_scalar("SELECT datname::text FROM pg_database WHERE datname LIKE $1")
        .bind(&pattern)
        .fetch_all(&admin)
        .await
        .unwrap_or_default();
    for n in names {
        println!("  dropping leftover benchmark database {n}");
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE IF EXISTS \"{n}\" WITH (FORCE)"))).execute(&admin).await;
    }
    admin.close().await;
}

// ---------------------------------------------------------------------------------------------
// Comparing two JSON results

fn compare(old: &Path, new: &Path) {
    let load = |p: &Path| -> Value {
        serde_json::from_slice(&std::fs::read(p).unwrap_or_else(|e| die(&format!("{}: {e}", p.display()))))
            .unwrap_or_else(|e| die(&format!("{}: {e}", p.display())))
    };
    let (a, b) = (load(old), load(new));
    for (tag, v) in [("old", &a), ("new", &b)] {
        let s = &v["settings"];
        println!(
            "{tag}: {} {} | {} recipes, {} pictures, analyze={} | load {} | {}",
            v["commit"]["sha"].as_str().unwrap_or("?").get(..10).unwrap_or("?"),
            s["backend"].as_str().unwrap_or("?"),
            s["recipes"],
            s["pictures"],
            s["analyze"],
            v["machine"]["loadavg_start"].as_str().unwrap_or("?"),
            v["settings"]["label"].as_str().unwrap_or("")
        );
    }
    let key = |r: &Value| format!("{}/{}", r["section"].as_str().unwrap_or(""), r["name"].as_str().unwrap_or(""));
    let main_ms = |r: &Value| r.get("avg_ms").and_then(Value::as_f64).or_else(|| r.get("ms").and_then(Value::as_f64));
    let olds: BTreeMap<String, &Value> = a["results"].as_array().into_iter().flatten().map(|r| (key(r), r)).collect();
    println!("\n{:<58} {:>11} {:>11} {:>8}  {:>9} {:>9}  {:>9}  {:>7}", "measurement", "old avg", "new avg", "change", "old p95", "new p95", "git o→n", "db o→n");
    for r in b["results"].as_array().into_iter().flatten() {
        let k = key(r);
        let Some(o) = olds.get(&k) else {
            println!("{k:<58} (new)");
            continue;
        };
        let (om, nm) = (main_ms(o), main_ms(r));
        let change = match (om, nm) {
            (Some(x), Some(y)) if x > 0.0 => format!("{:+.0}%", 100.0 * (y - x) / x),
            _ => String::new(),
        };
        let f = |v: Option<f64>| v.map(|x| format!("{x:.2}")).unwrap_or_else(|| "-".into());
        let g = |v: &Value| v["git"]["total"].as_u64().map(|x| x.to_string()).unwrap_or_else(|| "-".into());
        let q = |v: &Value| v["db_queries"].as_u64().map(|x| x.to_string()).unwrap_or_else(|| "-".into());
        println!(
            "{k:<58} {:>11} {:>11} {change:>8}  {:>9} {:>9}  {:>9}  {:>7}",
            f(om),
            f(nm),
            f(o.get("p95_ms").and_then(Value::as_f64)),
            f(r.get("p95_ms").and_then(Value::as_f64)),
            format!("{}→{}", g(o), g(r)),
            format!("{}→{}", q(o), q(r))
        );
    }
    println!(
        "\npeak RSS: {} → {} KiB",
        a["memory"]["peak_rss_kib"], b["memory"]["peak_rss_kib"]
    );
}

// ---------------------------------------------------------------------------------------------

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("compare") {
        match &args[1..] {
            [old, new] => compare(Path::new(old), Path::new(new)),
            _ => die("compare needs two JSON files"),
        }
        return;
    }
    let settings = parse_settings(&args);
    let shim_dir = tempfile::tempdir().unwrap();
    let shim = settings.git_count.then(|| GitShim::install(shim_dir.path()));
    if let Some(shim) = &shim {
        let mut path = vec![shim.dir.clone()];
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        // SAFETY: no other thread exists yet (the tokio runtime is built below).
        unsafe { std::env::set_var("PATH", std::env::join_paths(path).unwrap()) };
    }
    {
        use tracing_subscriber::layer::SubscriberExt;
        tracing::subscriber::set_global_default(tracing_subscriber::registry().with(QueryCounter)).expect("tracing subscriber");
    }
    let mut rt = tokio::runtime::Builder::new_multi_thread();
    if settings.workers > 0 {
        rt.worker_threads(settings.workers);
    }
    let rt = rt.enable_all().build().unwrap();
    rt.block_on(run(settings, shim));
    drop(shim_dir);
}

async fn run(settings: Settings, shim: Option<GitShim>) {
    let base_url = std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| die("TEST_DATABASE_URL must be set (dev/cargo.sh sets it)"));
    let backend = db::Backend::of_url(&base_url);
    let is_pg = backend == db::Backend::Postgres;
    let backend_name = if is_pg { "PostgreSQL" } else { "SQLite" };
    let (n_recipes, n_pics) = (settings.recipes, settings.pictures);
    let started = chrono::Utc::now();
    let load_start = loadavg();
    let (commit, dirty) = checkout_commit();
    let nproc = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bare = root.join("remote.git");
    let seed = root.join("seed");
    let clone = root.join("app-clone");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    git(root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    git(root, &["init", "-q", "-b", "main", seed.to_str().unwrap()]);
    std::fs::write(seed.join("README.md"), "bench recipes\n").unwrap();

    // Taxonomy definitions with tag groups
    let tax = serde_json::json!({
        "version": 2,
        "tags": ["quick", "weeknight", "vegetarian", "spicy", "comfort", "grill", "baking", "holiday", "italian", "mexican", "thai", "indian", "french", "japanese", "mediterranean", "soup"],
        "categories": ["Dinner", "Lunch", "Breakfast", "Dessert", "Appetizer", "Side", "Bread", "Sauce"],
        "tag_groups": [
            { "name": "Cuisine", "tags": ["italian", "mexican", "thai", "indian", "french", "japanese", "mediterranean"] },
            { "name": "Style", "tags": ["quick", "weeknight", "vegetarian", "spicy", "comfort", "grill", "baking", "holiday", "soup"] }
        ]
    });
    std::fs::write(seed.join("recipe-taxonomy.json"), serde_json::to_string_pretty(&tax).unwrap()).unwrap();

    let cuisines = ["italian", "mexican", "thai", "indian", "french", "japanese", "mediterranean"];
    let styles = ["quick", "weeknight", "vegetarian", "spicy", "comfort", "grill", "baking", "holiday", "soup"];
    let cats = ["Dinner", "Lunch", "Breakfast", "Dessert", "Appetizer", "Side", "Bread", "Sauce"];
    let proteins = ["chicken breast", "salmon fillet", "tofu", "beef chuck", "pork shoulder", "shrimp", "chickpeas", "lentils", "mushrooms", "eggs"];
    let aromatics = ["garlic", "shallot", "yellow onion", "ginger", "scallions", "leek", "fennel bulb", "celery"];
    let herbs = ["basil", "cilantro", "thyme", "rosemary", "parsley", "oregano", "mint", "dill"];

    // Picture files (full + thumbnail). The seed byte wraps at 256, so pictures 256 apart are
    // identical; more than 256 pictures need a second varying input.
    let mut pic_paths: Vec<(String, String)> = Vec::new();
    for i in 0..n_pics {
        let full = make_jpeg(640 + (i / 256) as u32, 480, i as u8);
        let thumb = make_jpeg(240 + (i / 256) as u32, 180, i as u8);
        let hash = simmer::images::content_hash(&full);
        let hh = &hash[..2];
        let full_rel = format!("images/{hh}/{hash}.jpg");
        let thumb_rel = format!("images/{hh}/{hash}.thumb.jpg");
        std::fs::create_dir_all(seed.join("images").join(hh)).unwrap();
        std::fs::write(seed.join(&full_rel), &full).unwrap();
        std::fs::write(seed.join(&thumb_rel), &thumb).unwrap();
        pic_paths.push((full_rel, thumb_rel));
    }

    let mut recipe_ids: Vec<Uuid> = Vec::with_capacity(n_recipes);
    let mut recipe_paths: Vec<String> = Vec::with_capacity(n_recipes);
    for i in 0..n_recipes {
        let id = Uuid::new_v4();
        recipe_ids.push(id);
        let cat = cats[i % cats.len()];
        let c1 = cuisines[i % cuisines.len()];
        let s1 = styles[i % styles.len()];
        let s2 = styles[(i * 3 + 1) % styles.len()];
        let prot = proteins[i % proteins.len()];
        let arom = aromatics[i % aromatics.len()];
        let herb = herbs[i % herbs.len()];
        let img_line = if i < pic_paths.len() { format!("image: {}\n", pic_paths[i].0) } else { String::new() };
        let rel = format!("recipes/dish-{i:04}.cook");
        recipe_paths.push(rel.clone());
        let src = format!(
            "---\n\
             id: {id}\n\
             title: Roasted {prot} with {arom} and {herb} #{i}\n\
             description: A flavorful {c1} {cat} featuring {prot}, fresh {arom}, and fragrant {herb} cooked until golden.\n\
             author: Chef Test {author_n}\n\
             source: https://example.com/recipes/dish-{i:04}?utm_source=bench\n\
             servings: 4\n\
             prep time: 15 minutes\n\
             cook time: 30 minutes\n\
             category: {cat}\n\
             tags: [{c1}, {s1}, {s2}, dish-tag-{t}]\n\
             {img_line}\
             ---\n\n\
             Preheat the #oven{{}} and line a #baking sheet{{}} with parchment.\n\n\
             Dice @{arom}{{2%cloves}} and chop @{herb}{{3%tbsp}} finely.\n\n\
             Toss @{prot}{{500%g}} with @olive oil{{2%tbsp}}, @kosher salt{{1%tsp}}, @black pepper{{0.5%tsp}}, and @paprika{{1%tsp}} in a #mixing bowl{{}}.\n\n\
             Add @butter{{2%tbsp}}, @lemon juice{{1%tbsp}}, @soy sauce{{1%tbsp}}, and @honey{{1%tbsp}} to make a glaze.\n\n\
             Sear in a #cast iron skillet{{}} over medium-high heat for ~sear{{5%minutes}} until browned.\n\n\
             Stir in @chicken broth{{200%ml}}, @heavy cream{{100%ml}}, @parmesan{{50%g}}, @chili flakes{{0.25%tsp}}, and @cumin{{0.5%tsp}}.\n\n\
             Transfer to the oven and roast for ~roast{{25%minutes}} until tender.\n\n\
             Rest briefly, garnish with @fresh {herb}{{1%tbsp}} and @lemon zest{{1%tsp}}, and serve warm.\n",
            author_n = i % 10,
            t = i % 25,
        );
        std::fs::create_dir_all(seed.join("recipes")).unwrap();
        std::fs::write(seed.join(&rel), src).unwrap();
    }
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "seed benchmark collection"]);

    // 10 historical edits to recipe 0 for the recipe_history measurement
    for rev in 1..=10 {
        let p = seed.join(&recipe_paths[0]);
        let mut s = std::fs::read_to_string(&p).unwrap();
        s.push_str(&format!("\n> Note revision {rev}: tested and adjusted seasoning.\n"));
        std::fs::write(&p, s).unwrap();
        git(&seed, &["add", &recipe_paths[0]]);
        git(&seed, &["commit", "-q", "-m", &format!("Update recipe 0 rev {rev}")]);
    }
    git(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);

    if let Some(dir) = &settings.write_fixture {
        // only the collection, as a bare repository (for a server run by hand, e.g. the
        // memory measurement of dev/BENCHMARKS.md); nothing is timed
        git(root, &["clone", "-q", "--bare", bare.to_str().unwrap(), dir.to_str().unwrap()]);
        println!("bare repository with {n_recipes} recipes and {n_pics} pictures written to {}", dir.display());
        return;
    }

    if is_pg {
        drop_leftover_bench_dbs(&base_url).await;
    }
    let tempdb = db::testing::TempDatabase::create(&base_url, "bench").await.unwrap_or_else(|| die("cannot create a benchmark database"));
    let url = tempdb.url.clone();

    let mut cfg = Config::for_tests(&url);
    cfg.data_dir = data_dir;
    cfg.repo_url = format!("file://{}", bare.display());
    cfg.repo_dir = clone;
    cfg.sync_interval_secs = 300;
    cfg.access = AccessConfig::preset(Preset::Private);

    let svc = AppService::connect(cfg.clone()).await.expect("connect");

    // Database facts for the header, and autovacuum off on the benchmark database's own tables.
    let mut db_info = json!({ "database": url.rsplit(['/', ':']).next().unwrap_or_default() });
    if let Some(pg) = svc.pool.as_pg() {
        let version: String = sqlx::query_scalar("SELECT version()").fetch_one(pg).await.unwrap();
        let mut settings_map = serde_json::Map::new();
        for name in ["jit", "jit_above_cost", "jit_inline_above_cost", "jit_optimize_above_cost", "shared_buffers", "work_mem", "random_page_cost"] {
            let v: String = sqlx::query_scalar("SELECT current_setting($1)").bind(name).fetch_one(pg).await.unwrap();
            settings_map.insert(name.into(), Value::String(v));
        }
        let tables: Vec<String> = sqlx::query_scalar("SELECT tablename::text FROM pg_tables WHERE schemaname = current_schema()").fetch_all(pg).await.unwrap();
        for t in &tables {
            sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE \"{t}\" SET (autovacuum_enabled = false)"))).execute(pg).await.unwrap();
        }
        db_info["version"] = Value::String(version);
        db_info["settings"] = Value::Object(settings_map);
        db_info["autovacuum_disabled_tables"] = json!(tables.len());
    } else if let Some(sq) = svc.pool.as_sqlite() {
        let version: String = sqlx::query_scalar("SELECT sqlite_version()").fetch_one(sq).await.unwrap();
        let journal: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(sq).await.unwrap();
        let sync: i64 = sqlx::query_scalar("PRAGMA synchronous").fetch_one(sq).await.unwrap();
        db_info["version"] = Value::String(format!("SQLite {version}"));
        db_info["settings"] = json!({ "journal_mode": journal, "synchronous": sync });
    }

    let analyze_txt = if is_pg { if settings.analyze { "yes (after [2], before the reads)" } else { "no (statistics never gathered)" } } else { "n/a (SQLite)" };
    println!("=== Simmer performance benchmark ===");
    println!("  commit        {commit}{}", if dirty { " (with uncommitted changes)" } else { "" });
    println!("  backend       {backend_name}: {}", db_info["version"].as_str().unwrap_or("?"));
    println!(
        "  database      {} (throwaway{})",
        db_info["database"].as_str().unwrap_or("?"),
        if is_pg { "; autovacuum off on its tables" } else { " file in a temporary directory" }
    );
    if let Some(s) = db_info.get("settings") {
        println!("  db settings   {s}");
    }
    println!("  corpus        {n_recipes} recipes, {n_pics} pictures");
    println!("  ANALYZE       {analyze_txt}");
    println!("  git counting  {}", if shim.is_some() { "on (one extra untimed call per row)" } else { "off" });
    println!("  machine       {nproc} CPUs, load average {load_start}");
    println!("  statistics    avg, nearest-rank p50/p95 over n timed calls after 1 warm-up (unless noted)");
    if let Some(l) = &settings.label {
        println!("  label         {l}");
    }

    let mut b = Bench { shim, results: Vec::new() };

    // Local admin account and a signed session cookie for the router measurements
    simmer::accounts::create_admin_if_missing(&svc.pool, "bench-password-123").await.unwrap();
    let epochs = svc.auth.epochs.current("admin").await.unwrap();
    let sess = auth::new_session_of("admin", epochs, true, SessionSource::Local);
    let cookie = format!("{}={}", auth::SESSION_COOKIE, auth::encode(cfg.session_secret.as_deref().unwrap(), &sess));

    // 1. Initial clone + full index. Single run; git is not counted here, because it cannot be
    //    repeated untimed and counting in the timed run would add the script's start-up to
    //    every git call. [2] counts the indexing path.
    println!("\n[1] Initial clone + full index");
    let t0 = Instant::now();
    let init_rep = svc.init_repo().await.expect("init_repo");
    let init_dur = t0.elapsed();
    b.record_once(
        "1",
        "init_repo() [clone + full index]",
        init_dur,
        None,
        json!({ "added": init_rep.added, "updated": init_rep.updated, "failed": init_rep.failed }),
    );
    println!("    added={} updated={} failed={}", init_rep.added, init_rep.updated, init_rep.failed);

    // 12. Latency of a cheap request while heavy work runs (plan 5.1). Read-only for the
    //     collection (pending pictures and a staged upload only), so it runs here, before the
    //     rows that change the repository; `--only-load` stops after it.
    load_rows(&mut b, &svc, &cookie, &sess.csrf, n_recipes).await;
    if settings.only_load {
        if let Some(path) = &settings.json {
            let doc = json!({ "schema": 1, "harness": "examples/perf_bench.rs", "commit": { "sha": commit, "dirty": dirty },
                "settings": { "backend": if is_pg { "postgres" } else { "sqlite" }, "recipes": n_recipes, "pictures": n_pics, "workers": settings.workers, "label": settings.label, "only_load": true },
                "machine": { "cpus": nproc, "loadavg_start": load_start, "loadavg_end": loadavg() }, "results": b.results });
            std::fs::write(path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
        }
        svc.pool.close().await;
        tempdb.remove().await;
        return;
    }

    // 2. Forced full reindex, timed once; git counted on a second, untimed reindex.
    println!("\n[2] Forced full reindex");
    let t0 = Instant::now();
    let full_rep = svc.sync(SyncRequest { full: true }).await.expect("full sync");
    let full_dur = t0.elapsed();
    let full_git = b.count_git(|| svc.sync(SyncRequest { full: true })).await;
    b.record_once("2", "sync(full=true)", full_dur, full_git, json!({ "updated": full_rep.updated }));

    // 2b. Incremental sync after a push that changed 25 recipes (text only, no pictures, none
    //     of the recipes the later rows use). One warm-up round, 5 timed; each round pushes a
    //     new commit first (untimed).
    println!("\n[2b] Incremental sync of a push that changed 25 recipes");
    let n_changed = 25.min(n_recipes);
    let changed: Vec<String> = (0..n_changed).map(|k| recipe_paths[(n_recipes / 2 + k) % n_recipes].clone()).collect();
    let push_edit = |round: usize| {
        for p in &changed {
            let f = seed.join(p);
            let mut s = std::fs::read_to_string(&f).unwrap();
            s.push_str(&format!("\nTaste again (round {round}).\n"));
            std::fs::write(&f, s).unwrap();
        }
        git(&seed, &["commit", "-q", "-a", "-m", &format!("bench edit round {round}")]);
        git(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);
    };
    let mut inc_times = vec![];
    for round in 0..6 {
        push_edit(round);
        let t0 = Instant::now();
        let r = svc.sync_inner(false, "bench").await.expect("incremental sync");
        if round > 0 {
            inc_times.push(t0.elapsed());
        }
        assert_eq!(r.updated, n_changed, "incremental sync round {round}: {r:?}");
    }
    push_edit(6);
    let inc_git = b.count_git(|| svc.sync_inner(false, "bench")).await;
    b.record("2", &format!("sync_inner(false) [{n_changed} recipes changed]"), 1, inc_times, inc_git, None);

    if let Some(pg) = svc.pool.as_pg() {
        if settings.analyze {
            let t0 = Instant::now();
            sqlx::query("ANALYZE").execute(pg).await.expect("ANALYZE");
            println!("    ANALYZE ran ({})", fmt_ms(t0.elapsed()));
        } else {
            println!("    ANALYZE skipped: the reads below run without table statistics");
        }
    }

    // 3. No-op poll and status endpoints
    println!("\n[3] Poll / status / read endpoints");
    b.bench("3", "sync_inner(false, 'poll') [no-op]", 5, || async { svc.sync_inner(false, "poll").await.unwrap() }).await;
    b.bench("3", "readiness() [GET /ready]", 10, || async { svc.readiness().await }).await;
    b.bench("3", "sync_status() [GET /api/sync/status]", 10, || async { svc.sync_status().await.unwrap() }).await;
    b.bench("3", "tag_listing('tag') [GET /api/tags]", 15, || async { svc.tag_listing("tag").await.unwrap() }).await;

    // 4. List, search, facets
    println!("\n[4] List, search and facet queries");
    let list_res = b
        .bench("4", "list_recipes(unfiltered, limit=50)", 20, || async {
            svc.list_recipes(ListQuery { limit: Some(50), ..Default::default() }).await.unwrap()
        })
        .await;
    b.bench("4", "list_recipes(tag='italian', limit=50)", 20, || async {
        svc.list_recipes(ListQuery { tag: Some("italian".into()), limit: Some(50), ..Default::default() }).await.unwrap()
    })
    .await;
    b.bench("4", "list_recipes(q='garlic', limit=50)", 20, || async {
        svc.list_recipes(ListQuery { q: Some("garlic".into()), limit: Some(50), ..Default::default() }).await.unwrap()
    })
    .await;
    // a fragment past the stem ("baking" is indexed as "bake"): completed through search_words
    b.bench("4", "list_recipes(q='bakin', limit=50)", 20, || async {
        svc.list_recipes(ListQuery { q: Some("bakin".into()), limit: Some(50), ..Default::default() }).await.unwrap()
    })
    .await;
    b.bench("4", "list_recipes(q='zzzznomatch', limit=50)", 20, || async {
        svc.list_recipes(ListQuery { q: Some("zzzznomatch".into()), limit: Some(50), ..Default::default() }).await.unwrap()
    })
    .await;
    let facets_res = b.bench("4", "facets(unfiltered)", 20, || async { svc.facets(ListQuery::default()).await.unwrap() }).await;
    b.bench("4", "facets(q='garlic')", 20, || async {
        svc.facets(ListQuery { q: Some("garlic".into()), ..Default::default() }).await.unwrap()
    })
    .await;

    // 5. Detail, preview, history
    println!("\n[5] Detail, live preview, warnings and history");
    let first_id = recipe_ids[0].to_string();
    let detail_res = b.bench("5", "get_recipe(uuid)", 20, || async { svc.get_recipe(&first_id).await.unwrap() }).await;
    let preview_req = PreviewRequest {
        id: Some(first_id.clone()),
        recipe: RecipeInput { cook: Some(detail_res.cook_source.clone()), ..Default::default() },
    };
    b.bench("5", "preview_recipe_for(editing, full)", 15, || async { svc.preview_recipe_for(preview_req.clone(), false).await.unwrap() }).await;
    // the keys the preview's checks pass for the edited recipe (service::duplicates, service::label_check)
    let title_key = TitleKey::new(&detail_res.summary.title);
    let source_links: Vec<String> = detail_res.summary.source.iter().filter_map(|s| normalize_url(s)).collect();
    let label_key = |n: &str| n.to_lowercase().replace(['-', '_'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let wanted: Vec<(String, String)> = detail_res.summary.tags.iter().map(|t| ("tag".to_string(), label_key(t)))
        .chain(detail_res.summary.categories.iter().map(|c| ("category".to_string(), label_key(c))))
        .collect();
    let wanted_label = |kind: &str, name: &str| wanted.contains(&(kind.to_string(), label_key(name)));
    b.bench("5", "  -> db::duplicate_candidates only", 15, || async {
        db::duplicate_candidates(&svc.pool, Some(&recipe_paths[0]), &title_key.full, title_key.stripped.as_deref(), &source_links).await.unwrap().len()
    })
    .await;
    b.bench("5", "  -> db::label_spellings only", 15, || async {
        db::label_spellings(&svc.pool, &[recipe_paths[0].as_str()], Some(recipe_ids[0]), &wanted_label).await.unwrap().len()
    })
    .await;
    b.bench("5", "recipe_history(uuid, limit=50)", 10, || async {
        svc.recipe_history(&first_id, HistoryQuery { limit: Some(50), before: None }).await.unwrap()
    })
    .await;
    b.bench("5", "recipe_history [before 4.1: full log, locked]", 10, || async {
        svc.recipe_history_full_log(&first_id, HistoryQuery { limit: Some(50), before: None }).await.unwrap()
    })
    .await;

    // 6. Write path: 5 sequential UUID-addressed saves, no warm-up (as in the audit), then one
    //    more, untimed, with git counting.
    println!("\n[6] Write path (single recipe, UUID-addressed update, local remote)");
    let svc_writer = svc.as_caller(Caller::user("admin"));
    let rev_sha = Arc::new(Mutex::new(detail_res.summary.blob_sha.clone()));
    let edit_no = Arc::new(Mutex::new(0usize));
    let save = || {
        let svc_writer = svc_writer.clone();
        let rev_sha = rev_sha.clone();
        let edit_no = edit_no.clone();
        let base = detail_res.cook_source.clone();
        let id = first_id.clone();
        async move {
            let k = {
                let mut n = edit_no.lock().unwrap();
                *n += 1;
                *n
            };
            let expected = rev_sha.lock().unwrap().clone();
            let res = svc_writer
                .update_recipe_opts(
                    &id,
                    RecipeInput { cook: Some(format!("{base}\n> Bench edit {k}\n")), ..Default::default() },
                    WriteOptions { expected_revision: Some(expected), idempotency_key: None },
                )
                .await
                .expect("update");
            *rev_sha.lock().unwrap() = res.revision.unwrap();
        }
    };
    let mut write_times = Vec::new();
    for _ in 0..5 {
        let t0 = Instant::now();
        save().await;
        write_times.push(t0.elapsed());
    }
    let write_git = b.count_git(save).await;
    b.record("6", "update_recipe_opts(uuid, no idempotency key)", 0, write_times, write_git, None);

    // 7. Images through the router (private server: access.read=user, local account)
    println!("\n[7] Image serving through the router (auth on: private preset, session cookie)");
    let app = routes::app(svc.clone());
    let sample_full = pic_paths.first().map(|p| format!("/{}", p.0));
    if let Some(sample_full) = sample_full {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(&sample_full).header(header::COOKIE, &cookie).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let full_etag = resp.headers().get(header::ETAG).unwrap().to_str().unwrap().to_string();

        b.bench("7", "GET /images/...full.jpg [200]", 20, || {
            let (app, uri, cookie) = (app.clone(), sample_full.clone(), cookie.clone());
            async move {
                let r = app.oneshot(Request::builder().uri(&uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await.unwrap();
                assert_eq!(r.status(), StatusCode::OK);
                r.into_body().collect().await.unwrap().to_bytes().len()
            }
        })
        .await;

        b.bench("7", "GET /images/...full.jpg [304, forced If-None-Match]", 20, || {
            let (app, uri, cookie, etag) = (app.clone(), sample_full.clone(), cookie.clone(), full_etag.clone());
            async move {
                let r = app
                    .oneshot(
                        Request::builder()
                            .uri(&uri)
                            .header(header::COOKIE, &cookie)
                            .header(header::IF_NONE_MATCH, &etag)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
            }
        })
        .await;

        // Home burst: 30 authenticated thumbnail requests at once, each on its own task.
        let burst = pic_paths.len().min(30);
        let burst_name = format!("Home burst: {burst} concurrent thumbnails (whole burst)");
        let per_request = Arc::new(Mutex::new(Vec::<Duration>::new()));
        let measuring = Arc::new(Mutex::new(false));
        let uris: Vec<String> = pic_paths.iter().take(burst).map(|(_, t)| format!("/{t}")).collect();
        b.bench("7", &burst_name, 10, || {
            let (app, cookie, uris) = (app.clone(), cookie.clone(), uris.clone());
            let (per_request, measuring) = (per_request.clone(), measuring.clone());
            async move {
                let mut set = tokio::task::JoinSet::new();
                for uri in uris {
                    let (app, cookie) = (app.clone(), cookie.clone());
                    set.spawn(async move {
                        let t0 = Instant::now();
                        let r = app.oneshot(Request::builder().uri(&uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await.unwrap();
                        assert_eq!(r.status(), StatusCode::OK);
                        let len = r.into_body().collect().await.unwrap().to_bytes().len();
                        (t0.elapsed(), len)
                    });
                }
                let mut sum = 0usize;
                let mut times = Vec::new();
                while let Some(res) = set.join_next().await {
                    let (d, len) = res.unwrap();
                    sum += len;
                    times.push(d);
                }
                let mut m = measuring.lock().unwrap();
                if *m {
                    per_request.lock().unwrap().extend(times);
                }
                *m = true; // the warm-up burst is not kept
                sum
            }
        })
        .await;
        // The counted burst ran after the timed ones; drop its latencies.
        let mut lat = per_request.lock().unwrap().clone();
        lat.truncate(burst * 10);
        b.record("7", &format!("Home burst: per request ({burst} × 10 bursts)"), 1, lat, None, None);
    } else {
        println!("  skipped: no pictures");
    }

    // 7b. The read-only index endpoints through the router (session cookie, gzip accepted):
    //     a full answer, then (where the answer carries an ETag) a revalidation with it.
    println!("\n[7b] Index endpoints through the router: 200, then 304 with If-None-Match");
    let api_get = |uri: String, inm: Option<String>| {
        let (app, cookie) = (app.clone(), cookie.clone());
        async move {
            let mut rq = Request::builder().uri(&uri).header(header::COOKIE, &cookie).header(header::ACCEPT_ENCODING, "gzip");
            if let Some(tag) = &inm {
                rq = rq.header(header::IF_NONE_MATCH, tag);
            }
            let r = app.oneshot(rq.body(Body::empty()).unwrap()).await.unwrap();
            let status = r.status();
            let etag = r.headers().get(header::ETAG).map(|v| v.to_str().unwrap().to_string());
            let len = r.into_body().collect().await.unwrap().to_bytes().len();
            (status, etag, len)
        }
    };
    for uri in [
        "/api/tags".to_string(),
        "/api/categories".to_string(),
        "/api/facets".to_string(),
        "/api/facets?q=garlic".to_string(),
        "/api/recipes?limit=50".to_string(),
        format!("/api/recipes/{first_id}"),
    ] {
        let (status, etag, _) = api_get(uri.clone(), None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        b.bench("7b", &format!("GET {uri} [200]"), 20, || {
            let f = api_get(uri.clone(), None);
            async move {
                let (s, _, len) = f.await;
                assert_eq!(s, StatusCode::OK);
                len
            }
        })
        .await;
        match etag {
            Some(tag) => {
                b.bench("7b", &format!("GET {uri} [304, If-None-Match]"), 20, || {
                    let f = api_get(uri.clone(), Some(tag.clone()));
                    async move {
                        let (s, _, _) = f.await;
                        assert_eq!(s, StatusCode::NOT_MODIFIED);
                    }
                })
                .await;
            }
            None => println!("  {uri}: no ETag, no 304 row"),
        }
    }

    // 8. Payload sizes
    println!("\n[8] JSON payload sizes (raw vs gzip)");
    let list_json = serde_json::to_vec(&list_res).unwrap();
    let detail_json = serde_json::to_vec(&detail_res).unwrap();
    let facets_json = serde_json::to_vec(&facets_res).unwrap();
    let tags_json = serde_json::to_vec(&svc.tag_listing("tag").await.unwrap()).unwrap();
    let mut payloads = Vec::new();
    for (name, bytes) in [
        ("GET /api/recipes?limit=50", list_json.as_slice()),
        ("GET /api/recipes/{id}", detail_json.as_slice()),
        ("GET /api/facets", facets_json.as_slice()),
        ("GET /api/tags", tags_json.as_slice()),
    ] {
        let gz = gzip_len(bytes);
        let pct = 100.0 * (1.0 - gz as f64 / bytes.len().max(1) as f64);
        println!("  {name:<30} raw={:>8} B  gzip={:>7} B  (-{pct:.1}%)", bytes.len(), gz);
        payloads.push(json!({ "name": name, "raw_bytes": bytes.len(), "gzip_bytes": gz }));
    }

    // 11. Multi-file operations (plan 4.2). Last, because the imports add recipes: the rows
    //     that only read or touch one file run first. Every incoming batch is new (its own
    //     names and texts), so an apply always writes.
    println!("\n[11] Multi-file operations (bulk import, backup import matching, taxonomy, picture clean-up)");
    const BATCH: usize = 300;
    // a third of each batch has the title of a library recipe (a probable match), a third
    // names a library recipe's source link with an overlapping title, a third is new
    let incoming = |batch: usize| -> Vec<(String, String)> {
        (0..BATCH)
            .map(|j| {
                let i = (j * 7 + batch * 131) % n_recipes.max(1);
                let prot = proteins[i % proteins.len()];
                let arom = aromatics[i % aromatics.len()];
                let herb = herbs[i % herbs.len()];
                let (title, source) = match j % 3 {
                    0 => (format!("Roasted {prot} with {arom} and {herb} #{i}"), format!("https://example.org/b{batch}/{j}")),
                    1 => (format!("Easy Roasted {prot} with {arom} and {herb} #{i}"), format!("https://example.com/recipes/dish-{i:04}")),
                    _ => (format!("Batch {batch} dish {j} with {herb}"), format!("https://example.org/b{batch}/{j}")),
                };
                let text = format!("---\ntitle: {title}\nsource: {source}\ntags: [bench-import]\n---\n\nCook @{prot}{{500%g}} with @{arom}{{2}} and @{herb}{{1%tbsp}}.\n\nServe.\n");
                (format!("in-{batch:02}-{j:03}.cook"), text)
            })
            .collect()
    };
    let svc_admin = svc.as_caller(Caller::user("admin"));
    let stage = |batch: usize| {
        let svc_admin = svc_admin.clone();
        let files = incoming(batch);
        async move {
            let pending = svc_admin.import_staging().begin().unwrap();
            let mut sources = vec![];
            for (n, (name, text)) in files.iter().enumerate() {
                let path = pending.raw_path(n);
                std::fs::write(&path, text).unwrap();
                sources.push(simmer::backup::Source { name: name.clone(), path });
            }
            svc_admin.stage_import(pending, sources).await.unwrap().id
        }
    };
    let backup_preview = |id: String| {
        let svc_admin = svc_admin.clone();
        async move {
            svc_admin
                .backup_import(&id, BackupImportRequest::default(), ImportRights::all(), BulkOptions { preview: true, ..Default::default() })
                .await
                .unwrap()
        }
    };

    // the backup-match computation: a preview of one upload, repeated
    let upload = stage(0).await;
    let rep = b.bench("11", &format!("backup import preview ({BATCH} recipes vs {n_recipes})"), 5, || backup_preview(upload.clone())).await;
    let probable = rep.items.iter().filter(|i| i.kind == Some("probable")).count();
    println!("  matches: {probable} probable of {}", rep.items.len());

    // a taxonomy-only operation: preview and apply of the tag groups, alternating two lists
    let groups_no = Arc::new(Mutex::new(0usize));
    let set_groups = || {
        let (svc_admin, groups_no) = (svc_admin.clone(), groups_no.clone());
        async move {
            let k = {
                let mut n = groups_no.lock().unwrap();
                *n += 1;
                *n
            };
            let mut tags = vec!["italian".to_string(), "mexican".to_string(), "thai".to_string()];
            if k % 2 == 0 {
                tags.reverse();
            }
            let req = TagGroupsSet { groups: vec![simmer::taxonomy::TagGroup { name: "Cuisine".into(), tags }] };
            let p = match svc_admin.set_tag_groups_opts(req.clone(), BulkOptions { preview: true, ..Default::default() }).await.unwrap() {
                BulkResponse::Preview(p) => p,
                BulkResponse::Done(_) => panic!("a preview was asked for"),
            };
            svc_admin.set_tag_groups_opts(req, BulkOptions { preview_token: Some(p.preview_token), ..Default::default() }).await.unwrap()
        }
    };
    b.bench("11", "set_tag_groups preview + apply (definitions file only)", 5, set_groups).await;

    // a single save that lets go of a picture no other recipe mentions: recipe i < pictures
    // references picture i only
    if n_pics >= 8 {
        let pic_no = Arc::new(Mutex::new(0usize));
        let drop_picture = || {
            let (svc_writer, pic_no) = (svc_writer.clone(), pic_no.clone());
            let ids = recipe_ids.clone();
            async move {
                let k = {
                    let mut n = pic_no.lock().unwrap();
                    *n += 1;
                    *n
                };
                let id = ids[k].to_string();
                let d = svc_writer.get_recipe(&id).await.unwrap();
                let text: String = d.cook_source.lines().filter(|l| !l.starts_with("image: ")).map(|l| format!("{l}\n")).collect();
                let res = svc_writer
                    .update_recipe_opts(&id, RecipeInput { cook: Some(text), ..Default::default() }, WriteOptions { expected_revision: Some(d.summary.blob_sha.clone()), idempotency_key: None })
                    .await
                    .expect("update");
                assert!(res.revision.is_some());
            }
        };
        // no warm-up call is wasted: it is a save like the others (recipe 1)
        b.bench("11", "update_recipe_opts removing a picture (removed, plan 4.2.4)", 5, drop_picture).await;
    } else {
        println!("  picture row skipped: fewer than 8 pictures");
    }

    // bulk import (.cook files): preview + apply with the token, each with a new batch
    let mut batch_no = 100;
    let mut import_times = vec![];
    let mut import_once = || {
        batch_no += 1;
        let files: Vec<ImportFile> = incoming(batch_no).into_iter().map(|(name, content)| ImportFile { name, content }).collect();
        let svc_admin = svc_admin.clone();
        async move {
            let p = match svc_admin.import_files_opts(files.clone(), BulkOptions { preview: true, ..Default::default() }).await.unwrap() {
                BulkResponse::Preview(p) => p,
                BulkResponse::Done(_) => panic!("a preview was asked for"),
            };
            let r = svc_admin.import_files_opts(files, BulkOptions { preview_token: Some(p.preview_token), ..Default::default() }).await.unwrap().done().unwrap();
            assert_eq!(r.created, BATCH);
        }
    };
    for _ in 0..2 {
        let t0 = Instant::now();
        import_once().await;
        import_times.push(t0.elapsed());
    }
    let import_git = b.count_git(&mut import_once).await;
    b.record("11", &format!("import_files preview + apply ({BATCH} new .cook files)"), 0, import_times, import_git, None);

    // backup import: preview + apply with the token (default choices: keep both), new uploads
    let mut uploads = vec![];
    for k in 0..3 {
        uploads.push(stage(200 + k).await);
    }
    let backup_once = |id: String| {
        let svc_admin = svc_admin.clone();
        async move {
            let p = backup_preview(id.clone()).await;
            let r = svc_admin
                .backup_import(&id, BackupImportRequest::default(), ImportRights::all(), BulkOptions { preview_token: p.preview_token.clone(), ..Default::default() })
                .await
                .unwrap();
            assert!(r.changed);
        }
    };
    let mut backup_times = vec![];
    for id in uploads.iter().take(2) {
        let t0 = Instant::now();
        backup_once(id.clone()).await;
        backup_times.push(t0.elapsed());
    }
    let last = uploads[2].clone();
    let backup_git = b.count_git(|| backup_once(last)).await;
    b.record("11", &format!("backup import preview + apply ({BATCH} recipes, keep both)"), 0, backup_times, backup_git, None);

    // Did anything gather statistics behind our back? (autovacuum is off; this checks it.)
    if let Some(pg) = svc.pool.as_pg() {
        let rows: Vec<(String, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
            "SELECT relname::text, last_analyze, last_autoanalyze FROM pg_stat_user_tables WHERE relname IN ('recipes', 'ingredients', 'recipe_tags', 'tags') ORDER BY relname",
        )
        .fetch_all(pg)
        .await
        .unwrap();
        let auto: Vec<&str> = rows.iter().filter(|r| r.2.is_some()).map(|r| r.0.as_str()).collect();
        db_info["autoanalyzed_during_run"] = json!(auto);
        db_info["analyzed_tables"] = json!(rows.iter().filter(|r| r.1.is_some()).map(|r| r.0.as_str()).collect::<Vec<_>>());
        if !auto.is_empty() {
            println!("\n  WARNING: autovacuum analyzed {auto:?} during the run; the statistics state is not what the header says");
        }
    }

    // 9. Query plans. These are hand-copied versions of the service's SQL at c85ff5b, not the
    //    statements the service runs; they drift when the queries change.
    if settings.plans {
        println!("\n[9] SQL query plans (hand-copied queries, see the source)");
        print_plans(&svc).await;
    }

    // 9b. A long history (plan 4.1): a recipe with 400 commits (renamed after the first 100)
    //     among 2,400 other commits, pushed after every other row so they are not affected.
    //     Each row runs the service as it is and, for comparison in the same run, the
    //     implementation 4.1 replaced (`*_full_log`: the whole `git log --follow` under the
    //     repository lock; built for tests and examples only).
    println!("\n[9b] Long history: 400 commits on one recipe among 2,800, rename on a later page");
    let long_id = Uuid::new_v4().to_string();
    {
        let work = root.join("long-work");
        git(root, &["clone", "-q", bare.to_str().unwrap(), work.to_str().unwrap()]);
        let parent = git(&work, &["rev-parse", "HEAD"]).trim().to_string();
        let mut fi = String::new();
        let mut mark = 0usize;
        let mut t = chrono::Utc::now().timestamp() - 400 * 7 * 60;
        let mut path = "recipes/long-history-old.cook".to_string();
        let mut emit = |fi: &mut String, msg: &str, change: &str| {
            mark += 1;
            t += 60;
            fi.push_str(&format!("commit refs/heads/main\nmark :{mark}\ncommitter bench <bench@example.invalid> {t} +0000\ndata {}\n{msg}\n", msg.len()));
            if mark == 1 {
                fi.push_str(&format!("from {parent}\n"));
            }
            fi.push_str(change);
        };
        for e in 0..400 {
            if e == 100 {
                emit(&mut fi, "Rename the long recipe", &format!("R {path} recipes/long-history.cook\n"));
                path = "recipes/long-history.cook".into();
            }
            let mut text = format!("---\nid: {long_id}\ntitle: Long history stew\nservings: 4\n---\n\n");
            for k in 0..20 {
                text.push_str(&format!("Simmer @stock{{{k}%ml}} with @onion{{1}} for ~{{{k}%minutes}}, stirring now and then.\n\n"));
            }
            text.push_str(&format!("> Revision {e}.\n"));
            emit(&mut fi, &format!("Update recipe: Long history stew ({e})"), &format!("M 100644 inline {path}\ndata {}\n{text}\n", text.len()));
            for o in 0..6 {
                let note = format!("notes/n-{}.txt", (e * 6 + o) % 50);
                let body = format!("note {e} {o}\n");
                emit(&mut fi, &format!("Note {e}-{o}"), &format!("M 100644 inline {note}\ndata {}\n{body}\n", body.len()));
            }
        }
        fi.push_str("done\n");
        let mut child = Command::new("git").arg("-C").arg(&work).args(["fast-import", "--quiet", "--done"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(fi.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success(), "fast-import");
        git(&work, &["push", "-q", "origin", "main"]);
    }
    svc.sync_inner(false, "bench").await.unwrap();
    let commits = git(&cfg.repo_dir, &["rev-list", "--count", "HEAD"]).trim().to_string();
    let versions: Vec<String> =
        svc.recipe_history(&long_id, HistoryQuery { limit: Some(200), before: None }).await.unwrap().versions.into_iter().map(|v| v.commit).collect();
    println!("  repository: {commits} commits; first 200 versions listed of 401");
    let page = |before: Option<&str>| HistoryQuery { limit: Some(50), before: before.map(str::to_string) };
    let later = versions[150].clone(); // the page after it crosses the rename
    let mid = versions[199].clone();
    b.bench("9b", "long: recipe_history(limit=50) first page", 10, || async { svc.recipe_history(&long_id, page(None)).await.unwrap() }).await;
    b.bench("9b", "long: first page [before 4.1: full log, locked]", 10, || async { svc.recipe_history_full_log(&long_id, page(None)).await.unwrap() }).await;
    b.bench("9b", "long: recipe_history(limit=50, before=#151)", 10, || async { svc.recipe_history(&long_id, page(Some(&later))).await.unwrap() }).await;
    b.bench("9b", "long: later page [before 4.1: full log, locked]", 10, || async { svc.recipe_history_full_log(&long_id, page(Some(&later))).await.unwrap() })
        .await;
    b.bench("9b", "long: recipe_version(#200)", 10, || async { svc.recipe_version(&long_id, &mid).await.unwrap() }).await;
    b.bench("9b", "long: recipe_version [before 4.1: full log, locked]", 10, || async { svc.recipe_version_full_log(&long_id, &mid).await.unwrap() }).await;
    b.bench("9b", "long: recipe_version_diff(#200)", 10, || async { svc.recipe_version_diff(&long_id, &mid).await.unwrap() }).await;

    // A save of another recipe while history reads run back to back on 4 tasks (each reads
    // the oldest version: the whole log). Before 4.1 every read held the repository lock, so
    // the save queued behind them.
    let svc_writer = svc.as_caller(Caller::user("admin"));
    let oldest = versions[0].clone();
    let save_target = recipe_ids[3].to_string();
    let saves_under_reads = |label: &'static str, old_impl: bool| {
        let (svc, svc_writer, long_id, oldest, save_target) = (svc.clone(), svc_writer.clone(), long_id.clone(), oldest.clone(), save_target.clone());
        async move {
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut readers = tokio::task::JoinSet::new();
            for _ in 0..4 {
                let (svc, long_id, oldest, stop, reads) = (svc.clone(), long_id.clone(), oldest.clone(), stop.clone(), reads.clone());
                readers.spawn(async move {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let r = if old_impl { svc.recipe_version_full_log(&long_id, &oldest).await } else { svc.recipe_version(&long_id, &oldest).await };
                        r.unwrap();
                        reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            let mut times = vec![];
            for k in 0..5 {
                let cur = svc_writer.get_recipe(&save_target).await.unwrap();
                let t0 = Instant::now();
                svc_writer
                    .update_recipe_opts(
                        &save_target,
                        RecipeInput { cook: Some(format!("{}\n> {label} {k}\n", cur.cook_source)), ..Default::default() },
                        WriteOptions { expected_revision: Some(cur.summary.blob_sha.clone()), idempotency_key: None },
                    )
                    .await
                    .expect("update");
                times.push(t0.elapsed());
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            while readers.join_next().await.is_some() {}
            (times, reads.load(std::sync::atomic::Ordering::Relaxed))
        }
    };
    let (alone, _) = {
        let mut times = vec![];
        for k in 0..5 {
            let cur = svc_writer.get_recipe(&save_target).await.unwrap();
            let t0 = Instant::now();
            svc_writer
                .update_recipe_opts(
                    &save_target,
                    RecipeInput { cook: Some(format!("{}\n> alone {k}\n", cur.cook_source)), ..Default::default() },
                    WriteOptions { expected_revision: Some(cur.summary.blob_sha.clone()), idempotency_key: None },
                )
                .await
                .expect("update");
            times.push(t0.elapsed());
        }
        (times, 0)
    };
    b.record("9b", "long: save, no history reads running", 0, alone, None, None);
    let (t_new, n_new) = saves_under_reads("during reads", false).await;
    b.record("9b", "long: save while 4 tasks read history", 0, t_new, None, None);
    let (t_old, n_old) = saves_under_reads("during locked reads", true).await;
    b.record("9b", "long: save while 4 tasks read [before 4.1, locked]", 0, t_old, None, None);
    println!("  history reads completed meanwhile: {n_new} (lock-free), {n_old} (locked)");

    let (peak, rss) = memory_kib();
    let load_end = loadavg();
    println!("\n[10] Process memory: peak RSS {} KiB, current RSS {} KiB", peak.unwrap_or(0), rss.unwrap_or(0));
    println!("     load average at the end: {load_end}");

    if let Some(path) = &settings.json {
        let doc = json!({
            "schema": 1,
            "harness": "examples/perf_bench.rs",
            "started_at": started.to_rfc3339(),
            "finished_at": chrono::Utc::now().to_rfc3339(),
            "commit": { "sha": commit, "dirty": dirty },
            "settings": {
                "backend": if is_pg { "postgres" } else { "sqlite" },
                "recipes": n_recipes,
                "pictures": n_pics,
                "analyze": if is_pg { json!(settings.analyze) } else { Value::Null },
                "git_count": b.shim.is_some(),
                "label": settings.label,
                "statistic": "avg and nearest-rank p50/p95 over n timed calls",
            },
            "database": db_info,
            "machine": { "cpus": nproc, "loadavg_start": load_start, "loadavg_end": load_end },
            "results": b.results,
            "payloads": payloads,
            "memory": { "peak_rss_kib": peak, "rss_end_kib": rss },
        });
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
        println!("\nJSON written to {}", path.display());
    }

    svc.pool.close().await;
    tempdb.remove().await;
}

/// Section 12: `GET /health` through the router, again and again on its own task, while one
/// heavy operation runs (and once with nothing running, as the reference). A request that waits
/// for an async worker shows up here: on a small machine a blocking call on a worker delays the
/// requests queued behind it.
async fn load_rows(b: &mut Bench, svc: &AppService, cookie: &str, csrf: &str, n_recipes: usize) {
    println!("\n[12] GET /health while heavy work runs (tokio workers: {})", tokio::runtime::Handle::current().metrics().num_workers());
    let app = routes::app(svc.clone());
    // probes every 2 ms while `heavy` runs; returns the probe latencies and the heavy op's time
    // `heavy` runs as a task of its own (the benchmark's main future runs on the main thread,
    // not on a worker, so it would never compete with the probes)
    async fn under<F: std::future::Future<Output = ()> + Send + 'static>(app: &axum::Router, heavy: F) -> (Vec<Duration>, Duration) {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (app2, stop2) = (app.clone(), stop.clone());
        // A probe is due every 2 ms; its latency runs from when it was due to its answer, so
        // the time it waited for a worker (the prober task itself not being polled) counts.
        // Probes that fell due while the worker was blocked are made one after the other
        // afterwards (`Burst`), each with its own due time.
        let prober = tokio::spawn(async move {
            let mut lat = vec![];
            let mut every = tokio::time::interval(Duration::from_millis(2));
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                let due = every.tick().await;
                let r = app2.clone().oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap()).await.unwrap();
                assert_eq!(r.status(), StatusCode::OK);
                let _ = r.into_body().collect().await;
                lat.push(due.elapsed());
            }
            lat
        });
        let t0 = Instant::now();
        tokio::spawn(heavy).await.unwrap();
        let took = t0.elapsed();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        (prober.await.unwrap(), took)
    }

    let (lat, _) = under(&app, async move { tokio::time::sleep(Duration::from_millis(1500)).await }).await;
    rec12(b, "GET /health, nothing else running", lat);

    // the zip export of the whole collection, through the router, three times
    let (a2, c2) = (app.clone(), cookie.to_string());
    let (lat, took) = under(&app, async move {
        let (app, cookie) = (a2, c2.as_str());
        for _ in 0..3 {
            let r = app.clone().oneshot(Request::builder().uri("/api/export?format=zip").header(header::COOKIE, cookie).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            let n = r.into_body().collect().await.unwrap().to_bytes().len();
            assert!(n > 0);
        }
    })
    .await;
    println!("    (3 zip exports took {})", fmt_ms(took));
    rec12(b, &format!("GET /health during GET /api/export ({n_recipes} recipes)"), lat);

    // a backup import: stage an upload of 300 recipe files and preview it, three times
    let admin = svc.as_caller(Caller::user("admin"));
    let (lat, took) = under(&app, async move {
        for k in 0..3 {
            // the received files (the server writes them from the multipart body, off the
            // workers): written by the harness on the blocking pool, so only the server's own
            // work is on the workers
            let a2 = admin.clone();
            let (pending, sources) = tokio::task::spawn_blocking(move || {
                let pending = a2.import_staging().begin().unwrap();
                let mut sources = vec![];
                for j in 0..300 {
                    let path = pending.raw_path(j);
                    std::fs::write(&path, format!("---\ntitle: Load {k} dish {j}\nsource: https://example.org/load/{k}/{j}\n---\n\nCook @leeks{{3}} with @butter{{30%g}}.\n")).unwrap();
                    sources.push(simmer::backup::Source { name: format!("load-{k}-{j:03}.cook"), path });
                }
                (pending, sources)
            })
            .await
            .unwrap();
            let id = admin.stage_import(pending, sources).await.unwrap().id;
            admin.backup_import(&id, BackupImportRequest::default(), ImportRights::all(), BulkOptions { preview: true, ..Default::default() }).await.unwrap();
            let a2 = admin.clone();
            tokio::task::spawn_blocking(move || a2.discard_import(&id).unwrap()).await.unwrap();
        }
    })
    .await;
    println!("    (3 backup import stage + preview runs took {})", fmt_ms(took));
    rec12(b, "GET /health during backup import (300 files, stage + preview)", lat);

    // picture uploads: five different pictures of about 3 MB (the default IMAGE_MAX_BYTES)
    let pictures: Vec<String> = (0..5u8).map(|k| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(noise_jpeg(1400, 1400, k, 3_000_000))
    }).collect();
    let (a2, c2, x2) = (app.clone(), cookie.to_string(), csrf.to_string());
    let (lat, took) = under(&app, async move {
        let (app, cookie, csrf) = (a2, c2.as_str(), x2.as_str());
        for data in &pictures {
            let body = json!({ "media_type": "image/jpeg", "data": data }).to_string();
            let r = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/images")
                        .header(header::COOKIE, cookie)
                        .header(simmer::auth::CSRF_HEADER, csrf)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            let st = r.status();
            let text = r.into_body().collect().await.unwrap().to_bytes();
            assert!(st.is_success(), "{st}: {}", String::from_utf8_lossy(&text));
        }
    })
    .await;
    println!("    (5 picture uploads took {})", fmt_ms(took));
    rec12(b, "GET /health during POST /api/images (5 × ~3 MB)", lat);
}

/// [`Bench::record`] for section 12, which also prints p99 and the maximum (a blocked worker
/// shows as a few very late probes).
fn rec12(b: &mut Bench, name: &str, mut lat: Vec<Duration>) {
    lat.sort();
    println!("    p99={}  max={}", fmt_ms(percentile(&lat, 0.99)), fmt_ms(*lat.last().unwrap()));
    b.record("12", name, 0, lat, None, None);
}

/// A JPEG of noise (it does not compress) of at most about `max` bytes: the quality is lowered
/// until it fits.
fn noise_jpeg(w: u32, h: u32, seed: u8, max: usize) -> Vec<u8> {
    let mut x: u32 = 0x9e37_79b9 ^ seed as u32;
    let img = image::RgbImage::from_fn(w, h, |_, _| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        image::Rgb([x as u8, (x >> 8) as u8, (x >> 16) as u8])
    });
    for q in [95u8, 90, 85, 80, 70, 60, 50, 40] {
        let mut buf = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, q).encode_image(&img).unwrap();
        if buf.len() <= max {
            return buf;
        }
    }
    panic!("no quality fits {max} bytes");
}

async fn print_plans(svc: &AppService) {
    if let Some(pg) = svc.pool.as_pg() {
        let queries = [
            (
                "list_recipes unfiltered (limit 50)",
                "EXPLAIN (ANALYZE, BUFFERS) SELECT r.id, r.path, r.title, count(*) OVER() AS total,
                 (SELECT array_agg(t.name ORDER BY lower(t.name)) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path AND t.kind = 'tag') AS tags
                 FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path
                 WHERE (SELECT count(*) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path AND t.kind = 'tag' AND lower(t.name) = ANY('{}'::text[])) = cardinality('{}'::text[])
                 ORDER BY lower(r.title), r.path LIMIT 50 OFFSET 0",
            ),
            (
                "list_recipes search q='garlic'",
                "EXPLAIN (ANALYZE, BUFFERS) SELECT r.id, r.path, r.title, count(*) OVER() AS total
                 FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path
                 WHERE (r.search_doc @@ websearch_to_tsquery('english', 'garlic')
                        OR r.title ILIKE '%garlic%' OR COALESCE(r.description, '') ILIKE '%garlic%'
                        OR EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name ILIKE '%garlic%')
                        OR EXISTS (SELECT 1 FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path AND t.name ILIKE '%garlic%'))
                 ORDER BY ts_rank(r.search_doc, websearch_to_tsquery('english', 'garlic')) DESC, lower(r.title), r.path LIMIT 50 OFFSET 0",
            ),
            (
                "search_words completions of 'bakin' and 'garlic'",
                "EXPLAIN (ANALYZE, BUFFERS) SELECT f.lo, w.word FROM unnest('{bakin,garlic}'::text[], '{bakio,garlid}'::text[]) AS f(lo, hi)
                 CROSS JOIN LATERAL (SELECT s.word FROM search_words s
                                      WHERE s.word >= f.lo COLLATE \"C\" AND s.word < f.hi COLLATE \"C\"
                                      ORDER BY length(s.word), s.word COLLATE \"C\" LIMIT 40) w",
            ),
            (
                "duplicate_candidates full scan",
                "EXPLAIN (ANALYZE, BUFFERS) SELECT r.path, r.title, r.source,
                 ARRAY(SELECT e.value #>> '{}' FROM jsonb_each(r.metadata) e WHERE jsonb_typeof(e.value) = 'string' AND translate(lower(btrim(e.key)), ' -.', '___') IN ('source', 'source_url', 'url')) AS links
                 FROM recipes r WHERE r.path IS DISTINCT FROM 'recipes/dish-0000.cook' ORDER BY r.path COLLATE \"C\"",
            ),
        ];
        for (name, sql) in queries {
            println!("  --- {name} ---");
            let rows: Vec<(String,)> = sqlx::query_as(sql).fetch_all(pg).await.unwrap();
            for (line,) in rows {
                println!("    {line}");
            }
        }
        let (words, bytes): (i64, i64) =
            sqlx::query_as("SELECT count(*), pg_total_relation_size('search_words') FROM search_words").fetch_one(pg).await.unwrap();
        println!("  --- search_words: {words} words, {bytes} bytes (table and index) ---");
        // The statements as the service runs them since plan 2.2, with the plan Postgres uses
        // for a prepared statement after five runs (forced here: the generic plan).
        let mut c = pg.acquire().await.unwrap();
        sqlx::query("SET plan_cache_mode = force_generic_plan").execute(&mut *c).await.unwrap();
        let prepared = [
            (
                "current list_recipes unfiltered (page CTE), generic plan",
                "PREPARE bench_list(bigint, bigint) AS WITH page AS (
                     SELECT r.path, lower(r.title) AS title_key
                     FROM recipes r ORDER BY lower(r.title), r.path LIMIT $1 OFFSET $2), n AS (SELECT count(*) AS total FROM recipes)
                 SELECT r.path, r.title, r.author, n.total AS total
                 FROM page JOIN recipes r ON r.path = page.path CROSS JOIN n LEFT JOIN index_diagnostics d ON d.path = r.path
                 ORDER BY page.title_key, page.path",
                "EXPLAIN (ANALYZE, BUFFERS) EXECUTE bench_list(50, 0)",
            ),
            (
                "current duplicate_candidates (title keys and links), generic plan",
                "PREPARE bench_dups(text, text, text, text[]) AS SELECT r.path, r.title, r.source
                 FROM recipes r
                 WHERE r.path IS DISTINCT FROM $1 AND r.path IN (SELECT path FROM recipes WHERE title_norm IS NULL
                       UNION ALL SELECT path FROM recipes WHERE title_norm IN ($2, $3)
                       UNION ALL SELECT path FROM recipes WHERE title_norm_stripped = $2
                       UNION ALL SELECT recipe_path FROM recipe_source_links WHERE url_norm = ANY($4))
                 ORDER BY r.path COLLATE \"C\"",
                "EXPLAIN (ANALYZE, BUFFERS) EXECUTE bench_dups('recipes/dish-0000.cook', 'roasted chicken breast with garlic and basil 0', \
                 'roasted chicken breast with garlic and basil', '{example.com/recipes/dish-0000}')",
            ),
        ];
        for (name, prepare, explain) in prepared {
            println!("  --- {name} ---");
            sqlx::query(sqlx::AssertSqlSafe(prepare)).execute(&mut *c).await.unwrap();
            let rows: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(explain)).fetch_all(&mut *c).await.unwrap();
            for (line,) in rows {
                println!("    {line}");
            }
        }
        // the count of the unfiltered list once the visibility map is set (autovacuum does that
        // on a server; this harness switches autovacuum off): an index-only scan
        sqlx::query("VACUUM recipes").execute(&mut *c).await.unwrap();
        println!("  --- current list_recipes unfiltered, generic plan, after VACUUM recipes ---");
        let rows: Vec<(String,)> = sqlx::query_as("EXPLAIN (ANALYZE, BUFFERS) EXECUTE bench_list(50, 0)").fetch_all(&mut *c).await.unwrap();
        for (line,) in rows {
            println!("    {line}");
        }
        sqlx::query("DEALLOCATE ALL").execute(&mut *c).await.unwrap();
        sqlx::query("RESET plan_cache_mode").execute(&mut *c).await.unwrap();
    } else if let Some(sq) = svc.pool.as_sqlite() {
        let queries = [
            (
                "list_recipes unfiltered",
                "EXPLAIN QUERY PLAN SELECT r.id, r.path, r.title, count(*) OVER() AS total
                 FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path
                 WHERE (SELECT count(*) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path AND t.kind = 'tag' AND t.name_key IN (SELECT value FROM json_each('[]'))) = 0
                 ORDER BY r.title_key, r.path LIMIT 50 OFFSET 0",
            ),
            (
                "list_recipes search q='garlic'",
                "EXPLAIN QUERY PLAN WITH f AS MATERIALIZED (SELECT rowid AS seq, rank AS score FROM recipes_fts WHERE recipes_fts MATCH 'garlic')
                 SELECT r.id, r.path, r.title, count(*) OVER() AS total
                 FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path LEFT JOIN f ON f.seq = r.seq
                 WHERE (f.seq IS NOT NULL OR r.title_key LIKE '%garlic%' ESCAPE '\\' OR r.description_key LIKE '%garlic%' ESCAPE '\\'
                        OR EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key LIKE '%garlic%' ESCAPE '\\')
                        OR EXISTS (SELECT 1 FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path AND t.name_key LIKE '%garlic%' ESCAPE '\\'))
                 ORDER BY COALESCE(-f.score, 0.0) DESC, r.title_key, r.path LIMIT 50 OFFSET 0",
            ),
            (
                "current list_recipes unfiltered (page CTE)",
                "EXPLAIN QUERY PLAN WITH page AS (
                     SELECT r.path, r.title_key FROM recipes r ORDER BY r.title_key, r.path LIMIT 50 OFFSET 0), n AS (SELECT count(*) AS total FROM recipes)
                 SELECT r.path, r.title, r.author, n.total AS total
                 FROM page JOIN recipes r ON r.path = page.path CROSS JOIN n LEFT JOIN index_diagnostics d ON d.path = r.path
                 ORDER BY page.title_key, page.path",
            ),
            (
                "current duplicate_candidates (title keys and links)",
                "EXPLAIN QUERY PLAN SELECT r.path, r.title, r.source FROM recipes r
                 WHERE r.path IS NOT 'recipes/dish-0000.cook' AND r.path IN (SELECT path FROM recipes WHERE title_norm IS NULL
                       UNION ALL SELECT path FROM recipes WHERE title_norm IN ('roasted chicken breast with garlic and basil 0', 'roasted chicken breast with garlic and basil')
                       UNION ALL SELECT path FROM recipes WHERE title_norm_stripped = 'roasted chicken breast with garlic and basil 0'
                       UNION ALL SELECT recipe_path FROM recipe_source_links WHERE url_norm IN (SELECT value FROM json_each('[\"example.com/recipes/dish-0000\"]')))
                 ORDER BY r.path",
            ),
            (
                "search_words completions of 'bakin' and 'garlic'",
                "EXPLAIN QUERY PLAN SELECT lo, word FROM (
                     SELECT json_extract(f.value, '$[0]') AS lo, s.word,
                            row_number() OVER (PARTITION BY f.key ORDER BY length(s.word), s.word) AS n
                     FROM json_each('[[\"bakin\",\"bakio\"],[\"garlic\",\"garlid\"]]') f
                     JOIN search_words s ON s.word >= json_extract(f.value, '$[0]') AND s.word < json_extract(f.value, '$[1]'))
                 WHERE n <= 40",
            ),
            (
                "ingredient filter (EXISTS on name_key)",
                "EXPLAIN QUERY PLAN SELECT r.path FROM recipes r
                 WHERE EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = 'garlic')
                 ORDER BY r.title_key, r.path LIMIT 50",
            ),
        ];
        for (name, sql) in queries {
            println!("  --- {name} ---");
            let rows: Vec<(i64, i64, i64, String)> = sqlx::query_as(sql).fetch_all(sq).await.unwrap();
            for (_, _, _, detail) in rows {
                println!("    {detail}");
            }
        }
        let words: i64 = sqlx::query_scalar("SELECT count(*) FROM search_words").fetch_one(sq).await.unwrap();
        let bytes: Option<i64> = sqlx::query_scalar("SELECT sum(pgsize) FROM dbstat WHERE name = 'search_words'").fetch_one(sq).await.ok().flatten();
        println!("  --- search_words: {words} words, {} bytes ---", bytes.map_or("?".to_string(), |b| b.to_string()));
    }
}
