// Shared UI components: buttons, fields, chip input, pills, banners, toasts, dialogs, sheets,
// menus, skeletons, disclosure, segmented switch, empty states, announcements, and modules loaded
// on demand (withModule).
// All of them are keyboard and screen-reader correct: dialogs and sheets trap focus, close on
// Escape and give focus back; menus follow the WAI-ARIA menu button pattern.
// The visual classes live in css/components.css; #/styleguide shows every one in every state.

import { el, setKids, uid, focusables, on, vh } from './dom.js';
import { icon } from './icons.js';
import { describeError } from './api.js';
import { loginPossible } from './state.js';

// ---- buttons ---------------------------------------------------------------------------------

/**
 * A button (or a link styled as one when `href` is given).
 * @param {{ label: string, icon?: string, iconEnd?: string, variant?: 'default'|'primary'|'quiet'|'danger'|'danger-quiet',
 *   size?: 'sm'|'lg', iconOnly?: boolean, round?: boolean, block?: boolean, href?: string, type?: string,
 *   onClick?: (e: MouseEvent) => void, attrs?: object, class?: string }} opts
 *   `iconOnly` hides the label visually and makes it the accessible name (aria-label and title).
 * @returns {HTMLButtonElement|HTMLAnchorElement}
 */
export function button(opts) {
  const v = opts.variant || 'default';
  const cls = ['btn',
    v === 'primary' && 'btn-primary', v === 'quiet' && 'btn-quiet', v === 'danger' && 'btn-danger',
    v === 'danger-quiet' && 'btn-quiet btn-danger', opts.size && 'btn-' + opts.size,
    opts.iconOnly && 'btn-icon', opts.round && 'btn-round', opts.block && 'btn-block', opts.class];
  const kids = [opts.icon ? icon(opts.icon) : null, opts.iconOnly ? null : el('span', {}, opts.label), opts.iconEnd ? icon(opts.iconEnd) : null];
  const a = { class: cls, ...(opts.iconOnly ? { 'aria-label': opts.label, title: opts.label } : {}), ...(opts.attrs || {}) };
  const b = opts.href != null
    ? el('a', { href: opts.href, ...a }, kids)
    : el('button', { type: opts.type || 'button', ...a }, kids);
  if (opts.onClick) b.addEventListener('click', opts.onClick);
  return b;
}

/**
 * Show or clear a busy state on a button: disables it, shows a spinner and optionally swaps the
 * label (restored when busy ends).
 * @param {HTMLButtonElement} btn
 * @param {boolean} busy
 * @param {string} [busyLabel] e.g. "Saving…"
 */
export function setBusy(btn, busy, busyLabel) {
  const span = btn.querySelector(':scope > span');
  if (busy) {
    if (span && busyLabel) { btn.dataset.idleLabel = span.textContent; span.textContent = busyLabel; }
    btn.classList.add('is-busy');
    btn.disabled = true;
    btn.setAttribute('aria-busy', 'true');
  } else {
    if (span && btn.dataset.idleLabel != null) { span.textContent = btn.dataset.idleLabel; delete btn.dataset.idleLabel; }
    btn.classList.remove('is-busy');
    btn.disabled = false;
    btn.removeAttribute('aria-busy');
  }
}

// ---- form fields -----------------------------------------------------------------------------

/**
 * A text input with the `.input` class. `attrs` are passed to el().
 * @param {object} [attrs]
 * @returns {HTMLInputElement}
 */
export const input = (attrs = {}) => el('input', { type: 'text', ...attrs, class: ['input', attrs.class] });

/**
 * A text area with the `.textarea` class (`mono: true` for Cooklang).
 * @param {object} [attrs]
 * @param {string} [value]
 * @returns {HTMLTextAreaElement}
 */
export function textarea(attrs = {}, value = '') {
  const { mono, ...rest } = attrs;
  const t = el('textarea', { ...rest, class: ['textarea', mono && 'mono', rest.class] });
  t.value = value;
  return t;
}

/**
 * A select with the `.select` class.
 * @param {object} attrs
 * @param {Array<{ value: string, label: string }>} options
 * @param {string} [value]
 * @returns {HTMLSelectElement}
 */
export function select(attrs, options, value) {
  const s = el('select', { ...attrs, class: ['select', attrs.class] }, options.map((o) => el('option', { value: o.value }, o.label)));
  if (value != null) s.value = value;
  return s;
}

/**
 * A labelled form field: label, control, optional hint and error. Wires `for`/`id` and
 * `aria-describedby`. The returned element has `setError(message|null)` (sets `aria-invalid`).
 * For a chipInput() the label points at its text input.
 * @param {{ label: string, control: HTMLElement, hint?: string|Node, error?: string, optional?: boolean, class?: string }} opts
 * @returns {HTMLDivElement & { setError: (msg: string|null) => void, control: HTMLElement }}
 */
