// "Install app" on an iPhone or iPad (the menu, shell.js; core/install.js loads this module then).
// Apple offers no install dialog that a page can open, so this sheet says how to do it by hand:
// Share, then "Add to Home Screen", then Add. Safari hides its Share button in the "···" menu in
// some layouts; other browsers there (Chrome, Firefox, Edge) put it by the address or in their
// own menu, so the first step names where to look.
import { el } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { button, dialog } from '../core/ui.js';
import * as state from '../core/state.js';
import { iosBrowser } from '../core/install.js';

/** A word of a step that names a button, with the button's own glyph before it. */
const control = (name, words) => el('strong', { class: 'install-control' }, icon(name, { class: 'install-glyph' }), words);

/**
 * Open the sheet with the steps for this browser. The note about signing in again shows only to
 * someone logged in: the installed app keeps cookies of its own.
 * @returns {ReturnType<typeof dialog>}
 */
export function openInstallSheet() {
  const first = iosBrowser() === 'safari'
    ? ['Tap ', control('share-ios', 'Share'), ' in Safari’s bar. If you see no Share button, tap ··· first.']
    : ['Tap ', control('share-ios', 'Share'), ', beside the address or in the browser’s menu.'];
  let ctl;
  const ok = button({ label: 'Got it', variant: 'primary', onClick: () => ctl.close(true) });
  ctl = dialog({ title: 'Add Simmer to your Home Screen', class: 'install-dialog', body: [
    el('div', { class: 'install-intro' },
      el('img', { class: 'install-icon', src: '/assets/img/apple-touch-icon.png', alt: '', width: 56, height: 56 }),
      el('p', { class: 'install-lead' }, 'Simmer then opens from its own icon, in a window of its own, like an app.')),
    el('ol', { class: 'install-steps' },
      el('li', {}, ...first),
      el('li', {}, 'Scroll down and tap ', control('add-square', 'Add to Home Screen'), '.'),
      el('li', {}, 'Tap ', el('strong', {}, 'Add'), '.')),
    state.getSession().user ? el('p', { class: 'muted small' }, 'The installed app keeps its own sign-in, so you log in there once more.') : null,
  ], actions: [ok], initialFocus: ok });
  return ctl;
}
