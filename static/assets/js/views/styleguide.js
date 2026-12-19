// Style guide (#/styleguide, not linked from the UI): every token and shared component in every
// state. Views use it as their reference; anything added to components.css should
// appear here. A palette chooser (live previews, themes.css) sets <html data-palette> and a mode
// switch (System / Light / Dark) sets <html data-theme> while it is open; leaving restores both.

import { el, setKids } from '../core/dom.js';
import { icon, ICON_NAMES } from '../core/icons.js';
import { setTitle } from '../core/router.js';
import * as timers from '../core/timers.js';
import { renderRecipeBody, metaList, staleBanner } from '../core/render.js';
import { THEMES, applyTheme, currentTheme } from '../core/themes.js';
import {
  button, field, input, textarea, select, chipInput, pill, tag, banner, toast, dialog, sheet, confirmDialog,
  menu, skeleton, disclosure, segmented, emptyState, spinner, busyLine, pageHead, withModule,
} from '../core/ui.js';

const loadTimer = () => import('./timer-new.js');

// The palettes of THEMES_CONTRACT section 1, from core/themes.js.
const PALETTES = THEMES;
const COLOR_TOKENS = ['paper', 'surface', 'surface-2', 'ink', 'ink-2', 'line', 'field-line', 'accent', 'accent-hover', 'accent-ink', 'accent-soft',
  'ing', 'ing-ink', 'cw', 'cw-ink', 'timer', 'timer-ink', 'ok', 'ok-soft', 'warn', 'warn-soft', 'bad', 'bad-hover', 'bad-ink', 'bad-soft', 'info', 'info-soft',
  'toast-bg', 'toast-ink', 'skeleton'];
const PAIRS = [['ink', 'paper'], ['ink-2', 'paper'], ['ink-2', 'surface'], ['ink-2', 'surface-2'], ['accent', 'paper'], ['accent', 'surface-2'], ['accent', 'accent-soft'],
  ['accent-ink', 'accent'], ['ing-ink', 'ing'], ['cw-ink', 'cw'], ['timer-ink', 'timer'], ['timer', 'timer-ink'], ['ok', 'ok-soft'], ['warn', 'warn-soft'], ['bad', 'bad-soft'],
  ['info', 'info-soft'], ['bad-ink', 'bad'], ['toast-ink', 'toast-bg'], ['field-line', 'surface']];

const SAMPLE = {
  id: 'styleguide-sample', title: 'Garlic Pasta', description: 'Quick weeknight pasta.', servings_text: '4-6 people', prep_minutes: 10, cook_minutes: 15, total_minutes: 25,
  source: 'https://example.org/garlic-pasta', blob_sha: 'e7aa0f7e00000000000000000000000000000000',
  ingredients: [
    { index: 0, name: 'olive oil', quantity: '2', unit: 'tbsp' }, { index: 1, name: 'garlic', quantity: '3', unit: 'cloves', note: 'minced' },
    { index: 2, name: 'spaghetti', quantity: '200', unit: 'g' }, { index: 3, name: 'salt', quantity: '=1', unit: 'tsp', fixed: true },
    { index: 4, name: 'parsley', quantity: null, unit: null, modifiers: '?' },
  ],
  cookware: [{ name: 'large pan' }, { name: 'pot' }],
  sections: [
    { name: 'Sauce', items: [
      { type: 'step', segments: [{ type: 'text', text: 'Heat ' }, { type: 'ingredient', index: 0, name: 'olive oil', quantity: '2', unit: 'tbsp' }, { type: 'text', text: ' in a ' }, { type: 'cookware', name: 'large pan' }, { type: 'text', text: '. Add ' }, { type: 'ingredient', index: 1, name: 'garlic', quantity: '3', unit: 'cloves', note: 'minced' }, { type: 'text', text: ' and stir for ' }, { type: 'timer', name: null, quantity: '2', unit: 'minutes', seconds: 120 }, { type: 'text', text: '.' }] },
      { type: 'note', text: "Don't burn the garlic." },
    ] },
    { name: 'Pasta', items: [
      { type: 'step', segments: [{ type: 'text', text: 'Boil ' }, { type: 'ingredient', index: 2, name: 'spaghetti', quantity: '200', unit: 'g' }, { type: 'text', text: ' in a ' }, { type: 'cookware', name: 'pot' }, { type: 'text', text: ' for ' }, { type: 'timer', name: 'boil', quantity: '10', unit: 'minutes', seconds: 600 }, { type: 'text', text: ', then add ' }, { type: 'ingredient', index: 3, name: 'salt', quantity: '=1', unit: 'tsp' }, { type: 'text', text: '.' }] },
      { type: 'step', segments: [{ type: 'text', text: 'Toss everything together and serve at once.' }] },
    ] },
  ],
};