export function field(opts) {
  const target = opts.control.input || opts.control;
  if (!target.id) target.id = uid('f');
  const hintId = uid('hint'), errId = uid('err');
  const hint = opts.hint ? el('div', { class: 'hint', id: hintId }, opts.hint) : null;
  const err = el('div', { class: 'field-error', id: errId, hidden: true });
  const describe = () => {
    const ids = [hint ? hintId : null, err.hidden ? null : errId].filter(Boolean).join(' ');
    if (ids) target.setAttribute('aria-describedby', ids); else target.removeAttribute('aria-describedby');
  };
  const f = el('div', { class: ['field', opts.class] },
    el('label', { class: 'label', for: target.id }, opts.label, opts.optional ? el('span', { class: 'optional' }, ' (optional)') : null),
    opts.control, hint, err);
  f.control = opts.control;
  f.setError = (msg) => {
    if (msg) { setKids(err, icon('alert'), el('span', {}, msg)); err.hidden = false; target.setAttribute('aria-invalid', 'true'); }
    else { setKids(err); err.hidden = true; target.removeAttribute('aria-invalid'); }
    describe();
  };
  describe();
  if (opts.error) f.setError(opts.error);
  return f;
}

/**
 * A chip input for tags or categories: Enter or comma adds the typed name (a
 * comma can never be part of a name, so pasted "a, b" becomes two chips), Backspace in the empty
 * field removes the last chip, duplicates (case-insensitive) are ignored, each chip has a remove
 * button. Suggestions come from a <datalist>. Fires a bubbling `change` event when the chips change.
 * Chips are `.chip-token[data-kind][data-name]`.
 * @param {{ kind: 'tag'|'cat', values?: string[], suggestions?: string[], placeholder?: string, name?: string, label?: string }} opts
 *   `label` names the field for the remove buttons ("Remove tag quick").
 * @returns {HTMLDivElement & { input: HTMLInputElement, values: () => string[], setValues: (names: string[]) => void }}
 */
export function chipInput(opts) {
  const kind = opts.kind;
  const what = opts.label || (kind === 'cat' ? 'category' : 'tag');
  const listId = uid('list-' + kind);
  const box = el('div', { class: 'chip-input' });
  const changed = () => box.dispatchEvent(new Event('change', { bubbles: true }));
  // what the keyboard just did is said through the live region (the chips are not in the field)
  const say = (verb, names) => { if (names.length) announce(`${verb} ${what} ${names.join(', ')}.`); };
  const inputEl = el('input', {
    type: 'text', name: opts.name || null, list: listId, autocomplete: 'off',
    placeholder: opts.placeholder || (kind === 'cat' ? 'Add a category' : 'Add a tag'),
  });
  const chips = () => [...box.querySelectorAll('.chip-token')];
  const addOne = (name) => {
    name = (name || '').trim();
    if (!name) return null;
    if (chips().some((x) => x.dataset.name.toLowerCase() === name.toLowerCase())) return null;
    const chip = el('span', { class: 'chip-token', dataset: { kind, name } }, el('span', {}, name));
    chip.append(el('button', { type: 'button', 'aria-label': `Remove ${what} ${name}`, title: 'Remove', onclick: (e) => { e.stopPropagation(); chip.remove(); inputEl.focus(); changed(); say('Removed', [name]); } }, icon('close')));
    box.insertBefore(chip, inputEl);
    return name;
  };
  const add = (text) => String(text || '').split(',').map(addOne).filter(Boolean);
  inputEl.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' || e.key === ',') { e.preventDefault(); const added = add(inputEl.value); inputEl.value = ''; changed(); say('Added', added); }
    if (e.key === 'Backspace' && !inputEl.value) {
      const all = chips();
      if (all.length) { const last = all[all.length - 1]; last.remove(); changed(); say('Removed', [last.dataset.name]); }
    }
  });
  inputEl.addEventListener('change', (e) => { e.stopPropagation(); if (inputEl.value.trim()) { const added = add(inputEl.value); inputEl.value = ''; changed(); say('Added', added); } });
  box.addEventListener('click', (e) => { if (e.target === box) inputEl.focus(); });
  box.append(inputEl, el('datalist', { id: listId }, (opts.suggestions || []).map((s) => el('option', { value: s }))));
  (opts.values || []).forEach(add);
  box.input = inputEl;
  box.values = () => chips().map((c) => c.dataset.name);
  box.setValues = (names) => { chips().forEach((c) => c.remove()); (names || []).forEach(add); };
  return box;
}

// ---- pills, tags, chips -----------------------------------------------------------------------

