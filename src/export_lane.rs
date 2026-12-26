//! The export lane: every download of the whole collection (`GET /api/export` as a zip or as
//! JSON, `GET /api/backup/export`, `GET /api/backup/export/full`) and of a selection
//! (`POST /api/backup/export`) goes through here (docs/BACKUP.md, "Limits of the export").
//!
//! An export writes the collection, pictures included, to an unnamed temporary file in the
//! staging directory and streams it. Without limits a client
//! that opens many connections, reads the headers and then stops reading keeps one such file
//! per connection alive and fills the disk. So:
//!
//! * **Slots.** At most [`MAX_EXPORTS`] exports run at once, of which requests without a
//!   session may hold at most [`MAX_ANONYMOUS_EXPORTS`]: an anonymous request needs a slot of
//!   both kinds, so anonymous exports never use up what a logged-in backup needs. A request
//!   that finds no free slot is refused at once with 503 and `Retry-After`; it never queues.
//!   The slot is taken first and never waited for; the archive lane
//!   ([`crate::blocking::ARCHIVE`], the CPU work of writing) is waited for afterwards, so the
//!   two cannot wait on each other.
//! * **A producer owns the download.** Once the archive is written, a task of its own owns the
//!   slot, the temporary file and its byte reservation, and feeds the
//!   response body through a channel of [`CHANNEL_CHUNKS`] chunks. It ends, dropping all of
//!   them, when the client took no chunk for the idle timeout ([`IDLE_TIMEOUT`]), when the
//!   whole export (from the moment the slot was taken, waiting for the archive lane and
//!   writing included) passes its deadline ([`DEADLINE`]), or when the client is gone,
//!   whatever the connection then does. The response then ends short of its `Content-Length`,
//!   which is what an aborted download is. A permit that merely lived in the response body
//!   would not do: a client that keeps a connection open and reads nothing would hold it for
//!   ever.
//! * **Bytes are reserved.** An unnamed temporary file has no directory entry, so the staging
//!   area's own count ([`crate::backup::Staging::total_bytes`]) cannot see it. The file is
//!   wrapped in a [`ReservedFile`] that reserves bytes in a [`SpaceBudget`] as the file grows
//!   (in steps of [`RESERVE_STEP`]), and gives them back when it is dropped. A step is refused,
//!   and with it the export (503), when the reservations together would pass the staging
//!   area's cap less what the staging area holds now, or when the file system would keep less
//!   than [`MIN_FREE_BYTES`] free. JSON uses the same reserved file as ZIP.
//!
//! The numbers are provisional; tests set their own through [`Limits`].

use std::future::Future;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::backup::Staging;
use crate::error::{AppError, AppResult};

/// Exports at once, logged in or not (each holds a temporary file of the collection's size).
pub const MAX_EXPORTS: usize = 4;
/// Of [`MAX_EXPORTS`], how many requests without a session may hold at once.
pub const MAX_ANONYMOUS_EXPORTS: usize = 2;
/// A download whose client took no chunk for this long is ended.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// An export is ended this long after its slot was taken, however far it got: waiting for the
/// archive lane, writing and sending together. About 50 MB at 60 KB/s.
pub const DEADLINE: Duration = Duration::from_secs(15 * 60);
/// Chunks waiting in the channel between the producer and the response body.
pub const CHANNEL_CHUNKS: usize = 4;
/// Bytes per chunk read from the temporary file.
pub const CHUNK_BYTES: usize = 64 * 1024;
/// How much more a temporary file reserves each time it outgrows its reservation.
pub const RESERVE_STEP: u64 = 8 * 1024 * 1024;
/// An export is refused when it would leave less than this free on the file system of the
/// staging directory.
pub const MIN_FREE_BYTES: u64 = 256 * 1024 * 1024;
/// `Retry-After` (seconds) of a refused export.
pub const RETRY_AFTER_SECS: u64 = 30;

