// Passwords of local accounts (docs/LOGIN.md): the password field every form here uses, the rules
// the server checks (so a form can say so before the request), and "Change password" for the
// logged-in person (PUT /api/me/password).
//
// A password field is never filled in by the page, has the `autocomplete` value a password
// manager needs (`current-password` or `new-password`), a Show/Hide button, and is emptied when
// its form has been used.

import { el, setKids } from '../core/dom.js';
import { api, describeError } from '../core/api.js';
import * as state from '../core/state.js';
import { button, field, input, dialog, banner, setBusy, toast } from '../core/ui.js';

/** The shortest password the server takes (src/accounts.rs MIN_PASSWORD_CHARS). */
export const MIN_PASSWORD_CHARS = 8;
/** The longest, in bytes (src/accounts.rs MAX_PASSWORD_BYTES). */
export const MAX_PASSWORD_BYTES = 1024;
/** The sentence that states the minimum length, shown under every new password. */
export const PASSWORD_RULE = `At least ${MIN_PASSWORD_CHARS} characters.`;

/**
 * What is wrong with a new password, as the server would say it, or null.
 * @param {string} value
 * @returns {string|null}
 */
export function passwordProblem(value) {
  if (!value) return 'Enter a password.';
  if ([...value].length < MIN_PASSWORD_CHARS) return `The password must be at least ${MIN_PASSWORD_CHARS} characters long.`;
  if (new TextEncoder().encode(value).length > MAX_PASSWORD_BYTES) return `The password must be at most ${MAX_PASSWORD_BYTES} bytes long.`;
  return null;
}

/**
 * A labelled password field with a Show/Hide button. The returned field (core/ui.js field())
 * also has `input`, `value()` and `clear()` (empties it and hides it again).
 * @param {{ label: string, name: string, autocomplete: 'current-password'|'new-password', hint?: string }} opts
 * @returns {HTMLDivElement & { input: HTMLInputElement, value: () => string, clear: () => void, setError: (m: string|null) => void }}
 */
export function passwordField(opts) {
  const inp = input({ type: 'password', name: opts.name, autocomplete: opts.autocomplete, autocapitalize: 'none', spellcheck: 'false', required: true });
  const toggle = button({ label: 'Show', icon: 'eye', size: 'sm', variant: 'quiet', class: 'pw-toggle', attrs: { 'aria-pressed': 'false' } });
  const what = opts.label.toLowerCase();
  const paint = (shown) => {
    inp.type = shown ? 'text' : 'password';
    toggle.setAttribute('aria-pressed', String(shown));
    toggle.setAttribute('aria-label', `${shown ? 'Hide' : 'Show'} the ${what}`);
    toggle.querySelector(':scope > span').textContent = shown ? 'Hide' : 'Show';
  };
  toggle.addEventListener('click', () => paint(inp.type === 'password'));
  paint(false);
  const wrap = el('div', { class: 'pw-wrap' }, inp, toggle);
  wrap.input = inp;
  const f = field({ label: opts.label, control: wrap, hint: opts.hint, class: 'pw-field' });
  f.input = inp;
  f.value = () => inp.value;
  f.clear = () => { inp.value = ''; paint(false); };
  inp.addEventListener('input', () => f.setError(null));
  return f;
}

/**
 * The two fields of a new password ("New password", then the same again) and their check.
 * `check()` shows what is wrong next to the field and returns the password, or null.
 * @param {{ label?: string, name?: string }} [opts]
 * @returns {{ first: ReturnType<typeof passwordField>, again: ReturnType<typeof passwordField>, check: () => string|null, clear: () => void }}
 */
export function newPasswordFields(opts = {}) {
  const label = opts.label || 'New password';
  const first = passwordField({ label, name: opts.name || 'new-password', autocomplete: 'new-password', hint: PASSWORD_RULE });
  const again = passwordField({ label: `${label}, again`, name: (opts.name || 'new-password') + '-again', autocomplete: 'new-password' });
  const check = () => {
    first.setError(null); again.setError(null);
    const problem = passwordProblem(first.value());
    if (problem) { first.setError(problem); first.input.focus(); return null; }
    if (again.value() !== first.value()) { again.setError('The two passwords are not the same.'); again.input.focus(); return null; }
    return first.value();
  };
  return { first, again, check, clear: () => { first.clear(); again.clear(); } };
}