/**
 * A filter pill: a toggle button (`aria-pressed`) or, with `href`, a link (`aria-current` when active).
 * @param {{ label: string, count?: number, active?: boolean, href?: string, onClick?: (e: Event) => void, removable?: boolean, icon?: string, class?: string }} opts
 *   `removable` shows a close icon on an active pill (the accessible name then says "remove filter").
 * @returns {HTMLButtonElement|HTMLAnchorElement}
 */
export function pill(opts) {
  const kids = [
    opts.icon ? icon(opts.icon) : null,
    el('span', {}, opts.label),
    opts.count != null ? el('span', { class: 'count' }, String(opts.count)) : null,
    opts.active && opts.removable ? icon('close') : null,
  ];
  const name = opts.active && opts.removable ? `${opts.label}${opts.count != null ? ` (${opts.count})` : ''}, active filter, remove` : null;
  const p = opts.href != null
    ? el('a', { class: ['pill', opts.class], href: opts.href, 'aria-current': opts.active ? 'true' : null, 'aria-label': name }, kids)
    : el('button', { type: 'button', class: ['pill', opts.class], 'aria-pressed': opts.active ? 'true' : 'false', 'aria-label': name }, kids);
  if (opts.onClick) p.addEventListener('click', opts.onClick);
  return p;
}

/**
 * A small static label: tag, category (`kind: 'cat'`), stale marker (`'stale'`) or ok.
 * @param {string} text
 * @param {'tag'|'cat'|'stale'|'ok'} [kind='tag']
 * @param {object} [attrs]
 * @returns {HTMLSpanElement}
 */
export function tag(text, kind = 'tag', attrs = {}) {
  return el('span', { ...attrs, class: ['tag', kind === 'cat' && 'tag-cat', kind === 'stale' && 'tag-stale', kind === 'ok' && 'tag-ok'] }, text);
}

// ---- banners and announcements ---------------------------------------------------------------

const BANNER_ICON = { info: 'info', ok: 'check-circle', warn: 'warning', error: 'alert' };
/**
 * An inline banner for something next to the content it is about. Errors are `role="alert"`,
 * the others `role="status"` (override with `role`, e.g. null for a static note).
 * @param {{ kind?: 'info'|'ok'|'warn'|'error', title?: string, message?: any, actions?: Node[], onDismiss?: () => void,
 *   role?: string|null, id?: string, focusable?: boolean }} opts
 *   `message` is text, a node or an array of both. `onDismiss` adds a close button (the banner removes itself).
 * @returns {HTMLDivElement}
 */
export function banner(opts) {
  const kind = opts.kind || 'info';
  const role = opts.role !== undefined ? opts.role : (kind === 'error' ? 'alert' : 'status');
  const b = el('div', { class: ['banner', 'banner-' + kind], role, id: opts.id || null, tabindex: opts.focusable ? '-1' : null },
    icon(BANNER_ICON[kind]),
    el('div', { class: 'banner-body' },
      opts.title ? el('div', { class: 'banner-title' }, opts.title) : null,
      opts.message != null ? el('div', { class: 'banner-msg' }, opts.message) : null,
      opts.actions && opts.actions.length ? el('div', { class: 'banner-actions' }, opts.actions) : null));
  // a banner that takes the focus is announced by its name: its title, else what kind it is
  if (opts.focusable) {
    const title = b.querySelector('.banner-title');
    if (title) { title.id = title.id || uid('banner'); b.setAttribute('aria-labelledby', title.id); }
    else b.setAttribute('aria-label', kind === 'error' ? 'Error' : kind === 'warn' ? 'Warning' : 'Message');
  }
  if (opts.onDismiss) {
    b.append(button({ label: 'Dismiss', icon: 'close', iconOnly: true, variant: 'quiet', size: 'sm', class: 'banner-close', onClick: () => { b.remove(); opts.onDismiss(); } }));
  }
  return b;
}

/**
 * An error banner for an API error: the describeError() sentence, a
 * "Log in" link (back to this page) for a 401, then `extra` (text or nodes, e.g. a next step and
 * a button). `role="alert"`.
 * @param {Error & { status?: number }} e
 * @param {...any} extra
 * @returns {HTMLDivElement}
 */
export function errorBanner(e, ...extra) {
  const msg = [describeError(e)];
  // a 401 leads to the login, where there is one
  if (e.status === 401 && loginPossible()) msg.push(' ', el('a', { href: '#/login?next=' + encodeURIComponent(location.hash || '#/') }, 'Log in'));
  msg.push(...extra);
  return banner({ kind: 'error', message: msg });
}

/**
 * Tie an error shown somewhere else (a banner above the button, say) to the control it is about:
 * `aria-invalid` on the control and the message in its `aria-describedby`, until the control is
 * edited again. Use it where the error is not a field()'s own (field().setError does this itself).
 * @param {HTMLElement} control
 * @param {HTMLElement} message the element holding the error text (gets an id when it has none)
 */
