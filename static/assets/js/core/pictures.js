// Recipe pictures (docs/IMAGES.md), shared by the home cards, the recipe page, cook mode,
// the editor and Add from a picture:
// - picture(): an <img> in a frame that keeps its space while loading (width/height or a fixed
//   aspect ratio), fades in, and is replaced by a quiet placeholder when it fails to load;
// - placeholder(): the designed stand-in for a recipe without a picture;
// - openLightbox(): a dialog with the large picture, Previous/Next (buttons, arrow keys, swipe),
//   a counter and the caption; Escape closes, focus returns;
// - decodePicture(), canvasToBlob(), blobToBase64(): the picture code of Add from a picture;
// - preparePicture(): a recipe picture made ready in the browser (full picture and thumbnail
//   within the server's limits), uploadPicture(): POST /api/images with progress and cancel.
// Nothing from a recipe is inserted as HTML; URLs come from the API's reference objects.

import { el, setKids, vh } from './dom.js';
import { icon } from './icons.js';
import * as state from './state.js';
import { dialog, button } from './ui.js';

/** A repository picture path (anything else in `image`/`images` is "external"). */
export const PICTURE_PATH_RE = /^images\/[0-9a-f]{2}\/[0-9a-f]{64}\.(jpg|png|webp)$/;
export const isPicturePath = (v) => typeof v === 'string' && PICTURE_PATH_RE.test(v);

/** The discreet label of a kept AI picture (recipe hero, lightbox, editor; docs/IMAGES.md). */
export const GEN_LABEL = 'Picture made by AI';

/**
 * A reference object for a path the UI knows only by name (a fresh upload, `draft.image`).
 * @param {string} path
 * @param {{ thumb?: string|null, width?: number|null, height?: number|null }} [extra]
 * @returns {{ path: string, url: string, thumb_url: string|null, width: number|null, height: number|null }}
 */
export function refFromPath(path, extra = {}) {
  return { path, url: '/' + path, thumb_url: extra.thumb ? '/' + extra.thumb : null, width: extra.width ?? null, height: extra.height ?? null };
}

/**
 * The quiet stand-in for a recipe without a picture (or one that failed to load): a soft panel
 * with the first letter of the title in the display serif, or the steam mark without a title.
 * Decorative: hidden from screen readers (the title is said elsewhere).
 * @param {{ title?: string|null, class?: string }} [opts]
 * @returns {HTMLSpanElement}
 */
export function placeholder(opts = {}) {
  const letter = String(opts.title || '').trim().match(/\p{L}|\p{N}/u);
  return el('span', { class: ['pic-placeholder', opts.class], 'aria-hidden': 'true' },
    letter ? el('span', { class: 'pic-initial' }, letter[0].toUpperCase()) : icon('steam', { class: 'pic-mark' }));
}

/** The class of a frame ratio: '3 / 2' -> 'pic-r-3-2' (3:2, 4:3 and 1:1 exist in pictures.css). */
const ratioClass = (r) => (r ? 'pic-r-' + String(r).replace(/\s+/g, '').replace('/', '-') : null);

/**
 * A picture in a frame. The frame has a fixed aspect ratio (`ratio`, e.g. '3 / 2', with
 * object-fit: cover) or the picture's own one from width/height, so nothing shifts while it loads;
 * the frame shows a soft fill until the picture has arrived. A picture that fails to load is
 * replaced by placeholder({ title }) — never a broken-image icon.
 *
 * With `sizes` (how wide the picture is shown), the browser chooses between the two files the
 * server has, the thumbnail and the full picture (`srcset`, see srcsetOf()); `src` stays the one
 * `thumb` names. `lazy: false` loads it at once; `priority: 'high'` also asks for it before other
 * pictures (the first cards of Home, the recipe's main picture).
 * @param {{ url: string, thumb_url?: string|null, width?: number|null, height?: number|null }} ref
 * @param {{ alt?: string, thumb?: boolean, lazy?: boolean, priority?: 'high'|null, ratio?: string|null, fit?: 'cover'|'contain', title?: string|null, class?: string, sizes?: string }} [opts]
 * @returns {HTMLSpanElement} the frame (`.pic`), with `.img` the <img>
 */
