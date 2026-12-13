// Settings, Video import tools (docs/VIDEO_TOOLS.md): the yt-dlp program that reads video links
// for drafts. It shows the version in use and where it comes from, who keeps it up to date, the
// last check and the latest stable release with its notes, and offers "Check for updates",
// "Update now" and "Restore previous version".
//
// - GET /api/settings/yt-dlp is the whole state. It contacts nobody, so opening the section is
//   cheap; "Check for updates" (POST …/check) asks GitHub.
// - "Update now" (POST …/update) answers 202 at once and the download runs on the server. While
//   it runs the section asks GET again every POLL_MS and shows the step and, while downloading,
//   the bytes. When it ends, its outcome (`last_action`) is shown and takes the focus. Leaving the
//   section does not stop the update; coming back shows it still running.
// - "Restore previous version" asks first, then POST …/restore.
// - With `mode: "external"` (drafts.video_ytdlp_updates) the section explains that yt-dlp is
//   updated outside Simmer and offers only the check.
// - Release notes are shown as plain text (textContent), never as HTML.
// - "Check for new releases by itself" is the live setting `drafts.video_ytdlp_check` (off,
//   daily, weekly), described by GET /api/settings (group `video_tools`) and saved with
//   PUT /api/settings like the other sections of the server's settings; it applies at once. A
//   scheduled check that failed is shown in "Last checked" only; the warning "The last check
//   failed" is for a check an administrator pressed (`last_check.by`).
// - The marker of this section and of Settings in the main menu (a newer release is known)
//   follows what this section learns, without asking GET /api/me again.
//
// For administrators only, as the rest of the server's settings (sections.js).

import { el, setKids } from '../../core/dom.js';
import { api } from '../../core/api.js';
import * as state from '../../core/state.js';
import { button, banner, errorBanner, setBusy, disclosure, confirmDialog, busyLine, announce, toast } from '../../core/ui.js';
import { fmtDateTime, fmtBytes } from '../../core/format.js';
import { createModel, emptyChange } from '../config/model.js';
import { settingField, say } from '../config/controls.js';
import { load as loadSettings, keep as keepSettings } from './server.js';
import { YTDLP_MARK } from './sections.js';

/** The setting of the scheduled check (docs/VIDEO_TOOLS.md). */
const CHECK_KEY = 'drafts.video_ytdlp_check';

const BASE = '/api/settings/yt-dlp';
/** How often a running update is asked about, in milliseconds. */
export const POLL_MS = 700;

const STEPS = {
  checking: 'Asking GitHub for the latest release…',
  downloading: 'Downloading…',
  verifying: 'Checking the download against the release’s checksum…',
  testing: 'Trying the new program…',
  activating: 'Switching to the new version…',
};

/**
 * Fill the section.
 * @param {HTMLElement} body
 * @param {{ current: () => boolean }} ctx
 */
export async function mount(body, ctx) {
  // the settings answer is shared with the other sections of this visit; without it the
  // setting is only shown
  const [info, settings] = await Promise.all([api(BASE), ctx.shared ? loadSettings(ctx).catch(() => null) : Promise.resolve(null)]);
  if (!ctx.current()) return;
  const view = { body, ctx, info, timer: null, announced: null, focusOutcome: false, error: null, schedule: null };
  view.schedule = scheduleBlock(view, settings);
  render(view);
  if (info.job && info.job.state === 'running') poll(view);
}

/**
 * "Check for new releases by itself": the setting, what it means, when the next check is due,
 * and its own Save. Built once per visit of the section (the polling of an update draws the rest
 * of the section again and leaves a choice that is not saved alone).
 */