export function markInvalid(control, message) {
  if (!message.id) message.id = uid('err');
  const ids = (control.getAttribute('aria-describedby') || '').split(/\s+/).filter(Boolean);
  if (!ids.includes(message.id)) ids.push(message.id);
  control.setAttribute('aria-describedby', ids.join(' '));
  control.setAttribute('aria-invalid', 'true');
  const clear = () => {
    control.removeAttribute('aria-invalid');
    const rest = (control.getAttribute('aria-describedby') || '').split(/\s+/).filter((x) => x && x !== message.id);
    if (rest.length) control.setAttribute('aria-describedby', rest.join(' ')); else control.removeAttribute('aria-describedby');
  };
  control.addEventListener('input', clear, { once: true });
}

let announcers = null;
/**
 * Say something through a screen-reader live region without showing it (e.g. "Timer done").
 * @param {string} text
 * @param {{ assertive?: boolean }} [opts]
 */
export function announce(text, opts = {}) {
  if (!announcers) {
    announcers = { polite: el('div', { class: 'vh', 'aria-live': 'polite', 'data-announcer': 'polite' }), assertive: el('div', { class: 'vh', 'aria-live': 'assertive', 'data-announcer': 'assertive' }) };
    document.body.append(announcers.polite, announcers.assertive);
  }
  const region = opts.assertive ? announcers.assertive : announcers.polite;
  region.textContent = '';
  setTimeout(() => { region.textContent = text; }, 30);
}

// ---- toasts ----------------------------------------------------------------------------------

function toastRegion() {
  let r = document.getElementById('toasts');
  if (!r) { r = el('div', { id: 'toasts', class: 'toasts', role: 'status', 'aria-live': 'polite' }); document.body.append(r); }
  return r;
}
/**
 * A toast for a success ("Recipe saved."): bottom of the screen, polite live region, dismisses
 * itself after `duration` ms (paused while hovered or focused). A toast with an action stays until it
 * is dismissed, so nobody has to race a timer to use it (WCAG 2.2.1). Not for errors: use banner().
 * @param {string} message
 * @param {{ kind?: 'ok'|'info'|'error', action?: { label: string, onClick: () => void }, duration?: number }} [opts]
 * @returns {{ el: HTMLDivElement, dismiss: () => void }}
 */
export function toast(message, opts = {}) {
  const region = toastRegion();
  const kind = opts.kind || 'ok';
  let timer = null;
  const t = el('div', { class: 'toast', dataset: { kind } }, icon(kind === 'error' ? 'alert' : kind === 'info' ? 'info' : 'check-circle'), el('span', { class: 'toast-msg' }, message));
  const dismiss = () => { clearTimeout(timer); t.remove(); };
  if (opts.action) t.append(el('button', { type: 'button', class: 'btn btn-sm toast-action', onclick: () => { dismiss(); opts.action.onClick(); } }, opts.action.label));
  t.append(button({ label: 'Dismiss', icon: 'close', iconOnly: true, size: 'sm', onClick: dismiss }));
  const arm = () => { clearTimeout(timer); if (!opts.action) timer = setTimeout(dismiss, opts.duration ?? 5000); };
  t.addEventListener('mouseenter', () => clearTimeout(timer));
  t.addEventListener('mouseleave', arm);
  t.addEventListener('focusin', () => clearTimeout(timer));
  t.addEventListener('focusout', arm);
  while (region.children.length >= 3) region.firstElementChild.remove();
  region.append(t);
  arm();
  return { el: t, dismiss };
}

// ---- modules loaded on demand ----------------------------------------------------------------

/** The loaders whose import() is under way (a second click waits for nothing and does nothing). */
const loadingModules = new Set();

/**
 * Load a module the page fetches only when it is first needed (the dialog behind a menu item, the
 * sheet behind a button), then call `use(module)`. `load` returns the `import()` and is kept at
 * module level, one per module: while it is loading, another call with the same `load` does
 * nothing, so a double click opens one dialog. `still()` (optional) is asked once the module is
 * there: false (the visitor has left the page meanwhile) skips `use`.
 *
 * When the module cannot be loaded (no connection, or a page opened before the server was
 * updated: its files are gone, src/assets.rs) the visitor is told so in a toast that stays until it
 * is dismissed, with a Reload button; the control stays usable and the next use tries again. An
 * error thrown by `use` is not caught here.
 * @template T
 * @param {() => Promise<T>} load
 * @param {(mod: T) => any} use
 * @param {() => boolean} [still]
 * @returns {Promise<any>} what `use` returned; undefined when it was not called
 */
export async function withModule(load, use, still) {
  if (loadingModules.has(load)) return undefined;
  loadingModules.add(load);
  let mod;
  try {
    mod = await load();
  } catch (e) {
    console.warn(e);
    moduleFailed();
    return undefined;
  } finally {
    loadingModules.delete(load);
  }
  if (still && !still()) return undefined;
  return use(mod);
}

