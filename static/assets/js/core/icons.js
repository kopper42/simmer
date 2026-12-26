// One small set of inline SVG stroke icons: 24px box, 1.75 stroke, currentColor (stroke width
// and size come from the `.icon` class in components.css). Built with createElementNS from the
// fixed path data below; never from strings at run time.

import { svgEl } from './dom.js';

// name -> list of [tag, attributes]
const P = (d) => ['path', { d }];
const C = (cx, cy, r, fill) => ['circle', { cx, cy, r, ...(fill ? { fill: 'currentColor', stroke: 'none' } : {}) }];
const DEFS = {
  search: [C(11, 11, 6.5), P('M16 16l4.5 4.5')],
  plus: [P('M12 5v14M5 12h14')],
  minus: [P('M5 12h14')],
  user: [C(12, 8, 4), P('M4.5 20.5c0-4 3.4-6.5 7.5-6.5s7.5 2.5 7.5 6.5')],
  servings: [C(9, 8.5, 3.5), P('M2.5 20c0-3.6 2.9-6 6.5-6s6.5 2.4 6.5 6'), P('M15.5 5.3a3.2 3.2 0 0 1 0 6.4'), P('M17.5 14.3c2.4.6 4 2.6 4 5.7')],
  more: [C(5.5, 12, 1.4, true), C(12, 12, 1.4, true), C(18.5, 12, 1.4, true)],
  menu: [P('M4 7h16M4 12h16M4 17h16')],
  back: [P('M19 12H5'), P('M11 6l-6 6 6 6')],
  close: [P('M6 6l12 12M18 6L6 18')],
  check: [P('M5 12.5l4.5 4.5L19 7')],
  palette: [P('M12 3.5a8.5 8.5 0 1 0 0 17c1.1 0 1.8-.8 1.8-1.7 0-.5-.2-.9-.5-1.2-.3-.3-.5-.7-.5-1.2 0-.9.8-1.7 1.7-1.7h2.1a3.9 3.9 0 0 0 3.9-3.9c0-4-3.8-7.3-8.5-7.3z'), C(7.8, 11.5, 1.2, true), C(10.2, 7.7, 1.2, true), C(14.6, 7.9, 1.2, true)],
  clock: [C(12, 12, 8.5), P('M12 7.5V12l3 2')],
  edit: [P('M4 20h4L19 9a2.83 2.83 0 0 0-4-4L4 16v4z'), P('M13.5 6.5l4 4')],
  trash: [P('M4 7h16'), P('M9.5 7V4.5h5V7'), P('M6 7l1 12.5h10L18 7'), P('M10 11v5.5M14 11v5.5')],
  download: [P('M12 4v11'), P('M7 10l5 5 5-5'), P('M5 20h14')],
  print: [P('M7 9V4h10v5'), P('M7 17H4.5a1 1 0 0 1-1-1v-6a1 1 0 0 1 1-1h15a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H17'), P('M7 14h10v6H7z')],
  link: [P('M10 14a4 4 0 0 0 5.66 0l3-3a4 4 0 0 0-5.66-5.66l-1 1'), P('M14 10a4 4 0 0 0-5.66 0l-3 3a4 4 0 0 0 5.66 5.66l1-1')],
  phone: [['rect', { x: 7, y: 2.5, width: 10, height: 19, rx: 2.2 }], P('M11 18.5h2')],
  external: [P('M14 4h6v6'), P('M20 4l-9 9'), P('M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5')],
  camera: [P('M4 8h3l2-3h6l2 3h3a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V9a1 1 0 0 1 1-1z'), C(12, 13.5, 3.5)],
  image: [['rect', { x: 3, y: 4, width: 18, height: 16, rx: 2 }], C(9, 9.5, 1.5), P('M21 16l-5-5-9 9')],
  text: [P('M4 6h16M4 10.5h16M4 15h10M4 19.5h13')],
  globe: [C(12, 12, 9), P('M3 12h18'), P('M12 3c2.4 2.6 3.7 5.6 3.7 9s-1.3 6.4-3.7 9c-2.4-2.6-3.7-5.6-3.7-9S9.6 5.6 12 3z')],
  keyboard: [['rect', { x: 2.5, y: 6, width: 19, height: 12, rx: 2 }], P('M6.5 10h.01M9.5 10h.01M12.5 10h.01M15.5 10h.01M17.5 10h.01M7.5 14h9')],
  pencil: [P('M15 4.5l4.5 4.5L9 19.5H4.5V15z'), P('M13 6.5l4.5 4.5')],
  scale: [P('M12 4v16M8 20h8M5 7h14'), P('M5 7l-2.75 6.5a2.9 2.9 0 0 0 5.5 0z'), P('M19 7l-2.75 6.5a2.9 2.9 0 0 0 5.5 0z')],
  chat: [P('M5 5h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-8l-5 4v-4H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z')],
  'chat-new': [P('M5 5h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-8l-5 4v-4H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z'), P('M12 8v6M9 11h6')],
  play: [P('M7.5 5.5v13l10.5-6.5z')],
  pause: [P('M8.5 5.5v13M15.5 5.5v13')],
  timer: [C(12, 13.5, 7.5), P('M12 9.5v4l2.5 2'), P('M9.5 2.5h5M12 2.5V6'), P('M18.5 6.5l1.5-1.5')],
  warning: [P('M12 3.8L21.5 20h-19z'), P('M12 10v4.5'), P('M12 17.4h.01')],
  info: [C(12, 12, 9), P('M12 11v6'), P('M12 7.6h.01')],
  'check-circle': [C(12, 12, 9), P('M8 12.5l2.7 2.7L16 9.5')],
  alert: [C(12, 12, 9), P('M12 7.5V13'), P('M12 16.5h.01')],
  'chevron-down': [P('M6 9l6 6 6-6')],
  'chevron-up': [P('M6 15l6-6 6 6')],
  'chevron-left': [P('M15 6l-6 6 6 6')],
  'chevron-right': [P('M9 6l6 6-6 6')],
  steam: [P('M7 19.5c-1.9-2.2-1.9-4.3 0-6.5s1.9-4.3 0-6.5'), P('M12 21c-1.9-2.5-1.9-5 0-7.5s1.9-5 0-7.5'), P('M17 19.5c-1.9-2.2-1.9-4.3 0-6.5s1.9-4.3 0-6.5')],
  settings: [P('M4 7h9.5M18.5 7H20M4 17h1.5M10.5 17H20'), C(16, 7, 2.5), C(8, 17, 2.5)],
  book: [P('M5 5.5A2.5 2.5 0 0 1 7.5 3H19v15H7.5A2.5 2.5 0 0 0 5 20.5z'), P('M5 20.5A2.5 2.5 0 0 1 7.5 18H19v3H7.5')],
  key: [C(8, 15.5, 4), P('M11 12.5L20 3.5'), P('M16.5 7l2.5 2.5'), P('M14 9.5l2 2')],
  upload: [P('M12 15V4'), P('M7 9l5-5 5 5'), P('M5 20h14')],
  logout: [P('M9.5 4H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h3.5'), P('M15.5 8l4 4-4 4'), P('M19.5 12H10')],
  login: [P('M14.5 4H18a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-3.5'), P('M9.5 8l4 4-4 4'), P('M13.5 12H4')],
  refresh: [P('M19.5 11.5a7.5 7.5 0 1 0-2.2 5.3'), P('M20 4.5v6h-6')],
  file: [P('M6.5 3h7.5l4.5 4.5V21h-12z'), P('M14 3v4.5h4.5')],
  copy: [['rect', { x: 9, y: 9, width: 11, height: 11, rx: 2 }], P('M5 15h-.5A1.5 1.5 0 0 1 3 13.5v-9A1.5 1.5 0 0 1 4.5 3h9A1.5 1.5 0 0 1 15 4.5V5')],
  eye: [P('M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z'), C(12, 12, 3)],
  heading: [P('M6 4.5v15M18 4.5v15M6 12h12')],
  note: [P('M5 4h14v11l-5 5H5z'), P('M14 20v-5h5')],
  leaf: [P('M5 19.5C5 11 11 5 20 4.5c0 9-6 15-14.5 15'), P('M5 19.5l7.5-7.5')],
  pot: [P('M3.5 10h17'), P('M5 10v7a3 3 0 0 0 3 3h8a3 3 0 0 0 3-3v-7'), P('M2 10h1.5M20.5 10H22'), P('M9 4.5v2.5M12 3.5V7M15 4.5v2.5')],
  offline: [P('M7 18.5a4.5 4.5 0 0 1-.9-8.9A6 6 0 0 1 17.6 9a4 4 0 0 1 .4 7.9'), P('M3.5 3.5l17 17')],
  list: [P('M9 6h11M9 12h11M9 18h11'), P('M4.5 6h.01M4.5 12h.01M4.5 18h.01')],
  home: [P('M3.5 11L12 4l8.5 7'), P('M6 9.5V20h4.5v-5.5h3V20H18V9.5')],
  calendar: [['rect', { x: 3.5, y: 5, width: 17, height: 15.5, rx: 2 }], P('M3.5 10h17'), P('M8 3v4M16 3v4')],
  // a shopping cart: the shopping lists
  cart: [P('M2.5 4h2.6l2.2 10.2a1.5 1.5 0 0 0 1.5 1.2h8.6a1.5 1.5 0 0 0 1.5-1.1L20.5 8H6.2'), C(9.5, 19.5, 1.4), C(17, 19.5, 1.4)],
  // the cart with a plus at its opened corner: put something on a shopping list ("Add to list").
  // The plain cart goes to the lists; the two are side by side on a recipe page.
  'cart-plus': [P('M2.5 4h2.6l2.2 10.2a1.5 1.5 0 0 0 1.5 1.2h8.6a1.5 1.5 0 0 0 1.5-1.1l.75-2.9'), P('M6.2 8h6.6'), C(9.5, 19.5, 1.4), C(17, 19.5, 1.4), P('M18.2 2.6v6.4M15 5.8h6.4')],
  // two ticked rows: choose several things from a list (Home's "Select recipes")
  select: [P('M3.5 7l2 2 3.5-4'), P('M12.5 7h8'), P('M3.5 16.5l2 2 3.5-4'), P('M12.5 16.5h8')],
  // a pantry jar (lid, shoulders, a label band): a staple, a food the household always has
  jar: [['rect', { x: 7.5, y: 3, width: 9, height: 3.5, rx: 1 }], P('M8.5 6.5c0 1.5-2 2-2 4.2V19a2 2 0 0 0 2 2h7a2 2 0 0 0 2-2v-8.3c0-2.2-2-2.7-2-4.2'), P('M6.5 12.5h11M6.5 16.5h11')],
  // up and down arrows: move an item in an order
  'arrow-up': [P('M12 19V5'), P('M6 11l6-6 6 6')],
  'arrow-down': [P('M12 5v14'), P('M6 13l6 6 6-6')],
  // six dots, two by three: a handle to drag something into another place in an order
  grip: [C(9, 6, 1.4, true), C(15, 6, 1.4, true), C(9, 12, 1.4, true), C(15, 12, 1.4, true), C(9, 18, 1.4, true), C(15, 18, 1.4, true)],
  // one recipe branching into another: a variation
  fork: [C(6.5, 5, 2), C(17.5, 5, 2), C(12, 19, 2), P('M6.5 7v1.5a3 3 0 0 0 3 3h5a3 3 0 0 0 3-3V7'), P('M12 11.5V17')],
  // two opposed arrows: use one thing instead of another (substitute an ingredient)
  swap: [P('M4 8h14'), P('M14 4l4 4-4 4'), P('M20 16H6'), P('M10 12l-4 4 4 4')],
  // three joined points: send something to someone (More > Share on the recipe page)
  share: [C(17.5, 5.5, 2.5), C(6.5, 12, 2.5), C(17.5, 18.5, 2.5), P('M8.7 10.7l6.6-3.9M8.7 13.3l6.6 3.9')],
  // a box open at the top with an arrow out of it: the Share button of iPhone and iPad (the steps
  // of "Install app" there, views/install.js; `share` above is the glyph Simmer uses itself)
  'share-ios': [P('M8.5 9.5H7a1.5 1.5 0 0 0-1.5 1.5v8A1.5 1.5 0 0 0 7 20.5h10a1.5 1.5 0 0 0 1.5-1.5v-8A1.5 1.5 0 0 0 17 9.5h-1.5'), P('M12 3v11'), P('M8.5 6.5L12 3l3.5 3.5')],
  // a rounded square with a plus: "Add to Home Screen" of iPhone and iPad (views/install.js)
  'add-square': [['rect', { x: 4, y: 4, width: 16, height: 16, rx: 3.5 }], P('M12 8.5v7M8.5 12h7')],
  // three lines that narrow: filters (Home's Filters button on a phone)
  filter: [P('M4 6.5h16'), P('M7 12h10'), P('M10 17.5h4')],
  grid: [['rect', { x: 4, y: 4, width: 6.5, height: 6.5, rx: 1.5 }], ['rect', { x: 13.5, y: 4, width: 6.5, height: 6.5, rx: 1.5 }], ['rect', { x: 4, y: 13.5, width: 6.5, height: 6.5, rx: 1.5 }], ['rect', { x: 13.5, y: 13.5, width: 6.5, height: 6.5, rx: 1.5 }]],
};
// The same thing has the same name everywhere; these aliases keep call sites readable.
const ALIASES = { variation: 'fork', people: 'servings', cook: 'play', ask: 'chat', balance: 'scale', ingredient: 'leaf', staple: 'jar', cookware: 'pot', section: 'heading', 'arrow-left': 'back', x: 'close', ok: 'check-circle', error: 'alert', library: 'book', substitute: 'swap' };

