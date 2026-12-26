// Add a recipe (#/new) and the three draft ways (#/new/url, #/new/text, #/new/picture).
// The chooser shows four equal cards; "Type it in" goes to the editor (#/new/type). The other
// three ask POST /api/recipes/draft (docs/DRAFTS.md) for a draft and hand it to the editor
// with state.setPendingDraft({ draft, method, model, warnings, sourceLabel }); nothing is saved
// here. Which ways the server offers comes from GET /api/me `drafts` (state.getSession().drafts).
// The picture helpers are shared through core/pictures.js.
// Several recipes (docs/DRAFTS.md): every request sends `choices: true`; a
// `kind: "choose"` answer shows the chooser in the panel (views/draft-queue.js). One ticked recipe
// is drafted here like any draft (`pick`); two or more start the draft queue, whose list replaces
// the form of its way until it ends. "Draft as one recipe" asks again with `combine: true`.
// The text and picture ways have an optional "Link to the original"
// (originalLink), sent as the request's `url`; the server makes it the draft's `source`.

import { el, setKids, uid } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { ensureDrafts, describeError } from '../core/api.js';
import * as state from '../core/state.js';
import { link, navigate, reload, setTitle } from '../core/router.js';
import { pageHead, button, input, textarea, field, banner, errorBanner, announce, confirmDialog, disclosure } from '../core/ui.js';
import {
  isVideoLink, sendDraft, readAnswer, sourceNoun, sourceLabelOf, chooserView, startQueue, queueView,
  resume, endEditing, confirmLeave, readyUnsaved, discard,
} from './draft-queue.js';
import { fmtBytes, fmtClock } from '../core/format.js';
import { whenEta } from '../core/eta.js';
import { decodePicture, canvasToBlob, blobToBase64 } from '../core/pictures.js';

// ---- constants -------------------------------------------------------------------------------
const DRAFT_TYPES = ['image/jpeg', 'image/png', 'image/webp'];
const NARROW = '(max-width: 599px)';   // the phone layout of add.css
const DRAFT_MAX_SIDE = 2000;      // longest side after downscaling, in pixels
const DRAFT_JPEG_QUALITY = 0.85;
const DRAFT_KEEP_BYTES = 3 * 1024 * 1024; // a supported picture at most this size and DRAFT_MAX_SIDE is sent as it is
const THUMB_SIDE = 240;           // longest side of a thumbnail canvas, in pixels
const NEAR_LIMIT = 0.9;           // the character count is highlighted from this share of the limit

/** The four ways. `id` is the drafts key (and panel id), `way` the route segment. */
const WAYS = [
  { id: 'type', way: 'type', label: 'Type it in', icon: 'keyboard', line: 'Write it yourself, with a live preview.' },
  { id: 'url', way: 'url', label: 'From a web address', icon: 'globe', line: 'Paste the link to a recipe page.' },
  { id: 'text', way: 'text', label: 'From text', icon: 'text', line: 'Paste a recipe from a message or a document.' },
  { id: 'image', way: 'picture', label: 'From a picture', icon: 'camera', line: 'A photo of a cookbook page or a recipe card.' },
];
/** Why this visitor is not offered the drafts that need the AI (state.aiWhyNot), or null when they are. */
const aiWhyNot = () => state.aiWhyNot('drafts');
/** How a sentence about "the AI features" goes on, for each answer of aiWhyNot(). */
const AI_WHY_NOT = {
  server: 'which are switched off or not set up on this server',
  login: 'which need a login on this server',
  denied: 'which you may not use on this server',
};
/** Why a way is not available: the sentence on its card and on its page. */
function wayOffReason(id, why) {
  if (id === 'url') return 'Reading recipes from web addresses is turned off on this server.';
  if (id === 'text') return why ? `Pasted text is sorted into a recipe by the AI features, ${AI_WHY_NOT[why]}.` : 'No AI model is configured on this server, so pasted text cannot be sorted into a recipe.';
  // the AI is there for this visitor, but no model that reads pictures
  return why ? `Pictures are read by the AI features, ${AI_WHY_NOT[why]}.` : 'No picture-reading AI model is configured on this server.';
}
/** "Log in", coming back to this page afterwards. */
const logInButton = () => button({ label: 'Log in', icon: 'login', href: link.login(location.hash || link.add()) });
const byWay = (w) => WAYS.find((x) => x.way === w);

// ---- what the user entered, kept until a draft is made from it (errors, Cancel and Back keep it;
// a draft handed to the editor clears it, so the next recipe starts empty) --------------------
const memory = { url: '', text: '', pics: [], textLink: '', picLink: '' };
/** The draft request in flight: `{ controller }` or null. Only one at a time. */
let inflight = null;
/** Cleanup for the panel shown (document paste listener, timers). */
let teardown = null;
/** Set by draftFromText(): the text way sorts its text as soon as it is shown, once. */
let autostart = false;

/**
 * Open "From text" with `text` filled in and sort it into a recipe at once, as if it had been
 * pasted and the button pressed (Home's Ask, "Save as a recipe"). The draft opens in the editor;
 * nothing is saved. Text that is too long, or a way that is not offered, is said on the page.
 * @param {string} text
 */
