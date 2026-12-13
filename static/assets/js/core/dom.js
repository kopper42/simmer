// Small DOM helpers. Rendering rule for the whole app: every piece of server or user data goes
// into the DOM as text (el() creates text nodes and sets attributes with setAttribute). The one
// exception is core/markdown.js setMarkdown(), which escapes the whole string before adding a
// fixed set of attribute-free tags.

/**
 * Create an element.
 * - `attrs.class`: a string, or an array whose falsy entries are dropped.
 * - `attrs.dataset`: an object copied into `dataset`.
 * - `attrs.on<event>` (e.g. `onclick`): must be a function; it is assigned as a property, never
 *   as an attribute (a string throws, so data can never become an inline handler).
 * - `attrs.style` throws: inline styles break the Content-Security-Policy; use a class.
 * - `true` sets an empty attribute, `false`/`null`/`undefined` leave it out, anything else is
 *   set with setAttribute (as text).
 * - `kids`: nodes, strings/numbers (become text nodes), arrays (flattened); null/undefined/false are skipped.
 * @param {string} tag
 * @param {Object<string, any>} [attrs]
 * @param {...any} kids
 * @returns {HTMLElement}
 */
export function el(tag, attrs = {}, ...kids) {
  const e = document.createElement(tag);
  setAttrs(e, attrs);
  append(e, kids);
  return e;
}

/**
 * Create an SVG element (namespace-aware; used by core/icons.js). Attributes are set with
 * setAttribute; no handlers are accepted.
 * @param {string} tag
 * @param {Object<string, string|number>} [attrs]
 * @param {...Node} kids
 * @returns {SVGElement}
 */
export function svgEl(tag, attrs = {}, ...kids) {
  const e = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k.startsWith('on')) throw new Error('svgEl(): no event handler attributes');
    if (v != null && v !== false) e.setAttribute(k, String(v));
  }
  for (const k of kids) if (k) e.append(k);
  return e;
}

function setAttrs(e, attrs) {
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === 'class') {
      const c = Array.isArray(v) ? v.filter(Boolean).join(' ') : v;
      if (c) e.className = c;
    } else if (k === 'dataset') Object.assign(e.dataset, v);
    else if (k === 'style') throw new Error('el(): inline styles are blocked by the Content-Security-Policy; use a class');
    else if (k.startsWith('on')) {
      if (typeof v === 'function') e[k] = v;
      else if (v != null) throw new Error('el(): event handler attributes must be functions');
    } else if (v === false || v == null) { /* left out */ }
    else if (v === true) e.setAttribute(k, '');
    else e.setAttribute(k, v);
  }
}

function append(node, kids) {
  for (const k of kids.flat(Infinity)) {
    if (k == null || k === false) continue;
    node.append(k.nodeType ? k : document.createTextNode(String(k)));
  }
}

/**
 * Replace a node's children; null, undefined and false are skipped (the native
 * replaceChildren would print them as the text "null"). Strings become text nodes.
 * @param {Element} node
 * @param {...any} kids
 * @returns {Element} the node
 */
export function setKids(node, ...kids) {
  node.replaceChildren(...kids.flat(Infinity).filter((k) => k != null && k !== false).map((k) => (k.nodeType ? k : document.createTextNode(String(k)))));
  return node;
}

/**
 * querySelector shorthand.
 * @param {string} sel
 * @param {ParentNode} [root=document]
 * @returns {Element|null}
 */
export const $ = (sel, root = document) => root.querySelector(sel);

/**
 * querySelectorAll as an array.
 * @param {string} sel
 * @param {ParentNode} [root=document]
 * @returns {Element[]}
 */
export const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];

/**
 * Add an event listener and get a function that removes it.
 * @param {EventTarget} target
 * @param {string} type
 * @param {Function} handler
 * @param {AddEventListenerOptions|boolean} [opts]
 * @returns {() => void}
 */
export function on(target, type, handler, opts) {
  target.addEventListener(type, handler, opts);
  return () => target.removeEventListener(type, handler, opts);
}

let idSeq = 0;
/**
 * A document-unique id for wiring labels, aria-describedby and aria-controls.
 * @param {string} [prefix='id']
 * @returns {string}
 */
export function uid(prefix = 'id') {
  idSeq += 1;
  return `${prefix}-${idSeq}`;
}

const FOCUSABLE = 'a[href], area[href], button:not([disabled]), input:not([disabled]):not([type=hidden]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"]), [contenteditable="true"]';
/**
 * The keyboard-focusable elements inside `root`, in DOM order (hidden ones excluded, and those
 * Tab skips: a negative tabIndex, like the unchosen options of a `segmented` group).
 * @param {ParentNode} root
 * @returns {HTMLElement[]}
 */
export function focusables(root) {
  return [...root.querySelectorAll(FOCUSABLE)].filter((e) => e.tabIndex >= 0 && !e.closest('[hidden], [inert]') && e.getClientRects().length > 0);
}

/**
 * Debounce: call `fn` once `ms` after the last call. The returned function has `.cancel()`
 * and `.flush()`.
 * @template {(...args: any[]) => void} F
 * @param {F} fn
 * @param {number} ms
 * @returns {F & { cancel: () => void, flush: () => void }}
 */
export function debounce(fn, ms) {
  let t = null, last = null;
  const d = (...args) => { last = args; clearTimeout(t); t = setTimeout(() => { t = null; fn(...last); }, ms); };
  d.cancel = () => { clearTimeout(t); t = null; };
  d.flush = () => { if (t) { clearTimeout(t); t = null; fn(...last); } };
  return d;
}

/**
 * A visually hidden span (still read by screen readers).
 * @param {string} text
 * @returns {HTMLSpanElement}
 */
export const vh = (text) => el('span', { class: 'vh' }, text);

/**
 * True when the user asked for reduced motion.
 * @returns {boolean}
 */
export const reducedMotion = () => window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