function section(id, title, intro, ...kids) {
  return el('section', { class: 'sg-section', id: 'sg-' + id, 'aria-labelledby': 'sg-h-' + id },
    el('h2', { id: 'sg-h-' + id }, title),
    intro ? el('p', { class: 'muted sg-intro' }, intro) : null,
    kids);
}
const demo = (label, ...kids) => el('div', { class: 'sg-demo' }, el('div', { class: 'sg-label' }, label), el('div', { class: 'sg-demo-body' }, kids));
const row = (...kids) => el('div', { class: 'sg-row' }, kids);

// ---- contrast (computed live from the current theme) ----
function rgbOf(token) {
  const probe = el('span', { class: 'sg-probe sg-fg-' + token });
  document.body.append(probe);
  const c = getComputedStyle(probe).color;
  probe.remove();
  const m = c.match(/\d+(\.\d+)?/g) || [0, 0, 0];
  return m.slice(0, 3).map(Number);
}
const lum = ([r, g, b]) => [r, g, b].map((v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }).reduce((s, v, i) => s + v * [0.2126, 0.7152, 0.0722][i], 0);
function ratio(a, b) { const [x, y] = [lum(rgbOf(a)), lum(rgbOf(b))].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); }

const announceTheme = () => window.dispatchEvent(new Event('simmer-theme'));

/** One live preview: everything inside takes the palette's tokens from data-palette. */
function palettePreview(p, current) {
  const radio = el('input', { type: 'radio', name: 'sg-palette', value: p.id, class: 'sg-palette-radio', checked: p.id === current });
  return el('label', { class: 'sg-palette', dataset: { palette: p.id } },
    el('span', { class: 'sg-palette-head' }, radio, el('span', { class: 'sg-palette-name' }, p.name)),
    el('span', { class: 'sg-palette-card' },
      el('span', { class: 'sg-palette-text' }, 'Heat ', el('span', { class: 'chip chip-ing' }, 'olive oil'), ' in a ', el('span', { class: 'chip chip-cw' }, 'pan'), ' for ', el('span', { class: 'chip chip-timer sg-palette-timer' }, '2 min'), '.'),
      el('span', { class: 'sg-palette-row' }, el('span', { class: 'sg-palette-btn' }, 'Cook'), el('span', { class: 'tag tag-cat' }, 'Dinner'), el('span', { class: 'sg-palette-link' }, 'A link'))),
    el('span', { class: 'sg-palette-blurb' }, p.blurb));
}

function paletteSection() {
  const current = PALETTES.some((p) => p.id === document.documentElement.dataset.palette) ? document.documentElement.dataset.palette : 'paprika';
  const group = el('div', { class: 'sg-palettes', role: 'radiogroup', 'aria-label': 'Palette' }, PALETTES.map((p) => palettePreview(p, current)));
  group.addEventListener('change', (e) => {
    const id = e.target.value;
    if (id === 'paprika') delete document.documentElement.dataset.palette; else document.documentElement.dataset.palette = id;
    announceTheme();
  });
  return section('palettes', 'Palettes', 'Six palettes, each light and dark, with the same tokens (themes.css). Every card is a live preview: an element with data-palette gets that palette in the current mode. Choose one to see the whole guide in it; the mode switch above shows light and dark.',
    group);
}