export function picture(ref, opts = {}) {
  const src = opts.thumb ? (ref.thumb_url || ref.url) : ref.url;
  const srcset = opts.sizes ? srcsetOf(ref) : null;
  // a fixed frame (class per ratio: no style attributes under the CSP), or the picture's own shape
  // from its width/height attributes
  // a picture asked for first (the first cards of Home, the recipe's main picture: the largest
  // paint) is shown as it arrives, without the fade (`pic-eager`, css/pictures.css)
  const frame = el('span', { class: ['pic', opts.class, opts.fit === 'contain' && 'pic-contain', ratioClass(opts.ratio) || 'pic-natural', !opts.ratio && !(ref.width && ref.height) && 'pic-free', opts.priority === 'high' && 'pic-eager'] });
  const img = el('img', {
    alt: opts.alt ?? '', decoding: 'async', loading: opts.lazy === false ? null : 'lazy',
    fetchpriority: opts.priority === 'high' ? 'high' : null,
    width: ref.width ? String(ref.width) : null, height: ref.height ? String(ref.height) : null,
    sizes: srcset ? opts.sizes : null,
  });
  // srcset before src, so the browser does not start loading src first
  if (srcset) img.srcset = srcset;
  img.addEventListener('load', () => frame.classList.add('is-loaded'), { once: true });
  img.addEventListener('error', () => {
    frame.classList.add('is-failed');
    img.replaceWith(placeholder({ title: opts.title }));
    if (img.alt) frame.append(vh(img.alt + ' (the picture could not be loaded)'));
  }, { once: true });
  img.src = src;
  // already in the browser's memory cache: shown at once, without waiting for the load event
  if (img.complete && img.naturalWidth > 0) frame.classList.add('is-loaded');
  frame.append(img);
  frame.img = img;
  return frame;
}

/**
 * The `srcset` of a picture: its thumbnail and the full picture, each with its width, or null when
 * there is no thumbnail or the full picture's width is unknown (then only `src` is used). These are
 * the only two files the server has (docs/IMAGES.md). The thumbnail's width is not in the API: a
 * thumbnail's longest side is at most 480px (PICTURE_SIZES.thumbSide, src/imagegen.rs), so it is
 * that side scaled to the picture's shape. A thumbnail made smaller to fit its byte limit is
 * narrower than said; the browser then shows it a little softer, as every card did before.
 * @param {{ url: string, thumb_url?: string|null, width?: number|null, height?: number|null }} ref
 * @returns {string|null}
 */
export function srcsetOf(ref) {
  if (!ref || !ref.thumb_url || !ref.url || !(ref.width > 0) || !(ref.height > 0)) return null;
  const long = Math.max(ref.width, ref.height);
  const thumbW = Math.max(1, Math.round(ref.width * Math.min(1, PICTURE_SIZES.thumbSide / long)));
  // a picture no larger than a thumbnail: the full picture is all there is to choose
  if (thumbW >= ref.width) return null;
  return `${ref.thumb_url} ${thumbW}w, ${ref.url} ${ref.width}w`;
}

/**
 * picture() when there is a reference, otherwise a frame of the same shape holding
 * placeholder({ title }), so a grid of pictures and placeholders stays even.
 * @param {object|null} ref
 * @param {Parameters<typeof picture>[1]} [opts]
 * @returns {HTMLSpanElement}
 */
export function pictureFrame(ref, opts = {}) {
  if (ref && ref.url) return picture(ref, opts);
  return el('span', { class: ['pic', 'pic-none', opts.class, ratioClass(opts.ratio) || 'pic-r-3-2'] }, placeholder({ title: opts.title }));
}

// ---- lightbox --------------------------------------------------------------------------------

const SWIPE_MIN_PX = 50;

