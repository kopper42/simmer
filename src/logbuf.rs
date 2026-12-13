//! The server's recent log lines, kept in memory for Settings, Logs (`GET /api/settings/logs`).
//!
//! The log lines go to standard error as before (the journal or `docker logs` keeps them all);
//! [`CaptureLayer`] also puts each one that passes the same filter (`RUST_LOG`) into a bounded
//! ring buffer ([`LogBuffer`]). Nothing is written anywhere: the buffer starts empty at every
//! start. Only `simmer serve` installs it ([`install`]), so CLI commands and the stdio MCP
//! server keep nothing.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use chrono::{DateTime, Utc};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

/// At most this many records are held; the oldest go first.
pub const MAX_LINES: usize = 2000;
/// At most about this much text is held (see [`Record::size`]); the oldest records go first.
pub const MAX_BYTES: usize = 1024 * 1024;
/// The message and the fields of one record together are cut at this length, so one huge
/// line (a model's whole answer, say) cannot push out everything else.
pub const MAX_RECORD_BYTES: usize = 8 * 1024;
/// What a cut message or field value ends with.
pub const CUT_MARK: &str = " …[cut]";

/// One log line.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// Starts at 1 and grows by one per record for the life of the process; never reused.
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub level: Level,
    pub target: String,
    pub message: String,
    /// The other fields of the event, in the order they were given, as text.
    pub fields: Vec<(String, String)>,
}

impl Record {
    /// What the record counts against [`MAX_BYTES`]: its text plus a fixed amount for the
    /// rest, so a flood of empty lines is bounded too.
    pub fn size(&self) -> usize {
        64 + self.target.len() + self.message.len() + self.fields.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>()
    }
}

/// What a reader gets: the records that matched, and the seqs the buffer holds right now
/// (whatever matched; both 0 when it is empty).
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub entries: Vec<Record>,
    pub first_seq: u64,
    pub last_seq: u64,
}

struct Inner {
    records: VecDeque<Record>,
    bytes: usize,
    next_seq: u64,
}