function tokensSection() {
  const swatches = el('div', { class: 'sg-swatches' }, COLOR_TOKENS.map((t) => el('div', { class: 'sg-swatch' },
    el('span', { class: 'sg-chip sg-bg-' + t, 'aria-hidden': 'true' }),
    el('code', {}, '--' + t),
    el('span', { class: 'sg-value muted xsmall', dataset: { token: t } }, ''))));
  const table = el('table', { class: 'table sg-contrast' },
    el('thead', {}, el('tr', {}, el('th', {}, 'Sample'), el('th', {}, 'Text'), el('th', {}, 'Background'), el('th', {}, 'Ratio'))),
    el('tbody'));
  const fill = () => {
    for (const v of swatches.querySelectorAll('[data-token]')) v.textContent = getComputedStyle(document.documentElement).getPropertyValue('--' + v.dataset.token).trim();
    setKids(table.tBodies[0], PAIRS.map(([fg, bg]) => {
      const r = ratio(fg, bg);
      const need = fg === 'field-line' ? 3 : 4.5;
      return el('tr', {},
        el('td', {}, el('span', { class: `sg-pair sg-fg-${fg} sg-bg-${bg}` }, fg === 'field-line' ? 'Border' : 'Aa text')),
        el('td', {}, el('code', {}, '--' + fg)), el('td', {}, el('code', {}, '--' + bg)),
        el('td', {}, el('span', { class: 'num' }, r.toFixed(2) + ':1 '), tag(r >= need ? 'pass' : 'fail', r >= need ? 'ok' : 'stale')));
    }));
  };
  fill(); // synchronously, so the page has its final height when the router restores the scroll position
  const onTheme = () => { if (table.isConnected) fill(); else window.removeEventListener('simmer-theme', onTheme); };
  window.addEventListener('simmer-theme', onTheme);
  return section('tokens', 'Colour', 'The tokens of the palette and mode shown (Paprika in base.css, the others in themes.css). Ratios are computed from them (body text needs 4.5:1, borders 3:1).',
    swatches, el('h3', { class: 'sg-sub' }, 'Contrast of the pairs in use'), el('div', { class: 'sg-scroll' }, table));
}

function typeSection() {
  return section('type', 'Typography', 'Display serif for the wordmark, recipe titles and headings; the system sans for everything else. Reading text is 18px with line-height 1.6.',
    el('div', { class: 'stack' },
      demo('.title-xl (recipe title)', el('div', { class: 'title-xl' }, 'Garlic Pasta with Lemon')),
      demo('h1', el('div', { class: 'h1' }, 'Add a recipe')),
      demo('h2', el('div', { class: 'h2' }, 'Ingredients')),
      demo('h3', el('div', { class: 'h3' }, 'Sauce')),
      demo('.eyebrow', el('div', { class: 'eyebrow' }, 'Step 3 of 8')),
      demo('.lead', el('p', { class: 'lead' }, 'Quick weeknight pasta, ready in twenty-five minutes.')),
      demo('.reading-text (18px)', el('p', { class: 'reading-text reading' }, 'Bring a large pot of water to a boil. Salt it well, then cook the spaghetti until it still has a little bite, about nine minutes.')),
      demo('body (16px)', el('p', {}, 'Short, plain sentences. Sentence case. The same thing has the same name everywhere.')),
      demo('.small / .muted', el('p', { class: 'small muted' }, 'Last sync 5 Dec 2026, 19:46')),
      demo('.num (tabular figures)', el('p', { class: 'num' }, '1 200 g · 350 ml · 12:05')),
      demo('link, code, kbd', el('p', {}, el('a', { href: '#/styleguide' }, 'A link'), ' · ', el('code', {}, '@flour{500%g}'), ' · ', el('kbd', {}, 'Ctrl'), '+', el('kbd', {}, 'V')))));
}

function spaceSection() {
  return section('space', 'Space and shape', '4px grid. Radius 10px on cards and inputs, full pills for chips and filters. Content column 1080px, reading column 65 characters.',
    el('div', { class: 'stack-sm' }, ['s1', 's2', 's3', 's4', 's5', 's6', 's7'].map((s) => el('div', { class: 'sg-space' }, el('code', {}, '--' + s), el('span', { class: 'sg-bar sg-w-' + s, 'aria-hidden': 'true' })))),
    row(el('div', { class: 'sg-radius sg-r-sm' }, '--r-sm 6px'), el('div', { class: 'sg-radius sg-r' }, '--r 10px'), el('div', { class: 'sg-radius sg-r-pill' }, '--r-pill')));
}