export function draftFromText(text) {
  memory.text = String(text);
  memory.textLink = '';
  autostart = true;
  if (location.hash === link.add('text')) reload(); else navigate(link.add('text'));
}

// ---- pictures --------------------------------------------------------------------------------

// decodePicture, canvasToBlob and blobToBase64 live in core/pictures.js (shared with the editor's
// recipe pictures).

/**
 * Check, decode and (when large) downscale one picture.
 * @param {File} file
 * @param {number} maxBytes the server's per-picture limit
 * @returns {Promise<{ name: string, media_type: string, data: string, width: number, height: number, bytes: number, thumb: HTMLCanvasElement }>}
 *   `data` is base64 without a data: prefix. Rejects with a plain-language Error.
 */
async function preparePicture(file, maxBytes) {
  const name = file.name || 'The pasted picture';
  const type = String(file.type || '').toLowerCase();
  if (!DRAFT_TYPES.includes(type)) {
    throw new Error(`${name} cannot be used: only JPEG, PNG and WebP pictures can be read${type ? ` (this file is ${type})` : ''}. A photo or a screenshot works.`);
  }
  let pic;
  try { pic = await decodePicture(file); } catch { throw new Error(`${name} could not be opened as a picture.`); }
  const w = pic.width, h = pic.height, long = Math.max(w, h);
  let blob = file, mediaType = type, outW = w, outH = h;
  if (long > DRAFT_MAX_SIDE || file.size > Math.min(DRAFT_KEEP_BYTES, maxBytes)) {
    let side = Math.min(DRAFT_MAX_SIDE, long), q = DRAFT_JPEG_QUALITY;
    for (let i = 0; i < 4; i++) {
      const k = side / long;
      outW = Math.max(1, Math.round(w * k)); outH = Math.max(1, Math.round(h * k));
      const c = document.createElement('canvas');
      c.width = outW; c.height = outH;
      const g = c.getContext('2d');
      g.fillStyle = '#fff'; g.fillRect(0, 0, outW, outH); // transparent PNG areas become white, not black
      g.drawImage(pic, 0, 0, outW, outH);
      blob = await canvasToBlob(c, 'image/jpeg', q);
      mediaType = 'image/jpeg';
      if (blob && blob.size <= maxBytes) break;
      side = Math.round(side * 0.75); q = Math.max(0.6, q - 0.1);
    }
  }
  if (!blob || blob.size > maxBytes) throw new Error(`${name} is too large to send, even after making it smaller (the limit is ${fmtBytes(maxBytes)}).`);
  const thumb = document.createElement('canvas');
  const tk = Math.min(1, THUMB_SIDE / Math.max(w, h));
  thumb.width = Math.max(1, Math.round(w * tk)); thumb.height = Math.max(1, Math.round(h * tk));
  thumb.getContext('2d').drawImage(pic, 0, 0, thumb.width, thumb.height);
  thumb.setAttribute('aria-hidden', 'true');
  if (pic.close) pic.close();
  return { name, media_type: mediaType, data: await blobToBase64(blob), width: outW, height: outH, bytes: blob.size, thumb };
}

// ---- the view --------------------------------------------------------------------------------

/**
 * Show the add-recipe chooser (`#/new`) or one draft way (`#/new/url|text|picture`).
 * @param {{ main: HTMLElement, params: { way?: 'url'|'text'|'picture' }, query: object, current: () => boolean }} ctx
 */
export async function show(ctx) {
  const drafts = await ensureDrafts();
  if (!ctx.current()) return;
  if (teardown) { teardown(); teardown = null; }
  // The ways that need the AI (pasted text, pictures, a video) are offered only where the drafts
  // feature is on and the visitor may use the AI (GET /api/me `ai.drafts`, `can.ai`); a web
  // page that carries recipe data needs no AI. `hidden`: not shown among the choices at all.
  const ai = state.aiOn('drafts');
  // `why`: the reason the AI ways are not offered (aiWhyNot()), for the pages to say
  const avail = { type: true, url: drafts.url !== false, text: ai && drafts.text !== false, image: ai && drafts.image !== false, video: ai && drafts.video === true,
    hidden: { text: !ai, image: !ai }, why: aiWhyNot() };
  // the add screens are not the editor's queue walk; a queue restored after a reload goes on drafting
  endEditing();
  resume();
  const limits = {
    maxImages: Math.max(1, Number(drafts.max_images) || state.DRAFT_DEFAULTS.max_images),
    maxImageBytes: Number(drafts.max_image_bytes) || state.DRAFT_DEFAULTS.max_image_bytes,
    maxTextChars: Number(drafts.max_text_chars) || state.DRAFT_DEFAULTS.max_text_chars,
  };
  const w = ctx.params.way && byWay(ctx.params.way);
  // only the showing that draftFromText() asked for starts by itself
  const auto = autostart && w?.id === 'text';
  autostart = false;
  if (!w) { setKids(ctx.main, chooser(avail, state.getDraftQueue())); return; }
  setTitle(w.label);
  setKids(ctx.main, wayPage(w, avail, limits, auto));
}

