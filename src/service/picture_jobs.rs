//! Picture jobs: `POST /api/images/generate` starts the making of a picture as a background
//! task and answers at once; `GET /api/images/generate/{job}` reports how it went and
//! `DELETE` cancels or forgets it (docs/IMAGES.md, "Pictures made by AI").
//!
//! Making a picture takes up to a few minutes. Done inside the request, a dropped connection
//! (a phone that locks, a suspended tab) dropped the work with it, and a picture the model still
//! finished was lost. A job's task belongs to nobody's request: it runs to its end whether or
//! not anybody is connected, holding the generation slot taken before the job was answered.
//!
//! The jobs live in memory only. A finished job is kept for [`KEEP_FINISHED`] and at most
//! [`MAX_FINISHED`] of them at a time; running jobs are bounded by the generation slots. A
//! restart forgets every job (its picture, if one was stored, expires with the other pending
//! pictures). Shutdown does not wait for a job, like the other background tasks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{watch, OwnedSemaphorePermit};
use tokio::time::Instant;
use tracing::Instrument;

use super::AppService;
use crate::error::{AppError, AppResult};
use crate::imagegen::{GenerateRequest, GeneratedImage};

/// How long a finished job (done or failed) is kept after it ended.
pub const KEEP_FINISHED: Duration = Duration::from_secs(10 * 60);
/// At most this many finished jobs are kept; beyond it the one that ended first is dropped.
pub const MAX_FINISHED: usize = 64;
/// The longest `?wait=` of a GET, in seconds; longer waits are cut to it.
pub const WAIT_MAX_SECS: u64 = 20;

/// The 404 of an id that is unknown, someone else's, cancelled, expired or lost in a restart.
fn not_found() -> AppError {
    AppError::NotFound("no such picture job; it may have expired or been cancelled".into())
}

/// Every picture job of this process, by id.
#[derive(Default)]
pub struct PictureJobs {
    jobs: Mutex<HashMap<String, Job>>,
}

struct Job {
    /// Who started it ([`crate::models::Caller::principal`]); anyone else gets 404.
    principal: String,
    started: Instant,
    state: State,
    /// Stops the task while it runs.
    abort: tokio::task::AbortHandle,
    /// The generation slot, shared with the task: a cancel frees it at once, without waiting
    /// for the aborted task to be dropped.
    slot: SharedSlot,
    /// Becomes true when the job ends; a waiting GET watches it. Dropped with the job.
    ended: watch::Sender<bool>,
    /// A GET has answered `done` with the picture.
    collected: bool,
}

enum State {
    Running,
    Done { picture: GeneratedImage, took: Duration, at: Instant },
    Failed { status: u16, code: &'static str, message: String, took: Duration, at: Instant },
}

impl State {
    fn ended_at(&self) -> Option<Instant> {
        match self {
            State::Running => None,
            State::Done { at, .. } | State::Failed { at, .. } => Some(*at),
        }
    }
}

impl Job {
    /// The answer of a GET (and of the POST, while it runs).
    fn answer(&self, id: &str, now: Instant) -> Value {
        match &self.state {
            State::Running => json!({ "job": id, "state": "running", "elapsed_secs": now.saturating_duration_since(self.started).as_secs() }),
            State::Done { picture, took, .. } => json!({ "job": id, "state": "done", "elapsed_secs": took.as_secs(), "picture": picture }),
            State::Failed { status, code, message, took, .. } => {
                json!({ "job": id, "state": "failed", "elapsed_secs": took.as_secs(), "error": { "status": status, "code": code, "message": message } })
            }
        }
    }
}

/// Logs a finished job that is forgotten while its picture was never collected.
fn log_dropped(id: &str, job: &Job, why: &str) {
    if let (State::Done { picture, .. }, false) = (&job.state, job.collected) {
        tracing::info!(job = %id, path = %picture.path, why, "picture job: the picture was made but never collected");
    }
}

impl PictureJobs {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Job>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forget the finished jobs that ended [`KEEP_FINISHED`] or more before `now`, then the
    /// oldest finished ones beyond [`MAX_FINISHED`]. Running jobs are never touched. Public for
    /// tests, which pass a `now` in the future instead of waiting.
    #[doc(hidden)]
    pub fn expire(&self, now: Instant) {
        let mut jobs = self.lock();
        jobs.retain(|id, j| match j.state.ended_at() {
            Some(at) if now.saturating_duration_since(at) >= KEEP_FINISHED => {
                log_dropped(id, j, "expired");
                false
            }
            _ => true,
        });
        let mut finished: Vec<(Instant, String)> = jobs.iter().filter_map(|(id, j)| j.state.ended_at().map(|at| (at, id.clone()))).collect();
        if finished.len() > MAX_FINISHED {
            finished.sort();
            for (_, id) in &finished[..finished.len() - MAX_FINISHED] {
                if let Some(j) = jobs.remove(id) {
                    log_dropped(id, &j, "too many finished jobs");
                }
            }
        }
    }

