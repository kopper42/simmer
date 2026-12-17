// The Filters sheet of Home on a phone (views/home.js, the grouped filter row under 600px): every
// filter menu in one bottom sheet. Loaded on the first press of the Filters button.
//
// One section per menu, in the order of the row of menus: Category, each tag group, "Other
// tags", then Variations when the switch is offered. A section is a heading and its options as
// wrapping chips, toggle buttons (aria-pressed) in a group named by the heading. One choice per
// section, as in the menus: choosing a chip chooses it and lets go of the section's other one,
// choosing the chosen chip again clears it, and an option that would give no recipe is disabled
// (aria-disabled, so it stays in the Tab order and is read out) unless it is the chosen one.
// Variations is a three-way radio group, All | Only | Hide, where All is no choice.
//
// The choices are staged in the sheet, not applied one by one: the router closes every sheet on
// navigation, so a choice that navigated would close it. After each change the sheet asks GET
// /api/facets for the staged filters (the request before it is cancelled, and so is the last one
// when the sheet closes) and paints the counts and "Show N recipes" from the answer; until it is
// in, the counts before it stay. Without an answer (the request failed) the options show no counts
// and none is disabled. "Show N recipes" applies the staged filters with one navigation; "Clear
// all" clears every staged choice. Closing the sheet any other way (×, Escape, the backdrop)
// forgets them.

import { el, setKids, uid } from '../core/dom.js';
import { api } from '../core/api.js';
import { sheet, pill, button, segmented } from '../core/ui.js';
import { plural } from '../core/format.js';

const same = (a, b) => a != null && b != null && a.toLowerCase() === b.toLowerCase();

const VARIATIONS = [{ value: '', label: 'All' }, { value: 'true', label: 'Only' }, { value: 'false', label: 'Hide' }];

/**
 * Open the sheet.
 * @param {{
 *   filters: { q?: string, category?: string, tags: string[], variation?: string },
 *   counts: object|null,
 *   model: (filters: object, counts: object|null) => Array<{ key: string, label: string, value: string|null,
 *     options: Array<{ name: string, count: number|null }>, changes: (name: string|null) => object }>,
 *   variations: boolean,
 *   facetsQuery: (filters: object) => string,
 *   apply: (filters: object) => boolean,
 * }} opts `filters` are the route's (the tags as one list); `counts` the facets answer for them
 *   when Home has it; `model` what each menu offers (views/home.js menuModel); `variations`
 *   whether the Variations section is offered; `facetsQuery` the query of GET /api/facets for a
 *   set of filters; `apply` navigates to the filters and returns false when they are the route's.
 */
export function openFilters(opts) {
  let staged = normal(opts.filters);
  /** The counts on screen: an answer for the staged filters or the ones before them, or null. */
  let counts = opts.counts;
  /** Whether the counts on screen are for the staged filters (the Show button's total is). */
  let current = !!opts.counts;
  let request = null;

  const body = el('div', { class: 'filter-sheet-body' });
  const status = el('p', { class: 'vh', role: 'status' });
  const clear = button({ label: 'Clear all', variant: 'quiet', class: 'filter-sheet-clear', onClick: () => stage(normal({ q: staged.q })) });
  const show = button({ label: 'Show recipes', variant: 'primary', class: 'filter-sheet-show', onClick: () => {
    if (!opts.apply(staged)) ctl.close();
  } });

  /** Change the staged filters, paint them and ask for their counts. */
  function stage(next) {
    staged = normal(next);
    current = false;
    paint();
    ask();
  }

  async function ask() {
    request?.abort();
    const mine = request = new AbortController();
    let data = null;
    try {
      data = await api('/api/facets?' + opts.facetsQuery(staged), { signal: mine.signal });
    } catch (e) {
      if (e.aborted || mine !== request) return;
    }
    if (mine !== request || !ctl.isOpen()) return;
    request = null;
    counts = data;
    current = !!data;
    paint();
    status.textContent = data ? matchLine(data.total) : '';
  }

  function paint() {
    // keep focus on the chip or switch that was used, through the repaint
    const active = body.contains(document.activeElement) ? document.activeElement : null;
    const key = active?.closest('[data-key]')?.dataset.key;
    const section = active?.closest('[data-section]')?.dataset.section;

    const sections = opts.model(staged, counts).map((m) => {
      const id = uid('filter-sec');
      return el('section', { class: 'filter-sheet-section', dataset: { section: m.key } },
        el('h3', { class: 'filter-sheet-heading', id }, m.label),
        el('div', { class: 'filter-sheet-options', role: 'group', 'aria-labelledby': id }, m.options.map((o) => {
          const chosen = same(o.name, m.value);
          // a count of 0 (with counts known) cannot be chosen, unless it is the chosen one
          const off = o.count === 0 && !chosen;
          const chip = pill({ label: o.name, count: o.count, active: chosen, class: 'filter-chip', onClick: () => {
            if (chip.getAttribute('aria-disabled') === 'true') return;
            stage({ ...staged, ...m.changes(chosen ? null : o.name) });
          } });
          chip.dataset.key = m.key + ':' + o.name;
          if (off) chip.setAttribute('aria-disabled', 'true');
          return chip;
        })));
    });
    if (opts.variations) {
      const id = uid('filter-sec');
      const sw = segmented({ label: 'Variations', options: VARIATIONS, value: staged.variation || '', onChange: (v) => stage({ ...staged, variation: v }) });
      sw.removeAttribute('aria-label');
      sw.setAttribute('aria-labelledby', id);
      sw.classList.add('filter-sheet-variations');
      sw.dataset.key = 'variation';
      sections.push(el('section', { class: 'filter-sheet-section', dataset: { section: 'variation' } },
        el('h3', { class: 'filter-sheet-heading', id }, 'Variations'), sw));
    }
    setKids(body, sections);

    const any = !!(staged.category || staged.tags.length || staged.variation);
    clear.disabled = !any;
    const total = current ? counts.total : null;
    show.querySelector('span').textContent = total == null ? 'Show recipes' : total === 0 ? 'No recipes match' : `Show ${plural(total, 'recipe')}`;
    show.disabled = total === 0;

    if (key) {
      const again = key === 'variation'
        ? body.querySelector('[data-key="variation"] [aria-checked="true"]')
        : body.querySelector(`[data-key="${CSS.escape(key)}"]`)
          || body.querySelector(`[data-section="${CSS.escape(section || '')}"] [data-key]`)
          || body.querySelector('[data-key]');
      (again || show).focus({ preventScroll: true });
    }
  }

  paint();
  // the sheet opens on its first choice (sheet() focuses the first control of the body)
  const ctl = sheet({
    title: 'Filters', side: 'bottom', class: 'filter-sheet', body: [body, status], actions: [clear, show],
    onClose: () => { request?.abort(); request = null; },
  });
  if (!current) ask();
  return ctl;
}

/** The filters with empty entries dropped and the tags as one list. */
function normal(f) {
  const out = { tags: [] };
  if (f.q) out.q = f.q;
  if (f.category) out.category = f.category;
  const tags = [...(f.tags || []), ...(f.tag ? [f.tag] : [])];
  out.tags = tags.filter((t, i) => t && tags.findIndex((u) => same(u, t)) === i);
  if (f.variation === 'true' || f.variation === 'false') out.variation = f.variation;
  return out;
}

/** What the live region says once the counts for a change are in. */
function matchLine(total) {
  return total === 0 ? 'No recipes match' : total === 1 ? '1 recipe matches' : `${total} recipes match`;
}
