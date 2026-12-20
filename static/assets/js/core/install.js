// Installing Simmer as an app (a home screen icon, a window of its own): what this browser allows
// and the one action behind "Install app" in the menu (shell.js) and the hint on the shopping list
// (views/shopping-list.js). Browsers differ:
//
// - Chrome, Edge and Samsung Internet (Android and desktop) send a `beforeinstallprompt` event when
//   the page can be installed. It is kept here, and `start()` shows the browser's own dialog with it.
// - iPhone and iPad have no such thing in any browser: the visitor has to use Share, "Add to Home
//   Screen". `start()` opens a sheet with those steps (views/install.js, loaded then).
// - Everywhere else (Firefox, Safari on a Mac) and when Simmer already runs installed, there is
//   nothing to offer: `mode()` is 'none' or 'installed' and the callers show nothing.
//
// Stores nothing. The module is imported by the shell when the page starts, so the event is not missed.
import { withModule } from './ui.js';

const loadSheet = () => import('../views/install.js');
const STANDALONE = window.matchMedia('(display-mode: standalone)');

let pending = null; // the kept `beforeinstallprompt` event; a browser lets it be used once
let done = false;   // installed during this visit (`appinstalled`, or the dialog was accepted)
const listeners = new Set();
const changed = () => listeners.forEach((fn) => { try { fn(); } catch (e) { console.warn(e); } });

window.addEventListener('beforeinstallprompt', (e) => {
  e.preventDefault(); // no banner of the browser's own; the visitor asks through the menu or the hint
  pending = e;
  changed();
});
window.addEventListener('appinstalled', () => { pending = null; done = true; changed(); });
STANDALONE.addEventListener?.('change', changed);

/** An iPhone or iPad, in any browser (an iPad calls itself a Mac, but a Mac has no touch screen). */
const ios = () => /iPad|iPhone|iPod/.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);

/**
 * What can be offered now:
 * - 'installed': this is the installed app, or it was installed during this visit;
 * - 'prompt': the browser's own install dialog can be shown;
 * - 'ios': an iPhone or iPad, where the visitor adds the icon by hand;
 * - 'none': this browser has no way that the page can start or describe.
 * @returns {'installed' | 'prompt' | 'ios' | 'none'}
 */
export function mode() {
  if (done || STANDALONE.matches || navigator.standalone === true) return 'installed';
  if (pending) return 'prompt';
  return ios() ? 'ios' : 'none';
}

/** Whether "Install app" has something to do: `mode()` is 'prompt' or 'ios'. */
export const available = () => mode() === 'prompt' || mode() === 'ios';

/**
 * Safari or another browser on an iPhone or iPad: the steps name where its Share button is
 * (Chrome, Firefox and Edge there call themselves CriOS, FxiOS and EdgiOS).
 * @returns {'safari' | 'other'}
 */
export const iosBrowser = () => (/CriOS|FxiOS|EdgiOS|OPiOS|DuckDuckGo/.test(navigator.userAgent) ? 'other' : 'safari');

/**
 * Call `fn` whenever `mode()` may have changed (the browser allowed or withdrew its dialog, the
 * app was installed).
 * @param {() => void} fn
 * @returns {() => void} stops the calls
 */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/**
 * What "Install app" does. With 'prompt' it shows the browser's dialog and waits for the answer;
 * the event cannot be used twice, so afterwards `mode()` is 'installed' (accepted) or 'none' until
 * the browser sends a new one. With 'ios' it opens the sheet with the steps and resolves once the
 * sheet is open. Otherwise it does nothing.
 * @returns {Promise<'accepted' | 'dismissed' | 'shown' | 'unavailable'>}
 */
export async function start() {
  const m = mode();
  if (m === 'prompt') {
    const e = pending;
    pending = null;
    let outcome = 'dismissed';
    try {
      await e.prompt();
      outcome = (await e.userChoice)?.outcome === 'accepted' ? 'accepted' : 'dismissed';
    } catch (err) {
      console.warn(err);
    }
    if (outcome === 'accepted') done = true;
    changed();
    return outcome;
  }
  if (m === 'ios') {
    const opened = await withModule(loadSheet, (mod) => mod.openInstallSheet());
    return opened ? 'shown' : 'unavailable';
  }
  return 'unavailable';
}