function iconSection() {
  return section('icons', 'Icons', '24px box, 1.75 stroke, currentColor. Decorative unless given a label; icon-only buttons carry the name. `fill: true` fills the shape faintly (the jar of the staples heading).',
    el('ul', { class: 'sg-icons' }, ICON_NAMES.map((n) => el('li', {}, icon(n), el('code', {}, n))),
      el('li', {}, icon('jar', { fill: true }), el('code', {}, 'jar, fill'))));
}

function buttonSection() {
  const states = (variant) => row(
    button({ label: 'Default', variant }),
    button({ label: 'Hover', variant, class: 'is-hover' }),
    button({ label: 'Focus', variant, class: 'is-focus' }),
    button({ label: 'With icon', icon: 'plus', variant }),
    button({ label: 'Disabled', variant, attrs: { disabled: true } }),
    (() => { const b = button({ label: 'Saving…', variant, class: 'is-busy' }); b.disabled = true; return b; })());
  return section('buttons', 'Buttons', 'Primary for the one main action on a screen, default for the rest, quiet for low-emphasis actions, danger for destructive ones. Touch layouts get 44px targets.',
    demo('.btn-primary', states('primary')),
    demo('.btn (default)', states('default')),
    demo('.btn-quiet', states('quiet')),
    demo('.btn-danger / .btn-quiet.btn-danger', row(button({ label: 'Delete', icon: 'trash', variant: 'danger' }), button({ label: 'Hover', variant: 'danger', class: 'is-hover' }), button({ label: 'Delete', icon: 'trash', variant: 'danger-quiet' }), button({ label: 'Disabled', variant: 'danger', attrs: { disabled: true } }))),
    demo('icon-only (.btn-icon), round, sizes', row(
      button({ label: 'More', icon: 'more', iconOnly: true }), button({ label: 'Close', icon: 'close', iconOnly: true, variant: 'quiet' }),
      button({ label: 'Edit', icon: 'edit', iconOnly: true, round: true }), button({ label: 'Add recipe', icon: 'plus', iconOnly: true, variant: 'primary', round: true }),
      button({ label: 'Small', size: 'sm' }), button({ label: 'Large', size: 'lg', variant: 'primary', icon: 'cook' }))),
    demo('.btn-block, .link-btn', el('div', { class: 'stack-sm sg-narrow' }, button({ label: 'Log in', variant: 'primary', block: true, size: 'lg' }), el('button', { type: 'button', class: 'link-btn' }, 'Clear search'))));
}

function formSection() {
  const err = field({ label: 'Web address', control: input({ value: 'not a url' }), error: 'That does not look like a web address. It should start with https://.' });
  return section('forms', 'Form fields', 'Labels above full-width controls. Hints and errors are linked with aria-describedby; errors set aria-invalid.',
    el('div', { class: 'form-grid' },
      field({ label: 'Title', control: input({ placeholder: 'Garlic Pasta' }) }),
      field({ label: 'Servings', control: input({ value: '4-6 people' }), hint: 'A number or a short text.' }),
      field({ label: 'Focus', control: input({ value: 'Focused field', class: 'is-focus' }) }),
      err,
      field({ label: 'Disabled', control: input({ value: 'garlic-pasta', disabled: true }) }),
      field({ label: 'Course', control: select({}, [{ value: '', label: 'Choose a course' }, { value: 'dinner', label: 'Dinner' }, { value: 'dessert', label: 'Dessert' }]), optional: true }),
      field({ label: 'Search', control: el('div', { class: 'input-wrap' }, icon('search'), input({ type: 'search', placeholder: 'Search recipes' })) }),
      field({ label: 'Tags', control: chipInput({ kind: 'tag', values: ['quick', 'vegetarian'], suggestions: ['baking', 'soup'] }), hint: 'Enter or comma adds a tag.' }),
      field({ label: 'Categories', control: chipInput({ kind: 'cat', values: ['Dinner'] }), class: 'span-2' }),
      field({ label: 'Description', control: textarea({ rows: 3 }, 'Quick weeknight pasta.'), class: 'span-2' }),
      field({ label: 'Ingredients and steps (Cooklang)', control: textarea({ mono: true, rows: 4 }, 'Heat @olive oil{2%tbsp} in a #large pan{}.\nCook @spaghetti{200%g} for ~{9%minutes}.'), class: 'span-2' }),
      el('label', { class: 'check' }, el('input', { type: 'checkbox', checked: true }), 'Remember ticks for this recipe')));
}

