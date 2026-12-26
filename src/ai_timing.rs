//! How long AI calls took recently, for the wait-time estimate (`GET /api/ai/status`).
//!
//! * Per key `(task, model)` a ring of the last [`RING`] successful calls: wall-clock duration
//!   and whether the call started cold. Failures and timeouts are never recorded.
//! * Cold or warm is inferred: a call is cold when no successful call to the same model
//!   completed in the last `idle_cold_secs` seconds (`ai.idle_cold_secs`). Nothing is asked of
//!   the AI host, so this works with any OpenAI-compatible endpoint and any model.
//! * In memory only. The store is shared by every settings snapshot of a running server, so a
//!   settings change keeps the history; a model change simply starts a new key.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

/// Most samples kept per key.
pub const RING: usize = 50;
/// Fewer matching samples than this: fall back to all samples of the key, then to no estimate.
pub const MIN_SAMPLES: usize = 3;

/// What a call is for. The ids are part of the API (`?task=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Task {
    /// A draft from text, a web page or a video (the text model).
    DraftText,
    /// A draft from pictures (the vision model).
    DraftPicture,
    /// Ask, about a recipe or in general.
    Ask,
    /// Smart (AI) scaling.
    Scale,
    /// The lookup of ingredient densities for weight conversion: a much shorter call than
    /// scaling, so it has its own estimate.
    Weights,
    /// A picture made by AI (prompt and picture together).
    PictureGen,
    /// Suggestions for the free days of the meal plan (docs/MEAL_PLAN.md section 14.6).
    PlanSuggest,
}

impl Task {
    pub const ALL: [Task; 7] = [Task::DraftText, Task::DraftPicture, Task::Ask, Task::Scale, Task::Weights, Task::PictureGen, Task::PlanSuggest];

    pub fn id(self) -> &'static str {
        match self {
            Task::DraftText => "draft_text",
            Task::DraftPicture => "draft_picture",
            Task::Ask => "ask",
            Task::Scale => "scale",
            Task::Weights => "weights",
            Task::PictureGen => "picture_gen",
            Task::PlanSuggest => "plan_suggest",
        }
    }

    pub fn parse(s: &str) -> Option<Task> {
        Task::ALL.into_iter().find(|t| t.id() == s)
    }
}

/// The inferred state of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Cold,
    Warm,
    Unknown,
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    secs: f64,
    cold: bool,
}

#[derive(Default)]
struct Inner {
    rings: HashMap<(Task, String), VecDeque<Sample>>,
    /// When the last successful call to each model completed.
    last_ok: HashMap<String, Instant>,
}

/// A call that has started ([`AiTiming::start`]); hand it back to [`AiTiming::finish`] when it
/// succeeded, drop it otherwise.
#[derive(Debug, Clone)]
pub struct Started {
    task: Task,
    model: String,
    at: Instant,
    cold: bool,
}

/// The estimate of one task with the model it would use now.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    pub state: State,
    /// Samples of the key, all states.
    pub samples: usize,
    /// Median duration in seconds, `None` with too few samples.
    pub typical_secs: Option<f64>,
    /// 90th percentile in seconds, `None` with too few samples.
    pub upper_secs: Option<f64>,
}

#[derive(Default)]
pub struct AiTiming {
    inner: Mutex<Inner>,
}

impl AiTiming {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Is `model` cold at `now`: no successful call completed in the last `idle` (or never)?
    fn cold_at(inner: &Inner, model: &str, idle: Duration, now: Instant) -> bool {
        match inner.last_ok.get(model) {
            Some(t) => now.saturating_duration_since(*t) > idle,
            None => true,
        }
    }

    /// A call of `task` to `model` starts now.
    pub fn start(&self, task: Task, model: &str, idle: Duration) -> Started {
        self.start_at(task, model, idle, Instant::now())
    }

    pub fn start_at(&self, task: Task, model: &str, idle: Duration, now: Instant) -> Started {
        let cold = Self::cold_at(&self.lock(), model, idle, now);
        Started { task, model: model.to_string(), at: now, cold }
    }