/**
 * Open the lightbox: the large picture (contained, never cropped), Previous/Next buttons, the
 * arrow keys and horizontal swipes, "2 of 5", the caption, Escape or Close to leave (focus
 * returns to the control that opened it).
 * @param {Array<{ ref: object, alt: string, caption?: string }>} items
 * @param {number} [index]
 * @param {{ title?: string }} [opts] the dialog's heading (e.g. the recipe title)
 * @returns {ReturnType<typeof dialog>|null}
 */
export function openLightbox(items, index = 0, opts = {}) {
  if (!items || !items.length) return null;
  let at = Math.max(0, Math.min(items.length - 1, index));
  const stage = el('div', { class: 'lightbox-stage' });
  const caption = el('p', { class: 'lightbox-caption' });
  const count = el('p', { class: 'lightbox-count', 'aria-live': 'polite', 'aria-atomic': 'true' });
  const many = items.length > 1;
  const prev = button({ label: 'Previous picture', icon: 'chevron-left', iconOnly: true, class: 'lightbox-prev', onClick: () => go(at - 1) });
  const next = button({ label: 'Next picture', icon: 'chevron-right', iconOnly: true, class: 'lightbox-next', onClick: () => go(at + 1) });
  const bar = el('div', { class: 'lightbox-bar' }, many ? prev : null, el('div', { class: 'lightbox-text' }, caption, many ? count : null), many ? next : null);
  const ctl = dialog({ title: opts.title || 'Pictures', body: [stage, bar], class: 'lightbox', closeLabel: 'Close pictures', initialFocus: null });

  function paint() {
    const it = items[at];
    const pic = picture(it.ref, { alt: it.alt, lazy: false, fit: 'contain', title: opts.title, class: 'lightbox-pic' });
    pic.img.draggable = false; // a swipe must not start the browser's own picture drag
    setKids(stage, pic);
    caption.textContent = it.caption || '';
    caption.hidden = !it.caption;
    if (many) {
      count.textContent = `${at + 1} of ${items.length}`;
      prev.disabled = at === 0;
      next.disabled = at === items.length - 1;
    }
  }
  function go(i) {
    const to = Math.max(0, Math.min(items.length - 1, i));
    if (to === at) return;
    const had = document.activeElement;
    at = to;
    paint();
    // keep the keyboard on a button that still works
    if (had === prev && prev.disabled) next.focus();
    else if (had === next && next.disabled) prev.focus();
  }
  ctl.el.addEventListener('keydown', (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key === 'ArrowLeft') { e.preventDefault(); go(at - 1); }
    else if (e.key === 'ArrowRight') { e.preventDefault(); go(at + 1); }
    else if (e.key === 'Home') { e.preventDefault(); go(0); }
    else if (e.key === 'End') { e.preventDefault(); go(items.length - 1); }
  });
  let start = null;
  stage.addEventListener('pointerdown', (e) => { start = e.isPrimary ? { x: e.clientX, y: e.clientY, id: e.pointerId } : null; });
  stage.addEventListener('pointerup', (e) => {
    if (!start || e.pointerId !== start.id) return;
    const dx = e.clientX - start.x, dy = e.clientY - start.y;
    start = null;
    if (Math.abs(dx) >= SWIPE_MIN_PX && Math.abs(dx) > 1.5 * Math.abs(dy)) go(at + (dx < 0 ? 1 : -1));
  });
  stage.addEventListener('pointercancel', () => { start = null; });
  paint();
  (many ? (next.disabled ? prev : next) : ctl.el.querySelector('.dialog-close'))?.focus();
  return ctl;
}

/**
 * A thumbnail button that opens a picture large. The button's name is the picture's alt text
 * plus "show larger".
 * @param {object} ref picture reference
 * `sizes` (how wide it is shown) lets the browser choose between the thumbnail and the full picture.
 * @param {{ alt: string, onOpen: () => void, ratio?: string, class?: string, title?: string|null, thumb?: boolean, lazy?: boolean, sizes?: string }} opts
 * @returns {HTMLButtonElement}
 */