function scheduleBlock(view, settings) {
  const groups = settings && settings.groups && settings.groups.video_tools ? { video_tools: settings.groups.video_tools } : null;
  const model = groups ? createModel(groups, { phase: 'settings' }) : null;
  const control = model ? settingField(model, CHECK_KEY, { hint: null }) : null;
  const next = el('p', { class: 'muted small vt-next-check', 'aria-live': 'polite' });
  const errBox = el('div', { class: 'form-error' });
  const explain = el('p', { class: 'vt-schedule-what' }, 'When this is on, Simmer asks GitHub by itself, once a day or once a week, whether a newer yt-dlp exists. It sends nothing but that request, and it installs nothing: updating stays a button an administrator presses.');
  const out = el('form', { class: 'stack vt-schedule', novalidate: true, 'aria-labelledby': 'vt-schedule-title' },
    el('h3', { id: 'vt-schedule-title' }, 'Automatic check'),
    explain);
  if (!control) {
    // no settings answer: the value as GET /api/settings/yt-dlp reports it
    out.append(el('p', { class: 'vt-schedule-value' }, `Check for new releases by itself: ${everyText(view.info)}.`));
    out.append(next);
    out.paint = () => paintNext(view, next);
    return out;
  }
  const save = button({ label: 'Save', variant: 'primary', type: 'submit' });
  const editable = model.canEdit(CHECK_KEY);
  out.append(control, next, errBox, editable ? el('div', { class: 'btn-row cfg-actions' }, save, el('span', { class: 'muted small' }, 'A change applies at once. The server is not restarted.')) : null);
  if (view.ctx.unsaved) view.ctx.unsaved(() => !emptyChange(model.change([CHECK_KEY])));
  out.addEventListener('submit', async (e) => {
    e.preventDefault();
    setKids(errBox);
    model.clearErrors();
    const change = model.change([CHECK_KEY]);
    if (emptyChange(change)) {
      setKids(errBox, banner({ kind: 'info', message: 'Nothing was changed, so there is nothing to save.' }));
      return;
    }
    setBusy(save, true, 'Saving…');
    try {
      const saved = await api('/api/settings', { method: 'PUT', body: change });
      if (!view.ctx.current()) return;
      if (view.ctx.shared) keepSettings(view.ctx, saved);
      const f = saved.groups && saved.groups.video_tools && saved.groups.video_tools.fields[CHECK_KEY];
      if (f) model.set(CHECK_KEY, f.value);
      // the start values follow the save, so the section holds no unsaved change
      view.schedule = scheduleBlock(view, saved);
      try { view.info = await api(BASE); } catch { /* keep the last one; the setting is saved */ }
      if (!view.ctx.current()) return;
      toast('Saved. It applies now.');
      render(view);
    } catch (ex) {
      if (!view.ctx.current()) return;
      setBusy(save, false);
      const fixed = ex.code === 'setting_fixed' ? ' It is set where the server is started, so change it there.' : '';
      if (!model.setError(CHECK_KEY, say(ex.message) + fixed)) setKids(errBox, errorBanner(ex, ' Nothing was changed.'));
    }
  });
  out.paint = () => paintNext(view, next);
  return out;
}

const everyText = (info) => ({ daily: 'once a day', weekly: 'once a week' }[info.schedule && info.schedule.every] || 'off');

/** The line under the setting: when the next check is due, or why none is. */
function paintNext(view, node) {
  const s = view.info.schedule || {};
  let text = null;
  if (s.every === 'daily' || s.every === 'weekly') {
    if (!view.info.enabled) text = 'No check is made while video links are off.';
    else if (s.next_at) text = `Next check: ${fmtDateTime(s.next_at)} or soon after.`;
    else if (s.scheduler) text = 'No check is made while video links are off.';
  }
  setKids(node, text);
  node.hidden = !text;
}

/** The marker of this section and of Settings in the menu follow what the section shows. */
function syncMarker(view) {
  const info = view.info;
  const known = info.update_available && info.latest ? info.latest.version : null;
  state.setYtdlpUpdate(known);
  if (view.ctx.mark) view.ctx.mark('video-tools', known ? YTDLP_MARK : null);
}

function poll(view) {
  clearTimeout(view.timer);
  view.timer = setTimeout(async () => {
    if (!view.ctx.current()) return;
    try {
      view.info = await api(BASE);
    } catch (e) {
      // a missed answer is not the update's failure: ask again
      if (!view.ctx.current()) return;
      if (e.status === 401 || e.status === 403) { view.error = e; render(view); return; }
      poll(view);
      return;
    }
    if (!view.ctx.current()) return;
    const running = view.info.job && view.info.job.state === 'running';
    if (!running) view.focusOutcome = true;
    render(view);
    if (running) poll(view);
  }, POLL_MS);
}

