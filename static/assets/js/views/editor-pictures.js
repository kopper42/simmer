// The editor's "Pictures" section (views/editor.js) and the step-picture uploads of its toolbar.
// docs/IMAGES.md: a picture is prepared in the browser (core/pictures.js) and uploaded at
// once to POST /api/images (pending on the server until the recipe is saved); the recipe then
// refers to it by path: the main picture in `image`, more pictures in `images`, step pictures as
// `[- image: <path> -]` in the step text. Values that are not repository paths (an external URL
// written by another tool) are kept untouched and shown as "Picture from another site, not shown".
//
// Every picture is an item `{ id, value, ref, external, status, progress, error, file, controller,
// preview, generated }` with status 'done' | 'uploading' | 'failed' | 'generating'. Only done items
// count as values; the editor blocks Save while anything is uploading, generating or failed (busy()).
//
// "Create with AI" (docs/IMAGES.md, "Pictures made by AI"): with no main picture, the drop area offers
// it beside "Add main picture". It sends the form's current title, description, steps, tags and
// categories as `draft` to POST /api/images/generate (a job on the server, followed until it ends,
// views/picture-gen.js requestPicture) and puts the picture in as the main picture
// (pending on the server, like an upload), marked `generated`, so saving writes
// `image_generated: true`; replacing or removing that picture drops the mark. Any main picture can
// be replaced by one made by AI: "Replace with AI" beside Replace and Remove sends the form as it
// is now and puts the new picture in its place, marked `generated`; on an error or Cancel the old
// picture stays. An error of the AI shows right under the main picture (not at the bottom of the
// section with the other errors), says when the old picture was kept, and is scrolled into view; it
// goes as soon as the main picture changes (a new try, a replacement, Remove). Without the server's `images.generate` the control is shown disabled with the
// reason. Wherever an AI control is offered, an optional one-line hint ("how the picture should
// look") sits with it; it is sent as `hint`, kept across repaints, and is not part of the recipe
// (not in values(), state() or the unsaved-changes check). After a generation the prompt the
// server used is shown under "Picture made by AI", collapsed, for this session only (item.prompt).
//
// Original pictures (docs/IMAGES.md, front-matter `source_images`): the card or page a recipe was
// read from ("From a picture" keeps the photos it read). A group of their own under the pictures of
// the dish: each opens large, can be removed, or made the main picture ("Use as main picture" MOVES
// it: it leaves the originals, and the main picture before goes to the start of More pictures, as
// with Make main). "Add original picture" uploads like any picture; the main picture and each of More
// pictures offer "Move to original pictures" (for a card that was put in the gallery). Only
// repository paths can be original pictures. They count towards the picture limit.

import { el, setKids, vh } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { button, announce } from '../core/ui.js';
import { api, describeError } from '../core/api.js';
import * as state from '../core/state.js';
import { picture, pictureFrame, pictureButton, placeholder, preparePicture, uploadPicture, refFromPath, isPicturePath, pictureLimits, openLightbox } from '../core/pictures.js';
import { onRoute } from '../core/router.js';
import { genAvailable, requestPicture, waitingBox, genProblem, hintField, promptDetails, GEN_LABEL } from './picture-gen.js';

let seq = 0;
const STEP_TOKEN_RE = /\[-\s*image\s*:\s*(\S+)\s*-\]/g;

/** The step-picture tokens in a body text, as paths. */
export const stepPicturePaths = (body) => [...String(body || '').matchAll(STEP_TOKEN_RE)].map((m) => m[1]);

/** The Cooklang for a step picture. */
export const stepPictureToken = (path) => `[- image: ${path} -]`;

/** Bytes in plain words: 3145728 -> "3 MB", 1572864 -> "1.5 MB", 307200 -> "300 KB". */
export function megabytes(n) {
  if (n < 1048576) return `${Math.round(n / 1024)} KB`;
  return `${String(Math.round((n / 1048576) * 10) / 10)} MB`;
}