function pillSection() {
  return section('pills', 'Pills, tags and chips', 'Filter pills toggle (aria-pressed); tags label; inline chips mark ingredients, cookware and timers in recipe text.',
    demo('.pill', el('div', { class: 'scroll-x' },
      pill({ label: 'All', active: true }), pill({ label: 'Dinner', count: 12 }), pill({ label: 'Hover', count: 3, class: 'is-hover' }),
      pill({ label: 'vegetarian', count: 4, active: true, removable: true }), pill({ label: 'Link pill', href: '#/styleguide' }))),
    demo('.tag', row(tag('quick'), tag('Dinner', 'cat'), tag('stale', 'stale'), tag('pass', 'ok'))),
    demo('.chip-ing / .chip-cw', el('p', { class: 'recipe-text' }, 'Heat ', el('span', { class: 'chip chip-ing' }, '2 tbsp olive oil'), ' in a ', el('span', { class: 'chip chip-cw' }, 'large pan'), '.')),
    demo('.chip-timer: idle, hover, running, paused, done, no duration', el('p', { class: 'recipe-text sg-chips' },
      el('button', { type: 'button', class: 'chip chip-timer' }, icon('timer'), el('span', { class: 'chip-label' }, 'boil · 10 minutes')), ' ',
      el('button', { type: 'button', class: 'chip chip-timer is-hover' }, icon('timer'), el('span', { class: 'chip-label' }, '2 minutes')), ' ',
      el('button', { type: 'button', class: 'chip chip-timer is-running' }, icon('timer'), el('span', { class: 'chip-label' }, '7:42')), ' ',
      el('button', { type: 'button', class: 'chip chip-timer is-paused' }, icon('timer'), el('span', { class: 'chip-label' }, '3:10')), ' ',
      el('button', { type: 'button', class: 'chip chip-timer is-done sg-still' }, icon('timer'), el('span', { class: 'chip-label' }, 'Done')), ' ',
      el('button', { type: 'button', class: 'chip chip-timer', disabled: true }, icon('timer'), el('span', { class: 'chip-label' }, 'timer')))));
}

function cardSection() {
  const recipeCard = el('a', { class: 'card card-link', href: '#/styleguide' },
    el('h3', { class: 'card-title' }, 'Garlic Pasta'),
    el('p', { class: 'card-text' }, 'Quick weeknight pasta with plenty of garlic, good olive oil and a handful of parsley. Ready before the table is laid.'),
    el('div', { class: 'meta' }, el('span', {}, icon('clock'), '25 min'), el('span', {}, icon('servings'), '4-6')),
    el('div', { class: 'tags' }, tag('Dinner', 'cat'), tag('quick'), tag('vegetarian')));
  const stale = el('a', { class: 'card card-link is-hover', href: '#/styleguide' },
    el('h3', { class: 'card-title' }, 'Old Soup'), el('p', { class: 'card-text' }, 'Hover state, with a stale marker.'),
    el('div', { class: 'tags' }, tag('stale', 'stale'), tag('Soup', 'cat')));
  const choice = (ic, name, line) => el('a', { class: 'card card-link choice-card', href: '#/styleguide' }, el('span', { class: 'choice-icon' }, icon(ic)), el('span', { class: 'stack-xs' }, el('span', { class: 'choice-name' }, name), el('span', { class: 'muted' }, line)));
  return section('cards', 'Cards', 'Recipe cards are one link each. Choice cards lead to the ways of adding a recipe.',
    el('div', { class: 'grid-cards' }, recipeCard, stale, el('div', { class: 'card' }, el('h3', { class: 'h3' }, '.card'), el('p', { class: 'muted' }, 'A plain surface for grouped content.'))),
    el('div', { class: 'sg-grid-2' }, choice('keyboard', 'Type it in', 'Write the recipe in the editor.'), choice('globe', 'From a web address', 'Paste a link to a recipe page.')),
    el('div', { class: 'card card-quiet' }, el('p', {}, '.card-quiet: a quiet fill without a border, for asides.')));
}

