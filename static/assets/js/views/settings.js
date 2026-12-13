// Settings (#/settings, #/settings/<section>): for administrators (the route needs `can.admin`,
// core/router.js).
//
// The page is a shell: a menu of the sections on the left and, next to it, one card with the
// section that is open. Each section is its own module, listed in settings/sections.js; only the
// open one is loaded and gets `mount(body, ctx)`. A section that does not exist yet is not
// listed, so the page never shows a placeholder.
//
// The address names the section: `#/settings/access`. `#/settings` means that none is chosen: a
// wide screen shows the first section next to the menu, a phone shows the menu alone, and a
// section there has a link back to it. Which of the two is a matter of the width, never of the
// address, so the page follows a window that is resized. An id that is not known, or not shown
// to this visitor, leads to the first section, and the old `#/settings?section=<id>` to
// `#/settings/<id>`; both replace the history entry.
//
// The router calls update() for a change of section (the page is not built again, and what the
// sections share, such as the one answer of GET /api/settings, lives on) and leave() before
// every change of address: a section that holds edits that are not saved is asked about first.

import { el, setKids, vh } from '../core/dom.js';
import * as state from '../core/state.js';
import { link, reload, navigate, match, setTitle } from '../core/router.js';
import { icon } from '../core/icons.js';
import { pageHead, errorBanner, button, loading, skeleton, confirmDialog } from '../core/ui.js';
import { SECTIONS, GROUPS } from './settings/sections.js';

// the same width as in css/settings.css: from here on the menu and the section stand side by side
const wide = window.matchMedia('(min-width: 820px)');

/**
 * One visit of the page, from show() until another page is shown.
 * @typedef {Object} Visit
 * @property {HTMLElement} page
 * @property {HTMLElement} menu
 * @property {HTMLElement} slot       holds the card of the open section
 * @property {Map<string, any>} shared what the sections of this visit share
 * @property {Map<string, string>} marks  section id -> the marker on its menu item
 * @property {string|null} chosen     the section the address names
 * @property {{ s: object, card: HTMLElement, unsaved: (() => boolean)|null }|null} open
 * @property {string} ids             the sections of the menu, to see when they change
 * @property {boolean} redirecting    the next leave() is this page correcting its own address
 * @property {Array<() => void>} off
 */
/** @type {Visit|null} */
let visit = null;

const available = () => SECTIONS.filter((s) => !s.when || s.when());
const alive = (v) => visit === v && v.page.isConnected;

/**
 * Show the settings page.
 * @param {{ main: HTMLElement, params: { section?: string }, query: { section?: string }, current: () => boolean }} ctx
 */
export async function show(ctx) {
  end();
  const head = pageHead({ title: 'Settings', back: { href: link.home(), label: 'All recipes' }, lead: 'For administrators: who can log in and what they may do, the AI features, backups, and how the server is set up.' });
  const menu = el('nav', { class: 'set-menu', 'aria-label': 'Settings sections' });
  const slot = el('div', { class: 'set-slot' });
  const page = el('div', { class: 'page settings-page' }, head, el('div', { class: 'set-layout' }, menu, slot));
  const v = visit = { page, menu, slot, shared: new Map(), marks: new Map(), chosen: null, open: null, ids: '', redirecting: false, off: [] };
  buildMenu(v);
  setKids(ctx.main, page);

  // the page is an administrator's: when that ends (logged out elsewhere, a role changed), the
  // route is shown again, which leads to the login or says that it is not available. The same
  // when the open section is no longer one of this visitor's.
  v.off.push(state.onSession(() => {
    if (!alive(v)) { end(v); return; }
    if (!state.can('admin')) { reload(); return; }
    const now = available();
    if (v.open && !now.includes(v.open.s)) { reload(); return; }
    if (now.map((s) => s.id).join() !== v.ids) { buildMenu(v); paint(v); }
  }));
  const resized = () => { if (alive(v)) paint(v); else end(v); };
  wide.addEventListener('change', resized);
  v.off.push(() => wide.removeEventListener('change', resized));

  // what a section has to say on its menu item before it is opened; the menu does not wait for it
  for (const s of available()) {
    if (!s.marker) continue;
    Promise.resolve().then(() => s.marker(sectionCtx(v, () => alive(v))))
      .then((text) => { if (alive(v)) mark(v, s.id, text); })
      .catch((e) => { if (!e || e.status == null) console.error(e); });
  }

  go(v, ctx, false);
}

