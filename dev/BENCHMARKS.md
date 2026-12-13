# Benchmarks

`examples/perf_bench.rs` times the server's hot paths on a synthetic collection, on PostgreSQL
or SQLite. Run it before and after a performance change and compare the two JSON files. It is
the harness the performance audit used at `c85ff5b`, made repeatable: the run conditions are
explicit, every repeated row has its spread, and the results can be diffed.

## Running it

Everything goes through `dev/cargo.sh` ([README.md](README.md)). Use a release build; the
numbers of a debug build mean nothing.

```bash
dev/pg.sh up && dev/pg.sh createdb perf_bench      # once

# PostgreSQL, fresh statistics (ANALYZE after the reindex; the default)
DEV_DB=perf_bench dev/cargo.sh run -q --release --example perf_bench -- \
  --recipes 2500 --pictures 100 --analyze --json target/perf-bench/pg-2500-analyze.json

# PostgreSQL, statistics never gathered (the state right after a first index)
DEV_DB=perf_bench dev/cargo.sh run -q --release --example perf_bench -- \
  --recipes 500 --pictures 100 --no-analyze --json target/perf-bench/pg-500-no-analyze.json

# SQLite (no Postgres needed)
DEV_BACKEND=sqlite DEV_DB=perf_bench dev/cargo.sh run -q --release --example perf_bench -- \
  --recipes 2500 --pictures 100 --json target/perf-bench/sqlite-2500.json

# Compare two runs, row by row (avg, p95, git calls, peak memory)
dev/cargo.sh run -q --release --example perf_bench -- compare old.json new.json
```

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--recipes N` | `PERF_RECIPES` | 500 | Recipes in the collection |
| `--pictures N` | `PERF_PICTURES` | 100 | Pictures (full + thumbnail); recipe *i* < N references picture *i* |
| `--analyze` / `--no-analyze` | `PERF_ANALYZE=1/0` | analyze | PostgreSQL only: run `ANALYZE` after the forced reindex, before all read rows |
| `--json FILE` | `PERF_JSON` | none | Write one JSON object with the settings and every result |
| `--label TEXT` | `PERF_LABEL` | none | Free text kept in the JSON ("before 1.1", "jit off") |
| `--no-git-count` | | counting on | Skip the extra untimed calls that count `git` subprocesses |
| `--no-plans` | | plans on | Skip the `EXPLAIN` output at the end |
| `--write-fixture DIR` | | | Only write the collection as a bare repository to `DIR` (an absolute path the container sees) and exit; nothing is timed and no database is used |
| `--workers N` | `PERF_WORKERS` | one per CPU | tokio worker threads of the harness's runtime (a small container has one or two CPUs; section 12 is only meaningful with few workers) |
| `--only-load` | | off | Run sections 1 and 12 only (the clone, then the background-load rows) |

The positional form of the audit, `-- 2500 100`, still works. The checkout is mounted at the
same path in the container, so a JSON path under the checkout lands there. `target/` is ignored
by git, but it is the build directory, which `dev/reap-build-dirs.sh` deletes once the checkout
has been idle for five days: copy results you want to keep elsewhere.

A run takes about 30 s at 500 recipes and 1–2 minutes at 2,500 on PostgreSQL. Run one
benchmark at a time: two runs share the CPU and the database container and slow each other.

### What it sets up

- A temporary directory with a bare "remote" repository, filled with N recipes (persistent UUID,
  title, description, author, source URL, servings, times, 1 category, 4 tags, 15 ingredients,
  8 steps, 4 cookware items, 2 timers), P synthetic JPEGs (640×480 and a 240×180 thumbnail), a
  taxonomy with 2 tag groups, and 10 extra commits on `recipes/dish-0000.cook` for the history
  row. Section 9b adds a long history to the same remote after every other row has run. The server clones it over `file://`, so every fetch and push is local.
- A database of its own. On PostgreSQL that is `<DEV_DB>_bench_<random>`, created next to
  `DEV_DB` (which must exist; the role must be allowed to create databases, as on `dev/pg.sh`),
  with **autovacuum switched off on its tables** so that no background `ANALYZE` changes the
  statistics state halfway through a run. It is dropped at the end; `<DEV_DB>_bench_*` databases
  left by an interrupted run are dropped at the start. On SQLite the database is a file in a
  temporary directory (`DEV_DB` is not used beyond selecting the backend).
- The server in private mode (`access.read = user`) with a local `admin` account and a signed
  session cookie, so the router rows include the auth middleware.