/** The message for a module that could not be loaded (withModule); one at a time. */
function moduleFailed() {
  document.getElementById('module-error')?.remove();
  const t = toast('This part of Simmer could not be loaded. Check the connection, then try again. If Simmer was updated since this page was opened, reload the page.',
    { kind: 'error', action: { label: 'Reload page', onClick: () => location.reload() } });
  t.el.id = 'module-error';
}

// ---- dialogs and sheets ----------------------------------------------------------------------

const openModals = [];
function modal(kind, opts) {
  const prev = document.activeElement;
  const titleId = uid('dlg-title');
  const closeBtn = button({ label: opts.closeLabel || 'Close', icon: 'close', iconOnly: true, variant: 'quiet', class: 'dialog-close' });
  const bodyEl = el('div', { class: 'dialog-body' }, opts.body);
  const foot = el('div', { class: 'dialog-foot', hidden: !(opts.actions && opts.actions.length) }, opts.actions || []);
  const titleEl = el('h2', { class: 'dialog-title', id: titleId }, opts.title);
  const d = el('dialog', {
    class: [kind === 'sheet' ? 'sheet' : 'dialog', opts.class, kind === 'sheet' && opts.side === 'bottom' && 'sheet-bottom', opts.size === 'wide' && (kind === 'sheet' ? 'sheet-wide' : 'dialog-wide')],
    'aria-labelledby': titleId, 'aria-describedby': opts.describedBy || null,
  }, el('div', { class: 'dialog-head' }, titleEl, opts.headActions || null, opts.dismissible === false ? null : closeBtn), bodyEl, foot);
  let result, resolveClosed;
  const closed = new Promise((r) => { resolveClosed = r; });
  const close = (value) => { if (!d.open) return; result = value; d.close(); };
  closeBtn.addEventListener('click', () => close(undefined));
  d.addEventListener('cancel', (e) => { if (opts.dismissible === false) e.preventDefault(); });
  let downOnBackdrop = false;
  d.addEventListener('pointerdown', (e) => { downOnBackdrop = e.target === d; });
  d.addEventListener('click', (e) => { if (e.target === d && downOnBackdrop && opts.dismissible !== false) close(undefined); });
  d.addEventListener('keydown', (e) => {
    if (e.key !== 'Tab') return;
    const f = focusables(d);
    if (!f.length) { e.preventDefault(); return; }
    const first = f[0], last = f[f.length - 1];
    if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
    else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
  });
  d.addEventListener('close', () => {
    const i = openModals.indexOf(ctl);
    if (i >= 0) openModals.splice(i, 1);
    d.remove();
    // The browser has already put the focus back where it was. When the user has moved on since
    // (this event comes a moment after the dialog closed: a menu opened from the same button
    // focuses its first item), the focus is left where they put it.
    const now = document.activeElement;
    const movedOn = !!now && now !== document.body && now !== prev && now.isConnected;
    try { opts.onClose && opts.onClose(result); } finally {
      if (movedOn) { /* keep it */ }
      else if (prev && prev.isConnected && typeof prev.focus === 'function') prev.focus({ preventScroll: true });
      else document.querySelector('#main h1')?.focus({ preventScroll: true });
      resolveClosed(result);
    }
  });
  document.body.append(d);
  d.showModal();
  const initial = opts.initialFocus || focusables(bodyEl)[0] || focusables(foot)[0] || closeBtn;
  initial.focus();
  const ctl = { el: d, body: bodyEl, foot, close, closed, setTitle: (t) => { titleEl.textContent = t; }, isOpen: () => d.open };
  openModals.push(ctl);
  return ctl;
}

/**
 * Open a modal dialog (native <dialog>, focus trapped, Escape and the backdrop close it unless
 * `dismissible: false`, focus returns to where it was). `actions` go in the footer, `headActions`
 * (icon buttons, rarely needed) in the header between the title and Close.
 * @param {{ title: string, body: any, actions?: Node[], headActions?: Node[], size?: 'wide', onClose?: (value: any) => void,
 *   initialFocus?: HTMLElement, dismissible?: boolean, closeLabel?: string, class?: string }} opts
 * @returns {{ el: HTMLDialogElement, body: HTMLDivElement, foot: HTMLDivElement, close: (value?: any) => void, closed: Promise<any>, setTitle: (t: string) => void, isOpen: () => boolean }}
 */
export const dialog = (opts) => modal('dialog', opts);

