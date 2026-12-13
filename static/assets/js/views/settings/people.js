// Settings, People: the local accounts (docs/LOGIN.md section 1).
//
// The list (GET /api/accounts), add a person (POST), change a role (PUT .../role), set a new
// password for someone (PUT .../password) and remove someone (DELETE), behind a confirmation
// that names the account. The rules the server enforces are shown instead of a control that
// would only be refused: the account `admin` cannot be removed or made a user, and neither can
// the last administrator; names compare without case. What the server still refuses (409, 400
// with its reason, 403 `local_accounts_off`) is shown next to the control that caused it.
// With local accounts switched off the section says so and offers nothing else.

import { el, setKids } from '../../core/dom.js';
import { api, loadSession, describeError } from '../../core/api.js';
import * as state from '../../core/state.js';
import { button, field, input, select, dialog, confirmDialog, banner, errorBanner, setBusy, toast, announce } from '../../core/ui.js';
import { fmtDateTime, plural } from '../../core/format.js';
import { newPasswordFields, openChangePasswordDialog, sentence } from '../password.js';

const NAME_RE = /^[A-Za-z0-9._-]{1,64}$/;
const NAME_RULE = '1 to 64 letters, digits, dots, underscores or hyphens. Capitals make no difference: Uma and uma are one account.';
const ROLES = [{ value: 'user', label: 'User' }, { value: 'admin', label: 'Administrator' }];
const roleLabel = (r) => (r === 'admin' ? 'Administrator' : 'User');
const key = (name) => String(name || '').trim().toLowerCase();
const isOff = (e) => e && e.status === 403 && e.code === 'local_accounts_off';

/**
 * Fill the People section.
 * @param {HTMLElement} body
 * @param {{ current: () => boolean }} ctx
 */
