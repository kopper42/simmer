// A QR code as an inline SVG (vendor/qrcode.js does the encoding). Used by the share dialog
// (views/share.js) and the links printed under a recipe or a shopping list (core/print-links.js).
import { svgEl } from './dom.js';
import qrcode from '../vendor/qrcode.js';

/**
 * A QR code for `text` as an `<svg>`: black modules on a white square with four modules of quiet
 * space on every side (white in dark themes too, as scanners expect).
 * @param {string} text what the code encodes (normally a URL)
 * @param {{ class?: string, label?: string }} [opts] class name; an accessible name (`role="img"`),
 *   or none to leave the code decorative (`aria-hidden`)
 * @returns {SVGSVGElement}
 */
export function qrSvg(text, opts = {}) {
  const qr = qrcode(0, 'M');
  qr.addData(text);
  qr.make();
  const size = qr.getModuleCount();
  let path = '';
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      if (qr.isDark(y, x)) path += `M${x + 4},${y + 4}h1v1h-1z`;
    }
  }
  const a11y = opts.label ? { role: 'img', 'aria-label': opts.label } : { 'aria-hidden': 'true' };
  return svgEl('svg', { class: opts.class, viewBox: `0 0 ${size + 8} ${size + 8}`, 'shape-rendering': 'crispEdges', ...a11y },
    svgEl('rect', { width: size + 8, height: size + 8, fill: '#fff' }),
    svgEl('path', { d: path, fill: '#000' }));
}
