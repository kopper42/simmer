//! Work that must not run on the async workers: CPU-heavy parsing, compression, hashing and
//! decoding, and blocking file system calls. Everything goes through one pattern:
//!
//! * The work runs on tokio's blocking pool (`spawn_blocking`).
//! * Heavy jobs take a permit of a [`Lane`] first, so only a few of each kind run (and hold
//!   their memory) at once. The permit is held by the blocking task, not by the request: when
//!   the request is dropped, blocking work cannot be cancelled and runs to its end, and its
//!   permit keeps the next jobs from piling up beside it.
//! * A panic in the work is raised again in the calling task (`resume_unwind`), exactly as if
//!   the work had run there: the request fails the same way as before, and a lock the caller
//!   holds (the repository lock is a `tokio` mutex and a file lock, released when the guard is
//!   dropped while unwinding) is not poisoned. Work that ran in a plain `spawn_blocking`
//!   before, whose caller turned a panic into an error, uses [`run_or`] / [`Running::join_or`]
//!   and keeps that error.
//!
//! `spawn_blocking` moves work; it does not release a lock the caller holds. Callers say in
//! their documentation which lock, if any, is held around an offloaded call.

use std::future::Future;

use tokio::sync::Semaphore;

use crate::error::{AppError, AppResult};

/// A bounded kind of blocking work.
pub struct Lane {
    slots: Semaphore,
    permits: usize,
    what: &'static str,
}

impl Lane {
    pub const fn new(permits: usize, what: &'static str) -> Self {
        Lane { slots: Semaphore::const_new(permits), permits, what }
    }

    /// Permits free right now (for tests).
    pub fn available(&self) -> usize {
        self.slots.available_permits()
    }
}

/// Operation computations of bulk operations (parsing and matching a whole collection). Each
/// runs while its caller holds the repository lock, so normally there is one per repository.
pub static COMPUTE: Lane = Lane::new(2, "computation");

/// Archives and whole-collection reads: the zip export, the backup archive writer, reading a
/// staged upload. Each can hold a collection's texts (several MiB) or write for seconds; two at
/// a time fit the 512 MB container next to everything else.
pub static ARCHIVE: Lane = Lane::new(2, "archive");

/// Pictures: base64 decoding, SHA-256 and the header checks of an upload, and decoding a
/// picture (a thumbnail, a picture made by AI, the original pictures of a picture draft). Work
/// that decodes a picture goes through [`run_picture`] / [`start_picture`], never [`run`] on
/// this lane: an ordinary picture takes one permit, a large one all of them
/// ([`PictureGate`]; the arithmetic is in `crate::imagegen`, "Memory of a decoded picture").
pub static PICTURE: Lane = Lane::new(PICTURE_PERMITS as usize, "picture");

/// Permits of [`PICTURE`]: how many ordinary pictures are open at once. Each may cost up to
/// `crate::imagegen::ORDINARY_PICTURE_COST`, so all of them together fit
/// `crate::imagegen::PICTURE_MEMORY_BUDGET`.
pub const PICTURE_PERMITS: u32 = 4;

/// How a picture is admitted to [`PICTURE`] while it is decoded (`crate::imagegen::gate_for`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureGate {
    /// One permit: up to [`PICTURE_PERMITS`] of these are open at once.
    Ordinary,
    /// Every permit at once, so a large picture is open alone: never two large pictures, and no
    /// ordinary one beside it. The lane's semaphore is fair (first come, first served), so a
    /// large picture waiting for the whole lane is not overtaken by ordinary ones that ask later.
    Large,
}

thread_local! {
    /// Set on the blocking thread while work admitted as [`PictureGate::Large`] runs.
    static LARGE_PICTURE_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Does the work running on this thread hold the whole picture lane ([`PictureGate::Large`])?
/// `crate::imagegen` refuses to decode a large picture otherwise.
pub fn holds_large_picture() -> bool {
    LARGE_PICTURE_HELD.with(|c| c.get())
}

/// Marks the thread as holding the large-picture gate until dropped (also when the work panics).
struct LargeHeld(bool);

impl LargeHeld {
    fn enter(large: bool) -> Self {
        if large {
            LARGE_PICTURE_HELD.with(|c| c.set(true));
        }
        LargeHeld(large)
    }
}

impl Drop for LargeHeld {
    fn drop(&mut self) {
        if self.0 {
            LARGE_PICTURE_HELD.with(|c| c.set(false));
        }
    }
}

/// Wait for [`PICTURE`] as `gate` says (one permit, or all of them for a large picture), then
/// start `work` on the blocking pool. The permits are taken in one step, before anything runs:
/// a caller that goes away while it waits holds nothing and starts nothing; once started, the
/// blocking task holds the permits to its end, as with [`start`].
pub async fn start_picture<T: Send + 'static>(gate: PictureGate, work: impl FnOnce() -> T + Send + 'static) -> AppResult<Running<T>> {
    start_gated(&PICTURE, gate, work).await
}