/** Another section of the page, or the menu (the address changed, the page stays). */
export function update(ctx) {
  // the page is not there: the route was shown as "not available" or failed in between
  if (!visit || !alive(visit)) return show(ctx);
  go(visit, ctx, true);
}

/**
 * Ask before a section with edits that are not saved is left: for another section, another page
 * or Back. With `unload: true` (tab closing or reloading) it answers synchronously and the
 * browser asks. Declining keeps the section as it is; the router puts the address back.
 * @param {{ unload?: boolean }} [opts]
 * @returns {boolean|Promise<boolean>}
 */
export function leave({ unload } = {}) {
  const v = visit;
  if (!v || !alive(v)) return true;
  if (v.redirecting) { v.redirecting = false; return true; }
  if (!unsaved(v)) return true;
  if (unload) return false;
  // the same section under another address (#/settings for the first one on a wide screen)
  const o = v.open;
  const to = match(location.hash);
  if (to && to.route.name === 'settings' && shownFor(idFor(to)) === o.s.id) return true;
  return confirmDialog({
    title: 'Leave without saving?',
    message: `Your changes to "${o.s.title}" have not been saved and will be lost.`,
    confirmLabel: 'Leave', cancelLabel: 'Keep editing', danger: true,
  }).then((ok) => {
    // what was typed is given up: the section is not asked about again on the way out
    if (ok) o.unsaved = null;
    return ok;
  });
}

/** Stop following the session and the window, and forget the visit. */
function end(v = visit) {
  if (!v) return;
  for (const fn of v.off.splice(0)) fn();
  if (visit === v) visit = null;
}

// ---- which section ----------------------------------------------------------------------------

/** The section an address names: null for none, the first one for an id that is not available. */
function idFor({ params, query }) {
  const asked = params.section != null ? params.section : query.section != null ? query.section : null;
  if (asked == null) return null;
  const list = available();
  return (list.find((s) => s.id === asked) || list[0]).id;
}

/**
 * The section to show for the one the address names. With none chosen a wide screen shows the
 * first, and a phone shows the menu alone (null).
 */
function shownFor(chosen) {
  if (chosen != null) return chosen;
  return wide.matches ? available()[0].id : null;
}

/** Follow the address: correct it if needed, then show what it names. */
function go(v, ctx, focus) {
  v.redirecting = false;
  const id = idFor(ctx);
  const to = link.settings(id);
  if (location.hash !== to) {
    // the old `?section=` form, or a section that is not there: the address is replaced, so
    // Back does not lead here again. leave() was already asked for the way here.
    v.redirecting = true;
    navigate(to, { replace: true });
    return;
  }
  v.chosen = id;
  paint(v, focus);
}

/** Show the section that belongs to the address and the width, and mark it in the menu. */
function paint(v, focus = false) {
  let want = shownFor(v.chosen);
  // the window was resized over a section with edits and no section in the address: it stays
  // the open one (behind the menu on a phone), so that the edits are not lost without a question
  if (v.chosen == null && v.open && want !== v.open.s.id && unsaved(v)) want = v.open.s.id;
  if (want == null) closeSection(v);
  else if (!v.open || v.open.s.id !== want) openSection(v, SECTIONS.find((s) => s.id === want));
  v.page.toggleAttribute('data-chosen', v.chosen != null);
  const current = v.chosen != null || wide.matches ? want : null;
  for (const a of v.menu.querySelectorAll('.set-item')) {
    if (a.dataset.section === current) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  }
  const named = v.chosen != null ? SECTIONS.find((s) => s.id === v.chosen) : null;
  setTitle(named ? `${named.title} · Settings` : 'Settings');
  if (!focus) return;
  // as the router does for a page: to the top, and the focus to the heading of what is shown
  // now (the section, or the page when a phone shows the menu)
  window.scrollTo(0, 0);
  const h = current != null && v.open ? v.open.card.querySelector('h2') : v.page.querySelector('h1');
  if (h) h.focus({ preventScroll: true });
}

