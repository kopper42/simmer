// Settings, Logs: the server's recent log lines, for an administrator who wants to see what went
// wrong without a shell on the server (GET /api/settings/logs). The server keeps the last lines in
// memory only, since it last started, so this is a window on the recent past, not an archive.
//
// - Opening the section loads every line the server holds (`limit` = the most the endpoint gives),
//   oldest at the top, and scrolls to the newest at the bottom.
// - The level filter and the search work on the lines already in the page; the server is always
//   asked for every level. So following, the line count and the "older lines were dropped" notice
//   mean the same whatever is chosen, and changing the filter costs no request.
// - The search matches the message, the target and the fields' names and values, without case: a
//   failure the visitor saw carries an `error_id`, and pasting it here finds its line.
// - Follow (on by default) asks for the lines after the newest one held every FOLLOW_MS. It never
//   sends a second request while one runs, asks nothing while the tab is hidden, and stops for
//   good once the section is no longer the open one. New lines keep the view at the bottom only
//   when it was at the bottom: someone who scrolled up to read is not moved.
// - A changed `started_at`, or a `last_seq` below the newest line held, means the server started
//   again: the lines held are thrown away and loaded afresh.
// - New lines are not announced to a screen reader (the list is no live region); a failed load
//   and a finished copy are.
// - Log text can hold anything a request sent, so it goes into the page as text only.
//
// For administrators only, as the rest of the server's settings (sections.js).

import { el, setKids } from '../../core/dom.js';
import { api } from '../../core/api.js';
import { button, banner, errorBanner, busyLine, emptyState, field, input, select, announce, toast } from '../../core/ui.js';
import { fmtDateTime, fmtBytes, plural } from '../../core/format.js';

const BASE = '/api/settings/logs';
/** How often new lines are asked for while following, in milliseconds. */
export const FOLLOW_MS = 3000;
/** The most lines kept in the page (and asked for at once); the oldest go first. */
export const MAX_LINES = 2000;
/** How close to the bottom (in pixels) still counts as "at the bottom". */
const BOTTOM_SLACK = 24;

/** The levels, most severe first, and what choosing each as the least severe one shows. */
const LEVELS = ['error', 'warn', 'info', 'debug', 'trace'];
const FILTERS = [
  { value: 'error', label: 'Errors only' },
  { value: 'warn', label: 'Warnings and errors' },
  { value: 'info', label: 'Info and above' },
  { value: 'trace', label: 'Everything (with debug and trace)' },
];
const rank = (level) => { const i = LEVELS.indexOf(level); return i < 0 ? LEVELS.length : i; };

/**
 * One record as one line of plain text, as Copy and Download give it:
 * `2026-01-02T03:04:05.678Z WARN simmer::routes text of the line uid=anna error_id=ab12cd`.
 * A field value with a space, a quote or nothing in it is quoted, so the line reads back.
 * @param {{ at: string, level: string, target: string, message: string, fields?: Object<string, string> }} r
 * @returns {string}
 */
