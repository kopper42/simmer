// "Calendar feed…" in the meal plan's More menu (docs/MEAL_PLAN.md 14.7): the plan as an iCalendar
// file at a private address, for a calendar app to subscribe to. The page offers the item while
// GET /api/me says `meal_plan.feed_enabled`, to everyone who may see the plan.
//
// The dialog reads GET /api/meal-plan/feed ({ enabled, token }; the server makes the token on the
// first read) and puts the address together from the page's own address and the token. It shows:
// - "Add to calendar", a link to the same address with webcal:// in place of https:// (on an iPhone,
//   an iPad and a Mac it opens Calendar with "Subscribe"), and one line on Android and Google
//   Calendar, which take the address only on Google Calendar's web page ("From URL");
// - the address, with Copy (where the browser refuses the clipboard, the address is selected to
//   copy by hand);
// - a QR code of the webcal:// address, made in the browser as "Open on phone" makes its code;
// - that whoever has the address can read the plan, and that a restore from a backup gives a new
//   address;
// - Print: a page with the code, the address, the two lines on subscribing and the line on who can
//   read it (print.css shows only `.plan-feed-print` while the dialog is open).
// An administrator replaces the address in Settings, "Meal plan".
import { el, setKids } from '../core/dom.js';
import { api } from '../core/api.js';
import { button, dialog, errorBanner, field, input, loading, skeleton, toast } from '../core/ui.js';
import { qrSvg } from '../core/qr.js';

/** The feed's address on this server. */
export const feedUrl = (token) => new URL(`/api/meal-plan/feed/${encodeURIComponent(token)}.ics`, location.href).href;

/** The same address for a calendar app: webcal:// in place of https:// (or http://). */
export const webcalUrl = (url) => url.replace(/^https?:/, 'webcal:');

const APPLE = 'On an iPhone, an iPad or a Mac, “Add to calendar” or the code opens Calendar, which offers to subscribe.';
const ANDROID = 'Android has no app that takes this link. Add the address in Google Calendar on its web page, under “From URL”.';
const WHO = 'Whoever has this address can read the meal plan, without logging in.';
const RESTORE = 'After the server is restored from a backup the address changes, and every calendar must subscribe again.';

/** Copy the address; where the clipboard is refused, select it in its box. */
async function copy(url, box) {
  try {
    await navigator.clipboard.writeText(url);
    toast('The address is copied.');
  } catch {
    box.focus();
    box.select();
    toast('The browser did not let Simmer copy it. The address is selected: copy it yourself.', { kind: 'info' });
  }
}

/** What the dialog shows once the token is known. */
function body(token, ctl) {
  const url = feedUrl(token);
  const webcal = webcalUrl(url);
  const box = input({ value: url, readonly: true, class: 'plan-feed-url', spellcheck: 'false', 'aria-label': 'Address of the calendar feed' });
  box.addEventListener('focus', () => box.select());
  const code = () => qrSvg(webcal, { class: 'share-qr plan-feed-qr', label: 'QR code to subscribe to the meal plan in a calendar' });
  const print = button({ label: 'Print', icon: 'print', class: 'plan-feed-print-btn', onClick: () => window.print() });
  ctl.foot.hidden = false;
  setKids(ctl.foot, print);
  return [
    el('p', { class: 'plan-feed-lead' }, 'Show the meal plan in your calendar app. Each meal is an all-day event, and the calendar follows changes to the plan by itself. Changing an event in the calendar changes nothing here.'),
    el('p', { class: 'plan-feed-actions' }, button({ label: 'Add to calendar', icon: 'calendar', variant: 'primary', href: webcal, class: 'plan-feed-add' })),
    el('p', { class: 'muted small plan-feed-android' }, ANDROID),
    el('div', { class: 'plan-feed-copy-row' },
      field({ label: 'Address', control: box, class: 'plan-feed-field' }),
      button({ label: 'Copy', icon: 'copy', class: 'plan-feed-copy', onClick: () => copy(url, box) })),
    el('div', { class: 'share-label plan-feed-code' }, code()),
    el('p', { class: 'muted small plan-feed-scan' }, 'Or scan the code with a phone’s camera to subscribe there. The phone must trust this server’s certificate, as it does for the app.'),
    el('p', { class: 'plan-feed-who' }, `${WHO} An administrator can replace it in Settings, Meal plan; the old one then stops for every calendar.`),
    el('p', { class: 'muted small plan-feed-restore' }, RESTORE),
    // the printed page (print.css)
    el('div', { class: 'plan-feed-print', 'aria-hidden': 'true' },
      el('h2', { class: 'plan-feed-print-title' }, 'The meal plan in your calendar'),
      el('div', { class: 'plan-feed-print-code' }, code()),
      el('p', { class: 'plan-feed-print-url' }, url),
      el('p', {}, APPLE),
      el('p', {}, ANDROID),
      el('p', { class: 'plan-feed-print-who' }, WHO)),
  ];
}

/**
 * Open the dialog.
 * @returns {ReturnType<typeof dialog>}
 */
export function openFeedDialog() {
  const ctl = dialog({ title: 'Calendar feed', class: 'plan-feed-dialog', body: loading('Loading the address…', skeleton('text', { lines: 2 })) });
  api('/api/meal-plan/feed').then((r) => {
    if (!ctl.isOpen()) return;
    if (!r || !r.enabled || !r.token) {
      setKids(ctl.body, el('p', { class: 'plan-feed-off' }, 'The calendar feed is switched off. An administrator can switch it on in Settings, Meal plan.'));
      return;
    }
    setKids(ctl.body, body(r.token, ctl));
    ctl.body.querySelector('.plan-feed-add')?.focus();
  }, (e) => {
    if (ctl.isOpen()) setKids(ctl.body, errorBanner(e));
  });
  return ctl;
}