/// [`start_picture`] and wait for the result.
pub async fn run_picture<T: Send + 'static>(gate: PictureGate, work: impl FnOnce() -> T + Send + 'static) -> AppResult<T> {
    start_picture(gate, work).await?.join().await
}

/// [`run_picture`], with a panic turned into `on_error(e)` ([`Running::join_or`]).
pub async fn run_picture_or<T: Send + 'static>(gate: PictureGate, work: impl FnOnce() -> T + Send + 'static, on_error: impl FnOnce(tokio::task::JoinError) -> AppError) -> AppResult<T> {
    start_picture(gate, work).await?.join_or(on_error).await
}

async fn start_gated<T: Send + 'static>(lane: &'static Lane, gate: PictureGate, work: impl FnOnce() -> T + Send + 'static) -> AppResult<Running<T>> {
    let n = match gate {
        PictureGate::Ordinary => 1,
        PictureGate::Large => lane.permits as u32,
    };
    let permit = lane.slots.acquire_many(n).await.map_err(|_| AppError::Internal(format!("the {} pool is closed", lane.what)))?;
    let large = gate == PictureGate::Large;
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _held = LargeHeld::enter(large);
        work()
    });
    Ok(Running { task, what: lane.what })
}

/// A blocking job that was started; [`Running::join`] waits for its result.
pub struct Running<T> {
    task: tokio::task::JoinHandle<T>,
    what: &'static str,
}

impl<T> Running<T> {
    /// The job's result. A panic in the job is raised again here.
    pub async fn join(self) -> AppResult<T> {
        match self.task.await {
            Ok(v) => Ok(v),
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(e) => Err(AppError::Internal(format!("the {} was cancelled: {e}", self.what))),
        }
    }
}

impl<T> Running<T> {
    /// The job's result; a panic (or a cancellation) becomes `on_error(e)` instead of being
    /// raised again. For work that ran in a plain `spawn_blocking` before, whose callers turned
    /// the `JoinError` into an error of their own: they keep that error.
    pub async fn join_or(self, on_error: impl FnOnce(tokio::task::JoinError) -> AppError) -> AppResult<T> {
        self.task.await.map_err(on_error)
    }
}

/// [`run`], with a panic turned into `on_error(e)` ([`Running::join_or`]).
pub async fn run_or<T: Send + 'static>(lane: &'static Lane, work: impl FnOnce() -> T + Send + 'static, on_error: impl FnOnce(tokio::task::JoinError) -> AppError) -> AppResult<T> {
    start(lane, work).await?.join_or(on_error).await
}

/// Wait for a permit of `lane`, then start `work` on the blocking pool. For a job that is fed
/// while it runs (a channel); [`run`] is start-and-join.
pub async fn start<T: Send + 'static>(lane: &'static Lane, work: impl FnOnce() -> T + Send + 'static) -> AppResult<Running<T>> {
    let permit = lane.slots.acquire().await.map_err(|_| AppError::Internal(format!("the {} pool is closed", lane.what)))?;
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    });
    Ok(Running { task, what: lane.what })
}

/// Run `work` on the blocking pool under a permit of `lane`.
pub async fn run<T: Send + 'static>(lane: &'static Lane, work: impl FnOnce() -> T + Send + 'static) -> AppResult<T> {
    start(lane, work).await?.join().await
}

