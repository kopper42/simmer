'use strict';
// Settings, Logs in the stub API: GET /api/settings/logs, answering as the server's in-memory log
// buffer does (the contract agreed for the endpoint: `after`, `level`, `limit`; the newest
// `limit` records when more match; `first_seq`/`last_seq` whatever the filters). Change both
// together.
//
// `opts.logs` of the stub (all optional):
//   lines       the records held at the start, oldest first: `{ level, target, message, fields, at }`
//               (`level` default 'info', `target` default 'simmer', `fields` default {}, `at` made
//               up one second apart); their seq is given here, starting after `dropped`
//   dropped     how many records of this run were dropped before the first one held (so
//               `first_seq` = dropped + 1)
//   capturing   false: the server keeps no buffer (an empty answer with `capturing: false`)
//   capacity    `{ lines, bytes }` (default 2000 lines, 1 MiB)
//   startedAt   `started_at` (default START)
//
// A test adds lines later with `stub.addLogLines([...])` (same shape as `lines`) and starts the
// server again with `stub.restartLogs(lines)` (new `started_at`, seq from 1). `stub.logsState` is
// the state, for assertions.

const err = (status, code, message) => ({ status, body: { error: { code, message } } });
const LEVELS = ['error', 'warn', 'info', 'debug', 'trace'];
const START = '2026-12-09T10:00:00.000Z';
const MAX_LIMIT = 2000;

function state(stub) {
  if (!stub.logsState) {
    const o = stub.opts.logs || {};
    stub.logsState = {
      capturing: o.capturing !== false,
      capacity: o.capacity || { lines: 2000, bytes: 1048576 },
      startedAt: o.startedAt || START,
      next: (o.dropped || 0) + 1,
      records: [],
    };
    add(stub.logsState, o.lines || []);
  }
  return stub.logsState;
}

/** Give the records their seq and a time one second after the previous one. */
function add(s, lines) {
  if (!s.capturing) return;
  for (const l of lines) {
    const seq = s.next++;
    const at = l.at || new Date(Date.parse(s.startedAt) + seq * 1000).toISOString();
    s.records.push({ seq, at, level: l.level || 'info', target: l.target || 'simmer', message: l.message || '', fields: l.fields || {} });
  }
  // the buffer drops its oldest records beyond its capacity (lines only, here)
  const extra = s.records.length - s.capacity.lines;
  if (extra > 0) s.records.splice(0, extra);
}

function addLines(stub, lines) { add(state(stub), lines); }

function restart(stub, lines = [], startedAt) {
  const s = state(stub);
  s.startedAt = startedAt || new Date(Date.parse(s.startedAt) + 3600 * 1000).toISOString();
  s.next = 1;
  s.records = [];
  add(s, lines);
}

/** A whole number in a range, or null when the value is not one. */
function int(v, min, max) {
  if (!/^\d+$/.test(v)) return null;
  const n = Number(v);
  return n >= min && n <= max ? n : null;
}

/**
 * The route; the gate has let a session through (rule `account`).
 * @returns {{ status: number, body: any }}
 */
function route(stub, method, url, sess) {
  if (!sess || !stub.isAdmin(sess.uid, sess)) return err(403, 'forbidden', 'only an administrator may see or change the settings');
  if (method !== 'GET') return err(405, 'method_not_allowed', 'method not allowed');
  const q = url.searchParams;
  let after = 0, level = null, limit = 1000;
  if (q.has('after')) { after = int(q.get('after'), 0, Number.MAX_SAFE_INTEGER); if (after == null) return err(400, 'bad_request', 'after must be a whole number of 0 or more'); }
  if (q.has('level')) { level = q.get('level'); if (!LEVELS.includes(level)) return err(400, 'bad_request', 'level must be one of error, warn, info, debug, trace'); }
  if (q.has('limit')) { limit = int(q.get('limit'), 1, MAX_LIMIT); if (limit == null) return err(400, 'bad_request', `limit must be from 1 to ${MAX_LIMIT}`); }
  const s = state(stub);
  const most = level ? LEVELS.indexOf(level) : LEVELS.length;
  const match = s.records.filter((r) => r.seq > after && LEVELS.indexOf(r.level) <= most);
  const recs = s.records;
  return {
    status: 200,
    body: {
      entries: match.slice(-limit).map((r) => ({ ...r, fields: { ...r.fields } })),
      first_seq: recs.length ? recs[0].seq : 0,
      last_seq: recs.length ? recs[recs.length - 1].seq : 0,
      started_at: s.startedAt,
      capacity: { ...s.capacity },
      capturing: s.capturing,
    },
  };
}

module.exports = { route, addLines, restart, START };
