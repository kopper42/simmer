//! Embed build identity (git commit, dirty flag, build time) into the binary.
//!
//! Values come from, in order of preference:
//!   1. environment variables set by the release build (scripts/build-release.sh), so a build
//!      from a source tarball without `.git` still knows its commit:
//!        SIMMER_GIT_SHA    full 40-character commit id
//!        SIMMER_GIT_DIRTY  "true" / "false"
//!        SIMMER_BUILD_TIME RFC 3339 UTC timestamp (else SOURCE_DATE_EPOCH, else now)
//!   2. `git` run in the package directory (development builds),
//!   3. "unknown" when neither is available (e.g. a container without git).
//!
//! The values are exported to the crate as SIMMER_GIT_SHA, SIMMER_GIT_SHA_SHORT,
//! SIMMER_GIT_DIRTY, SIMMER_BUILD_TIME and SIMMER_LONG_VERSION.
//! A build script must never fail the build, so every error degrades to "unknown".
//!
//! It also writes `$OUT_DIR/assets.rs`: one entry per file under `static/assets` (served by
//! `GET /assets/{*path}`, src/assets.rs) and one for `static/index.html` (`GET /`), each
//! embedded with `include_bytes!`, so adding a file needs no Rust change. Text files of 1 KiB
//! or more are embedded a second and third time, compressed with gzip and Brotli here, once
//! per build (cached in `$OUT_DIR/assets-z` by content), so no request pays for compressing
//! them. `$OUT_DIR/samples.rs` is the same list for `samples/` (the
//! sample recipes, src/service/samples.rs), without its Markdown files. Cargo re-runs this script
//! when anything in those directories changes (new, removed or edited files); rustc also tracks
//! every included file itself.
//!
//! The page is not embedded as written. build.rs makes these changes to the served copy
//! (`static/index.html` itself stays as it is, and the stub server of tests/ui serves it so):
//!   * the stylesheets linked without a `media` attribute become one file, `css/app.css` (the
//!     files concatenated in link order, so the cascade is unchanged; it sits in the same
//!     directory, so a relative `url(...)` in any of them still resolves), linked in their place;
//!     the files themselves stay embedded and are served at their own addresses as before;
//!   * `css/app.css` and `css/print.css`, the two stylesheets the page loads, are minified
//!     (src/css_min.rs: comments and needless whitespace out, nothing a browser would read
//!     differently); `print.css` is served minified at its own address too. The other files
//!     under `static/assets/css` are served as written;
//!   * every `/assets/css/` and `/assets/js/` address in it gets the build's asset version:
//!     `/assets/v/<ASSET_VERSION>/js/main.js`. ASSET_VERSION is the first 16 hex digits of a
//!     SHA-256 over every embedded asset's path and digest, so it changes when any file changes;
//!     src/assets.rs serves such addresses with `immutable`. Module imports inside the scripts are
//!     relative (`./x.js`), so they stay under the same prefix. Icons and the manifest keep their
//!     plain addresses (the manifest and the home-screen icon are kept by the system, not the page);
//!   * a `<link rel="modulepreload">` for every module that `js/main.js` imports statically,
//!     directly or not, so the browser fetches the start-up modules in parallel instead of one
//!     level of imports after another.
//!
//! The service worker (`GET /sw.js`, docs/SHOPPING_LISTS.md section 8a) is generated too, from
//! the template `static/sw.js` (outside `static/assets`, so it is no asset and has no versioned
//! address): the list of addresses it keeps (`/`, `css/app.css`, `print.css` and every script
//! under the versioned prefix, the icons and the manifest), the asset version, and an identity
//! made from the asset version and the digest of the page, which the asset version does not
//! cover. `static/sw-off.js`, the worker that removes itself, is embedded as it is.

use std::path::{Path, PathBuf};
use std::process::Command;

// The CSS minifier (comments and needless whitespace out). It lives under src/ because the
// image build copies only src/ and build.rs, but it is not a module of the crate.
#[path = "src/css_min.rs"]
mod css_min;
use std::time::{SystemTime, UNIX_EPOCH};

const UNKNOWN: &str = "unknown";

