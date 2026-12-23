// Settings, the server's own settings (docs/SETUP_API.md section 7): how the server is reached,
// who may do what, the AI features, MCP, logging in, shopping lists, the meal plan, the database and the recipe store (shown,
// not changed here) and the settings that are changed in the config file by hand.
//
// Every section reads the one answer of GET /api/settings (asked once per visit of the page,
// whichever section is opened first, and kept while the visitor goes from section to section) and
// is a panel of views/config/panels.js over the settings the server describes: where a value
// comes from (default, config file, environment), a setting a variable gives shown as fixed, a
// secret as "saved" or "not saved". "Save" sends only what changed (PUT /api/settings); it
// applies at once, without a restart. What the server refuses is shown next to the setting it
// names: a value that is not valid, a setting given by a variable, and a change that would lock
// everybody out of the settings (422 `would_lock_out`). After a save GET /api/me is asked again,
// so that the menu, the Add button and the AI controls follow the new settings at once.
// A value that waits for a restart is marked "applies after a restart", and the menu item of
// "Other settings" carries a marker while there is one (restartMarker). A section that can be
// saved tells the page whether it holds edits that are not saved (`ctx.unsaved`, sections.js).
//
// These sections are for administrators: the settings API asks for one whatever the access
// levels say, so the list of sections (sections.js) leaves them out for everybody else.

import { el, setKids } from '../../core/dom.js';
import { api, loadSession } from '../../core/api.js';
import { button, banner, errorBanner, setBusy, toast, disclosure } from '../../core/ui.js';
import { plural } from '../../core/format.js';
import { createModel, emptyChange, settingOf, labelOf } from '../config/model.js';
import { say, shown } from '../config/controls.js';
import { reachPanel, accessPanel, databasePanel, storePanel, aiPanel, mcpPanel, loginPanel } from '../config/panels.js';
import { shoppingPanel } from './shopping.js';
import { mealPlanPanel } from './meal-plan.js';

const PANELS = { reach: reachPanel, access: accessPanel, ai: aiPanel, mcp: mcpPanel, login: loginPanel, shopping: shoppingPanel, meal_plan: mealPlanPanel };
const KEY = 'server-settings';

const RESTART = 'restart needed';
const restartText = (info) => (Array.isArray(info && info.restart_pending) && info.restart_pending.length ? RESTART : null);

/**
 * The marker for the menu item of "Other settings": set while a value waits for a restart. It
 * reads the answer the sections share, so it costs no request of its own.
 * @param {{ shared: Map<string, any> }} ctx
 * @returns {Promise<string|null>}
 */
export const restartMarker = (ctx) => load(ctx).then(restartText);

/** GET /api/settings, once for all the sections of one visit of the page. */
export function load(ctx) {
  if (!ctx.shared.has(KEY)) {
    const p = api('/api/settings');
    ctx.shared.set(KEY, p);
    // a failure is not kept: "Try again" asks the server again
    p.catch(() => { if (ctx.shared.get(KEY) === p) ctx.shared.delete(KEY); });
  }
  return ctx.shared.get(KEY);
}

/**
 * A section of the settings page for one group of the server's settings.
 * @param {'reach'|'access'|'ai'|'mcp'|'login'|'shopping'|'meal_plan'|'storage'|'other'} id
 * @returns {{ mount: (body: HTMLElement, ctx: { current: () => boolean, shared: Map<string, any> }) => Promise<void> }}
 */
export const section = (id) => ({ mount: (body, ctx) => mount(id, body, ctx) });

/** Keep the answer of a save (PUT /api/settings) for the other sections of this visit. */
export function keep(ctx, next) {
  ctx.shared.set(KEY, Promise.resolve(next));
  ctx.mark('other', restartText(next));
}

async function mount(id, body, ctx) {
  const info = await load(ctx);
  if (!ctx.current()) return;
  if (id === 'storage') return mountStorage(body, ctx, info);
  if (id === 'other') return mountOther(body, info);
  render(id, body, ctx, info, null);
}

const testWith = (name, payload) => api('/api/settings/test/' + name, { method: 'POST', body: payload });