/**
 * Leaving the page cancels a draft request still running (its answer would have nowhere to go)
 * and stops listening for pasted pictures; what was entered stays in memory. Leaving the add and
 * editor screens while a draft queue holds drafted, unsaved recipes asks first.
 * @param {{ unload?: boolean }} [opts]
 * @returns {boolean|Promise<boolean>}
 */
export function leave({ unload } = {}) {
  const ok = confirmLeave({ unload });
  const done = (yes) => {
    if (yes && !unload) {
      if (inflight) inflight.controller.abort();
      if (teardown) { teardown(); teardown = null; }
    }
    return yes;
  };
  return ok instanceof Promise ? ok.then(done) : done(ok);
}

/** The four choice cards. An unavailable way stays a link: its page says why. */
function chooser(avail, queue) {
  const cards = WAYS.filter((w) => !(avail.hidden && avail.hidden[w.id])).map((w) => {
    const line = w.id === 'url' && avail.video ? 'Paste the link to a recipe page or a video.' : w.line;
    const off = !avail[w.id];
    const nameId = uid('way-name'), lineId = uid('way-line'), offId = 'way-off-' + w.id, tagId = uid('way-tag');
    return el('li', {},
      el('a', {
        class: ['card', 'card-link', 'choice-card', 'add-choice', off && 'is-off'], href: link.add(w.way),
        'aria-labelledby': off ? `${nameId} ${tagId}` : nameId,
        'aria-describedby': off ? `${lineId} ${offId}` : lineId,
        dataset: { way: w.way },
      },
      el('span', { class: 'choice-icon' }, icon(w.icon, { size: 'lg' })),
      el('span', { class: 'add-choice-text' },
        el('span', { class: 'add-choice-head' },
          el('span', { class: 'choice-name', id: nameId }, w.label),
          off ? el('span', { class: 'tag add-choice-tag', id: tagId }, 'Not available') : null),
        el('span', { class: 'add-choice-line', id: lineId }, line),
        off ? el('span', { class: 'add-choice-reason', id: offId }, wayOffReason(w.id, avail.why)) : null),
      el('span', { class: 'add-choice-go' }, icon('chevron-right'))));
  });
  return el('div', { class: 'page add-page' },
    pageHead({ title: 'Add a recipe', back: { href: link.home(), label: 'All recipes' }, lead: 'How would you like to start? You can check and change everything before it is saved.' }),
    queue ? el('div', { class: 'page-banners add-queue-note' }, banner({
      kind: 'info', role: null, title: `You are adding ${queue.items.length} recipes from ${queue.sourceLabel}.`,
      message: readyUnsaved(queue) ? `${readyUnsaved(queue)} ${readyUnsaved(queue) === 1 ? 'is' : 'are'} drafted and waiting to be checked.` : null,
      actions: [button({ label: 'Back to the list', icon: 'list', href: link.add(queue.way) })],
    })) : null,
    el('ul', { class: 'add-choices', 'aria-label': 'Ways to add a recipe' }, cards),
    // many recipes at once: files or a backup (views/import.js), for everyone who may add
    el('p', { class: 'add-import muted' }, 'Have recipe files or a backup? ', el('a', { href: link.import() }, 'Import them'), '.'));
}

/** One draft way: heading, a focused panel, status and errors. */
function wayPage(w, avail, limits, auto = false) {
  const ui = {
    status: el('div', { class: 'draft-status-slot', 'aria-live': 'polite' }),
    err: el('div', { class: 'draft-err-slot' }),
    choose: el('div', { class: 'draft-choose-slot' }),
  };
  const build = { url: urlPanel, text: textPanel, image: picturePanel }[w.id];
  const leads = {
    url: avail.video ? 'Paste the address of a recipe page or a video link. The form is filled in from it, for you to check before saving.'
      : avail.why ? 'Paste the address of a recipe page. The form is filled in from the recipe data the page carries, for you to check before saving.'
      : 'Paste the address of a recipe page. The form is filled in from it, for you to check before saving.',
    text: 'Paste a recipe from an e-mail, a message or a document. An AI model sorts it into a recipe.',
    image: 'A cookbook page, a handwritten recipe or a recipe card. An AI model reads it.',
  };
  const off = !avail[w.id];
  const panel = el('section', { class: ['card', 'card-lg', 'way-panel', off && 'is-off'], id: 'way-panel-' + w.id, 'aria-label': w.label });
  // an AI way that a login would open says so and leads there; else the reason, and another way
  const viaLogin = w.id !== 'url' && avail.why === 'login';
  const offNote = off ? banner({
    kind: 'warn', role: null, id: 'way-off-' + w.id, title: viaLogin ? 'Log in to use this' : avail.why === 'denied' && w.id !== 'url' ? 'Not available to you' : 'Not available on this server',
    message: wayOffReason(w.id, avail.why),
    actions: [viaLogin ? logInButton() : null, button({ label: 'Type it in', icon: 'keyboard', href: link.add('type') }), button({ label: 'Other ways', variant: 'quiet', href: link.add() })].filter(Boolean),
  }) : null;
  const ctx = { w, avail, limits, ui, panel, auto };
  // a draft queue started from this way: its list takes the place of the form until it ends
  const q = state.getDraftQueue();
  if (q && q.way === w.way) {
    const view = queueView({ onEnd: () => reload() });
    setKids(panel, view);
  } else {
    setKids(panel, offNote, build(ctx));
  }
  return el('div', { class: 'page add-page add-way' },
    pageHead({ title: w.label, back: { href: link.add(), label: 'Add a recipe' }, lead: leads[w.id] }),
    panel);
}