function bannerSection() {
  return section('banners', 'Banners', 'Inline, next to what they are about: the server message plus a next step. Errors are role="alert".',
    el('div', { class: 'stack-sm' },
      banner({ kind: 'info', message: 'Indexing is catching up with the latest repository changes.' }),
      banner({ kind: 'ok', title: 'Saved.', message: 'The recipe is being indexed; it opens here as soon as it appears.' }),
      banner({ kind: 'warn', title: 'This recipe file currently cannot be read.', message: 'The steps shown are from the last readable version.', onDismiss: () => {} }),
      banner({ kind: 'error', title: 'Not saved:', message: 'the recipe repository kept changing while saving. Retrying is safe.', actions: [button({ label: 'Retry save', icon: 'refresh', size: 'sm' })] })));
}

function toastSection() {
  const staticToasts = el('div', { class: 'toasts is-static' },
    el('div', { class: 'toast' }, icon('check-circle'), el('span', { class: 'toast-msg' }, 'Recipe saved.'), button({ label: 'Dismiss', icon: 'close', iconOnly: true, size: 'sm' })),
    el('div', { class: 'toast' }, icon('info'), el('span', { class: 'toast-msg' }, 'Recipe deleted.'), el('button', { type: 'button', class: 'btn btn-sm toast-action' }, 'Undo'), button({ label: 'Dismiss', icon: 'close', iconOnly: true, size: 'sm' })));
  return section('toasts', 'Toasts', 'Bottom of the screen, polite live region, for successes. They dismiss themselves after five seconds.',
    el('div', { class: 'sg-narrow' }, staticToasts),
    row(button({ label: 'Show a toast', onClick: () => toast('Recipe saved.') }), button({ label: 'Toast with an action', onClick: () => toast('You are logged out.', { kind: 'info', action: { label: 'Log in', onClick: () => {} } }) })));
}

function dialogSection() {
  const out = el('p', { class: 'muted small', 'aria-live': 'polite' });
  const mock = el('div', { class: 'dialog is-static', role: 'presentation' },
    el('div', { class: 'dialog-head' }, el('div', { class: 'dialog-title' }, 'Delete “Garlic Pasta”?'), button({ label: 'Close', icon: 'close', iconOnly: true, variant: 'quiet' })),
    el('div', { class: 'dialog-body' }, el('p', {}, 'This removes the recipe file in a commit. It cannot be undone here.')),
    el('div', { class: 'dialog-foot' }, button({ label: 'Cancel' }), button({ label: 'Delete', variant: 'danger' })));
  return section('dialogs', 'Dialogs and sheets', 'Native <dialog>: focus is trapped, Escape and the backdrop close it, focus returns to the button that opened it. Sheets are a right drawer from 768px and a bottom sheet on phones.',
    el('div', { class: 'sg-narrow' }, mock),
    row(
      button({ label: 'Open dialog', onClick: () => { const d = dialog({ title: 'A dialog', body: [el('p', {}, 'Dialogs hold short decisions and small forms.'), field({ label: 'Name', control: input({}) })], actions: [button({ label: 'Cancel', onClick: () => d.close(false) }), button({ label: 'Save', variant: 'primary', onClick: () => d.close(true) })] }); } }),
      button({ label: 'Confirm (danger)', variant: 'danger-quiet', icon: 'trash', onClick: async () => { out.textContent = (await confirmDialog({ title: 'Delete “Garlic Pasta”?', message: 'This removes the recipe file in a commit.', confirmLabel: 'Delete', danger: true })) ? 'Confirmed.' : 'Cancelled.'; } }),
      button({ label: 'Open sheet', icon: 'chat', onClick: () => sheet({ title: 'Ask about this recipe', body: [el('p', { class: 'muted' }, 'Right drawer on desktop, bottom sheet on phones.'), field({ label: 'Your question', control: textarea({ rows: 3 }) })], actions: [button({ label: 'Ask', variant: 'primary' })] }) }),
      button({ label: 'Bottom sheet', onClick: () => sheet({ title: 'Scale', side: 'bottom', body: el('p', {}, 'Always at the bottom.') }) })),
    out);
}