/// The limits of the lane; [`Limits::default`] holds the constants above. Tests use
/// milliseconds.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_exports: usize,
    pub max_anonymous: usize,
    pub idle: Duration,
    pub deadline: Duration,
    pub channel_chunks: usize,
    pub chunk_bytes: usize,
    pub reserve_step: u64,
    pub min_free_bytes: u64,
    pub retry_after_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_exports: MAX_EXPORTS,
            max_anonymous: MAX_ANONYMOUS_EXPORTS,
            idle: IDLE_TIMEOUT,
            deadline: DEADLINE,
            channel_chunks: CHANNEL_CHUNKS,
            chunk_bytes: CHUNK_BYTES,
            reserve_step: RESERVE_STEP,
            min_free_bytes: MIN_FREE_BYTES,
            retry_after_secs: RETRY_AFTER_SECS,
        }
    }
}

// ----- byte reservations ----------------------------------------------------------------------

/// Bytes promised to files that the file system's own accounting does not show
/// where it matters: unnamed temporary files, uploads being received. Each [`Reservation`]
/// gives its bytes back when it is dropped.
#[derive(Debug, Default)]
pub struct SpaceBudget {
    reserved: AtomicU64,
}

impl SpaceBudget {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Bytes reserved now, by every reservation together.
    pub fn reserved(&self) -> u64 {
        self.reserved.load(Ordering::SeqCst)
    }

    /// Add `bytes` when every reservation together stays at most `limit`.
    fn try_add(&self, bytes: u64, limit: u64) -> bool {
        self.reserved
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |r| r.checked_add(bytes).filter(|t| *t <= limit))
            .is_ok()
    }

    /// Reserve `bytes`, when every reservation together then stays at most `limit` (the
    /// caller's room: what the reservations may hold in all).
    pub fn try_reserve(self: &Arc<Self>, bytes: u64, limit: u64) -> Option<Reservation> {
        self.try_add(bytes, limit).then(|| Reservation { budget: self.clone(), bytes })
    }
}

/// Bytes held in a [`SpaceBudget`] until this is dropped.
#[derive(Debug)]
pub struct Reservation {
    budget: Arc<SpaceBudget>,
    bytes: u64,
}

impl Reservation {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Reserve `more` bytes besides, under the same rule as [`SpaceBudget::try_reserve`].
    pub fn try_grow(&mut self, more: u64, limit: u64) -> bool {
        let ok = self.budget.try_add(more, limit);
        if ok {
            self.bytes += more;
        }
        ok
    }