/** The row under each form: the one primary button and the reassurance that nothing is saved. */
function actions(btn, note, ui) {
  return el('div', { class: 'way-actions' },
    el('div', { class: 'way-actions-row' }, btn),
    ui.choose, ui.status, ui.err,
    el('p', { class: 'way-reassure' }, icon('info', { size: 'sm' }), el('span', {}, note)));
}

const NOT_SAVED = 'Nothing is saved yet: the recipe opens in the editor for you to check first.';

/** A plain error banner for something the page checked itself (no request was sent). */
const localError = (ui, message, ...actionsList) => setKids(ui.err, banner({ kind: 'error', message, actions: actionsList.length ? actionsList : undefined }));

/**
 * The primary "read" button: disabled while a draft request runs or `blocked()` says so; a second
 * press while waiting does nothing.
 */
function readButton(label, blocked, onPress) {
  const b = button({ label, variant: 'primary', size: 'lg', class: 'way-go' });
  b.refresh = () => { b.disabled = !!inflight || !!blocked(); };
  b.addEventListener('click', (e) => { e.preventDefault(); if (inflight || blocked()) return; onPress(); });
  b.refresh();
  return b;
}

/** A link to another way (or the editor) used as the next step after an error. */
const goLink = (label, way, ic) => button({ label, icon: ic, href: link.add(way) });

/**
 * The next step after a failed draft: a sentence and links to another way.
 * @returns {{ text: string|null, links: HTMLElement[] }}
 */
function nextStep(kind, e, avail) {
  const code = e.code, st = e.status;
  const typeIt = () => goLink('Type it in', 'type', 'keyboard');
  if (code === 'fetch_failed' || code === 'url_not_allowed' || (kind === 'url' && code === 'no_recipe_found')) {
    return avail.text
      ? { text: 'Copy the recipe from the page and paste it as text instead.', links: [goLink('Paste the recipe text instead', 'text', 'text')] }
      : { text: 'Type the recipe in instead.', links: [typeIt()] };
  }
  if (code === 'no_recipe_found') {
    return { text: kind === 'text' ? 'Check that the text holds the ingredients and the steps, or type the recipe in.'
      : 'Try a sharper, well lit picture of the whole recipe, or type the recipe in.', links: [typeIt()] };
  }
  // the AI is switched off or not set up: waiting would not change that
  if ((code === 'unavailable' || code === 'feature_off') && avail.why === 'server') return { text: 'Type the recipe in instead.', links: [typeIt()] };
  if (code === 'ai_unavailable' || code === 'unavailable' || st === 503) return { text: 'Try again later, or type the recipe in.', links: [typeIt()] };
  if (st === 413) {
    return { text: kind === 'image' ? 'Remove a picture or use a smaller one, then try again.'
      : kind === 'text' ? 'Shorten the text to just the recipe, then try again.' : 'Paste the recipe text instead.', links: [] };
  }
  if (st === 429) return { text: 'The AI model is busy. Wait a minute, then press the button again.', links: [] };
  if (st === 0) return { text: 'Check the connection and try again.', links: [] };
  return { text: null, links: [] };
}

/**
 * True when a draft error is about the request's `url` (the link to the original of a text or
 * picture draft): `url_not_allowed`, or a 400 whose message names `url` (src/service/draft.rs).
 */
function linkRefused(e) {
  if (!e || e.status === 401) return false;
  const m = String(e.message || '');
  return e.code === 'url_not_allowed' || (e.status === 400 && /`url`|link to the original/i.test(m));
}

/** The error banner for a failed draft: the server's message, the next step, links to go on. */
function draftError(kind, e, avail) {
  const x = (e.data && e.data.error) || {};
  // the draft needs the AI, and this visitor may use it only after a login: say that, not
  // "your session has expired" (nobody was logged in)
  if (e.status === 401 && x.group === 'ai' && !state.loggedIn() && state.loginPossible()) {
    return banner({ kind: 'error', message: `${kind === 'url' ? 'This address can only be read with' : 'This needs'} the AI features, which need a login on this server.`,
      actions: [logInButton(), goLink('Type it in', 'type', 'keyboard')] });
  }
  if (e.status === 401) return errorBanner(e);
  const next = nextStep(kind, e, avail);
  // a web address that only the AI could read, on a server where it is switched off or not set
  // up: the reason in plain words (the server's own names a setting)
  const noAi = kind === 'url' && avail.why === 'server' && (e.code === 'unavailable' || e.code === 'feature_off');
  const what = noAi ? `This address can only be read with the AI features, ${AI_WHY_NOT.server}.` : describeError(e);
  return banner({ kind: 'error', message: next.text ? [what, ' ', next.text] : what, actions: next.links });
}

/**
 * Send one draft request and hand the result to the editor, or show the chooser for a `choose`
 * answer. `base` is the request as the form makes it; what is sent is `opts.payload` (a pick or
 * "as one recipe" from the chooser) or `base` with `choices: true`. `buttons` are refreshed when the
 * request starts and ends. Errors keep everything the user entered; a draft clears what it was made
 * from. A pick that meets a busy server (429) is asked again (draft-queue.js sendDraft).
 */