function menuSection() {
  const live = menu({ trigger: button({ label: 'More', icon: 'more', iconOnly: true }), label: 'Recipe actions', items: [
    { label: 'Edit', icon: 'edit', onSelect: () => {} }, { label: 'Download .cook', icon: 'download', onSelect: () => {} }, { separator: true }, { label: 'Delete', icon: 'trash', danger: true, onSelect: () => {} }] });
  const stat = el('div', { class: 'menu is-static', role: 'presentation' },
    el('div', { class: 'menu-head' }, el('strong', {}, 'alice'), el('span', { class: 'muted small' }, 'Administrator')),
    el('div', { class: 'menu-sep' }),
    el('a', { class: 'menu-item', href: '#/styleguide', tabindex: '-1' }, icon('book'), el('span', {}, 'Library')),
    el('button', { type: 'button', class: 'menu-item is-hover', tabindex: '-1' }, icon('download'), el('span', {}, 'Download .cook (hover)')),
    el('button', { type: 'button', class: 'menu-item is-danger', tabindex: '-1' }, icon('trash'), el('span', {}, 'Delete')));
  return section('menus', 'Menus', 'Menu buttons: arrow keys, Home/End and first letters move; Escape closes and returns focus. A bottom sheet on phones.',
    row(el('div', { class: 'sg-menu-static' }, stat), live.wrap));
}

function loadingSection() {
  return section('loading', 'Loading', 'Skeletons while loading, never a blank page; a busy line with Cancel for long requests.',
    el('div', { class: 'grid-cards' }, skeleton('card'), el('div', { class: 'card' }, skeleton('title'), skeleton('text', { lines: 4 })), el('div', { class: 'card stack-sm' }, el('div', { class: 'cluster' }, skeleton('pill'), skeleton('pill'), skeleton('pill')), skeleton('block'))),
    row(spinner('Loading'), busyLine('An AI model is reading the picture. This can take a minute or two.', button({ label: 'Cancel', size: 'sm' }))));
}

function disclosureSection() {
  const seg = segmented({ label: 'Show', options: [{ value: 'form', label: 'Form' }, { value: 'preview', label: 'Preview' }], value: 'form' });
  return section('disclosure', 'Disclosure and segmented switch', null,
    el('div', { class: 'stack-sm sg-narrow' },
      disclosure({ summary: 'Advanced', body: el('p', { class: 'muted' }, 'Closed by default.') }),
      disclosure({ summary: 'File name', open: true, body: field({ label: 'File name', control: input({ value: 'garlic-pasta' }) }) }),
      disclosure({ summary: 'How to write steps', plain: true, body: el('p', {}, el('code', {}, '@ingredient{qty%unit}'), ' · ', el('code', {}, '#cookware{}'), ' · ', el('code', {}, '~timer{n%unit}')) })),
    demo('.segmented (radiogroup)', seg));
}

