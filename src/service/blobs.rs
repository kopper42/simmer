//! Reading Git blobs by sha: the `git cat-file --batch` session ([`CatFile`]), the pool of
//! persistent sessions the picture routes and the indexer share ([`BlobPool`]), its byte cache,
//! and the one-shot stream used for large pictures. docs/IMAGES.md ("Serving") describes it
//! for operators.
//!
//! Rules of the pool (each one is covered by a test at the end of this file):
//!
//! * A worker is leased to one read at a time. At most `workers` reads run at once; up to
//!   [`QUEUE_MAX`] more wait; beyond that a read fails with 503 `unavailable` at once. Every
//!   read (waiting included) has [`READ_TIMEOUT`].
//! * The `<sha> <type> <size>` header is parsed before any content. Content over the caller's
//!   cap is never read: the worker is killed and the next read starts a new one.
//! * A worker goes back to the pool only when it is in step, that is when the whole declared
//!   body and its newline were consumed. After a prefix read the rest is drained when it is at
//!   most [`DRAIN_MAX`], else the worker is killed. A read that is cancelled, times out, or
//!   fails part-way drops its lease with the worker still out of step, and dropping kills it
//!   (`kill_on_drop`), so leftover bytes are never parsed as the next header. A caller that
//!   knows the size from the tree listing ([`BlobPool::read_prefix_sized`]) reads the prefix
//!   of such a large blob from a one-shot process instead, and the worker is not lost.
//! * An unexpected `missing` or a broken pipe (EOF, crash) on a reused worker kills it and
//!   retries once on a new one: a repack after a fetch can delete pack files a long-lived
//!   worker still has open. An idle worker whose repository directory was replaced (a new
//!   clone at the same path) is not reused once that is seen: the directory's identity is
//!   checked (a `stat`) at most once per [`ORIGIN_RECHECK`], not on every read.
//! * The cache holds bytes only, keyed by the immutable blob sha. Which path may be served,
//!   and whether it exists at the indexed commit, is decided by the caller on every request.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::{AppError, AppResult};

/// Reads waiting for a worker beyond the running ones; more fail at once (503).
pub const QUEUE_MAX: usize = 64;
/// Time for one read, from asking for a worker to the last byte (the one-shot reader this
/// replaces had the same limit).
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// After a prefix read, a remainder up to this size is read and dropped to keep the worker;
/// a larger remainder kills it instead.
pub const DRAIN_MAX: u64 = 1024 * 1024;
/// Largest blob one cache entry may hold (also limited to a quarter of the cache): the
/// largest picture `serve_image` reads into memory (`STREAM_ABOVE`), so every buffered
/// picture can be kept.
pub const CACHE_ITEM_MAX: usize = 1024 * 1024;
/// How long a check of the repository directory's identity (a `stat`) is believed before a
/// lease checks again: a new clone at the same path is noticed within this time (a read
/// that meets it meanwhile is retried on a new worker as for a repack).
const ORIGIN_RECHECK: Duration = Duration::from_secs(1);
/// One-shot streams (large pictures) running at once; more wait within [`READ_TIMEOUT`].
pub const STREAMS_MAX: usize = 8;
/// `core.deltaBaseCacheLimit` of a pool worker. Git's default (96 MiB) is per process and a
/// worker lives long, so it is kept small for the 512 MB deployment.
const WORKER_DELTA_CACHE: &str = "core.deltaBaseCacheLimit=16m";

/// Git processes started by the pool and its streams since the process started (for tests
/// and measurements).
pub static SPAWNS: AtomicUsize = AtomicUsize::new(0);

// ----- one session ------------------------------------------------------------------------

/// The header git prints for one requested object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Header {
    /// `<spec> missing` (or `ambiguous`): nothing follows.
    Missing,
    /// `<sha> <type> <size>`: `size` bytes and a newline follow.
    Object { kind: String, size: u64 },
}

/// One `git cat-file --batch` process, fed one object name at a time. Any error from its
/// methods means the session is out of step and must not be used again.
pub(super) struct CatFile {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    out: tokio::io::BufReader<tokio::process::ChildStdout>,
}

impl CatFile {
    pub(super) fn start(dir: &Path) -> AppResult<Self> {
        Self::start_with(dir, &[])
    }

