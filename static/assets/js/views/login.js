// Log in (#/login?next=#/somewhere): a centred card with the wordmark, user name, password and
// "Log in". Errors show inline; on success the app goes to `next` (only same-app "#/" links).

import { el, setKids } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, describeError } from '../core/api.js';
import * as state from '../core/state.js';
import { navigate } from '../core/router.js';
import { button, field, input, banner, setBusy, markInvalid } from '../core/ui.js';

const safeNext = (n) => (n && n.startsWith('#/') && !n.startsWith('#/login') ? n : '#/');

/**
 * Show the login card.
 * @param {{ main: HTMLElement, query: { next?: string }, current: () => boolean }} ctx
 */
export async function show(ctx) {
  const next = safeNext(ctx.query.next);
  if (state.loggedIn()) { navigate(next, { replace: true }); return; }
  // a private server: nothing can be read without a login, so the page offers nothing else
  const walled = state.walled();

  const uid = input({ name: 'uid', autocomplete: 'username', required: true, autocapitalize: 'none', spellcheck: 'false' });
  const password = input({ name: 'password', type: 'password', autocomplete: 'current-password', required: true });
  const errBox = el('div', { class: 'login-error' });
  const submit = button({ label: 'Log in', variant: 'primary', type: 'submit', size: 'lg', block: true });
  const form = el('form', { class: 'login-form stack', novalidate: true },
    field({ label: 'User name', control: uid }),
    field({ label: 'Password', control: password }),
    errBox,
    submit);

  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    setKids(errBox);
    if (!uid.value.trim() || !password.value) {
      const b = banner({ kind: 'error', message: !uid.value.trim() ? 'Enter your user name.' : 'Enter your password.' });
      setKids(errBox, b);
      const missing = !uid.value.trim() ? uid : password;
      markInvalid(missing, b);
      missing.focus();
      return;
    }
    setBusy(submit, true, 'Logging in…');
    try {
      const data = await api('/api/login', { method: 'POST', body: { uid: uid.value, password: password.value } });
      state.setSession({ uid: data.uid, csrf: data.csrf, admin: !!data.admin, local: data.local === true });
      if (!ctx.current()) return;
      navigate(next);
    } catch (ex) {
      if (!ctx.current()) return;
      const msg = ex.status === 429 ? 'Too many login attempts. Wait a few minutes and try again. (' + ex.message + ')'
        : ex.status === 401 ? 'Login failed: ' + ex.message
        : ex.status === 403 ? 'Login refused: ' + ex.message
        : describeError(ex);
      setKids(errBox, banner({ kind: 'error', message: msg }));
      password.value = '';
      password.focus();
    } finally {
      setBusy(submit, false);
    }
  });

  setKids(ctx.main, el('div', { class: 'login-page' },
    el('div', { class: 'card card-lg login-card' },
      // behind the wall the top bar already carries the wordmark
      walled ? null : el('a', { class: 'wordmark login-wordmark', href: '#/', 'aria-label': 'Simmer, all recipes' }, icon('steam', { class: 'mark' }), el('span', {}, 'Simmer')),
      el('h1', { tabindex: '-1' }, 'Log in'),
      el('p', { class: 'muted login-intro' }, 'Use your home network account, the same user name as on the other services.'),
      state.loginPossible() ? null : banner({ kind: 'warn', role: null, message: 'Logging in is not set up on this server.' }),
      form),
    walled
      ? el('p', { class: 'login-foot login-wall-note muted small' }, 'This server is private: log in to see the recipes.')
      : el('p', { class: 'login-foot muted small' }, 'You can read and search recipes without logging in. ',
        el('a', { href: '#/' }, 'Browse recipes'))));
  uid.focus();
}