function dockSection() {
  // sub: the recipe's title; null for an ad-hoc timer (it belongs to no recipe)
  const item = (state, label, sub, left, adhoc = false) => el('div', { class: ['timer-item', 'is-' + state] },
    icon(state === 'done' ? 'check-circle' : 'timer'),
    el('div', { class: 'timer-info' }, el('span', { class: 'timer-label' }, label), sub ? el('span', { class: 'timer-sub' }, sub) : null),
    el('span', { class: 'timer-left' }, el('span', { class: 'timer-clock' }, left)),
    el('div', { class: 'timer-actions' },
      state === 'done' && adhoc ? el('button', { type: 'button', class: 'btn btn-quiet btn-icon', 'aria-label': 'Start again' }, icon('refresh')) : null,
      state === 'done' ? null : el('button', { type: 'button', class: 'btn btn-quiet btn-icon', 'aria-label': state === 'paused' ? 'Resume' : 'Pause' }, icon(state === 'paused' ? 'play' : 'pause')),
      el('button', { type: 'button', class: 'btn btn-quiet btn-icon', 'aria-label': 'Add 1 minute' }, icon('plus')),
      el('button', { type: 'button', class: 'btn btn-quiet btn-icon', 'aria-label': state === 'done' ? 'Dismiss' : 'Cancel' }, icon('close'))));
  return section('dock', 'Timer dock',
    'Fixed at the bottom of the screen (bottom right from 768px); survives navigation. Tapping a timer chip starts one; "Start a timer" (the top bar, cook mode) starts one of any length that belongs to no recipe, and only such a timer has "Start again" when done. A finished timer beeps every 5 seconds for up to a minute until it is dismissed, started again or given a minute.',
    el('div', { class: 'timer-dock is-static', role: 'presentation' },
      item('running', 'boil', 'Garlic Pasta', '7:42'), item('paused', 'Step 3', 'Bread', '12:00'), item('done', 'Step 1', 'Garlic Pasta', 'Done'),
      item('done', 'Eggs', null, 'Done', true)),
    row(button({ label: 'Start a 1 minute timer', icon: 'timer', onClick: () => timers.start({ seconds: 60, label: 'Demo timer', recipeTitle: 'Style guide' }) }),
      button({ label: 'Start a timer of any length', icon: 'timer', onClick: () => withModule(loadTimer, (m) => m.openTimerDialog()) })));
}

function emptySection() {
  return section('empty', 'Empty states', null,
    el('div', { class: 'sg-grid-2' },
      el('div', { class: 'card' }, emptyState({ icon: 'book', title: 'No recipes yet', message: 'Add the first one: type it in, or bring it from a web page, a text or a picture.', actions: [button({ label: 'Add recipe', icon: 'plus', variant: 'primary' })], headingLevel: 3 })),
      el('div', { class: 'card' }, emptyState({ icon: 'search', title: 'No recipes match “tofu”', message: 'Try another word, or clear the search.', actions: [button({ label: 'Clear search' })], headingLevel: 3 }))));
}

function recipeSection() {
  const body = el('div');
  renderRecipeBody(SAMPLE, body, { recipeId: 'styleguide-sample', recipeTitle: 'Garlic Pasta', checklist: { key: 'styleguide-sample' }, headingLevel: 3 });
  return section('recipe', 'Recipe rendering', 'core/render.js: the same markup on the recipe page, in cook mode, in the scale result and in the editor preview.',
    el('div', { class: 'stack' }, metaList(SAMPLE), staleBanner({ ...SAMPLE, stale: true, diagnostic: { message: 'file contains a NUL byte, which the index cannot store', recorded_at: '2026-12-05T19:46:49Z', blob_sha: '9ab5f07e00000000000000000000000000000000' } })),
    el('div', { class: 'card card-lg' }, body));
}


/**
 * Show the style guide.
 * @param {{ main: HTMLElement }} ctx
 */
export async function show(ctx) {
  setTitle('Style guide');
  const theme = segmented({
    label: 'Theme', value: document.documentElement.dataset.theme || 'system',
    options: [{ value: 'system', label: 'System' }, { value: 'light', label: 'Light' }, { value: 'dark', label: 'Dark' }],
    onChange: (v) => { if (v === 'system') delete document.documentElement.dataset.theme; else document.documentElement.dataset.theme = v; announceTheme(); },
  });
  const sections = [paletteSection(), tokensSection(), typeSection(), spaceSection(), iconSection(), buttonSection(), formSection(), pillSection(), cardSection(), bannerSection(), toastSection(), dialogSection(), menuSection(), loadingSection(), disclosureSection(), dockSection(), emptySection(), recipeSection()];
  const toc = el('nav', { class: 'sg-toc', 'aria-label': 'Style guide sections' }, sections.map((s) => el('button', { type: 'button', class: 'pill', onclick: () => s.scrollIntoView({ block: 'start' }) }, s.querySelector('h2').textContent)));
  setKids(ctx.main, el('div', { class: 'page styleguide' },
    el('div', { class: 'spread' }, pageHead({ title: 'Style guide', lead: 'Every token and shared component of Simmer, in every state.' }), theme),
    toc, sections));
}

/** Leaving the style guide drops its theme override: the user's own theme comes back. */
export function leave() {
  applyTheme(currentTheme(), { persist: false });
  return true;
}