    fn start_with(dir: &Path, config: &[&str]) -> AppResult<Self> {
        use std::process::Stdio;
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("-C").arg(dir);
        for c in config {
            cmd.args(["-c", c]);
        }
        let mut child = cmd
            .args(["cat-file", "--batch"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
        let stdin = child.stdin.take().ok_or_else(|| AppError::Git("no stdin for git cat-file".into()))?;
        let out = tokio::io::BufReader::new(child.stdout.take().ok_or_else(|| AppError::Git("no stdout for git cat-file".into()))?);
        Ok(CatFile { child, stdin, out })
    }

    /// Ask for `spec` and read its header line (at most 512 bytes).
    pub(super) async fn header(&mut self, spec: &str) -> AppResult<Header> {
        if spec.contains(['\n', '\r', '\0']) {
            return Err(AppError::Git("object name with a line break".into()));
        }
        self.stdin.write_all(format!("{spec}\n").as_bytes()).await?;
        self.stdin.flush().await?;
        let mut line = Vec::new();
        (&mut self.out).take(512).read_until(b'\n', &mut line).await?;
        if line.is_empty() {
            return Err(AppError::Git("git cat-file ended early".into()));
        }
        if line.pop() != Some(b'\n') {
            return Err(AppError::Git("bad git cat-file header".into()));
        }
        let line = std::str::from_utf8(&line).map_err(|_| AppError::Git("bad git cat-file header".into()))?;
        let parts: Vec<&str> = line.split(' ').collect();
        match parts.as_slice() {
            [_, "missing"] | [_, "ambiguous"] => Ok(Header::Missing),
            [_, kind, size] => {
                let size = size.parse().map_err(|_| AppError::Git("bad git cat-file header".into()))?;
                Ok(Header::Object { kind: kind.to_string(), size })
            }
            _ => Err(AppError::Git("bad git cat-file header".into())),
        }
    }

    /// Append exactly `n` content bytes to `buf`.
    pub(super) async fn read_into(&mut self, n: u64, buf: &mut Vec<u8>) -> AppResult<()> {
        let got = (&mut self.out).take(n).read_to_end(buf).await?;
        if (got as u64) < n {
            return Err(AppError::Git("git cat-file ended early".into()));
        }
        Ok(())
    }

    /// Consume `n` remaining content bytes and the newline after the content.
    pub(super) async fn finish(&mut self, n: u64) -> AppResult<()> {
        let skipped = tokio::io::copy(&mut (&mut self.out).take(n), &mut tokio::io::sink()).await?;
        let nl = self.out.read_u8().await?;
        if skipped < n || nl != b'\n' {
            return Err(AppError::Git("git cat-file is out of step".into()));
        }
        Ok(())
    }

    /// The blob at `spec` (`None`: missing, not a blob, or larger than `cap`; skipped so the
    /// session stays in step). Used by short-lived sessions (identity resolution).
    pub(super) async fn read(&mut self, spec: &str, cap: usize) -> AppResult<Option<Vec<u8>>> {
        match self.header(spec).await? {
            Header::Missing => Ok(None),
            Header::Object { kind, size } if kind != "blob" || size > cap as u64 => {
                self.finish(size).await?;
                Ok(None)
            }
            Header::Object { size, .. } => {
                let mut buf = Vec::with_capacity(size as usize);
                self.read_into(size, &mut buf).await?;
                self.finish(0).await?;
                Ok(Some(buf))
            }
        }
    }

    pub(super) async fn close(mut self) {
        drop(self.stdin);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
    }

    #[cfg(test)]
    fn pid(&self) -> Option<u32> {
        self.child.id()
    }
}

// ----- the byte cache ---------------------------------------------------------------------

/// Least-recently-used blob bytes by sha, bounded by total size.
struct ByteCache {
    max_bytes: usize,
    item_max: usize,
    used: usize,
    tick: u64,
    // keys shared between both maps; a lookup by `&str` allocates nothing
    map: HashMap<Arc<str>, (Bytes, u64)>,
    order: BTreeMap<u64, Arc<str>>,
}

impl ByteCache {
    fn new(max_bytes: usize) -> Self {
        ByteCache { max_bytes, item_max: CACHE_ITEM_MAX.min(max_bytes / 4), used: 0, tick: 0, map: HashMap::new(), order: BTreeMap::new() }
    }

    fn get(&mut self, sha: &str) -> Option<Bytes> {
        let (b, t) = self.map.get_mut(sha)?;
        let key = self.order.remove(t)?;
        self.tick += 1;
        *t = self.tick;
        self.order.insert(self.tick, key);
        Some(b.clone())
    }

    fn put(&mut self, sha: &str, b: Bytes) {
        if b.len() > self.item_max || self.map.contains_key(sha) {
            return;
        }
        while self.used + b.len() > self.max_bytes {
            let Some((_, old)) = self.order.pop_first() else { break };
            if let Some((ob, _)) = self.map.remove(&old) {
                self.used -= ob.len();
            }
        }
        self.tick += 1;
        self.used += b.len();
        let key: Arc<str> = Arc::from(sha);
        self.order.insert(self.tick, key.clone());
        self.map.insert(key, (b, self.tick));
    }
}

// ----- the pool ---------------------------------------------------------------------------

/// Identity of the repository's Git directory, to notice a new clone at the same path.
fn git_dir_id(dir: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(dir.join(".git")).or_else(|_| std::fs::metadata(dir)).ok()?;
    Some((m.dev(), m.ino()))
}

struct Worker {
    cat: CatFile,
    origin: Option<(u64, u64)>,
}

/// What one read found.
enum Outcome {
    Missing,
    NotBlob,
    TooLarge,
    Bytes(Vec<u8>),
}

#[derive(Clone, Copy)]
enum Op {
    /// The whole blob, at most `cap` bytes.
    Full { cap: u64 },
    /// The first `n` bytes.
    Prefix { n: u64 },
}

/// Persistent `git cat-file --batch` workers for one repository, and the byte cache.
pub struct BlobPool {
    dir: PathBuf,
    idle: Mutex<Vec<Worker>>,
    slots: Arc<Semaphore>,
    waiting: AtomicUsize,
    streams: Arc<Semaphore>,
    cache: Mutex<ByteCache>,
    /// The last [`git_dir_id`] seen and when it was read ([`ORIGIN_RECHECK`]).
    origin: Mutex<Option<(Instant, Option<(u64, u64)>)>>,
}

/// A worker leased to one read. Dropped without [`Lease::release`] (an error, a cancelled or
/// timed-out read), the worker is killed.
struct Lease<'a> {
    pool: &'a BlobPool,
    worker: Option<Worker>,
    fresh: bool,
    _permit: OwnedSemaphorePermit,
}

impl Lease<'_> {
    fn cat(&mut self) -> &mut CatFile {
        &mut self.worker.as_mut().expect("leased worker").cat
    }