/// The ring buffer. Cheap to fill: one short critical section per record, no allocation
/// under the lock beyond the queue's own.
pub struct LogBuffer {
    inner: Mutex<Inner>,
    started_at: DateTime<Utc>,
    max_lines: usize,
    max_bytes: usize,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl LogBuffer {
    pub fn new() -> Self {
        Self::with_caps(MAX_LINES, MAX_BYTES)
    }

    /// A buffer with other caps (tests).
    pub fn with_caps(max_lines: usize, max_bytes: usize) -> Self {
        Self { inner: Mutex::new(Inner { records: VecDeque::new(), bytes: 0, next_seq: 1 }), started_at: Utc::now(), max_lines: max_lines.max(1), max_bytes }
    }

    /// The lock, also after a thread panicked while holding it: the queue is consistent after
    /// every step, and logging must never panic.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    /// (lines, bytes)
    pub fn capacity(&self) -> (usize, usize) {
        (self.max_lines, self.max_bytes)
    }

    /// Add one record (the message and fields are cut to [`MAX_RECORD_BYTES`] here); its seq.
    pub fn push(&self, at: DateTime<Utc>, level: Level, target: &str, message: String, fields: Vec<(String, String)>) -> u64 {
        let (message, fields) = cut_record(message, fields);
        let mut r = Record { seq: 0, at, level, target: target.to_string(), message, fields };
        let size = r.size();
        let mut g = self.lock();
        r.seq = g.next_seq;
        g.next_seq += 1;
        g.bytes += size;
        g.records.push_back(r);
        // The newest record always stays, even alone over the byte cap (it cannot be: a record
        // is cut far below it).
        while g.records.len() > 1 && (g.records.len() > self.max_lines || g.bytes > self.max_bytes) {
            if let Some(old) = g.records.pop_front() {
                g.bytes -= old.size();
            }
        }
        g.next_seq - 1
    }

    /// The records with `seq > after` at `min_level` or more severe (None: every level), at
    /// most `limit` of them: the newest when more match. Ascending by seq.
    pub fn snapshot(&self, after: u64, min_level: Option<Level>, limit: usize) -> Snapshot {
        let g = self.lock();
        let first_seq = g.records.front().map_or(0, |r| r.seq);
        let last_seq = g.records.back().map_or(0, |r| r.seq);
        // Walk from the newest end, so the newest `limit` are taken without copying the rest.
        let mut entries: Vec<Record> = g
            .records
            .iter()
            .rev()
            .take_while(|r| r.seq > after)
            .filter(|r| min_level.is_none_or(|l| r.level <= l))
            .take(limit)
            .cloned()
            .collect();
        drop(g);
        entries.reverse();
        Snapshot { entries, first_seq, last_seq }
    }
}

/// Cut `s` to at most `max` bytes (on a character boundary), ending with [`CUT_MARK`] when cut.
fn cut(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut end = max.saturating_sub(CUT_MARK.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s.push_str(CUT_MARK);
}

/// The message first, then the fields in order, share [`MAX_RECORD_BYTES`]. A field that no
/// longer fits keeps its name with a cut value; the ones after it keep their name only.
fn cut_record(mut message: String, mut fields: Vec<(String, String)>) -> (String, Vec<(String, String)>) {
    cut(&mut message, MAX_RECORD_BYTES);
    let mut left = MAX_RECORD_BYTES - message.len();
    for (k, v) in &mut fields {
        left = left.saturating_sub(k.len());
        if v.len() > left {
            if left < CUT_MARK.len() {
                *v = CUT_MARK.trim_start().to_string();
            } else {
                cut(v, left);
            }
        }
        left = left.saturating_sub(v.len());
    }
    (message, fields)
}

// ----- the process-wide buffer -------------------------------------------------------------------

static GLOBAL: OnceLock<Arc<LogBuffer>> = OnceLock::new();

/// The buffer of this process, made on the first call. `simmer serve` calls it before logging
/// starts; the route reads it with [`global`].
pub fn install() -> Arc<LogBuffer> {
    GLOBAL.get_or_init(|| Arc::new(LogBuffer::new())).clone()
}

/// The buffer, when [`install`] was called (None for CLI commands and the stdio MCP server).
pub fn global() -> Option<Arc<LogBuffer>> {
    GLOBAL.get().cloned()
}

// ----- the answer of GET /api/settings/logs ------------------------------------------------------

/// What `GET /api/settings/logs` was asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub after: u64,
    pub level: Option<Level>,
    pub limit: usize,
}

/// The default `limit`.
pub const DEFAULT_LIMIT: usize = 1000;

/// Read the query string (`after`, `level`, `limit`; others are passed over). Err: what is
/// wrong, for a 400.
pub fn parse_query(q: Option<&str>) -> Result<Query, String> {
    let mut out = Query { after: 0, level: None, limit: DEFAULT_LIMIT };
    for (k, v) in url::form_urlencoded::parse(q.unwrap_or("").as_bytes()) {
        match k.as_ref() {
            "after" => out.after = v.parse().map_err(|_| format!("after must be a log line number (0 or more), not {v:?}"))?,
            "level" => {
                out.level = Some(match v.as_ref() {
                    "error" => Level::ERROR,
                    "warn" => Level::WARN,
                    "info" => Level::INFO,
                    "debug" => Level::DEBUG,
                    "trace" => Level::TRACE,
                    _ => return Err(format!("level must be one of error, warn, info, debug, trace, not {v:?}")),
                })
            }
            "limit" => {
                out.limit = v.parse().ok().filter(|n| (1..=MAX_LINES).contains(n)).ok_or_else(|| format!("limit must be a number from 1 to {MAX_LINES}, not {v:?}"))?
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The JSON answer for `q` from `buf` (None: this process keeps no lines).
pub fn answer(buf: Option<&LogBuffer>, q: &Query) -> serde_json::Value {
    let (snap, started_at, capacity, capturing) = match buf {
        Some(b) => (b.snapshot(q.after, q.level, q.limit), b.started_at(), b.capacity(), true),
        None => (Snapshot::default(), *PROCESS_START.get_or_init(Utc::now), (MAX_LINES, MAX_BYTES), false),
    };
    let ts = |t: DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let entries: Vec<serde_json::Value> = snap
        .entries
        .iter()
        .map(|r| {
            let fields: serde_json::Map<String, serde_json::Value> = r.fields.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect();
            serde_json::json!({
                "seq": r.seq,
                "at": ts(r.at),
                "level": r.level.as_str().to_ascii_lowercase(),
                "target": r.target,
                "message": r.message,
                "fields": fields,
            })
        })
        .collect();
    serde_json::json!({
        "entries": entries,
        "first_seq": snap.first_seq,
        "last_seq": snap.last_seq,
        "started_at": ts(started_at),
        "capacity": {"lines": capacity.0, "bytes": capacity.1},
        "capturing": capturing,
    })
}

/// When the answer without a buffer says the process started: the first time it was asked.
static PROCESS_START: OnceLock<DateTime<Utc>> = OnceLock::new();

// ----- the tracing layer -------------------------------------------------------------------------

/// The path of Settings, Logs. Its own request lines are not captured: the page asks every few
/// seconds, and at `tower_http=debug` each poll would add two lines to what it shows.
const LOGS_PATH: &str = "/api/settings/logs";

/// Marks a request span of [`LOGS_PATH`] (span extension).
struct LogsRequest;

/// The layer that fills a [`LogBuffer`]. Put it under the same filter as the output to
/// standard error so both see the same lines.
pub struct CaptureLayer {
    buf: Arc<LogBuffer>,
}

impl CaptureLayer {
    pub fn new(buf: Arc<LogBuffer>) -> Self {
        Self { buf }
    }
}

impl<S> Layer<S> for CaptureLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        // tower-http's request span (TraceLayer in src/routes.rs) carries the uri
        if attrs.metadata().name() != "request" || !attrs.metadata().target().starts_with("tower_http") {
            return;
        }
        let mut v = UriVisitor(false);
        attrs.record(&mut v);
        if v.0
            && let Some(span) = ctx.span(id)
        {
            span.extensions_mut().insert(LogsRequest);
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let meta = event.metadata();
        if meta.target().starts_with("tower_http")
            && let Some(scope) = ctx.event_scope(event)
            && scope.into_iter().any(|s| s.extensions().get::<LogsRequest>().is_some())
        {
            return;
        }
        let mut v = FieldVisitor::default();
        event.record(&mut v);
        // events of the `log` crate (through tracing-log) carry their real target as a field
        let target = v.log_target.take();
        self.buf.push(Utc::now(), *meta.level(), target.as_deref().unwrap_or(meta.target()), v.message, v.fields);
    }
}

/// Is the `uri` field of a request span [`LOGS_PATH`], with or without a query?
struct UriVisitor(bool);

impl Visit for UriVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "uri" {
            let uri = format!("{value:?}");
            // the uri is the path and query of the request, or a whole address
            let path = uri.split_once("://").map_or(uri.as_str(), |(_, rest)| rest.find('/').map_or("", |i| &rest[i..]));
            self.0 = path.strip_prefix(LOGS_PATH).is_some_and(|rest| rest.is_empty() || rest.starts_with('?'));
        }
    }
}

#[derive(Default)]
struct FieldVisitor {
    message: String,
    fields: Vec<(String, String)>,
    log_target: Option<String>,
}

impl FieldVisitor {
    fn put(&mut self, field: &Field, value: String) {
        match field.name() {
            "message" => self.message = value,
            "log.target" => self.log_target = Some(value),
            n if n.starts_with("log.") => {}
            n => self.fields.push((n.to_string(), value)),
        }
    }
}

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.put(field, value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let mut s = String::new();
        let _ = write!(s, "{value:?}");
        self.put(field, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    fn push(b: &LogBuffer, level: Level, msg: &str) -> u64 {
        b.push(Utc::now(), level, "t", msg.into(), vec![])
    }

    fn seqs(s: &Snapshot) -> Vec<u64> {
        s.entries.iter().map(|r| r.seq).collect()
    }

    #[test]
    fn seqs_start_at_one_and_grow_in_order() {
        let b = LogBuffer::new();
        assert_eq!(b.snapshot(0, None, 10).first_seq, 0);
        assert_eq!(b.snapshot(0, None, 10).last_seq, 0);
        for i in 1..=5 {
            assert_eq!(push(&b, Level::INFO, &format!("line {i}")), i);
        }
        let s = b.snapshot(0, None, 100);
        assert_eq!(seqs(&s), vec![1, 2, 3, 4, 5]);
        assert_eq!(s.entries[2].message, "line 3");
        assert_eq!((s.first_seq, s.last_seq), (1, 5));
        assert_eq!(seqs(&b.snapshot(3, None, 100)), vec![4, 5]);
        assert!(b.snapshot(5, None, 100).entries.is_empty());
    }

    #[test]
    fn the_line_cap_drops_the_oldest_and_never_reuses_a_seq() {
        let b = LogBuffer::with_caps(3, MAX_BYTES);
        for i in 1..=5 {
            push(&b, Level::INFO, &format!("{i}"));
        }
        let s = b.snapshot(0, None, 100);
        assert_eq!(seqs(&s), vec![3, 4, 5]);
        assert_eq!((s.first_seq, s.last_seq), (3, 5));
        assert_eq!(push(&b, Level::INFO, "6"), 6);
        assert_eq!(b.snapshot(0, None, 100).first_seq, 4);
    }

    #[test]
    fn the_byte_cap_drops_the_oldest() {
        let one = Record { seq: 0, at: Utc::now(), level: Level::INFO, target: "t".into(), message: "x".repeat(1000), fields: vec![] }.size();
        let b = LogBuffer::with_caps(100, one * 3 + 10);
        for _ in 0..5 {
            push(&b, Level::INFO, &"x".repeat(1000));
        }
        let s = b.snapshot(0, None, 100);
        assert_eq!(seqs(&s), vec![3, 4, 5]);
        // the default caps
        assert_eq!(LogBuffer::new().capacity(), (2000, 1048576));
        let b = LogBuffer::new();
        for _ in 0..2000 {
            push(&b, Level::INFO, &"y".repeat(4000));
        }
        let s = b.snapshot(0, None, 2000);
        let held: usize = s.entries.iter().map(Record::size).sum();
        assert!(held <= MAX_BYTES && s.entries.len() < 2000 && s.last_seq == 2000, "{held} {}", s.entries.len());
    }

    #[test]
    fn level_and_limit_take_the_newest_that_match() {
        let b = LogBuffer::new();
        for (i, l) in [Level::ERROR, Level::INFO, Level::WARN, Level::DEBUG, Level::WARN, Level::TRACE].into_iter().enumerate() {
            push(&b, l, &format!("{i}"));
        }
        assert_eq!(seqs(&b.snapshot(0, Some(Level::WARN), 100)), vec![1, 3, 5]);
        assert_eq!(seqs(&b.snapshot(0, Some(Level::ERROR), 100)), vec![1]);
        assert_eq!(seqs(&b.snapshot(0, Some(Level::TRACE), 100)), vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(seqs(&b.snapshot(0, Some(Level::WARN), 2)), vec![3, 5]);
        assert_eq!(seqs(&b.snapshot(1, None, 2)), vec![5, 6]);
        let s = b.snapshot(0, Some(Level::ERROR), 1);
        assert_eq!((s.first_seq, s.last_seq), (1, 6), "the seqs held, whatever the filter");
    }

    #[test]
    fn a_long_record_is_cut_with_a_mark() {
        let b = LogBuffer::new();
        let long = "é".repeat(MAX_RECORD_BYTES);
        b.push(Utc::now(), Level::INFO, "t", long, vec![("a".into(), "short".into()), ("b".into(), "z".repeat(100)), ("c".into(), "z".into())]);
        let r = &b.snapshot(0, None, 1).entries[0];
        assert!(r.message.len() <= MAX_RECORD_BYTES && r.message.ends_with(CUT_MARK), "{}", r.message.len());
        assert_eq!(r.fields.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c"]);
        assert!(r.fields.iter().all(|(_, v)| v == "…[cut]"), "{:?}", r.fields);
        assert!(r.size() < MAX_RECORD_BYTES + 200);

        // a short message leaves room for the fields
        b.push(Utc::now(), Level::INFO, "t", "hi".into(), vec![("big".into(), "q".repeat(MAX_RECORD_BYTES * 2)), ("after".into(), "kept?".into())]);
        let r = &b.snapshot(1, None, 1).entries[0];
        assert_eq!(r.message, "hi");
        assert!(r.fields[0].1.ends_with(CUT_MARK) && r.fields[0].1.len() < MAX_RECORD_BYTES);
        assert_eq!(r.fields[1].1, "…[cut]", "{:?}", r.fields);
    }

    #[test]
    fn a_poisoned_lock_is_recovered() {
        let b = Arc::new(LogBuffer::new());
        let b2 = b.clone();
        let _ = std::thread::spawn(move || {
            let _g = b2.inner.lock().unwrap();
            panic!("poison it");
        })
        .join();
        assert!(b.inner.is_poisoned());
        assert_eq!(push(&b, Level::INFO, "still"), 1);
        assert_eq!(b.snapshot(0, None, 10).entries.len(), 1);
    }

    #[test]
    fn the_layer_captures_events_with_their_fields() {
        let buf = Arc::new(LogBuffer::new());
        let sub = tracing_subscriber::registry().with(CaptureLayer::new(buf.clone()));
        tracing::subscriber::with_default(sub, || {
            tracing::warn!(target: "simmer::routes", uid = "anna", count = 3, ok = true, "text of the line");
            tracing::info!("plain {}", 42);
            let span = tracing::debug_span!(target: "tower_http::trace::make_span", "request", uri = %"/api/settings/logs?after=3");
            span.in_scope(|| {
                tracing::debug!(target: "tower_http::trace::on_request", "started processing request");
                tracing::info!(target: "simmer::other", "inside, from Simmer");
            });
            let span = tracing::debug_span!(target: "tower_http::trace::make_span", "request", uri = %"/api/settings/logsx");
            span.in_scope(|| tracing::debug!(target: "tower_http::trace::on_request", "started processing request"));
        });
        let s = buf.snapshot(0, None, 100);
        let lines: Vec<(&str, &str)> = s.entries.iter().map(|r| (r.target.as_str(), r.message.as_str())).collect();
        assert_eq!(
            lines,
            vec![("simmer::routes", "text of the line"), (module_path!(), "plain 42"), ("simmer::other", "inside, from Simmer"), ("tower_http::trace::on_request", "started processing request")]
        );
        let r = &s.entries[0];
        assert_eq!(r.level, Level::WARN);
        assert_eq!(r.fields, vec![("uid".into(), "anna".into()), ("count".into(), "3".into()), ("ok".into(), "true".into())]);
        assert!(s.entries[1].fields.is_empty());
    }

    #[test]
    fn the_query_and_the_answer() {
        assert_eq!(parse_query(None).unwrap(), Query { after: 0, level: None, limit: 1000 });
        assert_eq!(parse_query(Some("after=7&level=warn&limit=2000&other=x")).unwrap(), Query { after: 7, level: Some(Level::WARN), limit: 2000 });
        for bad in ["after=-1", "after=x", "level=WARN", "level=", "level=fatal", "limit=0", "limit=2001", "limit=ten"] {
            assert!(parse_query(Some(bad)).is_err(), "{bad}");
        }
        let v = answer(None, &parse_query(None).unwrap());
        assert_eq!(v["capturing"], false);
        assert_eq!((v["first_seq"].as_u64(), v["last_seq"].as_u64(), v["entries"].as_array().map(Vec::len)), (Some(0), Some(0), Some(0)));
        assert_eq!(v["capacity"], serde_json::json!({"lines": 2000, "bytes": 1048576}));

        let b = LogBuffer::new();
        let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.678Z").unwrap().with_timezone(&Utc);
        b.push(at, Level::WARN, "simmer::routes", "text of the line".into(), vec![("uid".into(), "anna".into())]);
        b.push(at, Level::INFO, "simmer::x", "two".into(), vec![]);
        let v = answer(Some(&b), &parse_query(None).unwrap());
        assert_eq!(v["capturing"], true);
        assert_eq!(
            v["entries"][0],
            serde_json::json!({"seq": 1, "at": "2026-01-02T03:04:05.678Z", "level": "warn", "target": "simmer::routes", "message": "text of the line", "fields": {"uid": "anna"}})
        );
        assert_eq!(v["entries"][1]["fields"], serde_json::json!({}));
        assert!(v["started_at"].as_str().unwrap().ends_with('Z'));
    }
}
