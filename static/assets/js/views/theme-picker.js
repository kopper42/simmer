// The Theme dialog (docs/UI_HANDBOOK.md): the six palettes as a radio group of
// cards, each a live preview of that palette (the card's preview carries data-palette, so it is
// drawn with that palette's tokens in the current mode), and a "Match device / Light / Dark"
// switch. A choice applies at once and is kept by this browser (core/themes.js applyTheme);
// "Done", Escape and the backdrop close it. Opened from the account menu and the footer (shell.js); the style guide shows the
// previews too.

import { el, uid } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { dialog, segmented, button } from '../core/ui.js';
import { THEMES, MODES, currentTheme, applyTheme } from '../core/themes.js';

let open = null;

/**
 * A live mini-preview of a palette: paper, a surface card with a line of ink text and a quieter
 * line, an accent button shape and an ingredient mark. Decorative (`aria-hidden`).
 * @param {string} id palette id
 * @returns {HTMLDivElement}
 */
export function palettePreview(id) {
  return el('div', { class: 'theme-preview', dataset: { palette: id }, 'aria-hidden': 'true' },
    el('div', { class: 'theme-preview-card' },
      el('span', { class: 'theme-preview-title' }, 'Tomato soup'),
      el('span', { class: 'theme-preview-meta' }, '40 min'),
      el('span', { class: 'theme-preview-row' },
        el('span', { class: 'theme-preview-ing' }, 'basil'),
        el('span', { class: 'theme-preview-btn' }))));
}

function paletteCards(chosen, onPick) {
  const name = uid('palette');
  const descs = [];
  const cards = THEMES.map((t) => {
    const descId = uid('palette-desc');
    // the blurb is the radio's description, not part of its name (hidden: read only through it)
    descs.push(el('span', { id: descId, hidden: true }, t.blurb));
    const radio = el('input', { type: 'radio', class: 'theme-radio', name, value: t.id, checked: t.id === chosen, 'aria-describedby': descId });
    radio.addEventListener('change', () => { if (radio.checked) onPick(t.id); });
    return el('label', { class: 'theme-option' },
      radio,
      el('span', { class: 'theme-option-name' },
        el('span', {}, t.name),
        icon('check', { class: 'theme-option-check', size: 'sm' })),
      palettePreview(t.id));
  });
  return el('fieldset', { class: 'theme-palettes' },
    el('legend', { class: 'theme-legend' }, 'Colours'),
    el('div', { class: 'theme-grid' }, cards), descs);
}

/**
 * Open the Theme dialog (one at a time). Focus starts on the chosen palette and returns to
 * where it was when the dialog closes.
 * @returns {ReturnType<typeof dialog>}
 */
export function openThemeDialog() {
  if (open && open.isOpen()) return open;
  const t = currentTheme();
  const save = (change) => { applyTheme({ ...currentTheme(), ...change }); };
  const palettes = paletteCards(t.palette, (palette) => save({ palette }));
  const modeLabelId = uid('mode-label');
  const mode = segmented({
    label: 'Light or dark', value: t.mode,
    options: MODES.map((m) => ({ value: m.id, label: m.name })),
    onChange: (v) => save({ mode: v }),
  });
  mode.removeAttribute('aria-label');
  mode.setAttribute('aria-labelledby', modeLabelId);
  const done = button({ label: 'Done', variant: 'primary', onClick: () => ctl.close(true) });
  const ctl = dialog({
    title: 'Theme',
    class: 'theme-dialog',
    body: [
      palettes,
      el('div', { class: 'theme-modes' }, el('div', { class: 'theme-legend', id: modeLabelId }, 'Light or dark'), mode),
    ],
    actions: [done],
    initialFocus: palettes.querySelector('.theme-radio:checked') || undefined,
  });
  open = ctl;
  return ctl;
}
