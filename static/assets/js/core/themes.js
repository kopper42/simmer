// Colour themes (docs/UI_HANDBOOK.md): six palettes, each light and dark, and a mode (match
// device / light / dark). The choice lives on <html> as data-palette and data-theme (the palette
// CSS reads them) and in localStorage["simmer-theme"]: a choice of this browser, the same
// logged in or out, never sent to the server. /assets/js/theme-boot.js applies the stored choice
// before the first paint; this module applies changes afterwards.

/** The palettes, in the order the picker shows them. Keep the ids in step with theme-boot.js. */
export const THEMES = Object.freeze([
  { id: 'paprika', name: 'Paprika', blurb: 'Warm paper with a rust accent' },
  { id: 'sage', name: 'Sage', blurb: 'Soft green-grey paper with an herb-green accent' },
  { id: 'saffron', name: 'Saffron', blurb: 'Cream with a golden amber accent' },
  { id: 'blueberry', name: 'Blueberry', blurb: 'Cool grey-white with a deep blue accent' },
  { id: 'plum', name: 'Plum', blurb: 'Pale blush with an aubergine accent' },
  { id: 'charcoal', name: 'Charcoal', blurb: 'Neutral greys with no tint' },
].map(Object.freeze));

/** The modes: follow the device, or force light or dark. */
export const MODES = Object.freeze([
  Object.freeze({ id: 'auto', name: 'Match device' }),
  Object.freeze({ id: 'light', name: 'Light' }),
  Object.freeze({ id: 'dark', name: 'Dark' }),
]);

export const DEFAULT_THEME = Object.freeze({ palette: 'paprika', mode: 'auto' });
const KEY = 'simmer-theme';
const PALETTE_IDS = THEMES.map((t) => t.id);
const MODE_IDS = MODES.map((m) => m.id);

/**
 * A complete, known theme from anything: an unknown or missing palette is Paprika, an unknown or
 * missing mode is auto.
 * @param {any} t
 * @returns {{ palette: string, mode: 'auto'|'light'|'dark' }}
 */
export function normalizeTheme(t) {
  const o = t && typeof t === 'object' ? t : {};
  return {
    palette: PALETTE_IDS.includes(o.palette) ? o.palette : DEFAULT_THEME.palette,
    mode: MODE_IDS.includes(o.mode) ? o.mode : DEFAULT_THEME.mode,
  };
}

/** The stored choice, or null when there is none (missing, unreadable or nothing valid in it). */
function readStored() {
  try {
    const v = JSON.parse(localStorage.getItem(KEY));
    if (v && typeof v === 'object' && (PALETTE_IDS.includes(v.palette) || MODE_IDS.includes(v.mode))) return normalizeTheme(v);
  } catch { /* defaults */ }
  return null;
}

function writeStored(t) {
  try { localStorage.setItem(KEY, JSON.stringify({ palette: t.palette, mode: t.mode })); } catch { /* this browser keeps nothing */ }
}

// The user's theme as last applied on this page (not the style guide's temporary overrides, which
// set the attributes directly). Kept here so a browser that refuses storage still knows it.
let applied = null;

/**
 * The theme in use on this device: the one applied on this page, else the stored choice, else
 * the defaults.
 * @returns {{ palette: string, mode: 'auto'|'light'|'dark' }}
 */
export function currentTheme() {
  return applied ? { ...applied } : readStored() || { ...DEFAULT_THEME };
}

/** Set <meta name="theme-color"> (both copies) to the paper colour now in use. */
function updateThemeColor() {
  const paper = getComputedStyle(document.documentElement).getPropertyValue('--paper').trim();
  if (!paper) return;
  for (const m of document.querySelectorAll('meta[name="theme-color"]')) m.setAttribute('content', paper);
}

/**
 * Apply a theme: set data-palette and data-theme on <html>, store it in this browser (unless
 * `persist: false`) and update the browser's theme colour. Fires `simmer-theme` on window.
 * @param {{ palette?: string, mode?: string }} theme
 * @param {{ persist?: boolean }} [opts]
 * @returns {{ palette: string, mode: 'auto'|'light'|'dark' }} the theme applied
 */
export function applyTheme(theme, { persist = true } = {}) {
  const t = normalizeTheme(theme);
  const root = document.documentElement;
  root.setAttribute('data-palette', t.palette);
  if (t.mode === 'auto') root.removeAttribute('data-theme');
  else root.setAttribute('data-theme', t.mode);
  if (persist) writeStored(t);
  applied = t;
  updateThemeColor();
  window.dispatchEvent(new Event('simmer-theme'));
  return t;
}

/**
 * Start the theme on this page: apply the stored choice (the boot script did the attributes;
 * this also sets the theme colour) and follow the device's light/dark switch. Called once by
 * the shell.
 */
export function initTheme() {
  applyTheme(currentTheme(), { persist: false });
  try { matchMedia('(prefers-color-scheme: dark)').addEventListener('change', updateThemeColor); } catch { /* old browser */ }
}