async function requestDraft(kind, base, ctx, { count = 1, buttons = [], onIdle, payload, pickTitle } = {}) {
  if (inflight) return;
  const { ui, avail } = ctx;
  const body = payload || { ...base, choices: true };
  const controller = new AbortController();
  inflight = { controller };
  const refresh = () => { buttons.forEach((b) => b.refresh()); if (onIdle) onIdle(); };
  refresh();
  setKids(ui.err);
  if (!payload) setKids(ui.choose);   // a new request from the form replaces an earlier list
  const t0 = Date.now();
  const video = kind === 'url' && isVideoLink(base.url);
  const doing = pickTitle ? `Drafting “${pickTitle}”.`
    : body.combine ? 'Putting everything together as one recipe.'
      : video ? 'Reading the video: its description, captions and comments. Reading a video takes longer than a page, often a few minutes.'
        : kind === 'url' ? 'Fetching the page and looking for the recipe.'
          : kind === 'text' ? 'An AI model is sorting the text into a recipe.'
            : `An AI model is reading the ${count > 1 ? 'pictures' : 'picture'}.`;
  const clock = el('span', { class: 'draft-clock num', 'aria-hidden': 'true' }, '0:00');
  const cancel = button({ label: 'Cancel', icon: 'close', onClick: () => controller.abort() });
  const doingLine = el('p', { class: 'draft-doing' }, doing + (video && !pickTitle && !body.combine ? '' : ' This can take a minute or two.'));
  setKids(ui.status, el('div', { class: 'draft-status' },
    el('div', { class: 'draft-progress', role: 'progressbar', 'aria-label': 'Working on it' }, el('span')),
    el('div', { class: 'draft-status-row' },
      doingLine,
      el('span', { class: 'draft-elapsed' }, el('span', { class: 'muted small', 'aria-hidden': 'true' }, 'Elapsed '), clock),
      cancel)));
  const tick = setInterval(() => { clock.textContent = fmtClock((Date.now() - t0) / 1000); }, 1000);
  // the pressed button is disabled while waiting, which would drop the keyboard focus on the
  // page: hand it to Cancel, and back to the button afterwards
  const hadFocus = () => { const a = document.activeElement; return !a || a === document.body || buttons.includes(a); };
  if (hadFocus()) cancel.focus();
  let res = null, error = null, retrying = false;
  try {
    // the estimate is asked for in the same moment, without waiting for it (sent first so that
    // "busy" means another request). The status slot is a polite live region: the sentence with
    // the estimate is read out once; the video sentence stays and gets the estimate added
    whenEta(kind === 'image' ? 'draft_picture' : 'draft_text', doingLine, (s) => {
      if (!retrying && inflight?.controller === controller) doingLine.textContent = `${doing} ${s}`;
    });
    res = await sendDraft(body, { signal: controller.signal, retryBusy: !!body.pick,
      onBusy: (n, secs) => { retrying = true; doingLine.textContent = `The AI model is busy; asking again in ${secs} ${secs === 1 ? 'second' : 'seconds'} (try ${n} of 5).`; } });
  } catch (e) { error = e; }
  clearInterval(tick);
  inflight = null;
  if (!ui.status.isConnected) return;   // the user left; leave() aborted the request
  refresh();
  const focusBack = ui.status.contains(document.activeElement) || document.activeElement === document.body;
  setKids(ui.status);
  if (focusBack) buttons.find((b) => !b.disabled)?.focus({ preventScroll: true });
  if (error) {
    if (error.aborted) {
      const kept = kind === 'url' ? 'web address is' : kind === 'text' ? 'text is' : count > 1 ? 'pictures are' : 'picture is';
      setKids(ui.status, el('p', { class: 'draft-cancelled' }, `Cancelled. Your ${kept} still here.`));
      return;
    }
    // the server refused the link to the original (not the text or the pictures): say so, and
    // put the focus on the link field
    if (kind !== 'url' && base.url && linkRefused(error) && ctx.origin) {
      const why = String(error.message || '').replace(/^`url` \(the link to the original\):\s*/, '');
      setKids(ui.err, banner({ kind: 'error', message: `The link to the original was not accepted${why ? `: ${why}` : '.'} Correct it or leave it empty, then try again. Your ${kind === 'text' ? 'text is' : count > 1 ? 'pictures are' : 'picture is'} still here.` }));
      ctx.origin.focusBox();
      return;
    }
    setKids(ui.err, draftError(kind, error, avail));
    return;
  }
  let answer;
  try { answer = readAnswer(res); } catch (e) {
    setKids(ui.err, errorBanner(e));
    return;
  }
  const noun = sourceNoun(kind, base);
  if (answer.kind === 'choose') {
    if (body.pick || body.combine) { setKids(ui.err, errorBanner(new Error('The server listed the recipes again instead of drafting one.'))); return; }
    showChooser(kind, base, answer, ctx, { count, noun });
    return;
  }
  state.setPendingDraft({ draft: answer.draft, method: answer.method, model: answer.model, warnings: answer.warnings, sourceLabel: sourceLabelOf(noun) });
  usedUp(kind);
  navigate(link.add('type'));
}