### How a row is measured

- **Repeated rows:** 1 untimed warm-up call, then *n* timed calls in sequence. The harness prints
  the average, p50 and p95, and the JSON also has min and max. Percentiles are nearest-rank (p95
  of 20 calls is the 19th fastest, p95 of 10 or fewer calls is the slowest). With n = 5 or 10,
  "p95" is the maximum and says little; compare averages and medians.
- **Single runs:** the initial clone + index and the forced reindex run once (n = 1, no warm-up).
- **git column:** the number of `git` processes the server started for **one** call of the
  operation, and in the JSON per subcommand. The server has no counter of its own (and none was
  added for this): every `git` it runs is found through `PATH`, so the harness puts a directory
  first in `PATH` whose `git` is a link to the real one. After the timed calls the link is
  switched to a script that logs its arguments and runs the real git, the operation is called
  once more, untimed, and the log is counted. Processes that git starts itself
  (`git-upload-pack` and the like) are not counted. The initial clone is not counted (it cannot
  be repeated untimed); the forced reindex is counted on a second, untimed reindex.
- **db column:** the number of database statements the server ran for **one** call of a
  repeated row (for the Home burst row: the whole burst of 30 requests), counted on one more
  untimed call. The harness installs a tracing subscriber that counts sqlx's `sqlx::query`
  event, which sqlx emits once per finished statement; the counting is switched on only
  during that call, so it does not change the timings. A transaction's `BEGIN` and `COMMIT`
  count as statements. JSON: `db_queries`.
- **Peak RSS** is `VmHWM` of the harness process at the end: the server, the fixture generation
  and the harness together, in one process. It is an upper bound for the server's own
  footprint on this workload, not a measurement of a deployed server.
- The header prints the commit (and whether the checkout had uncommitted changes), the database
  version and its relevant settings (JIT, `shared_buffers`, `work_mem`; journal mode on SQLite),
  the corpus, the `ANALYZE` setting, the CPU count and the load average at the start and the
  end. The JSON has the same, plus which tables autovacuum or `ANALYZE` touched (a warning is
  printed if autovacuum analyzed anything during the run).

## What each row measures

All calls are in-process: service methods directly, or the full Axum router through
`tower::ServiceExt::oneshot`. There is no TCP, TLS or reverse proxy in any number.