    /// How many jobs are known (running and finished); for tests.
    #[doc(hidden)]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    #[doc(hidden)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Record how the job ended and wake whoever waits for it. A job that is gone (cancelled)
    /// is left gone.
    fn finish(&self, id: &str, result: AppResult<GeneratedImage>) {
        let now = Instant::now();
        {
            let mut jobs = self.lock();
            let Some(j) = jobs.get_mut(id) else { return };
            let took = now.saturating_duration_since(j.started);
            j.state = match result {
                Ok(picture) => State::Done { picture, took, at: now },
                Err(e) => {
                    let (message, _) = e.public_message();
                    tracing::info!(job = %id, code = e.code(), took_secs = took.as_secs(), "picture job failed");
                    State::Failed { status: e.status().as_u16(), code: e.code(), message, took, at: now }
                }
            };
            j.ended.send_replace(true);
        }
        self.expire(now);
    }
}

/// A generation slot that whoever comes first gives back: the job's task when it ends, or a
/// cancel.
type SharedSlot = Arc<Mutex<Option<OwnedSemaphorePermit>>>;

fn release(slot: &SharedSlot) {
    drop(slot.lock().unwrap_or_else(|e| e.into_inner()).take());
}

/// The task's hold on its [`SharedSlot`]; gives it back when the task ends however it ends.
struct SlotHold(SharedSlot);

impl Drop for SlotHold {
    fn drop(&mut self) {
        release(&self.0);
    }
}

/// Records a job whose task stopped without an answer (a panic) as failed; a cancelled job is
/// already gone and stays gone.
struct Finish(Arc<PictureJobs>, String, bool);

impl Drop for Finish {
    fn drop(&mut self) {
        if !self.2 {
            self.0.finish(&self.1, Err(AppError::Internal("the picture job stopped unexpectedly".into())));
        }
    }
}

/// A random job id: 32 lowercase hex characters from the system's random source.
fn new_job_id() -> AppResult<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| AppError::Internal(format!("the system's random source failed: {e}")))?;
    Ok(hex::encode(b))
}

impl AppService {
    /// `POST /api/images/generate`: everything that can be refused before a model is asked is
    /// refused here, as by [`AppService::generate_image`] (the slot included: 429 `busy`); then
    /// the picture is made by a background task and the job is answered at once.
    pub async fn start_picture_job(&self, req: GenerateRequest) -> AppResult<Value> {
        let (facts, slot) = self.begin_picture(&req).await?;
        let id = new_job_id()?;
        let now = Instant::now();
        self.picture_jobs.expire(now);
        let kind = if req.recipe.is_some() { "recipe" } else { "draft" };
        tracing::info!(job = %id, kind, "picture job started");
        let answer = {
            // registered before the task can finish and record its end
            let mut jobs = self.picture_jobs.lock();
            let svc = self.clone();
            let task_id = id.clone();
            let span = tracing::info_span!("picture_job", job = %id);
            let slot: SharedSlot = Arc::new(Mutex::new(Some(slot)));
            let hold = SlotHold(slot.clone());
            let h = tokio::spawn(
                async move {
                    let mut guard = Finish(svc.picture_jobs.clone(), task_id, false);
                    let result = svc.make_picture(facts, hold).await;
                    guard.2 = true;
                    svc.picture_jobs.finish(&guard.1, result);
                    // a timely sweep, so an uncollected picture is logged when it expires
                    let jobs = svc.picture_jobs.clone();
                    drop(svc);
                    tokio::time::sleep(KEEP_FINISHED).await;
                    jobs.expire(Instant::now());
                }
                .instrument(span),
            );
            let (ended, _) = watch::channel(false);
            let job = Job { principal: self.caller.principal.clone(), started: now, state: State::Running, abort: h.abort_handle(), slot, ended, collected: false };
            let answer = job.answer(&id, now);
            jobs.insert(id.clone(), job);
            answer
        };
        Ok(answer)
    }