/** Run one action; the server answers with the new state. */
async function act(view, btn, busyLabel, path) {
  view.error = null;
  setBusy(btn, true, busyLabel);
  try {
    const next = await api(BASE + path, { method: 'POST' });
    if (!view.ctx.current()) return;
    view.info = next;
    const running = next.job && next.job.state === 'running';
    // an update that ended before the answer (nothing to download, GitHub refused at once)
    // shows its outcome now, as one that ends while it is followed does
    view.focusOutcome = path === '/restore' || (path === '/update' && !running);
    render(view);
    if (running) {
      announce('The update has started.');
      poll(view);
    } else if (path === '/check') {
      announce(next.update_available ? `A newer release is available: ${next.latest.version}.` : 'You have the latest release.');
    }
  } catch (e) {
    if (!view.ctx.current()) return;
    view.error = e;
    // the state may have changed (a failed check is recorded); show it with the error
    try { view.info = await api(BASE); } catch { /* keep the last one */ }
    if (!view.ctx.current()) return;
    render(view);
    view.body.querySelector('.vt-error .banner')?.focus();
  }
}

const versionText = (v) => (v ? v : 'unknown');

function render(view) {
  const { info } = view;
  const external = info.mode === 'external';
  const running = info.job && info.job.state === 'running';
  const out = [];

  out.push(el('p', { class: 'set-lead' }, 'Drafting a recipe from a video link uses yt-dlp. The video sites change often, so yt-dlp needs a new version more often than Simmer does.'));
  if (!info.enabled) {
    out.push(banner({ kind: 'info', role: null, title: 'Video links are off', message: ['This server has no yt-dlp program set (', el('code', {}, 'drafts.video_ytdlp'), '), so recipes cannot be drafted from video links.'] }));
  }
  if (info.problem) out.push(banner({ kind: 'warn', role: null, title: 'The installed copy is not used', message: info.problem }));
  if (info.note) out.push(banner({ kind: 'info', role: null, message: info.note }));

  // what is in use
  const a = info.active;
  const source = !a ? '—' : a.source === 'managed' ? ['Installed by Simmer, in ', el('code', {}, info.managed_dir)] : ['Comes with the server: ', el('code', {}, a.path)];
  const rows = [
    ['Installed version', el('strong', { class: 'vt-version' }, a ? versionText(a.version) : '—')],
    ['Where it comes from', source],
    ['Updates', external ? 'Managed outside Simmer' : 'Managed by Simmer, from this page'],
  ];
  if (!external && info.previous) {
    rows.push(['Previous version', info.previous.source === 'bundled' ? `${versionText(info.previous.version)} (comes with the server)` : versionText(info.previous.version)]);
  }
  if (info.bundled && info.bundled.error) rows.push(['Program at drafts.video_ytdlp', el('span', { class: 'vt-bundled-error' }, info.bundled.error)]);
  const check = info.last_check;
  // a scheduled check that failed is said here, quietly, and nowhere else
  const scheduled = check && check.by === 'schedule';
  rows.push(['Last checked', check
    ? [fmtDateTime(check.at), scheduled ? ' (automatic)' : '', scheduled && check.error ? el('span', { class: 'muted small vt-check-failed' }, `. It did not succeed: ${check.error}`) : null]
    : 'Never']);
  const latest = info.latest;
  rows.push(['Latest stable release', latest
    ? [el('strong', { class: 'vt-latest' }, latest.version), latest.published_at ? ` (published ${fmtDateTime(latest.published_at)})` : '', ' · ', el('a', { href: latest.url, target: '_blank', rel: 'noopener noreferrer' }, 'Release page')]
    : 'Not checked yet']);
  if (info.deno) rows.push(['Deno (JavaScript runtime for YouTube)', info.deno.version ? info.deno.version : info.deno.path ? 'found, version unknown' : 'not found']);
  out.push(el('dl', { class: 'vt-facts' }, rows.map(([k, v]) => el('div', { class: 'vt-row' }, el('dt', {}, k), el('dd', {}, v)))));

  if (check && check.error && !scheduled) {
    out.push(banner({ kind: 'warn', role: null, title: 'The last check failed', message: check.error }));
  } else if (latest) {
    out.push(info.update_available
      ? banner({ kind: 'info', role: null, title: `A newer release is available: ${latest.version}`, message: external ? null : 'Update now to use it for video links from now on. The version in use stays until the new one has been downloaded, checked and tried.' })
      : el('p', { class: 'vt-uptodate' }, 'You have the latest stable release.'));
  }
  if (latest && latest.notes) {
    out.push(disclosure({ summary: `Release notes for ${latest.version}`, body: el('pre', { class: 'vt-notes' }, latest.notes) }));
  }

  if (external) {
    out.push(banner({
      kind: 'info', role: null, title: 'Update yt-dlp where it was installed',
      message: [
        el('p', {}, ['This server is set to leave yt-dlp to you (', el('code', {}, 'drafts.video_ytdlp_updates = "external"'), '). Simmer never changes the program at ', a ? el('code', {}, a.path) : 'drafts.video_ytdlp', '.']),
        el('p', {}, 'To update it: use a newer Simmer image, or update it the way it was installed, for example with your system’s package manager or pipx. The check here only tells you whether a newer release exists.'),
      ],
    }));
  }

  // the update in progress, or how the last one ended
  if (running) {
    const j = info.job;
    const step = STEPS[j.step] || 'Working…';
    const detail = j.step === 'downloading' && j.bytes ? ` ${fmtBytes(j.bytes)}${j.total ? ' of ' + fmtBytes(j.total) : ''}` : '';
    const what = j.action === 'update' && j.version ? `Updating to ${j.version}: ` : 'Updating: ';
    out.push(el('div', { class: 'vt-progress' },
      busyLine(what + step + detail),
      j.step === 'downloading' && j.total ? el('progress', { max: String(j.total), value: String(j.bytes || 0), 'aria-label': 'Download progress' }) : null));
  } else if (info.last_action) {
    const r = info.last_action;
    const when = [fmtDateTime(r.at), r.by ? `by ${r.by}` : ''].filter(Boolean).join(', ');
    const title = r.ok ? (r.action === 'restore' ? 'Restored' : 'Update finished') : 'Update failed';
    const b = banner({ kind: r.ok ? 'ok' : 'error', role: view.focusOutcome ? undefined : null, focusable: true, title, message: [r.message, when ? el('span', { class: 'muted small' }, ` (${when})`) : null] });
    b.classList.add('vt-outcome');
    out.push(b);
  }

  const errBox = el('div', { class: 'vt-error' }, view.error ? errorBanner(view.error) : null);
  out.push(errBox);

  // the buttons
  const btns = [];
  const checkBtn = button({ label: 'Check for updates', icon: 'refresh', variant: external || !info.update_available ? 'primary' : 'default', onClick: () => act(view, checkBtn, 'Checking…', '/check') });
  checkBtn.disabled = running;
  btns.push(checkBtn);
  if (!external) {
    const upd = button({ label: 'Update now', icon: 'download', variant: info.update_available ? 'primary' : 'default', onClick: () => act(view, upd, 'Starting…', '/update') });
    upd.disabled = !info.can_update;
    btns.push(upd);
    if (info.previous) {
      const label = info.previous.source === 'bundled' ? 'the version that comes with the server' : `version ${info.previous.version}`;
      const back = button({
        label: 'Restore previous version', icon: 'swap',
        onClick: async () => {
          const ok = await confirmDialog({ title: 'Restore the previous version?', message: `Video links will be read with ${label} from now on. The version in use now is kept, so you can switch back.`, confirmLabel: 'Restore' });
          if (ok && view.ctx.current()) act(view, back, 'Restoring…', '/restore');
        },
      });
      back.disabled = !info.can_restore;
      btns.push(back);
    }
  }
  out.push(el('div', { class: 'btn-row vt-actions' }, btns));

  out.push(el('p', { class: 'muted small vt-how' },
    external
      ? 'A check asks GitHub for the latest stable release of yt-dlp. Nothing is downloaded.'
      : 'An update downloads the latest stable release from GitHub, checks it against the release’s checksum and runs it once before it is used. Videos being read meanwhile finish with the version they started with. Deno, which yt-dlp needs for YouTube, is not updated here: a newer Simmer image brings a newer one.'));

  if (view.schedule) {
    view.schedule.paint();
    out.push(view.schedule);
  }

  setKids(view.body, out);
  syncMarker(view);
  if (view.focusOutcome) {
    view.focusOutcome = false;
    view.body.querySelector('.vt-outcome')?.focus();
  }
}
