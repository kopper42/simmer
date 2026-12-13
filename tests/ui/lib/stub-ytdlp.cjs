'use strict';
// Settings, Video import tools in the stub API: GET /api/settings/yt-dlp, POST …/check, …/update
// and …/restore, answering as src/ytdlp.rs and src/routes.rs (ytdlp_*) do. Change both together.
//
// `opts.ytdlp` of the stub (all optional):
//   mode            'managed' (default) or 'external'
//   enabled         false: drafts.video_ytdlp is not set
//   bundled         version of the bundled program (default '2026.12.06')
//   active          the managed version in use (default none: the bundled one)
//   previous        'bundled' or a version
//   latest          the release a check finds (default 2026.12.20 with notes); null: none checked yet
//   checked         true: a check was made before (last_check filled)
//   checkError      a check fails with this message (502)
//   updateError     the update fails with this message (at the step `failStep`, default 'verifying')
//   problem         the managed copy failed its check at start
//   steps           GET answers per step of a running update (default 1)
//   endsAtOnce      true: the update has ended before the 202 answer (the job is idle in it)
//   checkedBy       'schedule': the check made before (`checked`) was the scheduled one; with
//                   `checkError` too, that check failed (recorded quietly)
//   nextAt          `schedule.next_at` while the scheduled check is on (default AT_NEXT)
//
// The scheduled check is the setting `drafts.video_ytdlp_check` of the settings stub
// (stub-setup.cjs), so PUT /api/settings changes `schedule.every` at once, as on the server.
// GET /api/me carries `ytdlp_update` for an administrator (src/routes.rs me): `known(stub)`.
//
// An update moves one step further with every GET (`steps` GETs per step), so a test sees each
// step and the download's bytes. `stub.ytdlpState` is the state, for assertions.

const err = (status, code, message) => ({ status, body: { error: { code, message } } });
const STEPS = ['checking', 'downloading', 'verifying', 'testing', 'activating'];
const TOTAL = 3145728;
const NOTES = '#### Changes\n- [youtube] Fix the player\n- <b>not bold</b> stays text\n';
const AT = '2026-12-09T10:00:00Z';
const AT_NEXT = '2026-12-16T10:00:00Z';

function state(stub) {
  if (!stub.ytdlpState) {
    const o = stub.opts.ytdlp || {};
    const latest = o.latest === undefined ? { version: '2026.12.20', published_at: '2026-12-08T09:00:00+00:00', notes: NOTES, url: 'https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.20' } : o.latest;
    stub.ytdlpState = {
      mode: o.mode || 'managed',
      enabled: o.enabled !== false,
      bundled: o.bundled || '2026.12.06',
      active: o.active || null,
      previous: o.previous || null,
      release: latest,
      lastCheck: o.checked && o.checkedBy === 'schedule' && o.checkError ? { at: AT, latest: null, error: o.checkError, by: 'schedule' }
        : o.checked && latest ? { at: AT, latest, error: null, by: o.checkedBy || 'admin' } : null,
      nextAt: o.nextAt || AT_NEXT,
      lastAction: null,
      problem: o.problem || null,
      checkError: o.checkError || null,
      updateError: o.updateError || null,
      failStep: o.failStep || 'verifying',
      perStep: o.steps || 1,
      endsAtOnce: !!o.endsAtOnce,
      job: null,
    };
  }
  return stub.ytdlpState;
}

const cmp = (a, b) => {
  const k = (v) => v.split('.').map(Number).concat([0, 0, 0, 0]).slice(0, 4);
  const [x, y] = [k(a), k(b)];
  for (let i = 0; i < 4; i++) if (x[i] !== y[i]) return x[i] < y[i] ? -1 : 1;
  return 0;
};

/** The running update moves on by one GET; when it ends its outcome is recorded. */
function advance(s) {
  const j = s.job;
  if (!j) return;
  j.ticks += 1;
  if (j.ticks < s.perStep) return;
  j.ticks = 0;
  if (j.step === 'checking') {
    // the job asks for the latest release first, and stops when the version in use is as new
    s.lastCheck = { at: AT, latest: s.release, error: null, by: 'admin' };
    const inUse = (s.mode === 'managed' && s.active && !s.problem) ? s.active : s.bundled;
    if (s.release && cmp(inUse, s.release.version) >= 0) {
      s.job = null;
      s.lastAction = { action: 'update', at: AT, ok: true, message: `yt-dlp ${inUse} is already the latest release; nothing was changed.`, version: inUse, by: j.by };
      return;
    }
  }
  if (s.updateError && j.step === s.failStep) {
    s.job = null;
    s.lastAction = { action: 'update', at: AT, ok: false, message: `The update failed, and the yt-dlp in use was not changed: ${s.updateError}`, version: j.version, by: j.by };
    return;
  }
  if (j.step === 'downloading' && j.bytes < TOTAL) { j.bytes = Math.min(TOTAL, j.bytes + TOTAL / 2); return; }
  const next = STEPS[STEPS.indexOf(j.step) + 1];
  if (next) { j.step = next; return; }
  s.job = null;
  s.previous = s.problem ? s.previous : (s.active || 'bundled');
  s.active = j.version;
  s.problem = null;
  s.lastAction = { action: 'update', at: AT, ok: true, message: `yt-dlp ${j.version} is installed and used from now on.`, version: j.version, by: j.by };
}