/**
 * Open a sheet: a right-hand drawer from 768px, a bottom sheet on phones (`side: 'bottom'` keeps
 * it at the bottom everywhere). Same behaviour and controller as dialog(). Used for Scale, Ask
 * and the phone account menu.
 * @param {{ title: string, body: any, actions?: Node[], headActions?: Node[], side?: 'auto'|'bottom', size?: 'wide', onClose?: (value: any) => void,
 *   initialFocus?: HTMLElement, closeLabel?: string, class?: string }} opts
 * @returns {ReturnType<typeof dialog>}
 */
export const sheet = (opts) => modal('sheet', opts);

/**
 * Close every open dialog and sheet (the router calls this on navigation).
 */
export function closeAllModals() { [...openModals].reverse().forEach((m) => m.close(undefined)); }

/**
 * Ask a yes/no question in a dialog. Resolves true for confirm, false for cancel/Escape.
 * With `danger: true` the confirm button is red and Cancel has the initial focus.
 * @param {{ title: string, message?: any, confirmLabel?: string, cancelLabel?: string, danger?: boolean }} opts
 * @returns {Promise<boolean>}
 */
export function confirmDialog(opts) {
  let ctl;
  const cancel = button({ label: opts.cancelLabel || 'Cancel', onClick: () => ctl.close(false) });
  const ok = button({ label: opts.confirmLabel || 'OK', variant: opts.danger ? 'danger' : 'primary', onClick: () => ctl.close(true) });
  ctl = dialog({
    title: opts.title,
    body: opts.message != null ? el('p', {}, opts.message) : null,
    actions: [cancel, ok],
    initialFocus: opts.danger ? cancel : ok,
    class: 'dialog-confirm',
  });
  return ctl.closed.then((v) => v === true);
}
export { confirmDialog as confirm };

// ---- menu ------------------------------------------------------------------------------------

/**
 * A menu button (WAI-ARIA pattern): `trigger` opens a `role="menu"` list; arrows, Home/End and
 * the first letter move between items; Enter/Space activate; Escape closes and returns focus to
 * the trigger; Tab or a click outside closes. On phones (< 600px) the list shows as a bottom
 * sheet with a backdrop.
 *
 * A menu of choices: an item with `checked` (true or false) is a `menuitemradio` with
 * `aria-checked` and a tick when chosen (the menu opens on the chosen one); with `toggle: true`
 * as well it is a `menuitemcheckbox`, a setting that stands on its own (ticked when on, and the
 * menu opens on its first item as usual); `count` adds a number at the end of the row; `disabled`
 * marks an item `aria-disabled` (it stays in the arrow-key order, so a screen reader can read why
 * it is there, but choosing it does nothing and keeps the menu open). `onClose` runs after the
 * list closed (and focus moved back to the trigger, where it does). `onOpen` runs after the list
 * is shown (to place it).
 * @param {{ trigger: HTMLButtonElement, label: string, align?: 'start'|'end', onOpen?: (list: HTMLDivElement) => void,
 *   items: Array<{ label: string, icon?: string, href?: string, onSelect?: () => void, danger?: boolean,
 *       checked?: boolean, toggle?: boolean, count?: number, mark?: string|null, disabled?: boolean }
 *     | { separator: true } | { header: any }> }} opts
 * @returns {{ wrap: HTMLDivElement, trigger: HTMLButtonElement, list: HTMLDivElement, open: (focusLast?: boolean) => void, close: (focusTrigger?: boolean) => void, isOpen: () => boolean }}
 */