/** The input a draft was made from is used up: adding the next recipe starts with an empty field. */
function usedUp(kind) {
  if (kind === 'url') memory.url = '';
  else if (kind === 'text') { memory.text = ''; memory.textLink = ''; } else { memory.pics.length = 0; memory.picLink = ''; }
}

/**
 * The optional "Link to the original" of the text and picture ways (DraftRequest `url`).
 * `read()` gives the checked address ('' when empty; https:// is added when no scheme is typed),
 * or null after showing why it is not a web address.
 * On a narrow screen an empty field starts folded behind "Add a link to the original", so that
 * the read button stays on a phone's screen; a field that holds a link starts open.
 * @param {'textLink'|'picLink'} key the memory slot
 * @param {boolean} disabled
 * @param {object} ui
 */
function originalLink(key, disabled, ui) {
  const box = input({ type: 'url', name: 'draft-link', id: 'draft-link', inputmode: 'url', autocomplete: 'off', spellcheck: 'false',
    placeholder: 'https://…', maxlength: '2000', disabled });
  box.value = memory[key];
  box.addEventListener('input', () => { memory[key] = box.value; });
  const f = field({ label: 'Link to the original', optional: true, control: box, class: 'draft-link-field',
    hint: 'The web page or video the recipe comes from, if there is one. It is saved as the recipe’s source.' });
  f.read = () => {
    let v = box.value.trim();
    if (!v) return '';
    if (!/^[a-z][a-z0-9+.-]*:/i.test(v)) v = 'https://' + v;
    let ok = false;
    // a host name with a dot (Chromium accepts "https://not a link" as a URL with an escaped host);
    // which hosts are allowed (no private networks) is the server's rule, and its refusal is shown
    try { const u = new URL(v); ok = (u.protocol === 'http:' || u.protocol === 'https:') && /^[^\s%]+\.[^\s%]+$/.test(u.hostname) && !/\s/.test(v); } catch { /* not a URL */ }
    if (!ok || v.length > 2000) {
      localError(ui, 'The link to the original does not look like a web address. It should start with https:// or http://, or leave it empty.');
      box.focus();
      return null;
    }
    box.value = v; memory[key] = v;
    return v;
  };
  f.focusBox = () => box.focus();
  if (!(window.matchMedia && window.matchMedia(NARROW).matches)) return f;
  const fold = disclosure({ summary: 'Add a link to the original', body: f, open: !!box.value.trim() });
  fold.classList.add('draft-link-fold');
  fold.read = f.read;
  fold.focusBox = () => { fold.open = true; box.focus(); };
  return fold;
}

/**
 * The chooser for a `choose` answer, in the panel that asked. One ticked recipe is drafted here
 * (`pick`); two or more start the draft queue; "Draft as one recipe" asks with `combine: true`.
 */
function showChooser(kind, base, answer, ctx, { count, noun }) {
  const { ui, w, panel } = ctx;
  const view = chooserView({
    noun, choices: answer.choices, warnings: answer.warnings, busy: () => !!inflight,
    onDraft: async (picked) => {
      if (picked.length === 1) {
        requestDraft(kind, base, ctx, { count, buttons: view.buttons, payload: { ...base, choices: true, pick: picked[0] }, pickTitle: String(picked[0].title).trim() });
        return;
      }
      const old = state.getDraftQueue();
      if (old && readyUnsaved(old)) {
        const ok = await confirmDialog({
          title: 'Start a new list?',
          message: `The recipes from ${old.sourceLabel} that are drafted but not saved will be lost.`,
          confirmLabel: 'Start the new list', cancelLabel: 'Keep the old list', danger: true,
        });
        if (!ok || !panel.isConnected) return;
      }
      discard();
      startQueue({ request: base, noun, way: w.way, choices: answer.choices, picked });
      usedUp(kind);
      const list = queueView({ onEnd: () => reload() });
      setKids(panel, list);
      if (list.focusHeading) list.focusHeading();
      announce(`Drafting ${picked.length} recipes. The first one opens when it is ready.`);
    },
    onCombine: () => requestDraft(kind, base, ctx, { count, buttons: view.buttons, payload: { ...base, combine: true } }),
  });
  setKids(ui.choose, view);
  view.focusHeading();
}