/** A section that can be saved. `saved` is the answer of the save that led here, if any. */
function render(id, body, ctx, info, saved) {
  const model = createModel(info.groups || {}, { phase: 'settings' });
  const panel = PANELS[id]({ model, phase: 'settings', info, test: testWith });
  const errBox = el('div', { class: 'form-error' });
  const save = button({ label: 'Save', variant: 'primary', type: 'submit' });
  const keys = Object.keys(info.groups || {}).flatMap((g) => model.keysOf(g));
  // what the page asks before the section is left; a form built again after a save is clean
  ctx.unsaved(() => !emptyChange(panel.change()));

  const form = el('form', { class: 'stack cfg-form', novalidate: true, 'aria-label': 'Settings of this section' },
    saved ? savedNote(saved) : null,
    panel.el, errBox,
    el('div', { class: 'btn-row cfg-actions' }, save, el('span', { class: 'muted small' }, 'A change applies at once. The server is not restarted.')));

  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    setKids(errBox);
    form.querySelector('.cfg-saved')?.remove();
    model.clearErrors();
    if (!panel.validate()) return;
    const change = panel.change();
    if (emptyChange(change)) {
      setKids(errBox, banner({ kind: 'info', message: 'Nothing was changed, so there is nothing to save.' }));
      return;
    }
    // a panel may ask first (shopping lists: a save that drops the mappings of the lists)
    if (panel.beforeSave && !(await panel.beforeSave(change))) { save.focus(); return; }
    if (!ctx.current()) return;
    setBusy(save, true, 'Saving…');
    try {
      const next = await api('/api/settings', { method: 'PUT', body: change });
      model.clearSecrets();
      if (!ctx.current()) return;
      ctx.shared.set(KEY, Promise.resolve(next));
      ctx.mark('other', restartText(next));
      // the rest of the page follows the new access rules and AI state
      await loadSession();
      if (!ctx.current()) return;
      toast('Settings saved. They apply now.');
      render(id, body, ctx, next, next);
      body.querySelector('.cfg-saved')?.focus();
    } catch (ex) {
      if (!ctx.current()) return;
      setBusy(save, false);
      refused(ex, { model, keys, errBox });
    }
  });
  // what a panel shows below the form, acting at once (shopping lists: the mapping of the lists)
  setKids(body, form, panel.after || null);
}

/** What a successful save reports: what changed, a token that was made, the server's notes. */
function savedNote(r) {
  const changed = Array.isArray(r.changed) ? r.changed : [];
  const warnings = Array.isArray(r.warnings) ? r.warnings : [];
  const b = banner({
    kind: 'ok', focusable: true,
    title: changed.length ? `Saved: ${changed.map(labelOf).join(', ')}` : 'Saved',
    message: [
      el('p', {}, 'The change applies now, for everyone.'),
      r.mcp_token_generated ? el('p', { class: 'cfg-token-note' }, 'An access token for AI assistants was made. You find it in the menu under "Connect an AI assistant".') : null,
      warnings.length ? disclosure({ plain: true, summary: `${plural(warnings.length, 'note')} from the server about the settings`, body: el('ul', { class: 'cfg-warnings' }, warnings.map((w) => el('li', {}, say(w)))) }) : null,
    ],
  });
  b.classList.add('cfg-saved');
  return b;
}

/** Show a refusal next to the setting it names, or above the Save button. */
function refused(e, { model, keys, errBox }) {
  const code = e.code;
  const message = say(e.message);
  if (e.status === 422 && code === 'would_lock_out') {
    // the settings of this change that cause it are marked; the reason stands above Save
    const x = (e.data && e.data.error) || {};
    const causes = (typeof x.setting === 'string' ? [x.setting] : Array.isArray(x.settings) ? x.settings : []).filter((k) => keys.includes(k));
    for (const k of causes) model.setError(k, 'This change would lock you out.');
    setKids(errBox, banner({ kind: 'error', focusable: true, title: 'Not saved: this would lock you out', message: [message, ' Nothing was changed. Keep a way for an administrator to log in and to reach this page, then save again.'] }));
    errBox.firstChild.focus();
    return;
  }
  if (e.status === 400 || e.status === 409 || e.status === 422) {
    const key = settingOf(e, keys);
    const next = code === 'setting_fixed' ? ' It is set where the server is started, so change it there.' : '';
    if (key && model.setError(key, message + next)) return;
    // a request of a shape the server does not know is a fault of this page, not of what was typed
    if (code && !(code === 'bad_request' && e.data && e.data.error && e.data.error.field)) {
      setKids(errBox, banner({ kind: 'error', focusable: true, title: 'Not saved', message: [message, next, ' Nothing was changed. Correct the setting and save again.'] }));
      errBox.firstChild.focus();
      return;
    }
  }
  setKids(errBox, e.code || e.status === 0 || e.status === 401 || e.status === 403
    ? errorBanner(e, ' Nothing was changed.')
    : banner({ kind: 'error', message: 'The server did not take the settings as this page sent them, and changed nothing. Reload the page and try again.' }));
}