    /// The call `s` succeeded now: record its duration and the model's last success.
    pub fn finish(&self, s: Started) {
        self.finish_at(s, Instant::now())
    }

    pub fn finish_at(&self, s: Started, now: Instant) {
        if s.model.is_empty() {
            return;
        }
        let secs = now.saturating_duration_since(s.at).as_secs_f64();
        let mut inner = self.lock();
        inner.last_ok.insert(s.model.clone(), now);
        let ring = inner.rings.entry((s.task, s.model)).or_default();
        if ring.len() >= RING {
            ring.pop_front();
        }
        ring.push_back(Sample { secs, cold: s.cold });
    }

    /// A successful call to `model` that is no task of its own (the picture prompt written by
    /// the text model): it keeps the model warm, nothing more.
    pub fn touch(&self, model: &str) {
        if !model.is_empty() {
            self.lock().last_ok.insert(model.to_string(), Instant::now());
        }
    }

    /// The estimate for `task` on `model` (empty: unset).
    pub fn estimate(&self, task: Task, model: &str, idle: Duration) -> Estimate {
        self.estimate_at(task, model, idle, Instant::now())
    }

    pub fn estimate_at(&self, task: Task, model: &str, idle: Duration, now: Instant) -> Estimate {
        let none = |state, samples| Estimate { state, samples, typical_secs: None, upper_secs: None };
        if model.is_empty() {
            return none(State::Unknown, 0);
        }
        let inner = self.lock();
        let ring: Vec<Sample> = inner.rings.get(&(task, model.to_string())).map(|r| r.iter().copied().collect()).unwrap_or_default();
        let state = if !inner.last_ok.contains_key(model) {
            State::Unknown
        } else if Self::cold_at(&inner, model, idle, now) {
            State::Cold
        } else {
            State::Warm
        };
        drop(inner);
        let matching: Vec<f64> = match state {
            State::Unknown => vec![],
            s => ring.iter().filter(|x| x.cold == (s == State::Cold)).map(|x| x.secs).collect(),
        };
        let mut chosen = if matching.len() >= MIN_SAMPLES { matching } else { ring.iter().map(|x| x.secs).collect() };
        if chosen.len() < MIN_SAMPLES {
            return none(state, ring.len());
        }
        chosen.sort_by(|a, b| a.total_cmp(b));
        Estimate { state, samples: ring.len(), typical_secs: Some(quantile(&chosen, 0.5)), upper_secs: Some(quantile(&chosen, 0.9)) }
    }
}