export function lineText(r) {
  const parts = [r.at, String(r.level || '').toUpperCase(), r.target, r.message];
  for (const [k, v] of fieldList(r)) parts.push(`${k}=${quoted(v)}`);
  return parts.filter((p) => p !== '' && p != null).join(' ');
}
const quoted = (v) => (v === '' || /[\s"]/.test(v) ? JSON.stringify(v) : v);
const fieldList = (r) => Object.entries(r.fields || {}).map(([k, v]) => [k, String(v)]);

/** The time of a line in the visitor's locale: the time alone today, with the date otherwise. */
function shortTime(at) {
  const d = new Date(at);
  if (Number.isNaN(d.getTime())) return String(at || '');
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
  return d.toDateString() === new Date().toDateString() ? time : `${d.toLocaleDateString()} ${time}`;
}

/**
 * Fill the section.
 * @param {HTMLElement} body
 * @param {{ current: () => boolean }} ctx
 */
export async function mount(body, ctx) {
  const view = {
    ctx, body,
    /** @type {Array<{ rec: any, node: HTMLElement, hay: string }>} */
    lines: [],
    last: 0, startedAt: null, info: null,
    level: 'info', query: '',
    follow: true, busy: false, timer: null, failed: false,
  };

  const status = el('div', { class: 'logs-status' });
  setKids(body, status);
  setKids(status, busyLine('Loading the log…'));

  const first = await fetchLines(view, 0);
  if (!ctx.current()) return;
  if (first.error) {
    // nothing to show yet: the error and Try again, as the other sections do
    setKids(status, errorBanner(first.error, ' ', button({ label: 'Try again', size: 'sm', onClick: () => mount(body, ctx) })));
    return;
  }
  build(view);
  take(view, first.answer, true);
  if (view.info.capturing !== false) schedule(view);
}

/**
 * Ask for the lines after `after`. Never throws: an error comes back as `{ error }`.
 * @returns {Promise<{ answer?: any, error?: any }>}
 */
async function fetchLines(view, after) {
  const q = `?limit=${MAX_LINES}` + (after > 0 ? `&after=${after}` : '');
  try {
    return { answer: await api(BASE + q) };
  } catch (error) {
    return { error };
  }
}

/** The controls, the notices and the (empty) list. Built once per visit of the section. */
function build(view) {
  const { body } = view;
  view.notice = el('div', { class: 'logs-notices' });
  view.problem = el('div', { class: 'logs-problem' });

  const search = input({ type: 'search', name: 'logs-search', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none', placeholder: 'Text, target or an error id' });
  let said = null;
  search.addEventListener('input', () => {
    view.query = search.value.trim().toLowerCase();
    applyFilter(view);
    // the count is said once the visitor stops typing, not at every letter
    clearTimeout(said);
    said = setTimeout(() => { if (view.ctx.current()) announce(view.countText); }, 600);
  });
  const level = select({ name: 'logs-level' }, FILTERS, view.level);
  level.addEventListener('change', () => {
    view.level = level.value;
    applyFilter(view);
    announce(view.countText);
  });

  const followBox = el('input', { type: 'checkbox', name: 'logs-follow' });
  followBox.checked = view.follow;
  const refresh = button({ label: 'Refresh', icon: 'refresh', size: 'sm', class: 'logs-refresh', onClick: () => tick(view, true) });
  refresh.hidden = view.follow;
  followBox.addEventListener('change', () => {
    view.follow = followBox.checked;
    refresh.hidden = view.follow;
    // turning it on catches up at once rather than after a pause
    if (view.follow) tick(view, true);
  });
  view.refresh = refresh;

  const copy = button({ label: 'Copy', icon: 'copy', size: 'sm', class: 'logs-copy', onClick: () => copyShown(view) });
  const download = button({ label: 'Download', icon: 'download', size: 'sm', class: 'logs-download', onClick: () => downloadShown(view) });
  view.copy = copy;
  view.download = download;

  view.count = el('p', { class: 'muted small logs-count' });
  // a scrolling region a keyboard can reach and scroll; not a live region, so new lines are quiet
  view.list = el('ol', { class: 'logs-list', tabindex: '0', 'aria-label': 'Log lines, oldest first' });
  view.none = el('p', { class: 'muted logs-none', hidden: true }, 'No line matches the level and the search.');
  view.empty = emptyState({ icon: 'info', title: 'No log lines yet', message: 'The server has written nothing at these levels since it started. New lines appear here as they are written.', headingLevel: 3 });
  view.empty.classList.add('logs-empty');
  view.empty.hidden = true;

  view.controls = el('div', { class: 'logs-controls' },
    el('div', { class: 'logs-filters' },
      field({ label: 'Show', control: level, class: 'logs-level' }),
      field({ label: 'Search the lines', control: search, class: 'logs-search' })),
    el('div', { class: 'btn-row logs-actions' },
      el('label', { class: 'check logs-follow' }, followBox, el('span', {}, 'Follow new lines')),
      refresh, copy, download));

  setKids(body,
    el('p', { class: 'set-lead' }, 'What the server wrote to its log recently: requests that failed, warnings, and what it did. A failure shown to someone carries an error id; search for it here to find what went wrong.'),
    view.notice,
    view.controls,
    view.problem,
    view.count,
    view.list,
    view.none,
    view.empty);
}

/**
 * Take an answer of the server: the lines held at first, or the new lines while following.
 * @param {boolean} fresh the lines held are replaced (the first load, or after a restart)
 */
function take(view, a, fresh) {
  const restarted = view.startedAt != null && (a.started_at !== view.startedAt || (a.last_seq || 0) < view.last);
  if (restarted && !fresh) {
    // the server started again since the last answer: its numbers start over, so load afresh
    view.startedAt = null;
    view.last = 0;
    return reload(view);
  }
  view.info = a;
  view.startedAt = a.started_at;
  paintNotice(view);
  if (a.capturing === false) {
    view.controls.hidden = true;
    view.count.hidden = true;
    view.list.hidden = true;
    view.empty.hidden = true;
    view.none.hidden = true;
    return;
  }
  const atBottom = fresh || isAtBottom(view.list);
  if (fresh) {
    view.lines = [];
    view.list.replaceChildren();
  }
  const got = (a.entries || []).filter((r) => r.seq > view.last);
  if (got.length) {
    const frag = document.createDocumentFragment();
    for (const r of got) {
      const line = lineOf(r);
      view.lines.push(line);
      frag.append(line.node);
    }
    view.list.append(frag);
    view.last = got[got.length - 1].seq;
    // the page keeps the newest MAX_LINES
    const extra = view.lines.length - MAX_LINES;
    if (extra > 0) for (const old of view.lines.splice(0, extra)) old.node.remove();
  }
  view.last = Math.max(view.last, a.last_seq || 0);
  applyFilter(view);
  if (atBottom) view.list.scrollTop = view.list.scrollHeight;
}

/** Load every line again (after a restart of the server). */
async function reload(view) {
  view.busy = true;
  const r = await fetchLines(view, 0);
  view.busy = false;
  if (!view.ctx.current()) return;
  if (r.error) return failed(view, r.error);
  ok(view);
  take(view, r.answer, true);
}

function isAtBottom(list) {
  return list.scrollHeight - list.scrollTop - list.clientHeight <= BOTTOM_SLACK;
}

/** One line of the list, and the text the search looks in. */
function lineOf(r) {
  const level = String(r.level || '').toLowerCase();
  const fields = fieldList(r);
  const node = el('li', { class: ['logs-line', 'logs-' + (LEVELS.includes(level) ? level : 'other')], dataset: { seq: String(r.seq), level } },
    el('time', { class: 'logs-at', datetime: r.at, title: fmtDateTime(r.at) + ` (${r.at})` }, shortTime(r.at)),
    ' ',
    el('span', { class: 'logs-level-word' }, level.toUpperCase()),
    ' ',
    el('span', { class: 'logs-target' }, r.target || ''),
    ' ',
    el('span', { class: 'logs-msg' }, r.message || ''),
    fields.length ? [' ', el('span', { class: 'logs-fields' }, fields.map(([k, v], i) => [i ? ' ' : '', el('span', { class: 'logs-field' }, `${k}=${quoted(v)}`)]))] : null);
  const hay = [r.message, r.target, ...fields.map(([k, v]) => `${k}=${v}`)].join('\n').toLowerCase();
  return { rec: r, node, hay };
}

/** Show the lines the level and the search let through, and say how many. */
function applyFilter(view) {
  const most = rank(view.level);
  let shown = 0;
  for (const l of view.lines) {
    const ok = rank(String(l.rec.level).toLowerCase()) <= most && (!view.query || l.hay.includes(view.query));
    if (l.node.hidden === ok) l.node.hidden = !ok;
    if (ok) shown++;
  }
  view.shown = shown;
  const held = view.lines.length;
  view.empty.hidden = held > 0;
  view.list.hidden = held === 0;
  view.none.hidden = held === 0 || shown > 0;
  view.countText = held === 0 ? 'No log lines.'
    : shown === held ? `${plural(held, 'line')}.`
    : `${shown} of ${plural(held, 'line')} shown.`;
  setKids(view.count, view.countText);
  view.copy.disabled = shown === 0;
  view.download.disabled = shown === 0;
}

/** The lines since the start, how many are kept, and whether older ones were dropped. */
function paintNotice(view) {
  const a = view.info;
  if (a.capturing === false) {
    setKids(view.notice, banner({
      kind: 'info', role: null, title: 'This server keeps no log lines',
      message: 'It was started without the in-memory log, so there is nothing to show here. Its log still goes where the server was started to send it, for example the service journal or the container’s output.',
    }));
    return;
  }
  const cap = a.capacity || {};
  const limit = [cap.lines ? plural(cap.lines, 'line') : null, cap.bytes ? fmtBytes(cap.bytes) : null].filter(Boolean).join(' or ');
  const out = [el('p', { class: 'muted small logs-since' },
    `The lines since the server last started (${fmtDateTime(a.started_at) || 'time unknown'}). They are kept in memory only and are gone after a restart`,
    limit ? `; at most the newest ${limit}.` : '.')];
  if ((a.first_seq || 0) > 1) {
    out.push(banner({ kind: 'info', role: null, message: `Older lines were dropped to stay within that limit, so the first ${plural(a.first_seq - 1, 'line')} of this run ${a.first_seq - 1 === 1 ? 'is' : 'are'} no longer here.` }));
  }
  setKids(view.notice, out);
}

/** Ask again after FOLLOW_MS, as long as the section is open. */
function schedule(view) {
  clearTimeout(view.timer);
  view.timer = setTimeout(() => tick(view, false), FOLLOW_MS);
}

/**
 * Ask for the new lines. `now`: the visitor asked (Refresh, or turning Follow on); otherwise it is
 * the follow timer, which asks only while following and while the tab is shown.
 */
async function tick(view, now) {
  if (!view.ctx.current()) return;
  if (view.busy) { if (!now) schedule(view); return; }
  if (!now && (!view.follow || document.hidden)) { schedule(view); return; }
  view.busy = true;
  const r = await fetchLines(view, view.last);
  view.busy = false;
  if (!view.ctx.current()) return;
  if (r.error) {
    failed(view, r.error);
    // without the right to read the log, asking again changes nothing
    if (r.error.status === 401 || r.error.status === 403) return;
  } else {
    ok(view);
    await take(view, r.answer, false);
    if (!view.ctx.current()) return;
  }
  if (now) {
    // Refresh with follow off says it is done; a finished request needs no other sign
    if (!r.error && !view.follow) announce(`Refreshed. ${view.countText}`);
  }
  schedule(view);
}

/** A failed request: shown once (not again at every tick it keeps failing), and lines kept. */
function failed(view, error) {
  if (view.failed) return;
  view.failed = true;
  setKids(view.problem, errorBanner(error, view.follow ? ' The lines shown are kept; asking again in a moment.' : ' The lines shown are kept.'));
}
function ok(view) {
  if (!view.failed) return;
  view.failed = false;
  setKids(view.problem);
}

const shownText = (view) => view.lines.filter((l) => !l.node.hidden).map((l) => lineText(l.rec)).join('\n') + '\n';

async function copyShown(view) {
  if (!view.shown) return;
  const n = view.shown;
  try {
    await navigator.clipboard.writeText(shownText(view));
    toast(`${plural(n, 'line')} copied.`);
  } catch {
    toast('Could not copy the lines; download them instead.', { kind: 'error' });
  }
}

function downloadShown(view) {
  if (!view.shown) return;
  const blob = new Blob([shownText(view)], { type: 'text/plain;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const stamp = new Date().toISOString().replace(/\.\d+Z$/, 'Z').replace(/[-:]/g, '');
  const a = el('a', { href: url, download: `simmer-log-${stamp}.txt` });
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