    /// `GET /api/images/generate/{job}`: the job's state, after waiting up to `wait` (cut to
    /// [`WAIT_MAX_SECS`]) for a running job to end. 404 for a job that is not the caller's.
    pub async fn picture_job(&self, id: &str, wait: Duration) -> AppResult<Value> {
        let wait = wait.min(Duration::from_secs(WAIT_MAX_SECS));
        self.picture_jobs.expire(Instant::now());
        let mut ended = {
            let jobs = self.picture_jobs.lock();
            let j = jobs.get(id).filter(|j| j.principal == self.caller.principal).ok_or_else(not_found)?;
            j.ended.subscribe()
        };
        if !wait.is_zero() {
            // ends early when the job ends or is forgotten (the sender is dropped with it)
            let _ = tokio::time::timeout(wait, ended.wait_for(|e| *e)).await;
        }
        let now = Instant::now();
        let mut jobs = self.picture_jobs.lock();
        let j = jobs.get_mut(id).filter(|j| j.principal == self.caller.principal).ok_or_else(not_found)?;
        if matches!(j.state, State::Done { .. }) {
            j.collected = true;
        }
        Ok(j.answer(id, now))
    }

    /// `DELETE /api/images/generate/{job}`: a running job is stopped (its upstream request is
    /// dropped and its slot freed at once), a finished one forgotten (a stored picture stays
    /// pending until it expires). 404 for a job that is not the caller's.
    pub fn cancel_picture_job(&self, id: &str) -> AppResult<()> {
        let now = Instant::now();
        let job = {
            let mut jobs = self.picture_jobs.lock();
            if !jobs.get(id).is_some_and(|j| j.principal == self.caller.principal) {
                return Err(not_found());
            }
            jobs.remove(id)
        };
        if let Some(j) = job {
            if matches!(j.state, State::Running) {
                j.abort.abort();
                release(&j.slot);
                tracing::info!(job = %id, ran_secs = now.saturating_duration_since(j.started).as_secs(), "picture job cancelled");
            } else {
                tracing::debug!(job = %id, "picture job forgotten");
            }
        }
        self.picture_jobs.expire(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(path: &str) -> GeneratedImage {
        GeneratedImage { path: path.into(), thumb: None, bytes: 1, width: 1, height: 1, pending: true, generated: true, model: "m".into(), prompt: "p".into() }
    }

    fn put(jobs: &PictureJobs, id: &str, state: State, started: Instant) {
        let h = tokio::spawn(async {});
        let (ended, _) = watch::channel(state.ended_at().is_some());
        jobs.lock().insert(id.into(), Job { principal: "user:a".into(), started, state, abort: h.abort_handle(), slot: Arc::default(), ended, collected: false });
    }

    #[tokio::test]
    async fn finished_jobs_expire_after_ten_minutes_and_running_ones_never() {
        let jobs = PictureJobs::default();
        let t0 = Instant::now();
        put(&jobs, "run", State::Running, t0);
        put(&jobs, "done", State::Done { picture: picture("images/aa/x.jpg"), took: Duration::from_secs(40), at: t0 }, t0);
        put(&jobs, "fail", State::Failed { status: 502, code: "bad_gateway", message: "m".into(), took: Duration::from_secs(3), at: t0 + Duration::from_secs(60) }, t0);
        jobs.expire(t0 + KEEP_FINISHED - Duration::from_secs(1));
        assert_eq!(jobs.len(), 3);
        jobs.expire(t0 + KEEP_FINISHED);
        assert!(jobs.lock().contains_key("fail") && jobs.lock().contains_key("run") && !jobs.lock().contains_key("done"));
        jobs.expire(t0 + KEEP_FINISHED + Duration::from_secs(60));
        assert_eq!(jobs.lock().keys().cloned().collect::<Vec<_>>(), vec!["run".to_string()]);
        jobs.expire(t0 + Duration::from_secs(86_400));
        assert_eq!(jobs.len(), 1, "a running job is never expired");
    }

    #[tokio::test]
    async fn at_most_max_finished_are_kept_and_the_oldest_go_first() {
        let jobs = PictureJobs::default();
        let t0 = Instant::now();
        put(&jobs, "run", State::Running, t0);
        for i in 0..MAX_FINISHED + 3 {
            let at = t0 + Duration::from_secs(i as u64);
            put(&jobs, &format!("j{i}"), State::Done { picture: picture("images/aa/x.jpg"), took: Duration::ZERO, at }, t0);
        }
        jobs.expire(t0 + Duration::from_secs(100));
        assert_eq!(jobs.len(), MAX_FINISHED + 1);
        let held = jobs.lock();
        assert!(held.contains_key("run"));
        for i in 0..3 {
            assert!(!held.contains_key(&format!("j{i}")), "j{i} is among the oldest");
        }
        assert!(held.contains_key("j3") && held.contains_key(&format!("j{}", MAX_FINISHED + 2)));
    }

    #[test]
    fn job_ids_are_32_lowercase_hex_and_differ() {
        let (a, b) = (new_job_id().unwrap(), new_job_id().unwrap());
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()), "{a}");
        assert_ne!(a, b);
    }
}