/**
 * Open "Change password" for the logged-in local account. The server ends the account's other
 * sessions and answers with a new one for this browser, so the person stays logged in here.
 * @returns {ReturnType<typeof dialog>}
 */
export function openChangePasswordDialog() {
  const user = state.user() || '';
  const old = passwordField({ label: 'Current password', name: 'current-password', autocomplete: 'current-password' });
  const fresh = newPasswordFields();
  const errBox = el('div', { class: 'form-error' });
  const save = button({ label: 'Change password', variant: 'primary', type: 'submit' });
  let ctl = null;
  const cancel = button({ label: 'Cancel', onClick: () => ctl.close() });
  const clearAll = () => { old.clear(); fresh.clear(); };
  const form = el('form', { class: 'stack pw-form', novalidate: true, 'aria-label': 'Change password' },
    el('p', { class: 'muted' }, 'You stay logged in here. Every other device where you are logged in is logged out.'),
    // tells a password manager whose password this is; never shown
    el('input', { type: 'text', name: 'username', autocomplete: 'username', value: user, hidden: true, readonly: true, tabindex: '-1' }),
    old, fresh.first, fresh.again, errBox,
    el('div', { class: 'btn-row pw-actions' }, cancel, save));

  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    setKids(errBox);
    old.setError(null);
    if (!old.value()) { old.setError('Enter your current password.'); old.input.focus(); return; }
    const next = fresh.check();
    if (next == null) return;
    if (next === old.value()) { fresh.first.setError('The new password is the current one. Choose another.'); fresh.first.input.focus(); return; }
    setBusy(save, true, 'Changing…');
    try {
      const r = await api('/api/me/password', { method: 'PUT', body: { old_password: old.value(), new_password: next } });
      // the session of this browser was replaced with a new one
      state.setCsrf(r && r.csrf);
      clearAll();
      if (ctl.isOpen()) ctl.close(true);
      toast('Password changed. You are still logged in here; other devices are logged out.');
    } catch (ex) {
      if (!ctl.isOpen()) return;
      const wrongOld = ex.status === 403 && !ex.code?.includes('_off') && !/csrf/i.test(ex.message) && !(ex.data?.error?.group);
      if (wrongOld) {
        old.clear();
        old.setError('The current password is wrong.');
        old.input.focus();
      } else if (ex.status === 400) {
        fresh.first.setError(sentence(ex.message));
        fresh.first.input.focus();
      } else {
        const message = ex.status === 429 ? 'Too many attempts. Wait a few minutes, then try again.'
          : ex.status === 409 ? 'The password of this account is kept in the directory (LDAP), not on this server, so it cannot be changed here.'
          : ex.code === 'local_accounts_off' ? 'Local accounts are switched off on this server, so there is no password to change here.'
          : describeError(ex);
        setKids(errBox, banner({ kind: 'error', message }));
        // nothing was changed: what was typed is not kept around
        if (ex.status === 429 || ex.status === 409 || ex.code === 'local_accounts_off') clearAll();
      }
    } finally {
      setBusy(save, false);
    }
  });

  ctl = dialog({ title: 'Change password', class: 'pw-dialog', body: form, initialFocus: old.input, onClose: clearAll });
  return ctl;
}

// the words a server message starts with when it does not start with a name (an account, a file)
const LEAD = /^(the|a|an|there|this|that|these|role|no|only|another|local|more|not|too|cannot|changing|it|nothing|already)\b/;
/**
 * A server message as a sentence: a full stop, and a capital first letter unless the message
 * starts with a name (an account or a file keeps its spelling).
 * @param {string} message
 * @returns {string}
 */
export function sentence(message) {
  const m = String(message || '').trim();
  if (!m) return 'The server refused this.';
  return (LEAD.test(m) ? m[0].toUpperCase() + m.slice(1) : m) + (/[.!?]$/.test(m) ? '' : '.');
}