export function pictureButton(ref, opts) {
  const b = el('button', { type: 'button', class: ['pic-btn', opts.class], 'aria-label': `${opts.alt}, show larger` },
    picture(ref, { alt: opts.alt, thumb: opts.thumb !== false, lazy: opts.lazy, ratio: opts.ratio || '4 / 3', title: opts.title, sizes: opts.sizes }));
  b.addEventListener('click', opts.onOpen);
  return b;
}

// ---- preparing and uploading (picture code shared with Add from a picture) --------------------

/** Decode a picture file into something drawImage() takes, honouring EXIF orientation. */
export async function decodePicture(file) {
  if (window.createImageBitmap) {
    try { return await createImageBitmap(file, { imageOrientation: 'from-image' }); } catch { /* try plain */ }
    try { return await createImageBitmap(file); } catch { /* try <img> */ }
  }
  return await new Promise((resolve, reject) => {
    const url = URL.createObjectURL(file);
    const img = new Image();
    img.onload = () => { URL.revokeObjectURL(url); resolve(img); };
    img.onerror = () => { URL.revokeObjectURL(url); reject(new Error('undecodable')); };
    img.src = url;
  });
}

/** A Blob as base64 without the data: prefix. */
export const blobToBase64 = (blob) => new Promise((resolve, reject) => {
  const r = new FileReader();
  r.onload = () => { const s = String(r.result); resolve(s.slice(s.indexOf(',') + 1)); };
  r.onerror = () => reject(r.error || new Error('read failed'));
  r.readAsDataURL(blob);
});

/** canvas.toBlob() as a Promise (resolves null when the browser cannot encode). */
export const canvasToBlob = (c, type, q) => new Promise((resolve) => c.toBlob(resolve, type, q));

/** The browser's sizes for recipe pictures (docs/IMAGES.md). */
export const PICTURE_SIZES = Object.freeze({ fullSide: 1600, fullQuality: 0.85, thumbSide: 480, thumbQuality: 0.8 });

/** The picture limits from GET /api/me `images` (defaults when the server sends none). */
export const pictureLimits = () => state.getSession().images || state.IMAGE_DEFAULTS;

/** Draw `pic` scaled to fit `side` and encode it as JPEG, lowering size and quality until it fits `max`. */
async function encodeWithin(pic, side, quality, max) {
  const w = pic.width, h = pic.height, long = Math.max(w, h);
  let s = Math.min(side, long), q = quality;
  for (let i = 0; i < 5; i++) {
    const k = s / long;
    const c = document.createElement('canvas');
    c.width = Math.max(1, Math.round(w * k)); c.height = Math.max(1, Math.round(h * k));
    const g = c.getContext('2d');
    g.fillStyle = '#fff'; g.fillRect(0, 0, c.width, c.height); // transparent areas become white, not black
    g.drawImage(pic, 0, 0, c.width, c.height);
    const blob = await canvasToBlob(c, 'image/jpeg', q);
    if (blob && blob.size <= max) return { blob, width: c.width, height: c.height };
    s = Math.round(s * 0.8); q = Math.max(0.6, q - 0.08);
  }
  return null;
}

/**
 * Make one picture ready for POST /api/images: the full picture (longest side 1600px, JPEG about
 * 0.85; a PNG or WebP already that small and under the limit is kept as it is; JPEGs are always
 * re-encoded, which also drops their location data) and a thumbnail (longest side 480px, JPEG
 * about 0.8), both within the limits.
 * @param {File|Blob} file
 * @param {{ max_bytes: number, max_thumb_bytes: number, types: string[] }} [limits]
 * @returns {Promise<{ name: string, media_type: string, data: string, bytes: number, width: number, height: number,
 *   thumb: { media_type: string, data: string, bytes: number }, previewUrl: string }>} rejects with a plain-language Error
 */