/** Every icon name (aliases included), sorted. */
export const ICON_NAMES = [...Object.keys(DEFS), ...Object.keys(ALIASES)].sort();

/**
 * An inline SVG icon. Decorative by default (`aria-hidden="true"`); pass `label` only when the
 * icon alone carries meaning (it then gets `role="img"` and `aria-label`). For icon-only buttons
 * put the accessible name on the button (`aria-label`), not on the icon.
 * @param {string} name one of ICON_NAMES
 * `fill: true` fills the shape faintly (`.icon-fill`), for a filled variant such as the jar of the
 * staples heading.
 * @param {{ label?: string, class?: string, size?: 'sm'|'lg'|'xl', fill?: boolean }} [opts]
 * @returns {SVGSVGElement}
 */
export function icon(name, opts = {}) {
  const def = DEFS[ALIASES[name] || name];
  if (!def) throw new Error('icon(): unknown icon ' + name);
  const cls = ['icon', opts.size ? 'icon-' + opts.size : '', opts.fill ? 'icon-fill' : '', opts.class || ''].filter(Boolean).join(' ');
  const svg = svgEl('svg', {
    class: cls, viewBox: '0 0 24 24', width: 24, height: 24, focusable: 'false',
    'data-icon': ALIASES[name] || name,
    ...(opts.label ? { role: 'img', 'aria-label': opts.label } : { 'aria-hidden': 'true' }),
  }, ...def.map(([tag, attrs]) => svgEl(tag, attrs)));
  return svg;
}