fn env_nonempty(key: &str) -> Option<String> {
    println!("cargo:rerun-if-env-changed={key}");
    std::env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Ask cargo to re-run this script when the commit or the working tree changes.
fn watch_git(dir: &Path) {
    for p in ["src", "migrations", "static", "samples", "Cargo.toml", "Cargo.lock", "build.rs"] {
        println!("cargo:rerun-if-changed={p}");
    }
    let resolve = |arg: &str| git(dir, &["rev-parse", "--path-format=absolute", arg]).map(PathBuf::from);
    if let Some(git_dir) = resolve("--git-dir") {
        println!("cargo:rerun-if-changed={}", git_dir.join("HEAD").display());
        println!("cargo:rerun-if-changed={}", git_dir.join("index").display());
    }
    if let Some(common) = resolve("--git-common-dir") {
        println!("cargo:rerun-if-changed={}", common.join("packed-refs").display());
        if let Some(head_ref) = git(dir, &["symbolic-ref", "-q", "HEAD"]) {
            println!("cargo:rerun-if-changed={}", common.join(head_ref).display());
        }
    }
}

/// Days since 1970-01-01 -> (year, month, day), proleptic Gregorian (H. Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn rfc3339(secs: i64) -> String {
    let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, (s / 60) % 60, s % 60)
}

/// Every regular file under `dir` (recursively), as paths relative to `dir` with `/` separators.
/// Hidden files (`.gitkeep`, editor swap files) and symbolic links are skipped.
fn asset_files(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        let rel_name = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if ft.is_dir() {
            asset_files(&e.path(), &rel_name, out);
        } else if ft.is_file() {
            out.push((rel_name, e.path()));
        }
    }
}

/// Write `$OUT_DIR/<out_name>`: a `pub static <name>: &[(&str, &[u8])]` with one entry per file
/// under `rel_dir` that `keep` accepts (see the module comment).
fn embed_dir(manifest_dir: &Path, rel_dir: &str, out_name: &str, name: &str, keep: impl Fn(&str) -> bool) {
    let dir = manifest_dir.join(rel_dir);
    println!("cargo:rerun-if-changed={rel_dir}");
    let mut files = vec![];
    asset_files(&dir, "", &mut files);
    let mut code = format!("/// Generated by build.rs from {rel_dir}.\npub static {name}: &[(&str, &[u8])] = &[\n");
    for (rel, path) in files.into_iter().filter(|(rel, _)| keep(rel)) {
        let abs = path.canonicalize().unwrap_or(path);
        code.push_str(&format!("    ({rel:?}, include_bytes!({:?})),\n", abs.to_string_lossy()));
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo")).join(out_name);
    if std::fs::read_to_string(&out).ok().as_deref() != Some(code.as_str()) {
        std::fs::write(&out, code).expect("write the generated file list into OUT_DIR");
    }
}

/// Bodies smaller than this are served as they are: compression saves too little (a
/// response under about a kilobyte fits one packet either way). The same number is the
/// minimum size of the response compression layer (src/routes/compression.rs).
const COMPRESS_MIN_BYTES: usize = 1024;

/// Text files get pre-compressed copies; everything else (pictures, fonts) is served as is.
fn compressible(rel: &str) -> bool {
    let ext = rel.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "js" | "mjs" | "css" | "svg" | "json" | "html" | "txt" | "webmanifest")
}

/// gzip at level 9 and Brotli at quality 11 (the smallest output; the cost is paid once per
/// build, not per request). The gzip header carries no time stamp, so builds are reproducible.
fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::GzBuilder::new().mtime(0).write(Vec::new(), flate2::Compression::new(9));
    e.write_all(bytes).expect("gzip into memory");
    e.finish().expect("gzip into memory")
}

fn brotli(bytes: &[u8]) -> Vec<u8> {
    let params = brotli::enc::BrotliEncoderParams { quality: 11, lgwin: 22, size_hint: bytes.len(), ..Default::default() };
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut &bytes[..], &mut out, &params).expect("brotli into memory");
    out
}

/// One embedded asset as build.rs sees it.
struct EmbeddedAsset {
    rel: String,
    path: PathBuf,
    /// The first 32 hex digits of the SHA-256 of the file (its `ETag`, src/assets.rs).
    digest: String,
    /// `(gzip copy, brotli copy)` in `$OUT_DIR/assets-z/`, for text files of at least
    /// [`COMPRESS_MIN_BYTES`]; a copy that is not smaller than the file is left out.
    gz: Option<PathBuf>,
    br: Option<PathBuf>,
}