| Section | Row | What runs | n |
|---|---|---|---:|
| 1 | `init_repo()` | First clone of the remote and full index of every recipe and picture | 1 |
| 2 | `sync(full=true)` | Forced full reindex of an unchanged repository | 1 |
| 2 | `sync_inner(false) [25 recipes changed]` | Incremental sync of a push that changed 25 recipes (text only, no pictures); each call follows a new push, made untimed | 5 |
| 3 | `sync_inner(false, 'poll')` | The background poll when nothing changed (fetch, compare, nothing to index) | 5 |
| 3 | `readiness()` | `GET /ready` | 10 |
| 3 | `sync_status()` | `GET /api/sync/status` | 10 |
| 3 | `tag_listing('tag')` | `GET /api/tags` | 15 |
| 4 | `list_recipes(...)` | Home list: unfiltered, one tag, a search with matches (`garlic`), a search with none | 20 |
| 4 | `facets(...)` | Home facet counts, unfiltered and for `q=garlic` | 20 |
| 5 | `get_recipe(uuid)` | `GET /api/recipes/{id}` | 20 |
| 5 | `preview_recipe_for(editing, full)` | Live preview while editing an existing recipe, with all warnings | 15 |
| 5 | `-> db::duplicate_candidates`, `-> db::label_spellings` | The two queries that dominate the preview, alone | 15 |
| 5 | `recipe_history(uuid, limit=50)` | History of the recipe with 10 extra commits | 10 |
| 5 | `recipe_history [before 4.1: full log, locked]` | The same through the implementation plan 4.1 replaced (whole `git log --follow` under the repository lock; test builds and examples only), for comparison in the same run | 10 |
| 6 | `update_recipe_opts(...)` | One save of an existing recipe by UUID, with `expected_revision`, committed and pushed to the local remote; 5 saves in a row, **no warm-up** (as in the audit) | 5 |
| 7 | `GET /images/...full.jpg [200]` | One full-size picture through the router with the session cookie, body read to the end | 20 |
| 7 | `GET /images/...full.jpg [304, forced If-None-Match]` | The same with the picture's ETag in `If-None-Match` | 20 |
| 7 | `Home burst: 30 concurrent thumbnails (whole burst)` | 30 thumbnail requests started at once, each on its own task (the Home grid's first screen); time until the last one finished | 10 |
| 7 | `Home burst: per request` | The latency of each request inside those 10 bursts | 300 |
| 7b | `GET /api/... [200]` | `/api/tags`, `/api/categories`, `/api/facets` (unfiltered and `q=garlic`), `/api/recipes?limit=50` and `/api/recipes/{id}` through the router with the session cookie and `Accept-Encoding: gzip`, body read to the end | 20 |
| 7b | `GET /api/... [304, If-None-Match]` | The same with the answer's `ETag` in `If-None-Match` (only where the answer carries one) | 20 |
| 8 | payload sizes | JSON size of the list, detail, facets and tags responses, raw and gzip (not timed) | – |
| 9 | query plans | `EXPLAIN (ANALYZE, BUFFERS)` (PostgreSQL) or `EXPLAIN QUERY PLAN` (SQLite) of hand-copied versions of the list, search and duplicate queries | – |
| 9b | `long: recipe_history(limit=50) first page`, `long: recipe_history(limit=50, before=#151)`, `long: recipe_version(#200)`, `long: recipe_version_diff(#200)` | After every row above, 2,800 commits are pushed (fast-import) and synced: 400 on one recipe, renamed after its first 100, each followed by 6 commits to other files. The first page, the page after version 151 (it crosses the rename), and version 200 and its diff | 10 |
| 9b | `long: ... [before 4.1: full log, locked]` | The same three reads through the implementation plan 4.1 replaced, in the same run | 10 |
| 9b | `long: save, no history reads running` / `long: save while 4 tasks read history` / `... [before 4.1, locked]` | Five saves of another recipe (with `expected_revision`, no warm-up): alone, then while 4 tasks read the long recipe's oldest version back to back (the whole log each time) through the service as it is, then through the old locked implementation. The number of history reads completed meanwhile is printed | 5 |
| 10 | memory | Peak and current RSS of the process | – |
| 11 | `backup import preview (300 recipes vs N)` | Preview of one staged upload of 300 recipes (a third with a library recipe's title, a third with a library recipe's source link and an overlapping title, a third new): the match finding of an import | 5 |
| 11 | `set_tag_groups preview + apply` | Preview, then apply with its token, of the tag groups (two lists, alternating): an operation on the definitions file alone | 5 |
| 11 | `update_recipe_opts removing a picture` | A save that drops the `image:` line of recipe *k* (k = 1, 2, …), whose picture no other recipe mentions: the picture and its thumbnail are removed in the same commit. Needs at least 8 pictures | 5 |
| 11 | `import_files preview + apply (300 new .cook files)` | Bulk import of 300 new files, preview then apply with the token; a new batch per call | 2 |
| 11 | `backup import preview + apply (300 recipes, keep both)` | Preview then apply (default choices) of a new staged upload per call, as in the first row of the section | 2 |
| 12 | `GET /health, nothing else running` | `GET /health` through the router, due every 2 ms for 1.5 s; the latency runs from the time a probe was due, so time spent waiting for a worker counts. Runs right after section 1 | ~750 |
| 12 | `GET /health during GET /api/export` | The same while three zip exports of the whole collection run one after the other, each as its own task on the workers (body read to the end); the line before prints p99 and the maximum | ~200 |
| 12 | `GET /health during backup import` | The same while an upload of 300 new `.cook` files is staged and previewed, three times | ~300 |
| 12 | `GET /health during POST /api/images` | The same while five different noise JPEGs of about 3 MB (the default `SIMMER_IMAGE_MAX_BYTES`) are uploaded one after the other | ~60 |

Section 11 runs last because its imports add recipes (about 1,200 at the default settings); the
rows before it are not affected, and within it the imports come after the rows that only read or
touch one file.

Section 9 runs copies of the service's SQL as it was at `c85ff5b`, not the statements the
service runs. After a change to those queries the plans no longer show the real ones; update
the copies or read the plans with `auto_explain` instead. The rows named `current ...` are
copies of the statements as of performance plan 2.2 (the unfiltered list, the duplicate check's
candidates, on SQLite also the ingredient filter); on PostgreSQL they are prepared and shown
with the generic plan (`plan_cache_mode = force_generic_plan`, what a prepared statement uses
after five runs), and the list once more after `VACUUM recipes`, because the harness switches
autovacuum off and the count of the list is an index-only scan only with a visibility map.

## Memory in a small container

The SQLite defaults (`SIMMER_SQLITE_*`, docs/OPERATIONS.md "Memory of a SQLite server") were
chosen by running the release binary in a container limited to 512 MB without swap
(`docker run --memory=512m --memory-swap=512m`) on a collection written by `--write-fixture`
(2,500 recipes, 1,000 pictures), with eight clients reading lists, searches, facets, recipes and
pictures without pause and full reindexes (`POST /api/sync {"full": true}`) one after another
for 90 s. Memory is read from the host every 0.25 s: `anon` and `file` of the container's
`memory.stat`, and `RssAnon`/`RssFile` of each process in it. The figure that matters is the
peak of `anon`: file pages, the memory map among them, are reclaimable cache, and `RssFile`
counts a mapped page once per connection that maps it. Put the data directory on a disk: on a
tmpfs (such as `/tmp` on many systems) the database itself is memory and the container is
killed.

## Peak memory of single operations

`examples/peak_memory.rs` measures the heap one operation needs at its highest point, with a
counting global allocator (every thread counts: tokio workers, the blocking pool, the stub image
service), above what was allocated just before it started:

```bash
DEV_DB=perf_bench dev/cargo.sh run -q --release --example peak_memory -- [--recipes 2500] [--pictures 100] [--picture-bytes 1000000]
```

- `GET /api/export (zip)`: the zip export through the router, its body read and dropped
  chunk by chunk. The collection has noise-JPEG pictures of about `--picture-bytes` (they do not
  compress), each with a small thumbnail.
- `generate_image`: one picture made by AI from a stub image service that answers a pre-built
  `b64_json` envelope (a 1536x1024 noise PNG, 6 MiB of JSON; and a 3000x2800 noise PNG, 32 MiB
  of JSON, near `SOURCE_MAX_BYTES`), through decoding, scaling, encoding and the pending store.
- `POST /api/images`: one upload of a JPEG just under 3 MB (the request body is built before).

The heap is not the resident set (allocator overhead and freed-but-kept pages are not in it),
and temporary files are not memory: the zip export writes its archive to a file in the staging
directory, which must be on a disk, not a tmpfs.

## Limits

These are the limits the performance plan lists for the audit's baseline (its Section 1,
"Measurement Method & Limits"); they hold for this harness too.