// ---- From a web address ----------------------------------------------------------------------
function urlPanel(ctx) {
  const { avail, ui } = ctx;
  const box = input({ type: 'url', name: 'draft-url', id: 'draft-url', inputmode: 'url', autocomplete: 'off', spellcheck: 'false',
    placeholder: 'https://…', maxlength: '2000', disabled: !avail.url, enterkeyhint: 'go', class: 'input-lg' });
  box.value = memory.url;
  box.addEventListener('input', () => { memory.url = box.value; });
  const btn = readButton('Get recipe', () => !avail.url, () => {
    let v = box.value.trim();
    if (!v) { localError(ui, 'Paste the web address of the recipe first.'); box.focus(); return; }
    if (!/^[a-z][a-z0-9+.-]*:/i.test(v)) v = 'https://' + v;
    let ok = false;
    try { const u = new URL(v); ok = u.protocol === 'http:' || u.protocol === 'https:'; } catch { /* not a URL */ }
    if (!ok || v.length > 2000) { localError(ui, 'That does not look like a web address. It should start with https:// or http://.'); box.focus(); return; }
    box.value = v; memory.url = v;
    requestDraft('url', { source: 'url', url: v }, ctx, { buttons: [btn] });
  });
  const f = el('form', { class: 'way-form stack', novalidate: true },
    avail.video
      ? field({ label: 'Web address of a recipe page or a video link', control: box, hint: 'For example https://example.com/pancakes or the link to a video (YouTube, Facebook, Instagram, TikTok, Dailymotion)' })
      : field({ label: 'Web address of the recipe', control: box, hint: 'For example https://example.com/pancakes' }),
    // without the AI only a page that carries recipe data can be read: said before the attempt
    avail.why ? el('p', { class: 'way-note', id: 'way-url-no-ai' }, icon('info', { size: 'sm' }),
      el('span', {}, `Most recipe sites carry recipe data, and their pages can be read. Other pages and video links need the AI features, ${AI_WHY_NOT[avail.why]}.`,
        avail.why === 'login' ? [' ', el('a', { href: link.login(location.hash || link.add('url')) }, 'Log in')] : null)) : null,
    actions(btn, NOT_SAVED, ui),
    el('p', { class: 'add-import add-import-urls muted' }, 'Several links? ', el('a', { href: link.import() }, 'Import them all at once'), '.'));
  f.addEventListener('submit', (e) => { e.preventDefault(); btn.click(); });
  return f;
}

// ---- From text -------------------------------------------------------------------------------
function textPanel(ctx) {
  const { avail, ui, limits } = ctx;
  const max = limits.maxTextChars;
  const area = textarea({ name: 'draft-text', id: 'draft-text', rows: '14', disabled: !avail.text, class: 'draft-text',
    placeholder: 'Paste the recipe here: the title, the ingredients and the steps.' }, memory.text);
  const count = el('span', { class: 'char-count num' });
  const tooLong = () => area.value.length > max;
  const counter = () => {
    const n = area.value.length;
    count.textContent = `${n} of ${max} characters`;
    count.classList.toggle('is-near', n >= max * NEAR_LIMIT && n <= max);
    count.classList.toggle('is-over', n > max);
  };
  area.addEventListener('input', () => { memory.text = area.value; counter(); });
  counter();
  const origin = originalLink('textLink', !avail.text, ui);
  ctx.origin = origin;
  const btn = readButton('Sort into a recipe', () => !avail.text, () => {
    if (!area.value.trim()) { localError(ui, 'Paste the recipe text first.'); area.focus(); return; }
    if (tooLong()) { localError(ui, `The text is too long (${area.value.length} characters; at most ${max}). Shorten it to just the recipe.`); area.focus(); return; }
    const url = origin.read();
    if (url === null) return;
    requestDraft('text', url ? { source: 'text', text: area.value, url } : { source: 'text', text: area.value }, ctx, { buttons: [btn] });
  });
  const f = el('form', { class: 'way-form stack', novalidate: true },
    field({ label: 'Recipe text', control: area, hint: count, class: 'draft-text-field' }),
    origin,
    actions(btn, NOT_SAVED, ui));
  f.addEventListener('submit', (e) => { e.preventDefault(); btn.click(); });
  // text handed over by draftFromText(): sorted once the page is in place
  if (ctx.auto && avail.text) setTimeout(() => { if (f.isConnected) btn.click(); }, 0);
  return f;
}