/// The compressed copy of `bytes` named after its digest, written once: a later build with
/// the same file content finds it and skips the work (Brotli 11 takes seconds for the whole
/// UI; build.rs re-runs on every commit because it embeds the commit id).
fn cached(dir: &Path, digest: &str, ext: &str, raw_len: usize, bytes: &[u8], compress: fn(&[u8]) -> Vec<u8>) -> Option<PathBuf> {
    let path = dir.join(format!("{digest}.{ext}"));
    let skip = dir.join(format!("{digest}.{ext}.none"));
    if path.is_file() {
        return Some(path);
    }
    if skip.is_file() {
        return None;
    }
    let out = compress(bytes);
    // write then rename, so an interrupted build never leaves a truncated copy behind
    let tmp = dir.join(format!("{digest}.{ext}.tmp{}", std::process::id()));
    if out.len() < raw_len {
        std::fs::write(&tmp, &out).expect("write a compressed asset into OUT_DIR");
        std::fs::rename(&tmp, &path).expect("rename a compressed asset in OUT_DIR");
        Some(path)
    } else {
        std::fs::write(&skip, b"").expect("write into OUT_DIR");
        None
    }
}

/// The `href` of a `<link rel="stylesheet" href="...">` line of index.html that has no `media`
/// attribute (those are concatenated into `css/app.css`), or None for any other line.
fn core_stylesheet(line: &str) -> Option<&str> {
    let t = line.trim();
    let rest = t.strip_prefix(r#"<link rel="stylesheet" href="/assets/"#)?;
    let (href, tail) = rest.split_once('"')?;
    (tail == ">" && href.starts_with("css/") && href.ends_with(".css")).then_some(href)
}

/// `css/app.css`: the stylesheets index.html links without `media`, concatenated in link order,
/// each after a comment that names it. Returns the files in order and the concatenation.
fn concat_core_css(manifest_dir: &Path, index_html: &str) -> (Vec<String>, Vec<u8>) {
    let mut files = vec![];
    let mut out = Vec::new();
    for href in index_html.lines().filter_map(core_stylesheet) {
        let path = manifest_dir.join("static/assets").join(href);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("index.html links {href}: {e}"));
        out.extend_from_slice(format!("/* {href} */\n").as_bytes());
        out.extend_from_slice(&bytes);
        if !bytes.ends_with(b"\n") {
            out.push(b'\n');
        }
        files.push(href.to_string());
    }
    (files, out)
}

/// The relative module specifiers that `source` imports statically (`import ... from './x.js'`,
/// `import './x.js'`, `export ... from './x.js'`). Dynamic `import()` is not followed.
fn static_imports(source: &str) -> Vec<String> {
    let mut out = vec![];
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        let import = t.starts_with("import ") || t.starts_with("import{") || t.starts_with("import'") || t.starts_with("import\"");
        // `export { a } from './x.js'` and `export * from './x.js'`, not `export function ...`
        let reexport = t.starts_with("export {") || t.starts_with("export *");
        if !import && !reexport {
            continue;
        }
        // the statement, up to its `;` (an import list may span lines)
        let mut stmt = t.to_string();
        while !stmt.contains(';') {
            match lines.next() {
                Some(l) => {
                    stmt.push(' ');
                    stmt.push_str(l.trim());
                }
                None => break,
            }
        }
        let stmt = stmt.split(';').next().unwrap_or("");
        if reexport && !stmt.contains(" from ") {
            continue; // `export { a, b };`
        }
        // the specifier is the statement's last quoted string
        let Some(close) = stmt.rfind(['\'', '"']) else { continue };
        let quote = stmt.as_bytes()[close] as char;
        let Some(open) = stmt[..close].rfind(quote) else { continue };
        let spec = &stmt[open + 1..close];
        if spec.starts_with('.') {
            out.push(spec.to_string());
        }
    }
    out
}