/// Run short blocking file work (a few small reads, writes or removals) on the blocking pool
/// without a lane: for callers whose own lock already bounds how many run (the repository
/// lock), and for work too small to be worth a queue. Panics are raised again like [`run`].
pub fn unbounded<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = AppResult<T>> {
    let task = tokio::task::spawn_blocking(work);
    async move { Running { task, what: "file operation" }.join().await }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LANE: Lane = Lane::new(1, "test job");

    #[tokio::test]
    async fn a_lane_bounds_its_jobs_and_a_dropped_caller_keeps_the_permit_until_the_job_ends() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let running = start(&TEST_LANE, move || rx.recv().is_ok()).await.unwrap();
        assert_eq!(TEST_LANE.available(), 0);
        // a second job waits
        let second = tokio::spawn(run(&TEST_LANE, || 7));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!second.is_finished());
        // the first caller goes away; its job still holds the permit
        drop(running);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!second.is_finished());
        tx.send(()).unwrap();
        assert_eq!(second.await.unwrap().unwrap(), 7);
        assert_eq!(TEST_LANE.available(), 1);
    }

    /// Two large pictures are never open at once, nor an ordinary one beside a large one;
    /// ordinary ones are open side by side; a caller that stops waiting holds nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_large_picture_is_open_alone_and_ordinary_ones_side_by_side() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::Duration;
        static GATED: Lane = Lane::new(4, "test picture");
        let open = Arc::new(AtomicUsize::new(0));
        let open_large = Arc::new(AtomicUsize::new(0));
        let most_large = Arc::new(AtomicUsize::new(0));
        let beside_large = Arc::new(AtomicUsize::new(0));
        // a job that counts what is open while it runs and waits for its channel
        let counters = (open.clone(), open_large.clone(), most_large.clone(), beside_large.clone());
        let job = move |gate: PictureGate, rx: std::sync::mpsc::Receiver<()>| {
            let (open, open_large, most_large, beside_large) = (counters.0.clone(), counters.1.clone(), counters.2.clone(), counters.3.clone());
            move || {
                let large = gate == PictureGate::Large;
                assert_eq!(holds_large_picture(), large);
                let now = open.fetch_add(1, Ordering::SeqCst) + 1;
                if large {
                    let l = open_large.fetch_add(1, Ordering::SeqCst) + 1;
                    most_large.fetch_max(l, Ordering::SeqCst);
                    if now > 1 {
                        beside_large.fetch_add(1, Ordering::SeqCst);
                    }
                } else if open_large.load(Ordering::SeqCst) > 0 {
                    beside_large.fetch_add(1, Ordering::SeqCst);
                }
                let _ = rx.recv_timeout(Duration::from_secs(10));
                if large {
                    open_large.fetch_sub(1, Ordering::SeqCst);
                }
                open.fetch_sub(1, Ordering::SeqCst);
                large
            }
        };
        // three ordinary pictures are open together
        let mut senders = vec![];
        let mut ordinary = vec![];
        for _ in 0..3 {
            let (tx, rx) = std::sync::mpsc::channel();
            senders.push(tx);
            ordinary.push(start_gated(&GATED, PictureGate::Ordinary, job(PictureGate::Ordinary, rx)).await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(open.load(Ordering::SeqCst), 3, "ordinary pictures run side by side");
        // a large one waits for all of them
        let (tx_a, rx_a) = std::sync::mpsc::channel();
        let w = job(PictureGate::Large, rx_a);
        let large_a = tokio::spawn(async move { start_gated(&GATED, PictureGate::Large, w).await.unwrap().join().await.unwrap() });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(open_large.load(Ordering::SeqCst), 0, "the large picture waits for the ordinary ones");
        // an ordinary one asked later waits behind the large one (fair queue)
        let (tx_o, rx_o) = std::sync::mpsc::channel();
        let w = job(PictureGate::Ordinary, rx_o);
        let late = tokio::spawn(async move { start_gated(&GATED, PictureGate::Ordinary, w).await.unwrap().join().await.unwrap() });
        // a second large one, and a caller that gives up waiting
        let (tx_b, rx_b) = std::sync::mpsc::channel();
        let w = job(PictureGate::Large, rx_b);
        let large_b = tokio::spawn(async move { start_gated(&GATED, PictureGate::Large, w).await.unwrap().join().await.unwrap() });
        let (_tx_c, rx_c) = std::sync::mpsc::channel::<()>();
        let w = job(PictureGate::Large, rx_c);
        let gone = tokio::spawn(async move { start_gated(&GATED, PictureGate::Large, w).await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(50)).await;
        gone.abort();
        assert!(gone.await.unwrap_err().is_cancelled());
        for tx in senders.drain(..) {
            tx.send(()).unwrap();
        }
        for r in ordinary {
            assert!(!r.join().await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(open_large.load(Ordering::SeqCst), 1, "the first large picture runs");
        assert_eq!(open.load(Ordering::SeqCst), 1, "alone");
        assert_eq!(GATED.available(), 0);
        tx_a.send(()).unwrap();
        tx_o.send(()).unwrap();
        tx_b.send(()).unwrap();
        assert!(large_a.await.unwrap());
        assert!(!late.await.unwrap());
        assert!(large_b.await.unwrap());
        assert_eq!(most_large.load(Ordering::SeqCst), 1, "never two large pictures at once");
        assert_eq!(beside_large.load(Ordering::SeqCst), 0, "nothing beside a large picture");
        assert_eq!(GATED.available(), 4, "every permit is back, none kept by the caller that went away");
        assert!(!holds_large_picture());
    }

    #[tokio::test]
    async fn a_panic_is_raised_in_the_caller() {
        static PANIC_LANE: Lane = Lane::new(2, "test job");
        let caught = tokio::spawn(async { run(&PANIC_LANE, || -> u8 { panic!("boom in the pool") }).await }).await;
        let e = caught.unwrap_err();
        assert!(e.is_panic());
        assert_eq!(e.into_panic().downcast_ref::<&str>(), Some(&"boom in the pool"));
        assert_eq!(PANIC_LANE.available(), 2, "the permit is given back");
        let caught = tokio::spawn(async { unbounded(|| -> u8 { panic!("boom") }).await }).await;
        assert!(caught.unwrap_err().is_panic());
        // or it becomes the caller's error, as `spawn_blocking(..).await.map_err(..)` did
        let e = run_or(&PANIC_LANE, || -> u8 { panic!("boom") }, |e| AppError::Internal(format!("reading the upload: {e}"))).await.unwrap_err();
        assert!(matches!(&e, AppError::Internal(m) if m.starts_with("reading the upload: task") && m.contains("panicked")), "{e:?}");
        assert_eq!(PANIC_LANE.available(), 2);
    }
}