    /// Kill the worker and start a new one.
    fn respawn(&mut self) -> AppResult<()> {
        self.worker = None;
        self.worker = Some(self.pool.spawn()?);
        self.fresh = true;
        Ok(())
    }

    /// The worker is in step: back to the pool.
    fn release(mut self) {
        if let Some(w) = self.worker.take() {
            self.pool.idle.lock().unwrap().push(w);
        }
    }
}

/// Decrements the waiting count when a read stops waiting (also when it is cancelled).
struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn valid_sha(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

impl BlobPool {
    /// `workers` persistent processes at most (started on demand), `cache_bytes` of cache
    /// (0: no cache).
    pub fn new(dir: &Path, workers: usize, cache_bytes: usize) -> Self {
        BlobPool {
            dir: dir.to_path_buf(),
            idle: Mutex::new(vec![]),
            slots: Arc::new(Semaphore::new(workers.max(1))),
            waiting: AtomicUsize::new(0),
            streams: Arc::new(Semaphore::new(STREAMS_MAX)),
            cache: Mutex::new(ByteCache::new(cache_bytes)),
            origin: Mutex::new(None),
        }
    }

    /// Identity of the repository directory, read again (a `stat`) at most once per
    /// [`ORIGIN_RECHECK`] unless `fresh` (a new process is started anyway, which costs far
    /// more than the `stat`). Keeps a synchronous `stat` off the async worker on most reads.
    fn origin(&self, fresh: bool) -> Option<(u64, u64)> {
        let now = Instant::now();
        if !fresh
            && let Some((at, id)) = *self.origin.lock().unwrap()
            && now.duration_since(at) < ORIGIN_RECHECK
        {
            return id;
        }
        let id = git_dir_id(&self.dir);
        *self.origin.lock().unwrap() = Some((now, id));
        id
    }

    fn spawn(&self) -> AppResult<Worker> {
        SPAWNS.fetch_add(1, Ordering::Relaxed);
        let origin = self.origin(true);
        Ok(Worker { cat: CatFile::start_with(&self.dir, &[WORKER_DELTA_CACHE])?, origin })
    }

    async fn lease(&self) -> AppResult<Lease<'_>> {
        let permit = match self.slots.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(_) => {
                if self.waiting.fetch_add(1, Ordering::Relaxed) >= QUEUE_MAX {
                    self.waiting.fetch_sub(1, Ordering::Relaxed);
                    return Err(AppError::Unavailable("too many pictures are being read at once; try again".into()));
                }
                let _w = Waiting(&self.waiting);
                self.slots.clone().acquire_owned().await.map_err(|_| AppError::Internal("blob pool closed".into()))?
            }
        };
        let origin = self.origin(false);
        let reused = loop {
            let w = self.idle.lock().unwrap().pop();
            match w {
                Some(w) if w.origin == origin => break Some(w),
                Some(_) => continue, // a new clone replaced the repository: drop (kill) it
                None => break None,
            }
        };
        let fresh = reused.is_none();
        let worker = match reused {
            Some(w) => w,
            None => self.spawn()?,
        };
        Ok(Lease { pool: self, worker: Some(worker), fresh, _permit: permit })
    }

    /// One read on `cat`. The flag says whether the session is still in step.
    async fn run_once(cat: &mut CatFile, sha: &str, op: Op) -> AppResult<(Outcome, bool)> {
        match cat.header(sha).await? {
            Header::Missing => Ok((Outcome::Missing, true)),
            Header::Object { kind, size } if kind != "blob" => {
                if size <= DRAIN_MAX {
                    cat.finish(size).await?;
                    Ok((Outcome::NotBlob, true))
                } else {
                    Ok((Outcome::NotBlob, false))
                }
            }
            Header::Object { size, .. } => match op {
                Op::Full { cap } if size > cap => Ok((Outcome::TooLarge, false)),
                Op::Full { .. } => {
                    let mut buf = Vec::with_capacity(size as usize);
                    cat.read_into(size, &mut buf).await?;
                    cat.finish(0).await?;
                    Ok((Outcome::Bytes(buf), true))
                }
                Op::Prefix { n } => {
                    let k = n.min(size);
                    let mut buf = Vec::with_capacity(k as usize);
                    cat.read_into(k, &mut buf).await?;
                    let rest = size - k;
                    if rest <= DRAIN_MAX {
                        cat.finish(rest).await?;
                        Ok((Outcome::Bytes(buf), true))
                    } else {
                        Ok((Outcome::Bytes(buf), false))
                    }
                }
            },
        }
    }

    async fn op_untimed(&self, sha: &str, op: Op) -> AppResult<Outcome> {
        let mut lease = self.lease().await?;
        let mut retried = false;
        loop {
            let reused = !lease.fresh;
            let r = Self::run_once(lease.cat(), sha, op).await;
            match r {
                Ok((Outcome::Missing, _)) if reused && !retried => {
                    // a live worker may hold pack files a repack has since deleted
                    retried = true;
                    lease.respawn()?;
                }
                Err(e) if reused && !retried => {
                    tracing::debug!(error = %e, "git cat-file worker failed; retrying on a new one");
                    retried = true;
                    lease.respawn()?;
                }
                Ok((out, true)) => {
                    lease.release();
                    return Ok(out);
                }
                Ok((out, false)) => return Ok(out), // the lease drops and kills the worker
                Err(e) => return Err(e),
            }
        }
    }

    async fn op(&self, sha: &str, op: Op) -> AppResult<Outcome> {
        tokio::time::timeout(READ_TIMEOUT, self.op_untimed(sha, op)).await.map_err(|_| AppError::Git("git cat-file timed out".into()))?
    }

    /// The whole blob, when it exists, is a blob and is at most `cap` bytes. With `cache`, a
    /// small blob is kept in (and served from) the cache.
    pub async fn read(&self, sha: &str, cap: u64, cache: bool) -> AppResult<Option<Bytes>> {
        if !valid_sha(sha) {
            return Ok(None);
        }
        if let Some(b) = self.cache.lock().unwrap().get(sha) {
            return Ok((b.len() as u64 <= cap).then_some(b));
        }
        match self.op(sha, Op::Full { cap }).await? {
            Outcome::Bytes(v) => {
                let b = Bytes::from(v);
                if cache {
                    self.cache.lock().unwrap().put(sha, b.clone());
                }
                Ok(Some(b))
            }
            _ => Ok(None),
        }
    }

    /// The first `n` bytes of the blob (all of it when shorter); `None` when it is missing or
    /// not a blob.
    pub async fn read_prefix(&self, sha: &str, n: usize) -> AppResult<Option<Vec<u8>>> {
        if !valid_sha(sha) {
            return Ok(None);
        }
        if let Some(b) = self.cache.lock().unwrap().get(sha) {
            return Ok(Some(b[..n.min(b.len())].to_vec()));
        }
        match self.op(sha, Op::Prefix { n: n as u64 }).await? {
            Outcome::Bytes(v) => Ok(Some(v)),
            _ => Ok(None),
        }
    }

    /// [`Self::read_prefix`] for a blob whose size the caller knows from the tree listing
    /// (`size`, `None` when unknown). A blob whose rest after `n` bytes is larger than
    /// [`DRAIN_MAX`] would cost a pool worker (killed, since it cannot be drained): its prefix
    /// is read from a one-shot `git cat-file blob` instead, which is stopped (killed and
    /// reaped) once `n` bytes are in, so the persistent workers stay alive while the indexer
    /// reads the headers of many large pictures.
    pub async fn read_prefix_sized(&self, sha: &str, size: Option<u64>, n: usize) -> AppResult<Option<Vec<u8>>> {
        match size {
            Some(size) if size.saturating_sub(n as u64) > DRAIN_MAX => {}
            _ => return self.read_prefix(sha, n).await,
        }
        if !valid_sha(sha) {
            return Ok(None);
        }
        if let Some(b) = self.cache.lock().unwrap().get(sha) {
            return Ok(Some(b[..n.min(b.len())].to_vec()));
        }
        let work = async {
            use std::process::Stdio;
            let _permit = self.streams.clone().acquire_owned().await.map_err(|_| AppError::Internal("blob pool closed".into()))?;
            SPAWNS.fetch_add(1, Ordering::Relaxed);
            let mut child = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&self.dir)
                .args(["cat-file", "blob", sha])
                .env("GIT_TERMINAL_PROMPT", "0")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
            let mut out = child.stdout.take().ok_or_else(|| AppError::Git("no stdout for git cat-file".into()))?;
            let mut head = Vec::with_capacity(n);
            let read = (&mut out).take(n as u64).read_to_end(&mut head).await;
            // the rest is not wanted: stop git and reap it
            drop(out);
            let _ = child.start_kill();
            let _ = child.wait().await;
            read?;
            // nothing at all: missing, or not a blob (git said so on stderr)
            Ok(if head.is_empty() { None } else { Some(head) })
        };
        tokio::time::timeout(READ_TIMEOUT, work).await.map_err(|_| AppError::Git("git cat-file timed out".into()))?
    }

    /// A large blob of known `size` as a stream from its own `git cat-file blob` (a slow
    /// client must not hold a pool worker). The first bytes are read before this returns
    /// (`head`, for checking the type); `None` when git gives nothing. The stream ends with an
    /// error if git gives fewer than `size` bytes or the read takes longer than
    /// [`READ_TIMEOUT`].
    pub async fn stream(&self, sha: &str, size: u64) -> AppResult<Option<BlobStream>> {
        use std::process::Stdio;
        if !valid_sha(sha) {
            return Ok(None);
        }
        let deadline = tokio::time::Instant::now() + READ_TIMEOUT;
        let work = async {
            let permit = self.streams.clone().acquire_owned().await.map_err(|_| AppError::Internal("blob pool closed".into()))?;
            SPAWNS.fetch_add(1, Ordering::Relaxed);
            let mut child = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&self.dir)
                .args(["cat-file", "blob", sha])
                .env("GIT_TERMINAL_PROMPT", "0")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
            let mut out = child.stdout.take().ok_or_else(|| AppError::Git("no stdout for git cat-file".into()))?;
            let mut head = Vec::with_capacity(64);
            (&mut out).take(64.min(size)).read_to_end(&mut head).await?;
            if head.is_empty() {
                return Ok(None);
            }
            let left = size.saturating_sub(head.len() as u64);
            Ok(Some(BlobStream { head, size, rest: out, left, _child: child, _permit: permit, deadline: Box::pin(tokio::time::sleep_until(deadline)) }))
        };
        tokio::time::timeout_at(deadline, work).await.map_err(|_| AppError::Git("git cat-file timed out".into()))?
    }

    /// Workers waiting in the pool (tests).
    #[cfg(test)]
    fn idle_pids(&self) -> Vec<u32> {
        self.idle.lock().unwrap().iter().filter_map(|w| w.cat.pid()).collect()
    }
}