// ---- the database and the recipe store: shown, tested, not changed ---------------------------

function mountStorage(body, ctx, info) {
  const model = createModel(info.groups || {}, { phase: 'settings' });
  const pctx = { model, phase: 'settings', info, test: testWith };
  setKids(body,
    el('p', { class: 'set-lead' }, 'Both were chosen at setup. They are shown here and cannot be changed on this page.'),
    el('div', { class: 'cfg-locked', role: 'group', 'aria-labelledby': 'cfg-database-title' }, el('h3', { id: 'cfg-database-title' }, (info.groups.database && info.groups.database.title) || 'Database'), databasePanel(pctx).el),
    el('div', { class: 'cfg-locked', role: 'group', 'aria-labelledby': 'cfg-store-title' }, el('h3', { id: 'cfg-store-title' }, (info.groups.store && info.groups.store.title) || 'Recipe store'), storePanel(pctx).el),
    el('p', { class: 'cfg-note muted cfg-how-to-change' }, 'To change the database or the recipe store later: export a backup, stop the server, change the config file',
      info.config_file ? [' (', el('code', {}, info.config_file), ')'] : null,
      ', start the server and import the backup. The steps are in the documentation: docs/SETUP_API.md, "Changing the database or the recipe store".'));
}

// ---- the settings that are changed in the config file ----------------------------------------

function mountOther(body, info) {
  const other = info.other || {};
  const pending = Array.isArray(info.restart_pending) ? info.restart_pending : [];
  const rows = Object.entries(other).map(([key, d]) => el('tr', { dataset: { setting: key, pending: d.restart_pending === true ? 'true' : 'false' } },
    el('th', { scope: 'row' }, el('code', {}, key)),
    el('td', {}, shown(d, d.value), d.restart_pending === true ? [' ', el('strong', { class: 'cfg-restart' }, 'A new value is in the config file. It applies after a restart.')] : null),
    el('td', {}, d.source === 'file' ? 'Config file' : d.source === 'variable' ? `Environment (${d.variable})` : 'Default')));
  setKids(body,
    el('p', { class: 'set-lead' }, 'The other sections of Settings are all most servers need. The rest is changed by hand in the config file',
      info.config_file ? [', ', el('code', {}, info.config_file), ','] : null,
      ' and applies after the server is restarted. Each one is explained in the documentation: docs/SETTINGS.md.'),
    info.config_found === false ? el('p', { class: 'muted' }, 'This server has no config file yet. Saving a setting on this page writes one.') : null,
    pending.length
      ? banner({ kind: 'warn', role: null, title: 'Restart the server to apply these', message: ['The config file holds a new value for: ', el('code', {}, pending.join(', ')), '. The server keeps using the old value until it is restarted.'] })
      : el('p', { class: 'muted cfg-no-pending' }, 'Nothing is waiting for a restart.'),
    disclosure({ summary: `All ${plural(rows.length, 'other setting')}`, body: el('div', { class: 'cfg-table-wrap' }, el('table', { class: 'cfg-table cfg-other' },
      el('caption', { class: 'vh' }, 'Settings that are changed in the config file'),
      el('thead', {}, el('tr', {}, el('th', { scope: 'col' }, 'Setting'), el('th', { scope: 'col' }, 'Value'), el('th', { scope: 'col' }, 'Comes from'))),
      el('tbody', {}, rows))) }));
}
