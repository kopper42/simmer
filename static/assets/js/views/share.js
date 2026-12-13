// "Open on phone" (the menu, shell.js): a QR code of an address on this server, to scan with a
// phone or to print as a small label. It follows the page it is opened on: on a recipe or a
// shopping list (the view told the router, setSubject) it shows that page, with a switch to the
// home page; anywhere else it shows the home page and no switch. Printing while it is open gives
// only the code with its name under it (print.css).
import { el } from '../core/dom.js';
import { button, dialog, segmented } from '../core/ui.js';
import { qrSvg } from '../core/qr.js';
import { current } from '../core/router.js';

/** What the dialog says about a recipe and a shopping list. */
const KINDS = {
  recipe: {
    option: 'This recipe',
    lead: 'Scan this code with your phone’s camera to open this recipe there.',
    label: 'Stick it on the freezer container, the jar or the appliance this recipe belongs to.',
    alt: (name) => `QR code linking to the recipe “${name}”`,
  },
  list: {
    option: 'This list',
    lead: 'Scan this code with your phone’s camera to take this list with you.',
    label: 'Stick it on the fridge or the pantry door, where you notice what has run out.',
    alt: (name) => `QR code linking to the shopping list “${name}”`,
  },
};

const HOME = {
  name: 'Simmer',
  lead: 'Scan this code with your phone’s camera to open Simmer there.',
  label: 'Post it in the kitchen, so anyone at home can scan their way to the recipes.',
  alt: 'QR code linking to the Simmer home page',
};

/**
 * Open the dialog for the page shown: its recipe or shopping list when it has one, else the home
 * page (never the filters or the login route of the address bar).
 * @returns {ReturnType<typeof dialog>}
 */
export function openQrDialog() {
  const home = { ...HOME, url: new URL('/', location.href).href };
  const s = current()?.subject;
  const kind = s && KINDS[s.kind];
  const page = kind ? { name: s.name, lead: kind.lead, label: kind.label, alt: kind.alt(s.name), url: new URL(s.hash, location.href).href } : null;

  const lead = el('p', { class: 'share-lead' });
  const name = el('strong', { class: 'share-name' });
  const label = el('div', { class: 'share-label' }, name);
  const address = el('a', { class: 'share-url' });
  const use = el('span', {});
  const paint = (v) => {
    lead.textContent = v.lead;
    label.querySelector('.share-qr')?.remove();
    label.prepend(qrSvg(v.url, { class: 'share-qr', label: v.alt }));
    name.textContent = v.name;
    address.href = v.url;
    address.textContent = v.url;
    use.textContent = v.label;
  };
  paint(page || home);

  const pick = page && segmented({
    label: 'What the code opens', value: 'page',
    options: [{ value: 'page', label: KINDS[s.kind].option }, { value: 'home', label: 'Home page' }],
    onChange: (v) => paint(v === 'home' ? home : page),
  });
  if (pick) pick.classList.add('share-switch');

  return dialog({ title: 'Open on your phone', class: 'share-dialog', body: [
    pick,
    lead,
    label,
    address,
    el('p', { class: 'muted small' }, 'Your phone needs access to the same network or VPN as this server.'),
    el('hr', { class: 'share-rule' }),
    el('p', { class: 'muted small share-print' }, el('strong', {}, 'Or print it as a label.'), ' ', use),
    el('p', { class: 'muted small' }, 'Select your label printer and paper size, and turn off headers and footers. The code prints 30 mm wide at 100% scale.'),
  ], actions: [button({ label: 'Print label', icon: 'print', onClick: () => window.print() })] });
}