/// A blob being streamed from git: `head` (already read) followed by the [`AsyncRead`] of the
/// remaining `size - head.len()` bytes.
pub struct BlobStream {
    pub head: Vec<u8>,
    pub size: u64,
    rest: tokio::process::ChildStdout,
    left: u64,
    _child: tokio::process::Child,
    _permit: OwnedSemaphorePermit,
    deadline: Pin<Box<tokio::time::Sleep>>,
}

impl AsyncRead for BlobStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        if this.left == 0 {
            return Poll::Ready(Ok(()));
        }
        if this.deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "git cat-file timed out")));
        }
        let max = (this.left.min(buf.remaining() as u64)) as usize;
        let mut sub = buf.take(max);
        match Pin::new(&mut this.rest).poll_read(cx, &mut sub) {
            Poll::Ready(Ok(())) => {
                let n = sub.filled().len();
                if n == 0 {
                    return Poll::Ready(Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "git cat-file ended early")));
                }
                // `sub` wrote into `buf`'s unfilled part
                unsafe { buf.assume_init(n) };
                buf.advance(n);
                this.left -= n as u64;
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A repository with blobs of the given contents; returns (dir, shas).
    fn repo(contents: &[Vec<u8>]) -> (tempfile::TempDir, Vec<String>) {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q"]);
        let shas = contents
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let f = tmp.path().join(format!("f{i}"));
                std::fs::write(&f, c).unwrap();
                git(tmp.path(), &["hash-object", "-w", f.to_str().unwrap()])
            })
            .collect();
        (tmp, shas)
    }

    fn data(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    #[tokio::test]
    async fn a_cancelled_read_does_not_desync_the_next_lookup() {
        // the rest after the prefix is small enough to be drained, so only the cancellation
        // can take the worker out of step
        let mid = data(900 * 1024, 1);
        let small = data(1000, 2);
        let big = data(3 * 1024 * 1024, 3);
        let (tmp, shas) = repo(&[mid.clone(), small.clone(), big.clone()]);
        let pool = BlobPool::new(tmp.path(), 1, 0);
        assert_eq!(pool.read(&shas[1], 1 << 20, false).await.unwrap().unwrap(), small);
        let first = pool.idle_pids();
        assert_eq!(first.len(), 1);
        for full in [false, true] {
            {
                let fut: Pin<Box<dyn Future<Output = _> + Send + '_>> =
                    if full { Box::pin(async { pool.read(&shas[0], 1 << 22, false).await.map(|o| o.map(|b| b.to_vec())) }) } else { Box::pin(pool.read_prefix(&shas[0], 64 * 1024)) };
                assert!(poll_twice(fut).await.is_none(), "the read finished before it could be cancelled");
            }
            // the worker was killed, not returned out of step
            assert!(pool.idle_pids().is_empty());
            assert_eq!(pool.read(&shas[1], 1 << 20, false).await.unwrap().unwrap(), small);
            assert_eq!(pool.read_prefix(&shas[0], 10).await.unwrap().unwrap(), mid[..10]);
        }
        assert_ne!(pool.idle_pids(), first);
        // an uncancelled prefix read drains a small rest and keeps the worker...
        let before = pool.idle_pids();
        assert_eq!(pool.read_prefix(&shas[0], 64 * 1024).await.unwrap().unwrap(), mid[..64 * 1024]);
        assert_eq!(pool.idle_pids(), before, "a drained worker is reused");
        assert_eq!(pool.read(&shas[1], 1 << 20, false).await.unwrap().unwrap(), small);
        // ...and kills it when the rest is larger than DRAIN_MAX
        assert_eq!(pool.read_prefix(&shas[2], 16).await.unwrap().unwrap(), big[..16]);
        assert!(pool.idle_pids().is_empty());
        assert_eq!(pool.read(&shas[1], 1 << 20, false).await.unwrap().unwrap(), small);
    }

    #[tokio::test]
    async fn a_sized_prefix_of_a_large_blob_keeps_the_worker() {
        let big = data(3 * 1024 * 1024, 11);
        let small = data(1000, 12);
        let (tmp, shas) = repo(&[big.clone(), small.clone()]);
        let pool = BlobPool::new(tmp.path(), 1, 0);
        assert_eq!(pool.read(&shas[1], 1 << 20, false).await.unwrap().unwrap(), small);
        let pid = pool.idle_pids();
        let size = Some(big.len() as u64);
        for _ in 0..3 {
            assert_eq!(pool.read_prefix_sized(&shas[0], size, 64 * 1024).await.unwrap().unwrap(), big[..64 * 1024]);
        }
        assert_eq!(pool.idle_pids(), pid, "the pool's worker was not used, so not killed");
        // a small blob (or an unknown size) still goes through the pool
        assert_eq!(pool.read_prefix_sized(&shas[1], Some(1000), 16).await.unwrap().unwrap(), small[..16]);
        assert_eq!(pool.read_prefix_sized(&shas[0], None, 16).await.unwrap().unwrap(), big[..16]);
        assert!(pool.idle_pids().is_empty(), "without a size the large rest kills the worker, as before");
        assert!(pool.read_prefix_sized("0123456789abcdef0123456789abcdef01234567", Some(5 << 20), 16).await.unwrap().is_none());
    }

    /// Poll a future, let git write into the pipe, poll it again; `Some` when it finished.
    async fn poll_twice<F: Future + Unpin>(mut f: F) -> Option<F::Output> {
        let mut out = None;
        for i in 0..2 {
            if i > 0 {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            std::future::poll_fn(|cx| {
                if out.is_none()
                    && let Poll::Ready(v) = Pin::new(&mut f).poll(cx)
                {
                    out = Some(v);
                }
                Poll::Ready(())
            })
            .await;
        }
        out
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_prefix_and_full_reads_get_their_own_bytes() {
        let blobs: Vec<Vec<u8>> = (0..12).map(|i| data(50_000 + i * 70_001, i as u8)).collect();
        let (tmp, shas) = repo(&blobs);
        let pool = Arc::new(BlobPool::new(tmp.path(), 2, 0));
        let mut tasks = vec![];
        // 5 rounds of 12: at most 60 reads at once, within the 2 slots plus QUEUE_MAX waiting,
        // so a slow machine (where none has finished before the last starts) never sees a 503
        const _: () = assert!(5 * 12 <= 2 + QUEUE_MAX);
        for round in 0..5 {
            for (i, sha) in shas.iter().enumerate() {
                let (pool, sha, want) = (pool.clone(), sha.clone(), blobs[i].clone());
                tasks.push(tokio::spawn(async move {
                    if (i + round) % 2 == 0 {
                        assert_eq!(pool.read(&sha, 1 << 24, false).await.unwrap().unwrap(), want);
                    } else {
                        assert_eq!(pool.read_prefix(&sha, 4096).await.unwrap().unwrap(), want[..4096]);
                    }
                }));
            }
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert!(pool.idle_pids().len() <= 2);
    }

    #[tokio::test]
    async fn a_missing_object_is_none_and_keeps_the_pool_usable() {
        let small = data(100, 3);
        let (tmp, shas) = repo(&[small.clone()]);
        let pool = BlobPool::new(tmp.path(), 1, 0);
        let absent = "0123456789abcdef0123456789abcdef01234567";
        // on a fresh worker "missing" is believed; on a reused one it is retried on a new one
        assert!(pool.read(absent, 1 << 20, false).await.unwrap().is_none());
        let pid = pool.idle_pids();
        assert!(pool.read(absent, 1 << 20, false).await.unwrap().is_none());
        assert_ne!(pool.idle_pids(), pid, "a reused worker was replaced and the read retried");
        assert!(pool.read_prefix(absent, 10).await.unwrap().is_none());
        assert!(pool.read("not-a-sha", 1 << 20, false).await.unwrap().is_none());
        // a tree is not a blob
        let tree = git(tmp.path(), &["write-tree"]);
        assert!(pool.read(&tree, 1 << 20, false).await.unwrap().is_none());
        assert_eq!(pool.read(&shas[0], 1 << 20, false).await.unwrap().unwrap(), small);
        assert_eq!(pool.idle_pids().len(), 1);
    }

    #[tokio::test]
    async fn a_crashed_worker_is_replaced_and_the_read_retried() {
        let small = data(5000, 4);
        let (tmp, shas) = repo(&[small.clone()]);
        let pool = BlobPool::new(tmp.path(), 1, 0);
        assert!(pool.read(&shas[0], 1 << 20, false).await.unwrap().is_some());
        let pid = pool.idle_pids()[0];
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(pool.read(&shas[0], 1 << 20, false).await.unwrap().unwrap(), small);
        let now = pool.idle_pids();
        assert_eq!(now.len(), 1);
        assert_ne!(now[0], pid);
    }

    #[tokio::test]
    async fn an_oversized_blob_is_never_read_and_its_worker_is_replaced() {
        let big = data(2 * 1024 * 1024, 5);
        let small = data(10, 6);
        let (tmp, shas) = repo(&[big, small.clone()]);
        let pool = BlobPool::new(tmp.path(), 1, 0);
        assert!(pool.read(&shas[1], 100, false).await.unwrap().is_some());
        let pid = pool.idle_pids()[0];
        assert!(pool.read(&shas[0], 1024 * 1024, false).await.unwrap().is_none());
        assert!(pool.idle_pids().is_empty(), "the worker that saw the oversized header was killed");
        assert_eq!(pool.read(&shas[1], 100, false).await.unwrap().unwrap(), small);
        assert_ne!(pool.idle_pids()[0], pid);
    }

    #[tokio::test]
    async fn a_repack_or_a_new_clone_does_not_break_reads() {
        let a = data(20_000, 7);
        let (tmp, shas) = repo(&[a.clone()]);
        let pool = BlobPool::new(tmp.path(), 1, 0);
        assert!(pool.read(&shas[0], 1 << 20, false).await.unwrap().is_some());
        // pack, drop the loose copy: the live worker's view may be stale; reads still work
        git(tmp.path(), &["add", "-A"]);
        git(tmp.path(), &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "x"]);
        git(tmp.path(), &["repack", "-a", "-d", "-q"]);
        git(tmp.path(), &["prune-packed"]);
        assert_eq!(pool.read(&shas[0], 1 << 20, false).await.unwrap().unwrap(), a);
        // a new repository at the same path: the idle worker is not reused
        let pid = pool.idle_pids()[0];
        let b = data(30_000, 8);
        let other = tempfile::tempdir().unwrap();
        git(other.path(), &["init", "-q"]);
        std::fs::write(other.path().join("g"), &b).unwrap();
        let sb = git(other.path(), &["hash-object", "-w", "g"]);
        // the old directory stays alive elsewhere, so the new one cannot reuse its inode
        std::fs::rename(tmp.path().join(".git"), other.path().join("old.git")).unwrap();
        std::fs::rename(other.path().join(".git"), tmp.path().join(".git")).unwrap();
        // the directory's identity is believed for ORIGIN_RECHECK; after that it is seen
        tokio::time::sleep(ORIGIN_RECHECK + Duration::from_millis(50)).await;
        assert_eq!(pool.read(&sb, 1 << 20, false).await.unwrap().unwrap(), b);
        assert_ne!(pool.idle_pids()[0], pid);
        assert!(pool.read(&shas[0], 1 << 20, false).await.unwrap().is_none(), "the old clone's blob is gone");
    }

    #[tokio::test]
    async fn the_cache_serves_small_blobs_and_stays_within_its_size() {
        let blobs: Vec<Vec<u8>> = (0..6).map(|i| data(100_000, i)).collect();
        let (tmp, shas) = repo(&blobs);
        let pool = BlobPool::new(tmp.path(), 1, 400_000);
        for (i, s) in shas.iter().enumerate() {
            assert_eq!(pool.read(s, 1 << 20, true).await.unwrap().unwrap(), blobs[i]);
        }
        {
            let c = pool.cache.lock().unwrap();
            assert!(c.used <= 400_000 && c.map.len() == 4, "{} bytes in {} entries", c.used, c.map.len());
        }
        let pid = pool.idle_pids()[0];
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        // the most recent entries come from the cache, without the (dead) worker
        assert_eq!(pool.read(&shas[5], 1 << 20, true).await.unwrap().unwrap(), blobs[5]);
        assert_eq!(pool.read_prefix(&shas[4], 3).await.unwrap().unwrap(), blobs[4][..3]);
        assert_eq!(pool.idle_pids(), vec![pid]);
        // an entry over the item limit (a quarter of the cache) is not kept
        let mut c = ByteCache::new(400_000);
        c.put("x", Bytes::from(vec![0u8; 100_001]));
        assert!(c.map.is_empty());
    }

    #[tokio::test]
    async fn a_large_blob_streams_through_its_own_process() {
        let big = data(1_500_000, 9);
        let (tmp, shas) = repo(&[big.clone()]);
        let pool = BlobPool::new(tmp.path(), 1, 0);
        let mut s = pool.stream(&shas[0], big.len() as u64).await.unwrap().unwrap();
        let mut all = s.head.clone();
        s.read_to_end(&mut all).await.unwrap();
        assert_eq!(all, big);
        // a size larger than the blob ends with an error, not silently short
        let mut s = pool.stream(&shas[0], big.len() as u64 + 10).await.unwrap().unwrap();
        let mut all = s.head.clone();
        assert!(s.read_to_end(&mut all).await.is_err());
        assert!(pool.stream("0123456789abcdef0123456789abcdef01234567", 100).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_queue_is_bounded() {
        let (tmp, shas) = repo(&[data(10, 1)]);
        let pool = Arc::new(BlobPool::new(tmp.path(), 1, 0));
        // hold the only slot, fill the queue, then one more is refused at once
        let held = pool.lease().await.unwrap();
        let mut waiters = vec![];
        for _ in 0..QUEUE_MAX {
            let (p, s) = (pool.clone(), shas[0].clone());
            waiters.push(tokio::spawn(async move { p.read(&s, 100, false).await }));
        }
        while pool.waiting.load(Ordering::Relaxed) < QUEUE_MAX {
            tokio::task::yield_now().await;
        }
        assert!(matches!(pool.read(&shas[0], 100, false).await, Err(AppError::Unavailable(_))));
        held.release();
        for w in waiters {
            assert!(w.await.unwrap().unwrap().is_some());
        }
        assert_eq!(pool.waiting.load(Ordering::Relaxed), 0);
    }
}