/** Image files from a clipboard or drop (a DataTransfer). */
function filesOf(dt) {
  if (!dt) return [];
  const files = [...(dt.files || [])];
  if (!files.length && dt.items) for (const it of dt.items) if (it.kind === 'file') { const f = it.getAsFile(); if (f) files.push(f); }
  return files.filter((f) => /^image\//.test(f.type || ''));
}

/**
 * Build the Pictures section.
 * @param {{ image: string, images: string[], sourceImages?: string[], refs: Map<string, object>, title: () => string,
 *   bodyText: () => string, onChange: () => void, imageGenerated?: boolean,
 *   draft?: () => { title: string, description: string, body: string, tags: string[], categories: string[] },
 *   onNeedTitle?: () => void }} opts
 *   `image`/`images`: the values as loaded (paths or external values); `sourceImages`: the original
 *   pictures as loaded (paths; anything else is left out of the group); `refs`: reference objects
 *   the API gave for paths (for width, height and thumbnail); `imageGenerated`: the loaded main
 *   picture was made by AI; `draft()`: the form's fields for "Create with AI"; `onNeedTitle()`:
 *   called instead when the title is empty.
 */
export function picturesSection(opts) {
  const limits = pictureLimits();
  const make = (value) => ({
    id: ++seq, value, external: !isPicturePath(value), status: 'done', progress: 1, error: null,
    ref: isPicturePath(value) ? (opts.refs.get(value) || refFromPath(value)) : null,
  });
  let main = opts.image ? { ...make(opts.image), generated: !!opts.imageGenerated } : null;
  let more = (opts.images || []).map(make);
  let orig = (opts.sourceImages || []).filter(isPicturePath).map(make); // the original pictures
  // values in `source_images` that are not picture paths (written by hand or another tool): not
  // shown, and saved back as they are, after the others
  const origOther = (opts.sourceImages || []).filter((v) => !isPicturePath(v));
  const steps = []; // uploads started from the toolbar's Picture button
  let hint = '';     // the optional "how the picture should look" for Create / Replace with AI

  const headingId = 'pics-h-' + (++seq);
  const msg = el('div', { class: 'pics-msg' });
  const mainBox = el('div', { class: 'pics-main' });
  // the error of "Create / Replace with AI", under the main picture: outside mainBox, so a repaint
  // of the picture does not wipe it
  const genMsg = el('div', { class: 'pics-gen-msg' });
  const moreList = el('ol', { class: 'pics-list', 'aria-label': 'More pictures' });
  const moreBox = el('div', { class: 'pics-more' });
  const stepBox = el('div', { class: 'pics-steps', role: 'status' });
  const origId = 'pics-orig-h-' + (++seq);
  const origList = el('ol', { class: 'pics-orig-list', 'aria-labelledby': origId });
  const origBox = el('div', { class: 'pics-orig' });
  const mainInput = el('input', { type: 'file', accept: limits.types.join(','), hidden: true, tabindex: '-1', name: 'main-picture' });
  const moreInput = el('input', { type: 'file', accept: limits.types.join(','), multiple: true, hidden: true, tabindex: '-1', name: 'more-pictures' });
  const stepInput = el('input', { type: 'file', accept: limits.types.join(','), hidden: true, tabindex: '-1', name: 'step-picture' });
  const origInput = el('input', { type: 'file', accept: limits.types.join(','), multiple: true, hidden: true, tabindex: '-1', name: 'original-pictures' });

  const section = el('section', { class: 'editor-section card editor-pictures', 'aria-labelledby': headingId },
    el('div', { class: 'stack-xs' },
      el('h2', { class: 'editor-section-title', id: headingId }, 'Pictures'),
      el('p', { class: 'muted small' }, 'A main picture shows on the recipe card and at the top of the recipe. Pictures for a step go in the steps, with the Picture button.')),
    el('div', { class: 'pics-group' }, el('h3', { class: 'pics-sub' }, 'Main picture'), mainBox, genMsg),
    el('div', { class: 'pics-group' }, el('h3', { class: 'pics-sub' }, 'More pictures'), moreBox),
    el('div', { class: 'pics-group pics-orig-group' },
      el('h3', { class: 'pics-sub', id: origId }, 'Original pictures'),
      el('p', { class: 'muted small pics-orig-lead' }, 'The card or page this recipe was read from. Kept with the recipe, not shown as its picture.'),
      origBox),
    msg, mainInput, moreInput, stepInput, origInput);

  const changed = () => { paint(); opts.onChange(); };
  const count = () => (main ? 1 : 0) + more.length + orig.length + stepPicturePaths(opts.bodyText()).length + steps.filter((s) => s.status !== 'done').length;
  // the main picture the AI error in genMsg was shown with (null: none was there); see paintMain()
  let genErrFor;
  const genError = (banner, shownWith) => { genErrFor = banner ? shownWith : undefined; setKids(genMsg, banner); };
  const problem = (text) => setKids(msg, text ? el('div', { class: 'banner banner-error pics-error', role: 'alert' }, icon('alert'), el('div', { class: 'banner-body' }, el('div', { class: 'banner-msg' }, text))) : null);

  // ---- uploading ----
  /**
   * The local preview of a picture being uploaded (an object URL of its thumbnail), shown until
   * the uploaded picture is there. A replaced or dropped one is revoked, so its memory is freed.
   */
  function setPreview(item, url) {
    if (item.preview && item.preview !== url) URL.revokeObjectURL(item.preview);
    item.preview = url || null;
  }
  async function upload(item, file) {
    item.status = 'uploading'; item.progress = 0; item.error = null; item.file = file;
    item.controller = new AbortController();
    changed();
    let prepared;
    try {
      prepared = await preparePicture(file, pictureLimits()); // the limits as last read from the server
    } catch (e) {
      item.status = 'failed'; item.error = e.message; item.retryable = false;
      changed(); announce(e.message);
      return null;
    }
    if (item.controller.signal.aborted) { URL.revokeObjectURL(prepared.previewUrl); return null; }
    setPreview(item, prepared.previewUrl);
    paint();
    try {
      const res = await uploadPicture(prepared, { signal: item.controller.signal, onProgress: (f) => { item.progress = f; paintProgress(item); } });
      item.status = 'done'; item.value = res.path; item.external = false; item.progress = 1;
      item.ref = refFromPath(res.path, { thumb: res.thumb, width: res.width, height: res.height });
      item.controller = null; item.file = null;
      if (item.onDone) { const d = item.onDone; item.onDone = null; steps.splice(steps.indexOf(item), 1); setPreview(item, null); changed(); d(res.path); announce('Picture uploaded and added to the step.'); return res.path; }
      changed(); announce('Picture uploaded.');
      // the uploaded picture is shown now: the local preview is no longer needed
      setPreview(item, null);
      return res.path;
    } catch (e) {
      if (e.aborted) return null;
      item.status = 'failed'; item.retryable = true;
      item.error = e.status === 413 ? await tooLarge() : describeError(e);
      changed(); announce('The picture could not be uploaded.', { assertive: true });
      return null;
    }
  }
  /**
   * A 413: the server takes smaller pictures than this page knew (its limits changed since the
   * page loaded). Read the limits again, so that "Try again" prepares a picture that fits.
   */
  async function tooLarge() {
    try {
      const me = await api('/api/me');
      if (me && me.images) state.setSession(me, { fromMe: true });
    } catch { /* keep the old limits */ }
    const max = pictureLimits().max_bytes;
    return `This picture is too large for the server, which takes pictures up to ${megabytes(max)}. Try again to make it smaller, or choose another picture.`;
  }
  function cancel(item, list) {
    if (item.controller) item.controller.abort();
    remove(item, list, { silent: true });
    announce('Upload cancelled.');
  }
  function remove(item, list, { silent } = {}) {
    if (item.controller) item.controller.abort();
    setPreview(item, null);
    if (list === 'main') main = null;
    else if (list === 'step') steps.splice(steps.indexOf(item), 1);
    else if (list === 'orig') orig = orig.filter((x) => x !== item);
    else more = more.filter((x) => x !== item);
    changed();
    if (!silent) announce('Picture removed.');
  }
  function addFiles(files, where) {
    problem(null);
    const room = limits.max_per_recipe - count();
    if (!files.length) return;
    if (room <= 0) { problem(`A recipe can have at most ${limits.max_per_recipe} pictures.`); return; }
    let list = files.slice(0, room);
    if (files.length > room) problem(`A recipe can have at most ${limits.max_per_recipe} pictures; ${files.length - room === 1 ? 'one was' : `${files.length - room} were`} not added.`);
    if (where === 'main') {
      const item = { id: ++seq, value: null, ref: null, external: false, status: 'uploading', progress: 0 };
      const old = main;
      if (old && old.controller) old.controller.abort();
      if (old) setPreview(old, null);
      main = item;
      upload(item, list[0]);
      list = list.slice(1);
      if (!list.length) return;
    }
    for (const f of list) {
      const item = { id: ++seq, value: null, ref: null, external: false, status: 'uploading', progress: 0 };
      (where === 'orig' ? orig : more).push(item);
      upload(item, f);
    }
  }
  const pick = (input) => { input.value = ''; input.click(); };
  mainInput.addEventListener('change', () => addFiles([...mainInput.files], 'main'));
  moreInput.addEventListener('change', () => addFiles([...moreInput.files], 'more'));
  origInput.addEventListener('change', () => addFiles([...origInput.files], 'orig'));

  // paste into the section (a focused drop area, a button), drop on either area
  section.addEventListener('paste', (e) => {
    if (e.target.closest && e.target.closest('input, textarea')) return;
    const files = filesOf(e.clipboardData);
    if (!files.length) return;
    e.preventDefault();
    const at = e.target.closest ? e.target : null;
    addFiles(files, at && at.closest('.pics-orig') ? 'orig' : at && at.closest('.pics-more') ? 'more' : (main ? 'more' : 'main'));
  });
  const droppable = (zone, where) => {
    let depth = 0;
    zone.addEventListener('dragenter', (e) => { e.preventDefault(); depth++; zone.classList.add('is-over'); });
    zone.addEventListener('dragover', (e) => { e.preventDefault(); });
    zone.addEventListener('dragleave', () => { depth = Math.max(0, depth - 1); if (!depth) zone.classList.remove('is-over'); });
    zone.addEventListener('drop', (e) => { e.preventDefault(); depth = 0; zone.classList.remove('is-over'); addFiles(filesOf(e.dataTransfer), where()); });
  };
  droppable(mainBox, () => 'main');
  droppable(moreBox, () => 'more');
  droppable(origBox, () => 'orig');

  // ---- making the main picture with AI ----
  async function generate() {
    // a first picture, or a new one in place of a done main picture (made by AI or not)
    if (!genAvailable() || (main && main.status !== 'done')) return;
    const draft = opts.draft ? opts.draft() : { title: opts.title(), description: '', body: opts.bodyText(), tags: [], categories: [] };
    if (!draft.title) { if (opts.onNeedTitle) opts.onNeedTitle(); return; }
    problem(null);
    const item = { id: ++seq, value: null, ref: null, external: false, status: 'generating', progress: 0, controller: new AbortController() };
    const previous = main; // the picture before, kept until the new one is there
    main = item;
    const offRoute = onRoute(() => item.controller && item.controller.abort());
    changed();
    let res;
    try {
      // the waiting box (painted from `main`) says so while the server cannot be reached
      res = await requestPicture({ draft, hint }, item.controller.signal, { onLost: (on) => { item.lost = on; if (item.wait) item.wait.setLost(on); } });
    } catch (e) {
      offRoute();
      if (main !== item) return;           // replaced by a picture dropped meanwhile
      main = previous;
      item.controller = null;
      changed();
      if (e.aborted) {
        announce(previous ? 'Cancelled. No new picture was made; the old picture is kept.' : 'Cancelled. No picture was made.');
        mainBox.querySelector('.pics-gen')?.focus();
        return;
      }
      // where the button was pressed, and saying that the old picture is still there
      const b = genProblem(e, { retry: () => generate(), onAdd: () => pick(mainInput), kept: !!previous });
      genError(b, previous);
      b.querySelector('.btn')?.focus({ preventScroll: true });
      // brought into view only when it is not wholly there (no motion: the jump is instant)
      b.scrollIntoView?.({ block: 'nearest' });
      return;
    }
    offRoute();
    if (main !== item) return;
    Object.assign(item, { status: 'done', value: res.path, progress: 1, controller: null, wait: null, lost: false, generated: true, prompt: res.prompt || null,
      ref: refFromPath(res.path, { thumb: res.thumb, width: res.width, height: res.height }) });
    changed();
    announce(previous ? 'The new picture is ready and replaces the old main picture. It is saved with the recipe.'
      : 'The picture is ready and is now the main picture. It is saved with the recipe.');
    mainBox.querySelector(previous ? '.pics-main-side .pics-gen' : '.pics-main-side .btn')?.focus({ preventScroll: true });
  }
  function cancelGenerate(item) {
    if (item.controller) item.controller.abort();
  }

  // ---- painting ----
  const progressBars = new Map();
  function progressOf(item, label) {
    const bar = el('progress', { class: 'pics-progress', max: '100', 'aria-label': label });
    progressBars.set(item.id, { bar });
    paintProgress(item);
    return bar;
  }
  function paintProgress(item) {
    const p = progressBars.get(item.id);
    if (!p) return;
    const pct = Math.round((item.progress || 0) * 100);
    // indeterminate while the picture is being prepared, then the upload's share
    if (item.preview) p.bar.value = pct; else p.bar.removeAttribute('value');
  }
  /** The picture of an item: the uploaded one, the local preview while uploading, or the external note. */
  function thumbOf(item, alt, ratio) {
    if (item.status === 'done' && item.ref) return picture(item.ref, { alt, thumb: true, ratio, title: opts.title() });
    if (item.external) {
      return el('span', { class: ['pic', 'pic-none', 'pics-external', 'pic-r-' + ratio.replace(/\s+/g, '').replace('/', '-')] }, placeholder({ title: null }));
    }
    if (item.preview) {
      const f = picture({ url: item.preview, thumb_url: null }, { alt, ratio, lazy: false });
      return f;
    }
    return pictureFrame(null, { ratio, title: opts.title() });
  }
  function stateLine(item, name, list) {
    if (item.status === 'uploading') {
      return el('div', { class: 'pics-state' },
        el('span', { class: 'small' }, item.preview ? 'Uploading…' : 'Preparing…'),
        progressOf(item, `Uploading ${name}`),
        button({ label: 'Cancel', size: 'sm', attrs: { 'aria-label': `Cancel uploading ${name}` }, onClick: () => cancel(item, list) }));
    }
    if (item.status === 'failed') {
      return el('div', { class: 'pics-state is-failed' },
        el('span', { class: 'small pics-failed-text' }, icon('alert', { size: 'sm' }), el('span', {}, item.error || 'Not uploaded.')),
        el('div', { class: 'btn-row' },
          item.retryable && item.file ? button({ label: 'Try again', size: 'sm', icon: 'refresh', attrs: { 'aria-label': `Try uploading ${name} again` }, onClick: () => upload(item, item.file) }) : null,
          button({ label: 'Remove', size: 'sm', variant: 'quiet', attrs: { 'aria-label': `Remove ${name}` }, onClick: () => remove(item, list) })));
    }
    if (item.external) return el('p', { class: 'small muted pics-ext-text' }, 'Picture from another site, not shown');
    return null;
  }

  /** The hint input; the focus and caret stay in it across a repaint. */
  function hintBox(cls) {
    return hintField({ value: hint, class: cls, onInput: (v) => { hint = v; }, onEnter: () => { if (genAvailable()) generate(); } }).el;
  }
  let shownGen = null;
  function paintMain() {
    // an AI error describes the main picture it was shown with: once that changed (a new try, an
    // upload, Remove, another picture made main), it is out of date
    if (genErrFor !== undefined && genErrFor !== main) genError(null);
    const typing = document.activeElement && mainBox.contains(document.activeElement) && document.activeElement.classList.contains('gen-hint-input')
      ? [document.activeElement.selectionStart, document.activeElement.selectionEnd] : null;
    paintMainInner();
    if (typing) {
      const input = mainBox.querySelector('.gen-hint-input');
      if (input) { input.focus({ preventScroll: true }); input.setSelectionRange(typing[0], typing[1]); }
    }
  }
  function paintMainInner() {
    progressBars.forEach((v, k) => { if (!v.bar.isConnected) progressBars.delete(k); });
    if (shownGen && (shownGen !== main || main.status !== 'generating')) { if (shownGen.stopClock) shownGen.stopClock(); shownGen = null; }
    if (main && main.status === 'generating') { if (shownGen === main) return; shownGen = main; }
    if (!main) {
      const add = button({ label: 'Add main picture', icon: 'camera', onClick: () => pick(mainInput) });
      // offered only where the feature is on and the visitor may use the AI
      const gen = genAvailable() ? button({ label: 'Create with AI', icon: 'image', class: 'pics-gen', onClick: () => { if (genAvailable()) generate(); } }) : null;
      setKids(mainBox, el('div', { class: 'pics-drop', tabindex: '0', role: 'group', 'aria-label': 'Main picture: paste or drop a picture here' },
        el('span', { class: 'pics-drop-icon' }, icon('image', { size: 'lg' })),
        el('div', { class: 'pics-drop-actions' }, add, gen),
        gen ? hintBox('pics-gen-hint') : null,
        el('p', { class: 'pics-drop-hint muted small' }, 'or paste or drop a picture here')));
      return;
    }
    if (main.status === 'generating') {
      const item = main;
      const wait = waitingBox({ text: 'An AI model is making a picture from the recipe.', onCancel: () => cancelGenerate(item), cancelLabel: 'Cancel making the picture' });
      const had = mainBox.contains(document.activeElement) || document.activeElement === document.body;
      setKids(mainBox, wait.el);
      item.stopClock = wait.stop;
      item.wait = wait;
      if (item.lost) wait.setLost(true);
      if (had) wait.cancel.focus();
      return;
    }
    const busy = main.status !== 'done';
    setKids(mainBox, el('div', { class: 'pics-main-item' },
      el('div', { class: 'pics-main-thumb' }, thumbOf(main, opts.title() || 'Main picture', '3 / 2')),
      el('div', { class: 'pics-main-side' },
        main.generated && main.status === 'done' ? el('p', { class: 'pic-ai-label muted small' }, icon('info', { size: 'sm' }), el('span', {}, GEN_LABEL)) : null,
        main.generated && main.status === 'done' ? promptDetails(main.prompt) : null,
        stateLine(main, 'the main picture', 'main'),
        busy ? null : el('div', { class: 'btn-row' },
          button({ label: 'Replace', size: 'sm', icon: 'camera', attrs: { 'aria-label': 'Replace the main picture' }, onClick: () => pick(mainInput) }),
          button({ label: 'Remove', size: 'sm', variant: 'quiet', icon: 'trash', attrs: { 'aria-label': 'Remove the main picture' }, onClick: () => {
            remove(main, 'main');
            mainBox.querySelector('.pics-drop .btn')?.focus();
          } }),
          main.external ? null : button({ label: 'Move to original pictures', size: 'sm', variant: 'quiet', icon: 'file', class: 'pics-to-orig',
            attrs: { 'aria-label': 'Move the main picture to the original pictures' }, onClick: () => toOriginals(main, 'main') }),
          // any main picture can be replaced by one made by AI from the recipe as it is now
          genAvailable() ? button({ label: 'Replace with AI', size: 'sm', icon: 'image', class: 'pics-gen',
            attrs: { 'aria-label': 'Replace the main picture with one made by AI' }, onClick: () => { if (genAvailable()) generate(); } }) : null),
        !busy && genAvailable() ? hintBox('pics-gen-hint') : null)));
  }

  function move(item, by, focusSel) {
    const i = more.indexOf(item), j = i + by;
    if (i < 0 || j < 0 || j >= more.length) return;
    more.splice(i, 1); more.splice(j, 0, item);
    changed();
    announce(`Picture moved to place ${j + 1} of ${more.length}.`);
    const li = moreList.querySelector(`[data-id="${item.id}"]`);
    const target = li && (li.querySelector(focusSel + ':not(:disabled)') || li.querySelector('.pics-move:not(:disabled)'));
    target?.focus();
  }
  function makeMain(item) {
    const i = more.indexOf(item);
    if (i < 0) return;
    const old = main && main.status === 'done' ? main : null;
    more.splice(i, 1, ...(old ? [old] : []));
    main = item;
    changed();
    announce('This is now the main picture.');
    mainBox.querySelector('.pics-main-side .btn')?.focus();
  }

  /** Move a done main or gallery picture to the end of the original pictures. */
  function toOriginals(item, list) {
    if (!item || item.status !== 'done' || item.external) return;
    if (list === 'main') { if (main !== item) return; main = null; }
    else { const i = more.indexOf(item); if (i < 0) return; more.splice(i, 1); }
    item.generated = false; item.prompt = null;
    if (!orig.some((x) => x.value === item.value)) orig.push(item);
    changed();
    announce('Moved to the original pictures.');
    origList.querySelector(`[data-id="${item.id}"] .pics-use-main`)?.focus();
  }
  /** "Use as main picture": the original picture becomes the main picture and leaves the originals. */
  function origToMain(item) {
    const i = orig.indexOf(item);
    if (i < 0 || item.status !== 'done') return;
    orig.splice(i, 1);
    const old = main && main.status === 'done' ? main : null;
    if (main && !old) { if (main.controller) main.controller.abort(); setPreview(main, null); }
    // the main picture before goes to More pictures, first, as with Make main
    if (old && !more.some((x) => x.value === old.value)) more.unshift(old);
    main = item;
    changed();
    announce('This is now the main picture.');
    mainBox.querySelector('.pics-main-side .btn')?.focus();
  }
  function openOriginal(item) {
    const shown = orig.filter((x) => x.status === 'done' && x.ref);
    const items = shown.map((x, k) => ({ ref: x.ref, alt: originalAlt(k + 1, shown.length) }));
    openLightbox(items, Math.max(0, shown.indexOf(item)), { title: 'Original pictures' });
  }
  const originalAlt = (n, of) => `Original picture ${n} of ${of}${opts.title() ? ` of ${opts.title()}` : ''}`;

  function paintOrig() {
    const doneCount = orig.filter((x) => x.status === 'done' && x.ref).length;
    let k = 0;
    setKids(origList, orig.map((item, i) => {
      const n = i + 1, name = `original picture ${n}`;
      const done = item.status === 'done';
      const thumb = done && item.ref
        ? pictureButton(item.ref, { alt: originalAlt(++k, doneCount), ratio: '4 / 3', title: opts.title(), class: 'pics-orig-open', onOpen: () => openOriginal(item) })
        : thumbOf(item, '', '4 / 3');
      return el('li', { class: 'pics-orig-item', dataset: { id: String(item.id) } },
        el('div', { class: 'pics-item-thumb' }, thumb),
        stateLine(item, name, 'orig'),
        done ? el('div', { class: 'pics-orig-tools' },
          button({ label: 'Use as main picture', size: 'sm', variant: 'quiet', class: 'pics-use-main', attrs: { 'aria-label': `Use ${name} as the main picture` }, onClick: () => origToMain(item) }),
          button({ label: `Remove ${name}`, icon: 'trash', iconOnly: true, size: 'sm', variant: 'quiet', class: 'pics-orig-remove', onClick: () => {
            const at = orig.indexOf(item);
            remove(item, 'orig');
            const next = origList.querySelectorAll('.pics-orig-remove')[Math.min(at, orig.length - 1)];
            (next || origBox.querySelector('.pics-add-orig'))?.focus();
          } })) : null);
    }));
    origList.hidden = !orig.length;
    setKids(origBox, origList,
      el('div', { class: 'pics-more-add' },
        button({ label: 'Add original picture', icon: 'plus', size: 'sm', class: 'pics-add-orig', onClick: () => pick(origInput) }),
        orig.length ? null : el('span', { class: 'muted small' }, 'For example a photo of a recipe card.')));
  }

  function paintMore() {
    setKids(moreList, more.map((item, i) => {
      const n = i + 1, name = `picture ${n}`;
      const done = item.status === 'done';
      return el('li', { class: 'pics-item', dataset: { id: String(item.id) } },
        el('div', { class: 'pics-item-thumb' }, thumbOf(item, `${opts.title() || 'Recipe'}, picture ${n + 1}`, '4 / 3'),
          el('span', { class: 'pics-num num', 'aria-hidden': 'true' }, String(n))),
        stateLine(item, name, 'more'),
        done ? el('div', { class: 'pics-item-tools' },
          button({ label: `Move ${name} earlier`, icon: 'chevron-left', iconOnly: true, size: 'sm', class: 'pics-move pics-earlier', attrs: { disabled: i === 0 }, onClick: () => move(item, -1, '.pics-earlier') }),
          button({ label: `Move ${name} later`, icon: 'chevron-right', iconOnly: true, size: 'sm', class: 'pics-move pics-later', attrs: { disabled: i === more.length - 1 }, onClick: () => move(item, 1, '.pics-later') }),
          item.external ? null : button({ label: 'Make main', size: 'sm', variant: 'quiet', attrs: { 'aria-label': `Make ${name} the main picture` }, onClick: () => makeMain(item) }),
          item.external ? null : button({ label: `Move ${name} to the original pictures`, icon: 'file', iconOnly: true, size: 'sm', variant: 'quiet', class: 'pics-to-orig', onClick: () => toOriginals(item, 'more') }),
          button({ label: `Remove ${name}`, icon: 'trash', iconOnly: true, size: 'sm', variant: 'quiet', class: 'pics-remove', onClick: () => {
            const at = more.indexOf(item);
            remove(item, 'more');
            const next = moreList.querySelectorAll('.pics-remove')[Math.min(at, more.length - 1)];
            (next || moreBox.querySelector('.pics-add'))?.focus();
          } })) : null);
    }));
    moreList.hidden = !more.length;
    setKids(moreBox, moreList,
      el('div', { class: 'pics-more-add' },
        button({ label: 'Add more pictures', icon: 'plus', size: 'sm', class: 'pics-add', onClick: () => pick(moreInput) }),
        el('span', { class: 'muted small' }, more.length ? 'The order here is the order on the recipe page.' : 'For example the dish from another side, or served.')));
  }

  function paintSteps() {
    const live = steps.filter((s) => s.status !== 'done');
    setKids(stepBox, live.map((item) => el('div', { class: 'pics-step-item' },
      el('span', { class: 'pics-step-thumb' }, thumbOf(item, '', '1 / 1')),
      el('div', { class: 'grow' }, el('div', { class: 'small' }, 'Step picture'), stateLine(item, 'the step picture', 'step')))));
  }

  function paint() { paintMain(); paintMore(); paintOrig(); paintSteps(); }
  paint();

  // ---- the toolbar's Picture button ----
  let stepDone = null;
  stepInput.addEventListener('change', () => {
    const f = stepInput.files[0];
    const cb = stepDone;
    stepDone = null;
    if (!f || !cb) return;
    problem(null);
    if (count() >= limits.max_per_recipe) { problem(`A recipe can have at most ${limits.max_per_recipe} pictures.`); return; }
    const item = { id: ++seq, value: null, ref: null, external: false, status: 'uploading', progress: 0, onDone: cb };
    steps.push(item);
    upload(item, f);
  });
  // a step upload that fails keeps its row (Try again / Remove) under the toolbar

  return {
    el: section,
    /** Where step uploads show their progress (under the steps toolbar). */
    stepStatus: stepBox,
    /** The values to save: `{ image: '' | path-or-external, images: [...], source_images: [...] }` (done items only). */
    values: () => ({
      image: main && main.status === 'done' ? main.value : '',
      images: more.filter((x) => x.status === 'done').map((x) => x.value),
      source_images: [...orig.filter((x) => x.status === 'done').map((x) => x.value), ...origOther],
      // 'true' while the main picture is one made by AI (front-matter `image_generated`)
      image_generated: main && main.status === 'done' && main.generated ? 'true' : '',
    }),
    /** The main picture's reference (for the preview), or null. */
    mainRef: () => (main && main.status === 'done' && main.ref ? main.ref : null),
    /** 'uploading' while an upload runs, 'failed' while a failed one is left, else null. */
    busy: () => {
      const all = [main, ...more, ...orig, ...steps].filter(Boolean);
      if (all.some((x) => x.status === 'uploading')) return 'uploading';
      if (all.some((x) => x.status === 'generating')) return 'generating';
      if (all.some((x) => x.status === 'failed')) return 'failed';
      return null;
    },
    /** A key that changes while uploads come and go (for the unsaved-changes check). */
    pendingKey: () => [main, ...more, ...orig, ...steps].filter((x) => x && x.status !== 'done').map((x) => x.id + x.status).join(','),
    /** Upload one picture for a step; `done(path)` is called when it is on the server. */
    pickStepPicture: (done) => { stepDone = done; pick(stepInput); },
    /** Set the main picture to a path the server already has (a draft's picture). */
    setMain: (path) => { if (main) setPreview(main, null); main = make(path); paint(); },
    /** The done items, for keeping the form across a trip to the login page. */
    state: () => ({
      image: main && main.status === 'done' ? { value: main.value, ref: main.ref, generated: !!main.generated } : null,
      images: more.filter((x) => x.status === 'done').map((x) => ({ value: x.value, ref: x.ref })),
      source_images: orig.filter((x) => x.status === 'done').map((x) => ({ value: x.value, ref: x.ref })),
    }),
    /** Put the done items back (a parked form), or fill from a draft; `source_images` may be paths or `{ value, ref }`. */
    restore: (st) => {
      if (!st) return;
      for (const x of [main, ...more, ...orig]) if (x) { if (x.controller) x.controller.abort(); setPreview(x, null); }
      const back = (x) => { if (typeof x === 'string') x = { value: x }; const it = make(x.value); if (x.ref) it.ref = x.ref; if (x.generated) it.generated = true; return it; };
      main = st.image ? back(st.image) : null;
      more = (st.images || []).map(back);
      orig = (Array.isArray(st.source_images) ? st.source_images : []).filter((x) => isPicturePath(typeof x === 'string' ? x : x && x.value)).map(back);
      paint();
    },
    /** Called when the form is locked or unlocked by a save. */
    repaint: paint,
    /** The editor is gone: free the local previews of pictures that were still uploading or failed. */
    dispose: () => { for (const x of [main, ...more, ...orig, ...steps]) if (x) setPreview(x, null); },
  };
}