- **In-process, no network.** Router rows include routing and the auth middleware, but no
  socket, TLS, proxy or client. All git traffic goes to a local `file://` remote; a network
  remote adds latency to every fetch and push (the no-op poll and the save above all).
- **Statistics state is a condition, not noise.** On PostgreSQL, search and facets right after
  a first index (no statistics) take a different plan, and with JIT on can cross the JIT
  optimisation threshold, compared with the same corpus after `ANALYZE`. Always say which state
  a number is from (`--analyze` / `--no-analyze`), and compare like with like. The audit's two
  PostgreSQL columns (500 without, 2,500 with `ANALYZE`) differed in both corpus size and
  statistics state, so they showed neither scaling nor a before/after pair. JIT is at the
  server's default (on) unless the database is configured otherwise; the header prints it.
- **Image `200` vs `304`:** both are in-process and the `304` is forced with `If-None-Match`.
  The difference between them is inside run-to-run noise for a path that starts a `git`
  process; judge image changes by the git column and the code, not by that delta. Pictures are
  served `immutable`, so browsers rarely revalidate; the cost users see is the `200` path and
  the Home burst.
- **100 pictures understate picture-heavy libraries**, the paths the image and indexing changes
  touch. Run with a picture count closer to a real library when judging those (pictures above
  256 are generated distinct).
- **Little concurrent load.** The Home burst is 30 requests at once on an otherwise idle
  server. Section 12 measures a cheap request while one heavy operation runs; there is no
  measurement of read latency during a reindex, and none with several heavy operations at once.
  With more workers than heavy operations, a blocked worker does not show in section 12 (the
  probe runs on another one): run it with `--workers 1` or `2`.
- **Peak memory** is of the whole harness process (see above).
- **Small n.** Rows with n = 5 or 10 have a p95 that is the slowest call. Differences of a few
  percent are not results; repeat the run, and prefer a quiet machine.

## Results at this commit (smoke run, busy machine)

**These numbers are a smoke run, not the baseline.** They were taken while other agents were
compiling on the same machine (load average at the start of each run in the last row), so
everything that uses the CPU or the disk is slower and noisier than it would be. They show that
every configuration runs and roughly where each row lies. The baseline will be re-run on a quiet
machine and replace this table; until then, do not judge a change against these numbers, run
both sides yourself under the same conditions.