export async function preparePicture(file, limits = pictureLimits()) {
  const name = file.name || 'The pasted picture';
  const type = String(file.type || '').toLowerCase();
  const types = limits.types || state.IMAGE_DEFAULTS.types;
  if (!types.includes(type)) {
    const names = types.map((t) => ({ 'image/jpeg': 'JPEG', 'image/png': 'PNG', 'image/webp': 'WebP' }[t] || t));
    throw new Error(`${name} cannot be used: only ${names.join(', ')} pictures can be added${type ? ` (this file is ${type})` : ''}.`);
  }
  let pic;
  try { pic = await decodePicture(file); } catch { throw new Error(`${name} could not be opened as a picture.`); }
  try {
    let full;
    const long = Math.max(pic.width, pic.height);
    if (type !== 'image/jpeg' && long <= PICTURE_SIZES.fullSide && file.size <= limits.max_bytes) full = { blob: file, width: pic.width, height: pic.height, type };
    else {
      const enc = await encodeWithin(pic, PICTURE_SIZES.fullSide, PICTURE_SIZES.fullQuality, limits.max_bytes);
      if (!enc) throw new Error(`${name} is too large, even after making it smaller.`);
      full = { ...enc, type: 'image/jpeg' };
    }
    const th = await encodeWithin(pic, PICTURE_SIZES.thumbSide, PICTURE_SIZES.thumbQuality, limits.max_thumb_bytes);
    if (!th) throw new Error(`${name} could not be made into a thumbnail.`);
    return {
      name, media_type: full.type, data: await blobToBase64(full.blob), bytes: full.blob.size, width: full.width, height: full.height,
      thumb: { media_type: 'image/jpeg', data: await blobToBase64(th.blob), bytes: th.blob.size },
      previewUrl: URL.createObjectURL(th.blob),
    };
  } finally {
    if (pic.close) pic.close();
  }
}

/**
 * Upload a prepared picture: POST /api/images `{ media_type, data, thumb }` with the CSRF token.
 * Resolves to the server's answer `{ path, thumb, bytes, width, height, pending }`; rejects like
 * api() (an Error with `status`, `code`, `data`; `aborted: true` when cancelled). XMLHttpRequest
 * because fetch() cannot report upload progress.
 * @param {{ media_type: string, data: string, thumb?: { media_type: string, data: string } }} p
 * @param {{ signal?: AbortSignal, onProgress?: (fraction: number) => void }} [opts]
 * @returns {Promise<{ path: string, thumb: string|null, bytes: number, width: number|null, height: number|null, pending: boolean }>}
 */
export function uploadPicture(p, opts = {}) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open('POST', '/api/images');
    xhr.setRequestHeader('content-type', 'application/json');
    const token = state.csrf();
    if (token) xhr.setRequestHeader('x-csrf-token', token);
    // as in core/api.js: a change without a session must not look like another site's form
    xhr.setRequestHeader('x-requested-with', 'simmer-ui');
    const fail = (msg, status, data, extra = {}) => { const e = new Error(msg); e.status = status; e.code = data?.error?.code || null; e.data = data; Object.assign(e, extra); reject(e); };
    xhr.upload.addEventListener('progress', (e) => { if (e.lengthComputable && opts.onProgress) opts.onProgress(e.loaded / e.total); });
    xhr.addEventListener('load', () => {
      let data = null;
      try { data = xhr.responseText ? JSON.parse(xhr.responseText) : null; } catch { /* not JSON */ }
      state.setConnection('ok');
      if (xhr.status >= 200 && xhr.status < 300 && data && data.path) { if (opts.onProgress) opts.onProgress(1); resolve(data); }
      else fail(data?.error?.message || xhr.statusText || ('HTTP ' + xhr.status), xhr.status, data);
    });
    xhr.addEventListener('error', () => {
      state.setConnection(navigator.onLine === false ? 'offline' : 'unreachable');
      fail('The server could not be reached (network error).', 0, null);
    });
    xhr.addEventListener('abort', () => fail('Cancelled.', 0, null, { aborted: true }));
    if (opts.signal) {
      if (opts.signal.aborted) { fail('Cancelled.', 0, null, { aborted: true }); return; }
      opts.signal.addEventListener('abort', () => xhr.abort(), { once: true });
    }
    const body = { media_type: p.media_type, data: p.data };
    if (p.thumb) body.thumb = { media_type: p.thumb.media_type, data: p.thumb.data };
    xhr.send(JSON.stringify(body));
  });
}