export function menu(opts) {
  const id = uid('menu');
  const trigger = opts.trigger;
  trigger.setAttribute('aria-haspopup', 'menu');
  trigger.setAttribute('aria-expanded', 'false');
  trigger.setAttribute('aria-controls', id);
  const list = el('div', { class: ['menu', opts.align === 'start' && 'menu-start'], role: 'menu', id, 'aria-label': opts.label, hidden: true });
  const backdrop = el('div', { class: 'menu-backdrop', hidden: true });
  for (const it of opts.items) {
    if (it.separator) { list.append(el('div', { class: 'menu-sep', role: 'separator' })); continue; }
    if (it.header) { list.append(el('div', { class: 'menu-head', role: 'presentation' }, it.header)); continue; }
    const choice = it.checked != null;
    const kids = [
      it.icon ? icon(it.icon) : null,
      // a choice keeps the tick's space when it is not chosen, so the names line up
      choice ? el('span', { class: 'menu-check', 'aria-hidden': 'true' }, it.checked ? icon('check') : null) : null,
      el('span', { class: (choice || it.count != null || it.mark) && 'menu-label' }, it.label),
      it.count != null ? el('span', { class: 'menu-count' }, String(it.count)) : null,
      // a marker as the settings page's menu has one (a dot; its text is read out with the item)
      it.mark ? el('span', { class: 'set-mark menu-mark' }, el('span', { class: 'set-mark-dot', 'aria-hidden': 'true', title: it.mark }), vh(` (${it.mark})`)) : null,
    ];
    const attrs = { class: ['menu-item', it.danger && 'is-danger'], role: choice ? (it.toggle ? 'menuitemcheckbox' : 'menuitemradio') : 'menuitem', tabindex: '-1',
      'aria-checked': choice ? String(!!it.checked) : null, 'aria-disabled': it.disabled ? 'true' : null };
    const item = it.href != null && !it.disabled
      ? el('a', { ...attrs, href: it.href }, kids)
      : el('button', { ...attrs, type: 'button' }, kids);
    item.addEventListener('click', () => {
      if (it.disabled) return;
      close(it.href == null);
      if (it.onSelect) it.onSelect();
    });
    list.append(item);
  }
  const items = () => [...list.querySelectorAll('[role=menuitem], [role=menuitemradio], [role=menuitemcheckbox]')];
  let offDoc = null;
  function open(focusLast) {
    if (!list.hidden) return;
    list.hidden = false; backdrop.hidden = false;
    trigger.setAttribute('aria-expanded', 'true');
    if (opts.onOpen) opts.onOpen(list);
    const all = items();
    // a menu of choices opens on the chosen one (a toggle that is on is not "chosen")
    (focusLast ? all[all.length - 1] : all.find((x) => x.getAttribute('role') === 'menuitemradio' && x.getAttribute('aria-checked') === 'true') || all[0])?.focus();
    offDoc = on(document, 'pointerdown', (e) => { if (!list.contains(e.target) && !trigger.contains(e.target)) close(false); }, true);
  }
  function close(focusTrigger = true) {
    if (list.hidden) return;
    list.hidden = true; backdrop.hidden = true;
    trigger.setAttribute('aria-expanded', 'false');
    if (offDoc) { offDoc(); offDoc = null; }
    if (focusTrigger) trigger.focus();
    if (opts.onClose) opts.onClose();
  }
  trigger.addEventListener('click', () => (list.hidden ? open() : close()));
  trigger.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown') { e.preventDefault(); open(); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); open(true); }
  });
  list.addEventListener('keydown', (e) => {
    const all = items();
    const i = all.indexOf(document.activeElement);
    let j = null;
    if (e.key === 'ArrowDown') j = (i + 1) % all.length;
    else if (e.key === 'ArrowUp') j = (i - 1 + all.length) % all.length;
    else if (e.key === 'Home') j = 0;
    else if (e.key === 'End') j = all.length - 1;
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); close(true); return; }
    else if (e.key === 'Tab') { close(false); return; }
    else if (e.key === ' ' && document.activeElement?.tagName === 'A') { e.preventDefault(); document.activeElement.click(); return; }
    else if (e.key.length === 1 && /\S/.test(e.key)) {
      const k = e.key.toLowerCase();
      const order = [...all.slice(i + 1), ...all.slice(0, i + 1)];
      const hit = order.find((x) => x.textContent.trim().toLowerCase().startsWith(k));
      if (hit) hit.focus();
      return;
    }
    if (j != null) { e.preventDefault(); all[j].focus(); }
  });
  const wrap = el('div', { class: 'menu-wrap' }, trigger, backdrop, list);
  // focus moved out by other means (a screen reader's cursor, a click that does not hit the
  // document listener): close, so an open list never lingers over the page
  wrap.addEventListener('focusout', (e) => { if (e.relatedTarget && !wrap.contains(e.relatedTarget)) close(false); });
  return { wrap, trigger, list, open, close, isOpen: () => !list.hidden };
}

// ---- loading ---------------------------------------------------------------------------------

/**
 * A skeleton placeholder (decorative, `aria-hidden`). Kinds: 'text' (`lines` lines), 'title',
 * 'block', 'pill', 'card' (a recipe-card shape).
 * @param {'text'|'title'|'block'|'pill'|'card'} [kind='text']
 * @param {{ lines?: number }} [opts]
 * @returns {HTMLElement}
 */
export function skeleton(kind = 'text', opts = {}) {
  if (kind === 'title') return el('span', { class: 'skeleton skeleton-title', 'aria-hidden': 'true' });
  if (kind === 'block') return el('span', { class: 'skeleton skeleton-block', 'aria-hidden': 'true' });
  if (kind === 'pill') return el('span', { class: 'skeleton skeleton-pill', 'aria-hidden': 'true' });
  if (kind === 'card') {
    return el('div', { class: 'card skeleton-card', 'aria-hidden': 'true' },
      el('span', { class: 'skeleton skeleton-title' }), el('span', { class: 'skeleton skeleton-line' }), el('span', { class: 'skeleton skeleton-line' }),
      el('div', { class: 'cluster' }, el('span', { class: 'skeleton skeleton-pill' }), el('span', { class: 'skeleton skeleton-pill' })));
  }
  const n = opts.lines || 3;
  return el('div', { 'aria-hidden': 'true' }, Array.from({ length: n }, () => el('span', { class: 'skeleton skeleton-line' })));
}