Harness commit `92730a5` (the server code is `c85ff5b` unchanged), 2026-12-09, release build
in `dev/cargo.sh`; PostgreSQL 16.15 (`postgres:16-alpine`, `shared_buffers = 128MB`, JIT on at
its default thresholds); SQLite 3.54.1 in WAL mode; 24 CPUs; 100 pictures in every run. Single
runs in ms; repeated rows as **avg / p50 / p95** in ms; *git* is the git processes for one call
(the same in every column). The runs went one after another, PostgreSQL first.

| Row | n | git | PG 500, no ANALYZE | PG 500, ANALYZE | PG 2,500, no ANALYZE | PG 2,500, ANALYZE | SQLite 500 | SQLite 2,500 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| init_repo() [clone + full index] | 1 | – | 5,967 | 3,280 | 25,473 | 17,509 | 1,420 | 4,757 |
| sync(full=true) | 1 | 23 | 3,723 | 2,832 | 26,741 | 17,402 | 883.8 | 4,769 |
| sync_inner(false, 'poll') [no-op] | 5 | 17 | 48.8 / 48.5 / 56.2 | 40.1 / 39.8 / 42.0 | 49.1 / 49.7 / 50.0 | 44.5 / 44.2 / 45.4 | 39.3 / 39.5 / 40.2 | 48.2 / 48.3 / 49.5 |
| readiness() [GET /ready] | 10 | 2 | 4.17 / 3.92 / 5.03 | 4.11 / 4.12 / 5.16 | 2.89 / 2.89 / 3.08 | 3.01 / 2.92 / 3.28 | 2.82 / 2.84 / 3.06 | 2.72 / 2.75 / 2.99 |
| sync_status() [GET /api/sync/status] | 10 | 2 | 8.52 / 6.66 / 20.5 | 4.78 / 4.58 / 5.88 | 5.00 / 4.93 / 5.41 | 4.32 / 4.21 / 4.84 | 3.06 / 3.02 / 3.27 | 5.73 / 5.67 / 6.24 |
| tag_listing('tag') [GET /api/tags] | 15 | 0 | 4.23 / 3.11 / 11.8 | 1.44 / 1.41 / 1.83 | 4.07 / 4.02 / 4.62 | 2.39 / 2.33 / 2.63 | 0.91 / 0.89 / 1.08 | 3.10 / 3.08 / 3.81 |
| list_recipes(unfiltered, limit=50) | 20 | 0 | 8.16 / 7.83 / 13.2 | 8.96 / 8.59 / 10.6 | 61.9 / 61.0 / 64.1 | 15.5 / 15.2 / 17.0 | 4.76 / 4.67 / 5.30 | 17.0 / 16.8 / 18.2 |
| list_recipes(tag='italian', limit=50) | 20 | 0 | 7.62 / 7.51 / 9.32 | 9.44 / 9.32 / 11.3 | 68.8 / 67.7 / 73.4 | 15.9 / 15.7 / 16.7 | 2.48 / 2.35 / 3.37 | 8.01 / 8.01 / 8.66 |
| list_recipes(q='garlic', limit=50) | 20 | 0 | 1,092 / 1,031 / 1,338 | 20.0 / 19.9 / 21.0 | 1,120 / 1,106 / 1,198 | 121.2 / 120.6 / 126.7 | 4.13 / 3.94 / 4.30 | 15.5 / 15.5 / 16.1 |
| list_recipes(q='zzzznomatch', limit=50) | 20 | 0 | 963.1 / 949.2 / 1,057 | 16.5 / 15.9 / 19.0 | 1,065 / 1,051 / 1,144 | 118.8 / 118.0 / 123.1 | 2.73 / 2.67 / 3.13 | 12.7 / 12.5 / 13.7 |
| facets(unfiltered) | 20 | 0 | 173.1 / 173.3 / 183.2 | 30.0 / 28.7 / 31.6 | 201.3 / 200.6 / 209.7 | 137.7 / 136.6 / 143.7 | 3.00 / 2.96 / 3.22 | 13.6 / 12.9 / 16.3 |
| facets(q='garlic') | 20 | 0 | 671.1 / 730.3 / 792.6 | 28.2 / 28.7 / 31.3 | 371.5 / 371.5 / 380.8 | 89.8 / 89.9 / 91.7 | 3.65 / 3.64 / 3.87 | 17.0 / 17.1 / 17.9 |
| get_recipe(uuid) | 20 | 0 | 5.34 / 4.84 / 8.44 | 2.75 / 3.14 / 3.48 | 1.96 / 1.96 / 2.82 | 1.71 / 1.83 / 2.49 | 0.43 / 0.41 / 0.49 | 0.46 / 0.46 / 0.57 |
| preview_recipe_for(editing, full) | 15 | 0 | 19.0 / 18.1 / 25.8 | 16.5 / 16.5 / 17.0 | 36.5 / 36.4 / 39.4 | 32.5 / 32.5 / 32.8 | 5.96 / 5.81 / 7.29 | 30.1 / 29.9 / 33.5 |
| -> db::duplicate_candidates only | 15 | 0 | 9.35 / 9.05 / 16.0 | 11.1 / 11.1 / 11.5 | 24.5 / 24.6 / 25.7 | 25.0 / 24.9 / 28.7 | 3.48 / 3.32 / 4.14 | 20.4 / 20.0 / 23.5 |
| -> db::label_spellings only | 15 | 0 | 1.77 / 1.78 / 2.09 | 3.04 / 3.05 / 3.35 | 5.72 / 5.50 / 9.69 | 5.83 / 5.77 / 6.21 | 1.37 / 1.24 / 1.89 | 6.66 / 6.48 / 8.53 |
| recipe_history(uuid, limit=50) | 10 | 3 | 8.11 / 6.86 / 14.4 | 8.70 / 8.60 / 9.01 | 8.04 / 7.62 / 9.74 | 7.66 / 7.63 / 8.27 | 5.44 / 5.47 / 5.87 | 6.74 / 6.78 / 6.99 |
| update_recipe_opts(uuid, no idempotency key) | 5 | 46 | 159.3 / 157.0 / 189.8 | 221.6 / 218.4 / 231.6 | 225.1 / 225.3 / 231.8 | 224.1 / 221.0 / 254.9 | 131.1 / 129.6 / 134.6 | 216.1 / 217.5 / 221.3 |
| GET /images/...full.jpg [200] | 20 | 1 | 2.35 / 2.30 / 2.68 | 3.06 / 3.08 / 3.20 | 2.21 / 2.18 / 2.55 | 2.24 / 2.25 / 2.47 | 1.79 / 1.71 / 2.16 | 2.00 / 2.03 / 2.17 |
| GET /images/...full.jpg [304, forced If-None-Match] | 20 | 1 | 2.27 / 2.22 / 2.53 | 2.96 / 2.96 / 3.21 | 2.12 / 2.07 / 2.38 | 2.20 / 2.16 / 2.35 | 1.93 / 1.94 / 2.24 | 1.94 / 1.91 / 2.13 |
| Home burst: 30 concurrent thumbnails (whole burst) | 10 | 30 | 6.78 / 5.84 / 15.2 | 12.6 / 11.4 / 19.3 | 8.38 / 7.23 / 17.2 | 6.46 / 5.94 / 11.5 | 4.67 / 4.55 / 5.04 | 4.96 / 4.76 / 5.40 |
| Home burst: per request (30 × 10 bursts) | 300 | – | 4.60 / 4.43 / 5.76 | 9.17 / 9.33 / 11.9 | 5.78 / 5.74 / 7.28 | 4.46 / 4.28 / 5.80 | 3.55 / 3.49 / 4.49 | 3.71 / 3.69 / 4.76 |
| peak RSS (MiB) | | | 38 | 37 | 38 | 39 | 43 | 52 |
| load average at start | | | 13.14 | 14.41 | 8.40 | 17.35 | 11.91 | 10.91 |

What the smoke run already shows, for orientation only:

- Without statistics, PostgreSQL search takes about 1 s at both 500 and 2,500 recipes
  (the section 9 plan of the search shows JIT with inlining and optimisation), and 20 ms (500) / 120 ms (2,500) after `ANALYZE`. That is the JIT cliff
  the plan describes, now with both statistics states at both sizes.
- Git processes per call match the plan's counts: 17 for a no-op poll, 46 for a save, 1 per
  picture request (30 for the Home burst), 2 for `/ready` and `/api/sync/status`, 23 for a
  forced reindex.
- The single-run rows (`init_repo`, full reindex) varied the most between runs that should be
  alike (the 500-recipe `init_repo` took 6.0 s and 3.3 s, and `ANALYZE` does not run until after
  it); they are the rows most exposed to the other work on the machine.