// ---- the menu -----------------------------------------------------------------------------------

function buildMenu(v) {
  const list = available();
  v.ids = list.map((s) => s.id).join();
  // a group with nothing in it for this visitor is not shown
  setKids(v.menu, GROUPS.map((g) => {
    const items = list.filter((s) => s.group === g.id);
    if (!items.length) return null;
    const title = el('p', { class: 'set-group-title', id: `set-group-${g.id}` }, g.title);
    return el('div', { class: 'set-group' }, title,
      el('ul', { 'aria-labelledby': title.id }, items.map((s) => el('li', {},
        el('a', { class: 'set-item', href: link.settings(s.id), dataset: { section: s.id } },
          el('span', { class: 'set-item-label' }, s.label || s.title),
          el('span', { class: 'set-mark' }, markKids(v.marks.get(s.id))))))));
  }));
}

const markKids = (text) => (text ? [el('span', { class: 'set-mark-dot', 'aria-hidden': 'true', title: text }), vh(` (${text})`)] : []);

/** Put a marker on a section's menu item, or take it away (no text). */
function mark(v, id, text) {
  if (text) v.marks.set(id, String(text)); else v.marks.delete(id);
  const slot = v.menu.querySelector(`.set-item[data-section="${CSS.escape(id)}"] .set-mark`);
  if (slot) setKids(slot, markKids(v.marks.get(id)));
}

// ---- the open section ---------------------------------------------------------------------------

const unsaved = (v) => {
  const o = v.open;
  if (!o || !o.unsaved) return false;
  try { return o.unsaved() === true; } catch (e) { console.error(e); return false; }
};

/** What a section gets (settings/sections.js). */
function sectionCtx(v, current, o) {
  return {
    current,
    shared: v.shared,
    unsaved: (fn) => { if (o) o.unsaved = typeof fn === 'function' ? fn : null; },
    mark: (id, text) => { if (alive(v)) mark(v, id, text); },
  };
}

function closeSection(v) {
  v.open = null;
  setKids(v.slot);
}

function openSection(v, s) {
  const body = el('div', { class: 'set-body' });
  const card = el('section', { class: ['card', 'card-lg', 'set-section', 'set-' + s.id], 'aria-labelledby': `set-${s.id}-title`, dataset: { section: s.id } },
    // on a phone, where the menu is a page of its own
    el('a', { class: 'back-link set-back', href: link.settings() }, icon('back'), 'Settings'),
    el('h2', { id: `set-${s.id}-title`, tabindex: '-1' }, s.title), body);
  const o = v.open = { s, card, unsaved: null };
  setKids(v.slot, card);
  const current = () => alive(v) && v.open === o;

  const mountOne = async () => {
    o.unsaved = null;
    setKids(body, loading(`Loading ${s.title}…`, skeleton('text', { lines: 3 })));
    try {
      const mod = await s.load();
      if (!current()) return;
      await mod.mount(body, sectionCtx(v, current, o));
    } catch (e) {
      // an answer of the server is shown in the section; anything else is a fault of the page
      if (!e || e.status == null) console.error(e);
      if (!current()) return;
      const err = e && e.status != null ? e : Object.assign(new Error('This section could not be loaded.'), { status: -1 });
      setKids(body, errorBanner(err, ' ', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: mountOne })));
    }
  };
  mountOne();
}