/// The `q` quantile of sorted, non-empty `v`, interpolated linearly between neighbours.
fn quantile(v: &[f64], q: f64) -> f64 {
    let pos = q * (v.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    v[lo] + (v[hi] - v[lo]) * (pos - lo as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Duration = Duration::from_secs(300);

    /// Record one call of `secs` that starts at `t` and return when it ended.
    fn call(s: &AiTiming, task: Task, model: &str, t: Instant, secs: u64) -> Instant {
        let started = s.start_at(task, model, IDLE, t);
        let end = t + Duration::from_secs(secs);
        s.finish_at(started, end);
        end
    }

    #[test]
    fn task_ids_round_trip() {
        for t in Task::ALL {
            assert_eq!(Task::parse(t.id()), Some(t));
        }
        assert_eq!(Task::parse("dance"), None);
    }

    #[test]
    fn ring_keeps_the_last_fifty() {
        let s = AiTiming::new();
        let mut t = Instant::now();
        for i in 0..70u64 {
            // 1 s apart: every call after the first is warm
            t = call(&s, Task::Ask, "m", t, 10 + i) + Duration::from_secs(1);
        }
        let e = s.estimate_at(Task::Ask, "m", IDLE, t);
        assert_eq!(e.samples, RING);
        assert_eq!(e.state, State::Warm);
        // the warm samples left are 30..=79 s (the first cold one, 10 s, was pushed out)
        assert_eq!(e.typical_secs, Some(54.5));
    }

    #[test]
    fn cold_is_inferred_from_the_idle_time() {
        let s = AiTiming::new();
        let t0 = Instant::now();
        // never called: cold at the start, unknown as a state
        let first = s.start_at(Task::Scale, "m", IDLE, t0);
        assert!(first.cold);
        assert_eq!(s.estimate_at(Task::Scale, "m", IDLE, t0).state, State::Unknown);
        let end = t0 + Duration::from_secs(5);
        s.finish_at(first, end);
        // exactly at the threshold still warm, one second later cold
        assert_eq!(s.estimate_at(Task::Scale, "m", IDLE, end + IDLE).state, State::Warm);
        assert!(!s.start_at(Task::Scale, "m", IDLE, end + IDLE).cold);
        assert_eq!(s.estimate_at(Task::Scale, "m", IDLE, end + IDLE + Duration::from_secs(1)).state, State::Cold);
        assert!(s.start_at(Task::Scale, "m", IDLE, end + IDLE + Duration::from_secs(1)).cold);
        // a call of another task to the same model keeps it warm; another model does not
        let later = end + Duration::from_secs(1000);
        let e2 = call(&s, Task::Ask, "m", later, 2);
        assert_eq!(s.estimate_at(Task::Scale, "m", IDLE, e2).state, State::Warm);
        assert_eq!(s.estimate_at(Task::Scale, "other", IDLE, e2).state, State::Unknown);
        // touch keeps a model warm too
        s.touch("other");
        assert_eq!(s.estimate(Task::Scale, "other", IDLE).state, State::Warm);
    }

    #[test]
    fn quantiles_use_the_matching_state_then_fall_back() {
        let s = AiTiming::new();
        let mut t = Instant::now();
        let gap = Duration::from_secs(1000); // longer than IDLE: every call cold
        // two samples only: no estimate yet
        t = call(&s, Task::DraftText, "m", t, 60) + gap;
        t = call(&s, Task::DraftText, "m", t, 80) + gap;
        let e = s.estimate_at(Task::DraftText, "m", IDLE, t);
        assert_eq!((e.state, e.samples, e.typical_secs, e.upper_secs), (State::Cold, 2, None, None));
        // three cold samples: an estimate from them
        t = call(&s, Task::DraftText, "m", t, 100);
        // now warm, with no warm samples: falls back to all three
        let e = s.estimate_at(Task::DraftText, "m", IDLE, t);
        assert_eq!(e.state, State::Warm);
        assert_eq!(e.typical_secs, Some(80.0));
        assert_eq!(e.upper_secs, Some(96.0));
        // three warm samples: the warm estimate uses only them
        for secs in [10, 12, 20] {
            t = call(&s, Task::DraftText, "m", t, secs);
        }
        let e = s.estimate_at(Task::DraftText, "m", IDLE, t);
        assert_eq!((e.state, e.samples, e.typical_secs), (State::Warm, 6, Some(12.0)));
        assert!((e.upper_secs.unwrap() - 18.4).abs() < 1e-9);
        // cold again: the cold samples only
        let e = s.estimate_at(Task::DraftText, "m", IDLE, t + gap);
        assert_eq!((e.state, e.typical_secs), (State::Cold, Some(80.0)));
    }

    #[test]
    fn unknown_without_a_model_or_history() {
        let s = AiTiming::new();
        let t = Instant::now();
        for _ in 0..3 {
            call(&s, Task::Ask, "m", t, 5);
        }
        let e = s.estimate_at(Task::Ask, "", IDLE, t);
        assert_eq!((e.state, e.samples, e.typical_secs), (State::Unknown, 0, None));
        // calls with an unset model are not recorded
        let started = s.start_at(Task::Ask, "", IDLE, t);
        s.finish_at(started, t);
        assert_eq!(s.estimate_at(Task::Ask, "", IDLE, t).samples, 0);
        // the model is known, but this task has no history
        let e = s.estimate_at(Task::Scale, "m", IDLE, t);
        assert_eq!((e.state, e.samples, e.typical_secs), (State::Warm, 0, None));
    }
}