    /// Give back what is beyond `bytes` (the size turned out smaller).
    pub fn shrink_to(&mut self, bytes: u64) {
        if bytes < self.bytes {
            self.budget.reserved.fetch_sub(self.bytes - bytes, Ordering::SeqCst);
            self.bytes = bytes;
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.reserved.fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

/// Free bytes for an unprivileged writer on the file system of `dir` (`statvfs`), `None` when
/// it cannot be asked. Blocking.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` only writes into the struct we pass, and reads the NUL-terminated path.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    #[allow(clippy::unnecessary_cast)]
    (rc == 0).then(|| (st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// Where an export's bytes go: the staging directory, its cap, and the free space to keep.
#[derive(Debug, Clone)]
pub struct Room {
    staging: Staging,
    min_free: u64,
}

impl Room {
    pub fn new(staging: Staging, min_free: u64) -> Self {
        Self { staging, min_free }
    }

    /// What every reservation together may hold if one more of `want` bytes is to be made:
    /// the staging area's cap less what it holds in named files now, or 0 when the file system
    /// would keep less than the minimum free. Blocking (reads the directory).
    pub fn limit_for(&self, want: u64) -> u64 {
        if let Some(free) = free_bytes(self.staging.dir())
            && free < self.min_free.saturating_add(want)
        {
            return 0;
        }
        self.staging.max_total().saturating_sub(self.staging.total_bytes())
    }
}

/// An unnamed temporary file whose size is reserved in a [`SpaceBudget`] as it grows. A
/// write that would need more than the room allows fails (and [`ReservedFile::refused`] says
/// so); dropping the file gives its bytes back.
#[derive(Debug)]
pub struct ReservedFile {
    file: std::fs::File,
    reservation: Reservation,
    room: Room,
    step: u64,
    pos: u64,
    len: u64,
    refused: Arc<AtomicBool>,
}

impl ReservedFile {
    /// Make the file in the staging directory, with nothing reserved yet. Blocking.
    fn create(budget: &Arc<SpaceBudget>, room: Room, step: u64, refused: Arc<AtomicBool>) -> std::io::Result<Self> {
        std::fs::create_dir_all(room.staging.dir())?;
        let file = tempfile::tempfile_in(room.staging.dir())?;
        let reservation = budget.try_reserve(0, u64::MAX).expect("an empty reservation always fits");
        Ok(Self { file, reservation, room, step, pos: 0, len: 0, refused })
    }

    /// Bytes reserved for the file now.
    pub fn reserved(&self) -> u64 {
        self.reservation.bytes()
    }

    /// Make sure the file may reach `end` bytes.
    fn ensure(&mut self, end: u64) -> std::io::Result<()> {
        if end <= self.reservation.bytes() {
            return Ok(());
        }
        let more = (end - self.reservation.bytes()).max(self.step);
        let limit = self.room.limit_for(more);
        if self.reservation.try_grow(more, limit) {
            return Ok(());
        }
        self.refused.store(true, Ordering::SeqCst);
        Err(std::io::Error::other("not enough room on the server for this export"))
    }
}

impl Write for ReservedFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.ensure(self.pos + buf.len() as u64)?;
        let n = self.file.write(buf)?;
        self.pos += n as u64;
        self.len = self.len.max(self.pos);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Seek for ReservedFile {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = self.file.seek(to)?;
        Ok(self.pos)
    }
}

// ----- slots ------------------------------------------------------------------------------------

/// The slots, the byte budget and the limits of the export lane: one per process, kept across
/// settings changes (a field of the service).
#[derive(Debug)]
pub struct ExportLane {
    limits: Limits,
    total: Arc<Semaphore>,
    anonymous: Arc<Semaphore>,
    space: Arc<SpaceBudget>,
}

impl Default for ExportLane {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

/// A taken export slot, and the deadline of its export.
#[derive(Debug)]
pub struct Slot {
    _total: OwnedSemaphorePermit,
    _anonymous: Option<OwnedSemaphorePermit>,
    deadline: Instant,
}

impl Slot {
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
}

/// What came of an export that was refused or failed: an answer to send as it is.
pub type Refusal = Response;

impl ExportLane {
    pub fn new(limits: Limits) -> Self {
        Self {
            total: Arc::new(Semaphore::new(limits.max_exports)),
            anonymous: Arc::new(Semaphore::new(limits.max_anonymous.min(limits.max_exports))),
            space: SpaceBudget::new(),
            limits,
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The byte budget export files reserve in.
    pub fn space(&self) -> &Arc<SpaceBudget> {
        &self.space
    }

    /// Bytes reserved by exports now (and by uploads and clones in progress, which reserve in
    /// the same budget: [`Self::reserve_incoming`]).
    pub fn reserved_bytes(&self) -> u64 {
        self.space.reserved()
    }

    /// Reserve `bytes` for files an import is about to write into the staging area (an
    /// upload being received, a repository being cloned), in the budget of the exports and
    /// under the same rule ([`Room::limit_for`]): every reservation together within the
    /// staging area's cap less what it holds, and [`Limits::min_free_bytes`] left free.
    /// `None`: no room. Blocking (reads the staging directory).
    pub fn reserve_incoming(&self, staging: &Staging, bytes: u64) -> Option<Reservation> {
        let room = Room::new(staging.clone(), self.limits.min_free_bytes);
        self.space.try_reserve(bytes, room.limit_for(bytes))
    }

    /// Free slots now: (in all, for requests without a session).
    pub fn free_slots(&self) -> (usize, usize) {
        (self.total.available_permits(), self.anonymous.available_permits())
    }

    /// Take a slot, or refuse at once (503 with `Retry-After`). `anonymous`: the request has
    /// no session; it needs a slot of both kinds.
    pub fn try_enter(&self, anonymous: bool) -> Result<Slot, Refusal> {
        let anon = match anonymous {
            true => Some(self.anonymous.clone().try_acquire_owned().map_err(|_| self.busy(true))?),
            false => None,
        };
        let total = self.total.clone().try_acquire_owned().map_err(|_| self.busy(anonymous))?;
        Ok(Slot { _total: total, _anonymous: anon, deadline: Instant::now() + self.limits.deadline })
    }

    fn busy(&self, anonymous: bool) -> Response {
        let secs = self.limits.retry_after_secs;
        let message = if anonymous {
            format!("too many downloads of the collection are running right now; try again in {secs} seconds, or log in")
        } else {
            format!("too many downloads of the collection are running right now; try again in {secs} seconds")
        };
        unavailable(&message, secs)
    }

    fn no_room(&self) -> Response {
        let secs = self.limits.retry_after_secs;
        unavailable(&format!("there is not enough room on the server for this export right now; try again in {secs} seconds"), secs)
    }

    fn too_slow(&self) -> Response {
        unavailable("the export took too long and was stopped; try again later", self.limits.retry_after_secs)
    }

    /// Write an archive under the slot's deadline: `build` gets an empty [`ReservedFile`] in
    /// the staging directory and gives it back written (with what else it made). Waiting for
    /// the archive lane inside `build` counts against the deadline. A refused reservation and
    /// a passed deadline are 503; any other error is the error's own answer.
    pub async fn write_archive<T, Fut>(&self, slot: &Slot, staging: Staging, build: impl FnOnce(ReservedFile) -> Fut) -> Result<(T, ReservedFile), Refusal>
    where
        Fut: Future<Output = AppResult<(T, ReservedFile)>>,
    {
        let refused = Arc::new(AtomicBool::new(false));
        let room = Room::new(staging, self.limits.min_free_bytes);
        let (budget, step, flag) = (self.space.clone(), self.limits.reserve_step, refused.clone());
        let work = async move {
            let file = crate::blocking::unbounded(move || ReservedFile::create(&budget, room, step, flag)).await??;
            let (extra, file) = build(file).await?;
            // the size is known now: give back the rest of the last step, and rewind
            let file = crate::blocking::unbounded(move || -> std::io::Result<ReservedFile> {
                let mut file = file;
                file.flush()?;
                let len = file.file.metadata()?.len().max(file.len);
                file.reservation.shrink_to(len);
                file.len = len;
                file.file.rewind()?;
                Ok(file)
            })
            .await??;
            Ok::<_, AppError>((extra, file))
        };
        match tokio::time::timeout_at(slot.deadline, work).await {
            Err(_) => Err(self.too_slow()),
            Ok(Err(_)) if refused.load(Ordering::SeqCst) => Err(self.no_room()),
            Ok(Err(e)) => Err(e.into_response()),
            Ok(Ok((extra, file))) => Ok((extra, file)),
        }
    }

    /// The response for a prepared download: the producer task takes the slot and the
    /// download and feeds the body (see the module documentation). `content_type` and the
    /// other headers are set here, with `Content-Length`.
    pub fn respond(&self, slot: Slot, download: ReservedFile, content_type: &'static str, headers: &[(header::HeaderName, HeaderValue)]) -> Response {
        let len = download.len;
        let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(self.limits.channel_chunks.max(1));
        let limits = self.limits.clone();
        tokio::spawn(produce(slot, download, tx, limits));
        let mut resp = Body::from_stream(Chunks(rx)).into_response();
        let h = resp.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        for (k, v) in headers {
            h.insert(k.clone(), v.clone());
        }
        resp
    }
}

/// The response body's side of the channel. A stream that may be polled again after its end
/// (the compression layer does), unlike `futures_util::stream::unfold`.
struct Chunks(tokio::sync::mpsc::Receiver<std::io::Result<Bytes>>);

impl futures_util::Stream for Chunks {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

/// 503 with `Retry-After`, in the error format of the API (`unavailable`).
fn unavailable(message: &str, retry_after_secs: u64) -> Response {
    let body = json!({ "error": { "code": "unavailable", "message": message } });
    let mut r = (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response();
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
    r
}

// ----- the producer -----------------------------------------------------------------------------

/// How a download ended.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    Complete,
    Idle,
    Gone,
    Deadline,
    Failed,
}

/// Feed `download` into `tx` chunk by chunk, each send within the idle timeout, all of it by
/// the slot's deadline. Everything (slot, file, reservation) is dropped when this returns.
async fn produce(slot: Slot, download: ReservedFile, tx: tokio::sync::mpsc::Sender<std::io::Result<Bytes>>, limits: Limits) {
    let deadline = slot.deadline;
    let chunk = limits.chunk_bytes.max(1);
    let idle = limits.idle;
    let send = |tx: &tokio::sync::mpsc::Sender<std::io::Result<Bytes>>, item: std::io::Result<Bytes>| {
        let tx = tx.clone();
        async move {
            match tokio::time::timeout(idle, tx.send(item)).await {
                Ok(Ok(())) => None,
                Ok(Err(_)) => Some(Ended::Gone),
                Err(_) => Some(Ended::Idle),
            }
        }
    };
    let feed = async {
        let ReservedFile { file, reservation, .. } = download;
        let _reservation = reservation;
        let mut file = tokio::fs::File::from_std(file);
        loop {
            let mut buf = vec![0u8; chunk];
            let n = match file.read(&mut buf).await {
                Ok(0) => return Ended::Complete,
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!(error = %e, "export: reading the archive file failed");
                    let _ = tx.try_send(Err(e));
                    return Ended::Failed;
                }
            };
            buf.truncate(n);
            if let Some(ended) = send(&tx, Ok(Bytes::from(buf))).await {
                return ended;
            }
        }
    };
    let ended = tokio::time::timeout_at(deadline, feed).await.unwrap_or(Ended::Deadline);
    match ended {
        Ended::Complete | Ended::Failed => {}
        Ended::Gone => tracing::debug!("export: the client went away during the download"),
        Ended::Idle => {
            tracing::info!(idle_secs = limits.idle.as_secs(), "export: the client took nothing for too long; the download was ended")
        }
        Ended::Deadline => {
            tracing::info!(deadline_secs = limits.deadline.as_secs(), "export: the download passed its deadline and was ended")
        }
    }
    if ended != Ended::Complete {
        // the body ends with an error, so the connection is not reused with a short body
        let _ = tx.try_send(Err(std::io::Error::other("the export download was ended")));
    }
    drop(slot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reservation_holds_its_bytes_until_dropped_and_respects_the_limit() {
        let b = SpaceBudget::new();
        let mut r = b.try_reserve(10, 100).unwrap();
        assert_eq!(b.reserved(), 10);
        assert!(b.try_reserve(95, 100).is_none(), "10 + 95 is over 100");
        assert!(r.try_grow(90, 100));
        assert!(!r.try_grow(1, 100));
        r.shrink_to(40);
        assert_eq!((b.reserved(), r.bytes()), (40, 40));
        drop(r);
        assert_eq!(b.reserved(), 0);
    }

    #[test]
    fn an_anonymous_request_needs_both_kinds_of_slot() {
        let lane = ExportLane::new(Limits { max_exports: 3, max_anonymous: 1, ..Limits::default() });
        let a = lane.try_enter(true).unwrap();
        let refused = lane.try_enter(true).unwrap_err();
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(refused.headers().contains_key(header::RETRY_AFTER));
        let b = lane.try_enter(false).unwrap();
        let c = lane.try_enter(false).unwrap();
        assert_eq!(lane.free_slots(), (0, 0));
        assert_eq!(lane.try_enter(false).unwrap_err().status(), StatusCode::SERVICE_UNAVAILABLE);
        drop((a, b, c));
        assert_eq!(lane.free_slots(), (3, 1));
    }

    #[test]
    fn free_space_is_known_for_a_real_directory() {
        assert!(free_bytes(Path::new("/")).is_some());
        assert!(free_bytes(Path::new("/no/such/dir/at/all")).is_none());
    }
}
