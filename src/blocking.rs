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
    what: &'static str,
}

impl Lane {
    pub const fn new(permits: usize, what: &'static str) -> Self {
        Lane { slots: Semaphore::const_new(permits), what }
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

/// Pictures: base64 decoding, SHA-256 and the header checks of an upload, and preparing a
/// generated picture. A few MiB each; uploads are short, so more of them may run at once.
pub static PICTURE: Lane = Lane::new(4, "picture");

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