function answer(s, stub) {
  const managed = s.mode === 'managed';
  const bundled = s.enabled ? { path: '/usr/local/bin/yt-dlp', version: s.bundled, error: null } : null;
  const useManaged = managed && s.active && !s.problem;
  const active = useManaged
    ? { source: 'managed', version: s.active, path: `/data/tools/yt-dlp/versions/${s.active}/yt-dlp` }
    : s.enabled ? { source: 'bundled', version: s.bundled, path: '/usr/local/bin/yt-dlp' } : null;
  const latest = s.lastCheck ? s.lastCheck.latest : null;
  const previous = managed && s.previous ? (s.previous === 'bundled' ? { source: 'bundled', version: s.bundled } : { source: 'managed', version: s.previous }) : null;
  const j = s.job;
  return {
    enabled: s.enabled,
    mode: s.mode,
    active,
    note: null,
    bundled,
    managed_dir: '/data/tools/yt-dlp',
    previous,
    problem: managed ? s.problem : null,
    last_check: s.lastCheck,
    latest,
    update_available: !!(latest && active && cmp(active.version, latest.version) < 0),
    last_action: s.lastAction,
    job: j ? { state: 'running', action: 'update', step: j.step, version: j.version, bytes: j.bytes, total: j.step === 'checking' ? null : TOTAL, started_at: AT } : { state: 'idle' },
    can_update: managed && !j && s.enabled,
    can_restore: managed && !j && !!previous,
    deno: { path: '/usr/local/bin/deno', version: '2.9.8' },
    limits: { program_max_bytes: 33554432, release_json_max_bytes: 2097152, notes_max_chars: 20000, max_redirects: 5 },
    schedule: scheduleOf(s, stub),
  };
}

/** `schedule` of the answer: the setting, and when the next check is due (the server schedules). */
function scheduleOf(s, stub) {
  const every = (stub && SETUP().effective(stub, 'drafts.video_ytdlp_check')) || 'off';
  return { every, scheduler: true, next_at: every !== 'off' && s.enabled ? s.nextAt : null };
}
// required late: stub-setup.cjs reads its fixture when it is loaded
const SETUP = () => require('./stub-setup.cjs');

/** GET /api/me `ytdlp_update`: the newer release the last check found, or null. */
function known(stub) {
  const a = answer(state(stub), stub);
  return a.update_available && a.latest ? a.latest.version : null;
}

/**
 * The routes; the gate has let a session through (rule `account`, CSRF for a POST).
 * @returns {{ status: number, body: any }}
 */
function route(stub, method, pathname, sess) {
  if (!sess || !stub.isAdmin(sess.uid, sess)) return err(403, 'forbidden', 'only an administrator may see or change the settings');
  const s = state(stub);
  if (method === 'GET' && pathname === '/api/settings/yt-dlp') {
    const out = answer(s, stub);
    advance(s);
    return { status: 200, body: out };
  }
  if (method !== 'POST') return err(405, 'method_not_allowed', 'method not allowed');
  const external = () => err(409, 'conflict', 'yt-dlp is managed outside Simmer on this server (drafts.video_ytdlp_updates = external): update it the way it was installed, for example with a new image or the system\'s package manager');
  const busy = () => err(409, 'conflict', 'an update of yt-dlp is already running; wait for it to finish');
  if (pathname === '/api/settings/yt-dlp/check') {
    if (s.checkError) {
      s.lastCheck = { at: AT, latest: s.lastCheck ? s.lastCheck.latest : null, error: s.checkError, by: 'admin' };
      return err(502, 'bad_gateway', s.checkError);
    }
    s.lastCheck = { at: AT, latest: s.release, error: null, by: 'admin' };
    return { status: 200, body: answer(s, stub) };
  }
  if (pathname === '/api/settings/yt-dlp/update') {
    if (s.mode === 'external') return external();
    if (!s.enabled) return err(409, 'conflict', 'video links are off on this server (drafts.video_ytdlp is not set), so yt-dlp is not updated');
    if (s.job) return busy();
    s.job = { step: 'checking', version: s.release ? s.release.version : null, bytes: 0, ticks: 0, by: sess.uid };
    if (s.endsAtOnce) while (s.job) advance(s);
    return { status: 202, body: answer(s, stub) };
  }
  if (pathname === '/api/settings/yt-dlp/restore') {
    if (s.mode === 'external') return external();
    if (s.job) return busy();
    if (!s.previous) return err(409, 'conflict', 'there is no previous version of yt-dlp to restore');
    const target = s.previous;
    s.previous = s.problem ? null : (s.active || 'bundled');
    s.active = target === 'bundled' ? null : target;
    s.problem = null;
    const label = target === 'bundled' ? 'the bundled yt-dlp' : `yt-dlp ${target}`;
    s.lastAction = { action: 'restore', at: AT, ok: true, message: `Restored ${label}; it is used from now on.`, version: target === 'bundled' ? null : target, by: sess.uid };
    return { status: 200, body: answer(s, stub) };
  }
  return err(404, 'not_found', 'no such route');
}

module.exports = { route, known };
