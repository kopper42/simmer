// Links printed as QR codes at the foot of a printed page: under a recipe (views/recipe.js) and
// under a shopping list (views/shopping-list.js). Each code is captioned with what it opens and
// the address written out, so the paper still leads somewhere without a camera.
//
// The codes need core/qr.js and its 57 KB encoder, which no page loads with its own files: a view
// builds its figures with printLink() (the caption only), asks for the codes when the browser is
// idle (qrWhenIdle), so printing from the browser's own menu finds them in place, and its Print
// item waits for them (printWithQr). The figures are styled at the end of css/recipe.css.
import { el } from './dom.js';
import { withModule } from './ui.js';

const loadQr = () => import('./qr.js');

/** core/qr.js once loaded. */
let qrModule = null;

/**
 * One link of a printed page: `figure.print-link` with the code (when the encoder is loaded
 * already; fillQrCodes() draws it otherwise) and its caption. Put it in a `.print-only` element.
 * @param {string} url what the code encodes
 * @param {string} title what the link opens ("This recipe on Simmer")
 * @param {string} shown the address as written out under the title
 * @param {{ cls?: string, more?: Node|string|null }} [opts] a class of its own for the figure;
 *   a further line of the caption
 * @returns {HTMLElement}
 */
export function printLink(url, title, shown, { cls = null, more = null } = {}) {
  return el('figure', { class: ['print-link', cls], dataset: { qr: url } },
    qrModule ? qrModule.qrSvg(url, { class: 'print-qr' }) : null,
    el('figcaption', {}, el('span', { class: 'print-link-title' }, title), el('span', { class: 'print-link-url' }, shown), more));
}

/** Load core/qr.js (rejects when it cannot be loaded) and draw every code still missing. */
export async function fillQrCodes() {
  qrModule ||= await loadQr();
  for (const fig of document.querySelectorAll('.print-link[data-qr]')) {
    if (!fig.querySelector('.print-qr')) fig.prepend(qrModule.qrSvg(fig.dataset.qr, { class: 'print-qr' }));
  }
}

/** Draw the codes of the page when the browser is idle (soon after, where it cannot say). */
export function qrWhenIdle() {
  const fill = () => fillQrCodes().catch(() => { /* the Print item tries again and says so */ });
  if (typeof requestIdleCallback === 'function') requestIdleCallback(fill, { timeout: 3000 });
  else setTimeout(fill, 200);
}

/**
 * A Print item: the QR codes first, then the browser's print dialog. A browser takes its picture
 * of the page as soon as `beforeprint` listeners return, so the codes cannot be loaded there; they
 * are drawn before window.print() is called. When the encoder cannot be loaded the visitor is told
 * (withModule) and the page is printed without the codes: the addresses are written out under them.
 * `before` runs last, right before window.print() (the recipe page sets up printing for sharing).
 * @param {{ before?: () => void }} [opts]
 */
let printing = false;
export async function printWithQr({ before } = {}) {
  if (printing) return;
  printing = true;
  try {
    await withModule(loadQr, async () => { await fillQrCodes(); });
  } finally { printing = false; }
  if (before) before();
  window.print();
}