/**
 * A loading region: a polite status with a visually hidden label ("Loading recipe…") plus the
 * given skeletons. Put it in `main` while a view waits; never leave the page blank.
 * @param {string} label
 * @param {...Node} skeletons
 * @returns {HTMLDivElement}
 */
export function loading(label, ...skeletons) {
  return el('div', { class: 'loading stack', role: 'status', 'aria-live': 'polite', 'aria-busy': 'true' }, vh(label), skeletons);
}

/**
 * A spinner (decorative unless `label` is given).
 * @param {string} [label]
 * @returns {HTMLSpanElement}
 */
export const spinner = (label) => el('span', { class: 'spinner', role: label ? 'img' : null, 'aria-label': label || null, 'aria-hidden': label ? null : 'true' });

/**
 * A busy line: spinner, text and optional action buttons (e.g. Cancel), in a polite status.
 * @param {any} text
 * @param {...Node} actions
 * @returns {HTMLDivElement}
 */
export const busyLine = (text, ...actions) => el('div', { class: 'busy-line', role: 'status' }, spinner(), el('span', { class: 'grow' }, text), actions);

// ---- disclosure, segmented, empty state ------------------------------------------------------

/**
 * A disclosure (<details>) with a chevron. `plain: true` renders it as a quiet text link
 * ("How to write steps").
 * @param {{ summary: any, body: any, open?: boolean, plain?: boolean }} opts
 * @returns {HTMLDetailsElement}
 */
export function disclosure(opts) {
  return el('details', { class: ['disclosure', opts.plain && 'disclosure-plain'], open: !!opts.open },
    el('summary', {}, el('span', {}, opts.summary), icon('chevron-down')),
    el('div', { class: 'disclosure-body' }, opts.body));
}

/**
 * A segmented switch ("Form | Preview"): a radio group of buttons with roving tabindex; arrow
 * keys move and select. The element has `value()` and `setValue(v)` (setValue does not call onChange).
 * @param {{ label: string, options: Array<{ value: string, label: string }>, value: string, onChange?: (v: string) => void }} opts
 * @returns {HTMLDivElement & { value: () => string, setValue: (v: string) => void }}
 */
export function segmented(opts) {
  let current = opts.value;
  const g = el('div', { class: 'segmented', role: 'radiogroup', 'aria-label': opts.label });
  const btns = opts.options.map((o) => el('button', { type: 'button', role: 'radio', dataset: { value: o.value } }, o.label));
  const paint = () => btns.forEach((b) => { const on = b.dataset.value === current; b.setAttribute('aria-checked', on ? 'true' : 'false'); b.tabIndex = on ? 0 : -1; });
  const choose = (v, focus) => {
    if (v === current) return;
    current = v; paint();
    if (focus) btns.find((b) => b.dataset.value === v)?.focus();
    opts.onChange && opts.onChange(v);
  };
  btns.forEach((b) => b.addEventListener('click', () => choose(b.dataset.value)));
  g.addEventListener('keydown', (e) => {
    const i = btns.findIndex((b) => b.dataset.value === current);
    let j = null;
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') j = (i + 1) % btns.length;
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') j = (i - 1 + btns.length) % btns.length;
    if (j == null) return;
    e.preventDefault();
    choose(btns[j].dataset.value, true);
  });
  g.append(...btns);
  paint();
  g.value = () => current;
  g.setValue = (v) => { current = v; paint(); };
  return g;
}

/**
 * A friendly empty state: icon in a soft circle, heading, one line, optional actions.
 * @param {{ icon?: string, title: string, message?: any, actions?: Node[], headingLevel?: 2|3 }} opts
 * @returns {HTMLDivElement}
 */
export function emptyState(opts) {
  return el('div', { class: 'empty-state' },
    el('div', { class: 'empty-icon' }, icon(opts.icon || 'search')),
    el(opts.headingLevel === 3 ? 'h3' : 'h2', {}, opts.title),
    opts.message != null ? el('p', {}, opts.message) : null,
    opts.actions && opts.actions.length ? el('div', { class: 'btn-row' }, opts.actions) : null);
}

/**
 * The standard page header block: optional back link, the page heading (h1, focus target after
 * navigation) and optional lead text.
 * @param {{ title: string, back?: { href: string, label: string }, lead?: any, titleClass?: string }} opts
 * @returns {HTMLElement}
 */
export function pageHead(opts) {
  return el('header', { class: 'page-head' },
    opts.back ? el('a', { class: 'back-link', href: opts.back.href }, icon('back'), opts.back.label) : null,
    el('h1', { class: opts.titleClass || null, tabindex: '-1' }, opts.title),
    opts.lead != null ? el('p', { class: 'lead' }, opts.lead) : null);
}