/// `base` (a path under static/assets, `/`-separated) joined with a relative specifier.
fn resolve_rel(base: &str, spec: &str) -> String {
    let mut parts: Vec<&str> = base.split('/').collect();
    parts.pop();
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Every module `entry` imports statically, directly or not, in breadth-first order (nearest
/// first), without `entry` itself. A specifier that names no file panics the build: the page
/// would fail to start.
fn module_closure(assets_dir: &Path, entry: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::from([entry.to_string()]);
    let mut queue = std::collections::VecDeque::from([entry.to_string()]);
    let mut out = vec![];
    while let Some(m) = queue.pop_front() {
        let src = std::fs::read_to_string(assets_dir.join(&m)).unwrap_or_else(|e| panic!("read {m}: {e}"));
        for spec in static_imports(&src) {
            let dep = resolve_rel(&m, &spec);
            assert!(assets_dir.join(&dep).is_file(), "{m} imports {spec}, which is not under static/assets");
            if seen.insert(dep.clone()) {
                out.push(dep.clone());
                queue.push_back(dep);
            }
        }
    }
    out
}

/// The page as served (see the module comment): the core stylesheets replaced by `css/app.css`,
/// the CSS and JS addresses versioned, and the start-up modules preloaded.
fn rewrite_index(index_html: &str, version: &str, preload: &[String]) -> String {
    let v = format!("/assets/v/{version}/");
    let mut out = String::with_capacity(index_html.len() + 64 * preload.len());
    let mut css_done = false;
    for line in index_html.split_inclusive('\n') {
        if core_stylesheet(line).is_some() {
            if !css_done {
                out.push_str(&format!("<link rel=\"stylesheet\" href=\"{v}css/app.css\">\n"));
                css_done = true;
            }
            continue;
        }
        if line.trim_start().starts_with("<script type=\"module\"") {
            for m in preload {
                let tag = format!("<link rel=\"modulepreload\" href=\"/assets/{m}\">");
                if !index_html.contains(&tag) {
                    out.push_str(&format!("<link rel=\"modulepreload\" href=\"{v}{m}\">\n"));
                }
            }
        }
        out.push_str(&line.replace("\"/assets/css/", &format!("\"{v}css/")).replace("\"/assets/js/", &format!("\"{v}js/")));
    }
    out
}

/// A JSON string literal.
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The marker of the line in `static/sw.js` that the build writes.
const SW_MARKER: &str = "// @simmer-build";

/// Every address the page can ask for, for the service worker to keep (`static/sw.js`): the page,
/// then the embedded files as the served page names them. Scripts, `css/app.css` and the
/// stylesheets that are not part of it (`print.css`) are at their versioned addresses; the
/// icons and the manifest at their plain ones. The stylesheets inside `css/app.css` are not
/// asked for by the served page and are left out, and so is anything that is neither (a licence
/// text). A new kind of file the page needs offline must be added here.
fn sw_precache(assets: &[EmbeddedAsset], core_css: &[String], version: &str) -> Vec<String> {
    let mut out = vec!["/".to_string()];
    for a in assets {
        let rel = a.rel.as_str();
        if rel.ends_with(".js") || rel == "css/app.css" || (rel.ends_with(".css") && !core_css.iter().any(|c| c == rel)) {
            out.push(format!("/assets/v/{version}/{rel}"));
        } else if rel.starts_with("img/") || rel == "manifest.json" {
            out.push(format!("/assets/{rel}"));
        }
    }
    out
}

/// `static/sw.js` for this build: the line marked [`SW_MARKER`] replaced by the build's values
/// (see the comment at the top of that file). A template without the marker panics the build:
/// the worker would keep nothing.
fn sw_script(template: &str, shell: &str, version: &str, precache: &[String]) -> String {
    let list = precache.iter().map(|p| json_str(p)).collect::<Vec<_>>().join(", ");
    let line = format!("const BUILD = {{ shell: {}, assets: {}, precache: [{list}] }}; {SW_MARKER}", json_str(shell), json_str(version));
    let mut found = false;
    let mut out = String::with_capacity(template.len() + list.len());
    for l in template.split_inclusive('\n') {
        if l.trim_end().ends_with(SW_MARKER) {
            assert!(!found, "static/sw.js: more than one line marked {SW_MARKER}");
            found = true;
            out.push_str(&line);
            out.push('\n');
        } else {
            out.push_str(l);
        }
    }
    assert!(found, "static/sw.js: no line marked {SW_MARKER}");
    out
}

/// Write `bytes` to `path` unless it already holds them (so the file's time stamp, and what
/// depends on it, only changes with its content).
fn write_if_changed(path: &Path, bytes: &[u8]) {
    if std::fs::read(path).ok().as_deref() != Some(bytes) {
        std::fs::write(path, bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    }
}

/// Digest and compressed copies of one file (see [`EmbeddedAsset`]).
fn embed_one(zdir: &Path, rel: &str, path: &Path, text: bool) -> EmbeddedAsset {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let digest = hex::encode(Sha256::digest(&bytes))[..32].to_string();
    let (gz, br) = if text && bytes.len() >= COMPRESS_MIN_BYTES {
        (cached(zdir, &digest, "gz", bytes.len(), &bytes, gzip), cached(zdir, &digest, "br", bytes.len(), &bytes, brotli))
    } else {
        (None, None)
    };
    EmbeddedAsset { rel: rel.to_string(), path: path.to_path_buf(), digest, gz, br }
}

/// The licence of the vendored QR encoder is embedded with it and served at
/// `/assets/js/vendor/qrcode.LICENSE`: the release artifact ships only the binary
/// (scripts/build-release.sh), so the binary is where the MIT notice travels with the code.
///
/// Write `$OUT_DIR/assets.rs`: `ASSETS`, one `(path, bytes, etag digest, gzip, brotli)` entry
/// per file under `static/assets` plus the generated `css/app.css`; `INDEX`, the same for the
/// page at `/` (`static/index.html` as rewritten, see the module comment); `ASSET_VERSION`; and
/// `CORE_CSS`, the files in `css/app.css` in order. The compressed copies are made here, in
/// parallel, so the server spends no CPU on them (src/assets.rs negotiates which one to send).
fn embed_assets(manifest_dir: &Path) {
    use sha2::{Digest, Sha256};
    println!("cargo:rerun-if-changed=static");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let zdir = out_dir.join("assets-z");
    std::fs::create_dir_all(&zdir).expect("create OUT_DIR/assets-z");
    let assets_dir = manifest_dir.join("static/assets");
    let mut files = vec![];
    asset_files(&assets_dir, "", &mut files);
    assert!(!files.iter().any(|(rel, _)| rel == "css/app.css"), "static/assets/css/app.css: that name is generated by build.rs");
    let index_src = std::fs::read_to_string(manifest_dir.join("static/index.html")).expect("read static/index.html");
    let (core_css, app_css) = concat_core_css(manifest_dir, &index_src);
    assert!(!core_css.is_empty(), "static/index.html links no stylesheet");
    let app_css_path = out_dir.join("app.css");
    let app_css = css_min::minify_css(std::str::from_utf8(&app_css).expect("the stylesheets are UTF-8"));
    write_if_changed(&app_css_path, app_css.as_bytes());
    files.push(("css/app.css".to_string(), app_css_path));
    // print.css is loaded by the page as well (media="print"): served minified
    println!("cargo:rerun-if-changed=src/css_min.rs");
    for (rel, path) in files.iter_mut().filter(|(rel, _)| rel == "css/print.css") {
        let src = std::fs::read_to_string(&*path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let min_path = out_dir.join("print.min.css");
        write_if_changed(&min_path, css_min::minify_css(&src).as_bytes());
        *path = min_path;
    }
    let todo: Vec<(String, PathBuf)> = files.into_iter().map(|(rel, path)| (rel, path.canonicalize().unwrap_or(path))).collect();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(todo.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::with_capacity(todo.len()));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((rel, path)) = todo.get(i) else { break };
                done.lock().unwrap().push((i, embed_one(&zdir, rel, path, compressible(rel))));
            });
        }
    });
    let mut done: Vec<EmbeddedAsset> = {
        let mut d = done.into_inner().unwrap();
        d.sort_by_key(|(i, _)| *i);
        d.into_iter().map(|(_, a)| a).collect()
    };
    done.sort_by(|a, b| a.rel.cmp(&b.rel));
    // one version for the whole UI: any changed, added or removed file changes it
    let mut h = Sha256::new();
    for a in &done {
        h.update(a.rel.as_bytes());
        h.update([0]);
        h.update(a.digest.as_bytes());
        h.update([b'\n']);
    }
    let version = hex::encode(h.finalize())[..16].to_string();
    let preload = module_closure(&assets_dir, "js/main.js");
    let index_path = out_dir.join("index.html");
    write_if_changed(&index_path, rewrite_index(&index_src, &version, &preload).as_bytes());
    let index = embed_one(&zdir, "index.html", &index_path, true);
    // the service worker (GET /sw.js): its identity is the asset version and the page's digest
    // together, because the page is not part of the asset version
    let shell = {
        let mut h = Sha256::new();
        h.update(version.as_bytes());
        h.update([b'\n']);
        h.update(index.digest.as_bytes());
        hex::encode(h.finalize())[..16].to_string()
    };
    let precache = sw_precache(&done, &core_css, &version);
    let sw_template = std::fs::read_to_string(manifest_dir.join("static/sw.js")).expect("read static/sw.js");
    let sw_path = out_dir.join("sw.js");
    write_if_changed(&sw_path, sw_script(&sw_template, &shell, &version, &precache).as_bytes());
    let sw = embed_one(&zdir, "sw.js", &sw_path, true);
    let sw_off_path = manifest_dir.join("static/sw-off.js");
    let sw_off = embed_one(&zdir, "sw-off.js", &sw_off_path.canonicalize().unwrap_or(sw_off_path), true);

    let entry = |a: &EmbeddedAsset| {
        let inc = |p: &Option<PathBuf>| match p {
            Some(p) => format!("Some(include_bytes!({:?}))", p.to_string_lossy()),
            None => "None".to_string(),
        };
        format!("({:?}, include_bytes!({:?}), {:?}, {}, {})", a.rel, a.path.to_string_lossy(), a.digest, inc(&a.gz), inc(&a.br))
    };
    let mut code = String::from(
        "/// Generated by build.rs from static/assets and static/index.html:\n\
         /// (path, bytes, first 32 hex digits of their SHA-256, gzip copy, brotli copy).\n\
         pub static ASSETS: &[Generated] = &[\n",
    );
    for a in &done {
        code.push_str(&format!("    {},\n", entry(a)));
    }
    code.push_str("];\n");
    code.push_str(&format!("pub static INDEX: Generated = {};\n", entry(&index)));
    code.push_str(&format!("/// The service worker of this build (static/sw.js as build.rs filled it in).\npub static SW: Generated = {};\n", entry(&sw)));
    code.push_str(&format!("/// The worker that removes itself (static/sw-off.js).\npub static SW_OFF: Generated = {};\n", entry(&sw_off)));
    code.push_str(&format!("/// The identity of the service worker: the asset version and the page's digest in one.\npub static SW_SHELL: &str = {shell:?};\n"));
    code.push_str(&format!("/// Every address the service worker keeps, `/` first.\npub static SW_PRECACHE: &[&str] = &{precache:?};\n"));
    code.push_str(&format!("/// The asset version in `/assets/v/<version>/...` (build.rs).\npub static ASSET_VERSION: &str = {version:?};\n"));
    code.push_str(&format!("/// The stylesheets concatenated into `css/app.css`, in cascade order.\npub static CORE_CSS: &[&str] = &{core_css:?};\n"));
    write_if_changed(&out_dir.join("assets.rs"), code.as_bytes());
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into()));
    embed_assets(&manifest_dir);
    // the sample recipes: what the import reads (the README is for people)
    embed_dir(&manifest_dir, "samples", "samples.rs", "SAMPLES", |rel| !rel.ends_with(".md"));

    let (sha, dirty) = match env_nonempty("SIMMER_GIT_SHA") {
        Some(sha) => {
            let dirty = env_nonempty("SIMMER_GIT_DIRTY").unwrap_or_else(|| UNKNOWN.into());
            (sha, dirty)
        }
        None => match git(&manifest_dir, &["rev-parse", "HEAD"]).filter(|s| is_sha(s)) {
            Some(sha) => {
                watch_git(&manifest_dir);
                // untracked files count: sqlx::migrate! embeds every file in migrations/
                let dirty = match git(&manifest_dir, &["status", "--porcelain"]) {
                    Some(s) => (!s.is_empty()).to_string(),
                    None => UNKNOWN.into(),
                };
                (sha, dirty)
            }
            None => (UNKNOWN.into(), UNKNOWN.into()),
        },
    };
    let short = if is_sha(&sha) { sha[..12].to_string() } else { sha.clone() };

    let build_time = env_nonempty("SIMMER_BUILD_TIME").unwrap_or_else(|| {
        let secs = env_nonempty("SOURCE_DATE_EPOCH").and_then(|s| s.parse::<i64>().ok()).unwrap_or_else(|| {
            SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
        });
        rfc3339(secs)
    });

    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| UNKNOWN.into());
    let dirty_note = match dirty.as_str() {
        "false" => "",
        "true" => ", dirty",
        _ => ", dirty unknown",
    };
    let long = format!("{pkg_version} (commit {short}{dirty_note}, built {build_time})");

    println!("cargo:rustc-env=SIMMER_GIT_SHA={sha}");
    println!("cargo:rustc-env=SIMMER_GIT_SHA_SHORT={short}");
    println!("cargo:rustc-env=SIMMER_GIT_DIRTY={dirty}");
    println!("cargo:rustc-env=SIMMER_BUILD_TIME={build_time}");
    println!("cargo:rustc-env=SIMMER_LONG_VERSION={long}");
}