export async function mount(body, ctx) {
  let accounts = [];
  const rowErrors = new Map();     // account key -> message shown in its row
  const listBox = el('div', { class: 'people-list-box' });
  const count = el('p', { class: 'muted small people-count', role: 'status' });

  const showOff = () => {
    setKids(body, el('p', { class: 'people-off' },
      'Local accounts are switched off on this server (setting auth.local.enabled). People log in with the directory (LDAP), and their accounts are looked after there.'));
  };

  async function load() {
    const r = await api('/api/accounts');
    accounts = Array.isArray(r && r.accounts) ? r.accounts : [];
  }

  /** A refusal that belongs to one account: shown in its row. `local_accounts_off` changes the whole section. */
  function rowRefused(name, e) {
    if (isOff(e)) { showOff(); return; }
    rowErrors.set(key(name), e.status === 409 || e.status === 400 || e.status === 404 ? sentence(e.message) : describeError(e));
    renderList();
  }

  /** After a change: the list as the server has it now, and what became of this page's own session. */
  async function changed(name) {
    rowErrors.delete(key(name));
    // a change to the account that is logged in here ended its sessions
    if (key(name) === key(state.user())) await loadSession();
    if (!ctx.current() || !state.can('admin')) return;
    try { await load(); } catch (e) { if (isOff(e)) { showOff(); return; } }
    if (ctx.current()) renderList();
  }

  function row(a) {
    const admins = accounts.filter((x) => x.role === 'admin').length;
    const fallback = key(a.name) === 'admin';
    const last = a.role === 'admin' && admins === 1;
    const own = key(a.name) === key(state.user());
    // the rules, said in the row instead of offering a control the server would refuse
    const fixed = fallback ? 'The fallback administrator: always an administrator, and cannot be removed. Its password can be changed.'
      : last ? 'The last administrator: cannot be removed or made a user. Make another account an administrator first.'
      : null;

    let roleCtl;
    if (fixed) {
      roleCtl = el('span', { class: 'people-role-fixed' }, roleLabel(a.role));
    } else {
      roleCtl = select({ name: 'role-' + key(a.name), 'aria-label': `Role of ${a.name}`, class: 'people-role' }, ROLES, a.role);
      roleCtl.addEventListener('change', async () => {
        const role = roleCtl.value;
        if (own) {
          const ok = await confirmDialog({
            title: 'Change your own role?',
            message: `${a.name} is the account you are logged in with. Changing its role logs you out on every device${role === 'user' ? ', and you will no longer be able to open Settings' : ''}.`,
            confirmLabel: `Make ${a.name} ${role === 'admin' ? 'an administrator' : 'a user'}`, danger: true,
          });
          if (!ok) { roleCtl.value = a.role; return; }
        }
        roleCtl.disabled = true;
        try {
          await api(`/api/accounts/${encodeURIComponent(a.name)}/role`, { method: 'PUT', body: { role } });
          toast(`${a.name} is now ${role === 'admin' ? 'an administrator' : 'a user'}. Their sessions have ended.`);
          focusAfter = [a.name, '.people-role'];
          await changed(a.name);
        } catch (e) {
          if (!ctx.current()) return;
          focusAfter = [a.name, '.people-role'];
          rowRefused(a.name, e);
        }
      });
    }

    const setPw = button({ label: own && state.isLocal() ? 'Change my password' : 'Set password', icon: 'key', size: 'sm', class: 'people-setpw',
      attrs: { 'aria-label': own && state.isLocal() ? 'Change my password' : `Set a new password for ${a.name}` },
      onClick: () => (own && state.isLocal() ? openChangePasswordDialog() : openSetPassword(a)) });
    const remove = fixed ? null : button({ label: 'Remove', icon: 'trash', size: 'sm', variant: 'danger-quiet', class: 'people-remove',
      attrs: { 'aria-label': `Remove ${a.name}` }, onClick: () => removeAccount(a, own) });

    const err = rowErrors.get(key(a.name));
    return el('li', { class: 'people-row', dataset: { account: key(a.name) } },
      el('div', { class: 'people-who' },
        el('span', { class: 'people-name' }, a.name),
        own ? el('span', { class: 'tag people-you' }, 'you') : null),
      el('div', { class: 'people-role-cell' }, fixed ? null : el('span', { class: 'vh' }, 'Role: '), roleCtl),
      el('div', { class: 'people-dates muted small' },
        el('span', {}, 'Added ', fmtDateTime(a.created_at) || 'unknown'),
        a.updated_at && a.updated_at !== a.created_at ? el('span', {}, 'Changed ', fmtDateTime(a.updated_at)) : null),
      el('div', { class: 'people-actions' }, setPw, remove),
      fixed ? el('p', { class: 'people-fixed muted small' }, fixed) : null,
      err ? el('div', { class: 'people-row-error' }, banner({ kind: 'error', message: err, onDismiss: () => {
        rowErrors.delete(key(a.name));
        focusAfter = [a.name, 'select, button'];
        renderList();
      } })) : null);
  }

  let focusAfter = null;   // [account name, selector]: where the keyboard was before the list was drawn again
  function renderList() {
    const sorted = [...accounts].sort((x, y) => (key(x.name) === 'admin' ? -1 : key(y.name) === 'admin' ? 1 : key(x.name).localeCompare(key(y.name))));
    count.textContent = accounts.length ? `${plural(accounts.length, 'account')}.` : '';
    setKids(listBox, sorted.length
      ? el('ul', { class: 'people-list', 'aria-label': 'Accounts' }, sorted.map(row))
      : el('p', { class: 'muted people-none' }, 'There are no local accounts yet. The fallback administrator is made on the server with ', el('code', {}, 'simmer set-admin-password'), '.'));
    if (focusAfter) {
      const [name, sel] = focusAfter;
      focusAfter = null;
      const r = listBox.querySelector(`[data-account="${CSS.escape(key(name))}"]`);
      (r && (r.querySelector(sel) || r.querySelector('button, select')) || body.querySelector('h3'))?.focus();
    }
  }

  // ---- set a new password for someone ---------------------------------------------------------
  function openSetPassword(a) {
    const fresh = newPasswordFields();
    const errBox = el('div', { class: 'form-error' });
    const save = button({ label: 'Set password', variant: 'primary', type: 'submit' });
    let ctl = null;
    const form = el('form', { class: 'stack pw-form', novalidate: true, 'aria-label': `Set a new password for ${a.name}` },
      el('p', { class: 'muted' }, `${a.name} is logged out on every device and logs in again with the new password. Tell them the password yourself: it is shown to nobody.`),
      el('input', { type: 'text', name: 'username', autocomplete: 'username', value: a.name, hidden: true, readonly: true, tabindex: '-1' }),
      fresh.first, fresh.again, errBox,
      el('div', { class: 'btn-row pw-actions' }, button({ label: 'Cancel', onClick: () => ctl.close() }), save));
    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      setKids(errBox);
      const password = fresh.check();
      if (password == null) return;
      setBusy(save, true, 'Saving…');
      try {
        await api(`/api/accounts/${encodeURIComponent(a.name)}/password`, { method: 'PUT', body: { password } });
        fresh.clear();
        if (ctl.isOpen()) ctl.close(true);
        toast(`Password of ${a.name} changed. Their sessions have ended.`);
        focusAfter = [a.name, '.people-setpw'];
        await changed(a.name);
      } catch (ex) {
        if (!ctl.isOpen()) return;
        if (isOff(ex)) { ctl.close(); showOff(); return; }
        if (ex.status === 400) { fresh.first.setError(sentence(ex.message)); fresh.first.input.focus(); }
        else setKids(errBox, ex.status === 404 || ex.status === 409 ? banner({ kind: 'error', message: sentence(ex.message) }) : errorBanner(ex));
      } finally {
        setBusy(save, false);
      }
    });
    ctl = dialog({ title: `Set a new password for ${a.name}`, class: 'pw-dialog', body: form, initialFocus: fresh.first.input, onClose: () => fresh.clear() });
  }

  // ---- remove someone -----------------------------------------------------------------------
  async function removeAccount(a, own) {
    const ok = await confirmDialog({
      title: `Remove the account ${a.name}?`,
      message: `${a.name} can no longer log in, and is logged out on every device at once. The recipes stay as they are.${own ? ' This is the account you are logged in with: you will be logged out.' : ''}`,
      confirmLabel: `Remove ${a.name}`, danger: true,
    });
    if (!ok || !ctx.current()) return;
    try {
      await api(`/api/accounts/${encodeURIComponent(a.name)}`, { method: 'DELETE' });
      toast(`The account ${a.name} is removed.`);
      announce(`The account ${a.name} is removed.`);
      accounts = accounts.filter((x) => key(x.name) !== key(a.name));
      focusAfter = ['', ''];
      await changed(a.name);
    } catch (e) {
      if (!ctx.current()) return;
      focusAfter = [a.name, '.people-remove'];
      rowRefused(a.name, e);
    }
  }

  // ---- add a person ---------------------------------------------------------------------------
  function addForm() {
    const name = input({ name: 'account-name', autocomplete: 'off', autocapitalize: 'none', spellcheck: 'false', maxlength: '64', required: true });
    const nameField = field({ label: 'Name', control: name, hint: NAME_RULE });
    const fresh = newPasswordFields({ label: 'Password', name: 'account-password' });
    const role = select({ name: 'account-role' }, ROLES, 'user');
    const roleField = field({ label: 'Role', control: role, hint: 'An administrator can open Settings: add and remove people, and make backups with the accounts in them.' });
    const errBox = el('div', { class: 'form-error' });
    const add = button({ label: 'Add person', icon: 'plus', variant: 'primary', type: 'submit' });
    name.addEventListener('input', () => nameField.setError(null));
    role.addEventListener('change', () => roleField.setError(null));
    const form = el('form', { class: 'stack people-add', novalidate: true, 'aria-labelledby': 'people-add-title' },
      el('h3', { id: 'people-add-title', tabindex: '-1' }, 'Add a person'),
      el('div', { class: 'form-grid' }, nameField, roleField, fresh.first, fresh.again),
      errBox,
      el('div', { class: 'btn-row' }, add));
    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      setKids(errBox);
      nameField.setError(null); roleField.setError(null);
      const n = name.value.trim();
      if (!n) { nameField.setError('Enter a name.'); name.focus(); return; }
      if (!NAME_RE.test(n)) { nameField.setError('A name is 1 to 64 letters, digits, dots, underscores or hyphens.'); name.focus(); return; }
      const taken = accounts.find((x) => key(x.name) === key(n));
      if (taken) { nameField.setError(`There is already an account named ${taken.name}. Names compare without regard to capitals.`); name.focus(); return; }
      if (key(n) === 'admin' && role.value !== 'admin') { roleField.setError('The account named admin is always an administrator.'); role.focus(); return; }
      const password = fresh.check();
      if (password == null) return;
      setBusy(add, true, 'Adding…');
      try {
        const made = await api('/api/accounts', { method: 'POST', body: { name: n, password, role: role.value } });
        if (!ctx.current()) return;
        const shown = (made && made.name) || n;
        const asAdmin = ((made && made.role) || role.value) === 'admin';
        name.value = ''; role.value = 'user'; fresh.clear();
        toast(`${shown} added as ${asAdmin ? 'an administrator' : 'a user'}.`);
        focusAfter = [shown, '.people-setpw'];
        await changed(shown);
      } catch (ex) {
        if (!ctx.current()) return;
        if (isOff(ex)) { showOff(); return; }
        const m = sentence(ex.message);
        if (ex.status === 409) { nameField.setError(m.replace(/\.$/, '') + '. Names compare without regard to capitals.'); name.focus(); }
        else if (ex.status === 400 && /password/i.test(ex.message)) { fresh.first.setError(m); fresh.first.input.focus(); }
        else if (ex.status === 400 && /role|always an administrator/i.test(ex.message)) { roleField.setError(m); role.focus(); }
        else if (ex.status === 400) { nameField.setError(m); name.focus(); }
        else setKids(errBox, errorBanner(ex));
        // a password that was sent is not kept in the form
        if (!(ex.status === 409 || (ex.status === 400 && !/password/i.test(ex.message)))) fresh.clear();
      } finally {
        setBusy(add, false);
      }
    });
    return form;
  }

  try {
    await load();
  } catch (e) {
    if (isOff(e)) { if (ctx.current()) showOff(); return; }
    throw e;
  }
  if (!ctx.current()) return;
  setKids(body,
    el('p', { class: 'set-lead' }, 'The people who log in with a name and password kept on this server. A user may do what the access settings give to logged-in users; an administrator may also open this page.'),
    el('ul', { class: 'people-rules muted small', 'aria-label': 'Rules' },
      el('li', {}, 'The account named ', el('strong', {}, 'admin'), ' is the fallback administrator. It cannot be removed or made a user.'),
      el('li', {}, 'The last administrator cannot be removed or made a user.'),
      el('li', {}, 'Names compare without regard to capitals: Uma and uma are one account.'),
      el('li', {}, 'Changing a role or a password, and removing an account, logs that person out everywhere.')),
    count, listBox, addForm());
  renderList();
}