// ---- From a picture --------------------------------------------------------------------------
function picturePanel(ctx) {
  const { avail, ui, limits, panel } = ctx;
  const { maxImages, maxImageBytes } = limits;
  const pics = memory.pics;
  let preparing = 0;
  const msg = el('div', { class: 'pic-msg' });
  const thumbs = el('ol', { class: 'thumbs', 'aria-label': 'Pictures to read, in reading order' });
  const fileInput = el('input', { type: 'file', accept: 'image/*', multiple: true, hidden: true, name: 'draft-file', tabindex: '-1' });
  const pickBtn = button({ label: 'Take a photo or choose a picture', icon: 'camera', size: 'lg', class: 'pick-btn', attrs: { disabled: !avail.image }, onClick: () => fileInput.click() });
  const hint = el('p', { class: 'pic-hint' });
  let btn = null;
  const origin = originalLink('picLink', !avail.image, ui);
  ctx.origin = origin;
  btn = readButton('Read the picture', () => !avail.image || !pics.length || preparing > 0, () => {
    const url = origin.read();
    if (url === null) return;
    const images = pics.map((p) => ({ media_type: p.media_type, data: p.data }));
    requestDraft('image', url ? { source: 'image', images, url } : { source: 'image', images }, ctx,
      { count: pics.length, buttons: [btn], onIdle: render });
  });
  const btnLabel = btn.querySelector('span');

  function render() {
    setKids(thumbs, pics.map((p, i) => el('li', { class: 'thumb' },
      el('div', { class: 'thumb-frame' }, p.thumb,
        pics.length > 1 ? el('span', { class: 'thumb-num num', 'aria-hidden': 'true' }, String(i + 1)) : null,
        button({ label: `Remove picture ${i + 1}`, icon: 'close', iconOnly: true, round: true, size: 'sm', class: 'thumb-remove',
          attrs: { disabled: !!inflight }, onClick: () => removeAt(i) })),
      el('span', { class: 'thumb-cap' }, el('span', { class: 'vh' }, `Picture ${i + 1}: `), fmtBytes(p.bytes)))));
    thumbs.hidden = !pics.length;
    btnLabel.textContent = pics.length > 1 ? `Read the ${pics.length} pictures` : 'Read the picture';
    hint.textContent = preparing ? 'Preparing the picture…'
      : pics.length >= maxImages ? `That is the most pictures one recipe can have (${maxImages}).`
        : pics.length ? `Up to ${maxImages} pictures of the same recipe.`
          : `Up to ${maxImages} pictures of the same recipe, for example two pages.`;
    pickBtn.disabled = !avail.image || pics.length >= maxImages || !!inflight;
    // one obvious primary action: first taking a picture, then reading it
    pickBtn.classList.toggle('btn-primary', !pics.length);
    btn.classList.toggle('btn-primary', !!pics.length);
    drop.classList.toggle('is-full', pics.length >= maxImages);
    drop.classList.toggle('has-pics', pics.length > 0);
    btn.refresh();
  }
  function removeAt(i) {
    pics.splice(i, 1);
    setKids(msg);
    render();
    announce(`Picture ${i + 1} removed.`);
    // keep the keyboard user in the list (or on the picker when it is empty)
    const next = thumbs.querySelectorAll('.thumb-remove')[Math.min(i, pics.length - 1)];
    (next || pickBtn).focus();
  }
  async function addFiles(list) {
    if (!avail.image || inflight) return;
    const files = [...(list || [])];
    if (!files.length) return;
    setKids(msg);
    const problems = [];
    let added = 0;
    for (const file of files) {
      if (pics.length + preparing >= maxImages) { problems.push(`Only ${maxImages} pictures of one recipe can be read at a time; ${file.name || 'a picture'} was not added.`); continue; }
      preparing++; render();
      try { pics.push(await preparePicture(file, maxImageBytes)); added++; } catch (e) { problems.push(e.message); } finally { preparing--; }
      if (!panel.isConnected) return;
      render();
    }
    // the thumbnails appear without moving the focus: say what happened
    if (added) announce(`${added > 1 ? `${added} pictures` : 'Picture'} added. ${pics.length} of ${maxImages}.`);
    if (problems.length) setKids(msg, banner({ kind: 'error', message: problems.length === 1 ? problems[0] : el('ul', {}, problems.map((p) => el('li', {}, p))) }));
  }
  fileInput.addEventListener('change', () => { const f = [...fileInput.files]; fileInput.value = ''; addFiles(f); });

  const drop = el('div', { class: ['drop', !avail.image && 'is-off'], role: 'group', 'aria-label': 'Paste or drop a picture here', tabindex: avail.image ? '0' : null },
    el('span', { class: 'drop-icon' }, icon('image', { size: 'xl' })),
    pickBtn,
    el('p', { class: 'drop-hint' }, 'or ', el('strong', {}, 'paste'), ' a picture ', el('kbd', { class: 'kbd-hint' }, 'Ctrl V'), ' or drop it here'),
    fileInput);
  let depth = 0;
  drop.addEventListener('dragenter', (e) => { if (!avail.image) return; e.preventDefault(); depth++; drop.classList.add('is-over'); });
  drop.addEventListener('dragover', (e) => { if (!avail.image) return; e.preventDefault(); drop.classList.add('is-over'); });
  drop.addEventListener('dragleave', () => { depth = Math.max(0, depth - 1); if (!depth) drop.classList.remove('is-over'); });
  drop.addEventListener('drop', (e) => { if (!avail.image) return; e.preventDefault(); depth = 0; drop.classList.remove('is-over'); addFiles(e.dataTransfer && e.dataTransfer.files); });

  // Paste anywhere on this page, except into another text field.
  const onPaste = (e) => {
    if (!panel.isConnected) { document.removeEventListener('paste', onPaste); return; }
    if (!avail.image) return;
    const t = e.target;
    if (t && t.closest && t.closest('input, textarea, [contenteditable]') && (!panel.contains(t) || origin.contains(t))) return;
    const cd = e.clipboardData;
    const files = cd ? [...(cd.files || [])] : [];
    if (!files.length && cd && cd.items) for (const it of cd.items) if (it.kind === 'file') { const f = it.getAsFile(); if (f) files.push(f); }
    if (!files.length) {
      if (cd && [...(cd.types || [])].includes('text/plain')) {
        setKids(msg, banner({ kind: 'error', message: 'That was text, not a picture. To read a recipe from text, use “From text”.', actions: [goLink('From text', 'text', 'text')] }));
      }
      return;
    }
    e.preventDefault();
    addFiles(files);
  };
  document.addEventListener('paste', onPaste);
  teardown = () => document.removeEventListener('paste', onPaste);

  render();
  return el('div', { class: 'way-form stack' },
    drop, msg, thumbs, hint, origin,
    actions(btn, 'Nothing is sent until you press the button, and nothing is saved until you have checked the recipe in the editor.', ui));
}
