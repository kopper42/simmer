// Provider presets of the AI features (`ai_providers` of GET /api/setup/state and GET
// /api/settings): a "Provider" picker that fills in the address of a hosted model, and the
// models it suggests. The picker is not a setting: nothing is saved but the fields it fills in,
// through the model, so the normal Save (or Finish) and its checks apply. An older server sends
// no `ai_providers`, and then there is no picker.

import { el, setKids, uid } from '../../core/dom.js';
import { field, select } from '../../core/ui.js';
import { say } from './controls.js';

const CUSTOM = '';
const text = (v) => (typeof v === 'string' && v.trim() ? v.trim() : null);
/** An address as presets are compared: no trailing slash, no case. */
const norm = (url) => String(url || '').trim().replace(/\/+$/, '').toLowerCase();
const web = (url) => /^https?:\/\//i.test(url || '');

/**
 * Are two endpoint addresses the same, as the server compares them (src/providers.rs
 * `same_address`): scheme and host in any case, the default port written or not, a trailing /
 * or not, the path as it is. Two empty addresses are not the same.
 * @param {string} a
 * @param {string} b
 */
export function sameAddress(a, b) {
  const n = (u) => {
    const t = String(u || '').trim();
    try { return new URL(t).href.replace(/\/+$/, ''); } catch { return t.replace(/\/+$/, '').toLowerCase(); }
  };
  const x = n(a);
  return x !== '' && x === n(b);
}

const QUIRKS = {
  no_temperature: 'Simmer leaves out the temperature setting for this provider.',
  no_response_format: 'Simmer leaves out the JSON answer format for this provider and asks for JSON in the prompt.',
};
// the same for the picture model (`picture_quirks`): fields its picture requests leave out
const PICTURE_QUIRKS = {
  no_size: 'Simmer leaves out the picture size for this provider, so the size setting has no effect and pictures come in the model\'s own size.',
  no_response_format: 'Simmer leaves out the answer format of picture requests for this provider.',
};

/**
 * `ai_providers` of an answer, checked: `{ list, file, fileError }`, or null when the server
 * sends none. Entries without an id, a name or an address are left out; an id is used once.
 * @param {object} info
 */
export function providersOf(info) {
  const p = info && info.ai_providers;
  if (!p || typeof p !== 'object' || !Array.isArray(p.list)) return null;
  const seen = new Set();
  const list = p.list.filter((x) => x && text(x.id) && text(x.name) && text(x.base_url) && !seen.has(x.id) && seen.add(x.id))
    .map((x) => ({
      id: x.id, name: text(x.name), base_url: text(x.base_url),
      needs_key: x.needs_key === true, key_url: text(x.key_url),
      model: text(x.model), vision_model: text(x.vision_model),
      pictures: x.pictures === true, picture_model: text(x.picture_model),
      quirks: Array.isArray(x.quirks) ? x.quirks.filter((q) => q in QUIRKS) : [],
      picture_quirks: Array.isArray(x.picture_quirks) ? x.picture_quirks.filter((q) => q in PICTURE_QUIRKS) : [],
    }));
  return { list, file: text(p.file), fileError: text(p.file_error) };
}

/** The warning about a provider file that could not be used, or null. */
export function providerFileProblem(providers) {
  if (!providers || !providers.fileError) return null;
  return ['The provider file ', providers.file ? el('code', {}, providers.file) : 'of this server', ' could not be used: ', say(providers.fileError), ' The built-in list is shown.'];
}

/**
 * A "Provider" picker for one endpoint. Null when there are no presets or the address cannot be
 * changed here (an environment variable gives it).
 *
 * The hints of the address and the key change with the choice: build those fields with
 * `hint: picker.urlHint` and `hint: picker.keyHint`.
 * @param {ReturnType<import('./model.js').createModel>} model
 * @param {{ presets: object[], label: string, url: string, key: string, models: Object<string, string>,
 *   urlHint: any, keyHint: any, saveWord: string, pictures?: boolean }} opts
 *   `models` maps a setting to the field of a preset that suggests its value
 *   (`{ 'ai.model': 'model' }`); `urlHint` and `keyHint` are the hints without a preset.
 *   `pictures`: the picker of the picture endpoint, whose note explains `picture_quirks`, not `quirks`.
 */
export function providerPicker(model, opts) {
  if (!opts.presets.length || !model.field(opts.url) || !model.canEdit(opts.url)) return null;
  const presets = opts.presets;
  const byId = (id) => presets.find((p) => p.id === id) || null;
  const matching = (url) => presets.filter((p) => norm(p.base_url) === norm(url));

  const sel = select({ name: opts.url + '.provider', class: 'cfg-provider' },
    [{ value: CUSTOM, label: 'Custom, or a model I run myself' }, ...presets.map((p) => ({ value: p.id, label: p.name }))]);
  const urlHint = el('span', { class: 'cfg-provider-hint' });
  const keyHint = el('span', { class: 'cfg-provider-hint' });
  const quirks = el('p', { class: 'cfg-note muted cfg-provider-quirks', hidden: true });
  const f = field({ label: opts.label, control: sel, hint: `Choosing a provider fills in the address below. Nothing is saved until you ${opts.saveWord}.`, class: 'cfg-field cfg-provider-field' });

  let last = null;   // the preset whose suggestions the fields may still hold
  const paint = () => {
    const p = byId(sel.value);
    if (p) last = p;
    setKids(urlHint, p ? `Filled in from ${p.name}. You can still change it.` : opts.urlHint);
    setKids(keyHint, p && p.needs_key ? [`${p.name} needs a key.`, p.key_url && web(p.key_url) ? [' Get one at ',
      el('a', { href: p.key_url, target: '_blank', rel: 'noopener noreferrer' }, p.key_url.replace(/^https?:\/\//i, '').replace(/\/+$/, '')), '.'] : null]
      : opts.keyHint);
    const notes = !p ? [] : opts.pictures ? p.picture_quirks.map((q) => PICTURE_QUIRKS[q]) : p.quirks.map((q) => QUIRKS[q]);
    setKids(quirks, notes.join(' '));
    quirks.hidden = !notes.length;
  };
  /** The picker as the address says: the preset shown stays while it matches. */
  const follow = () => {
    const found = matching(model.get(opts.url));
    if (!found.some((p) => p.id === sel.value)) sel.value = found.length ? found[0].id : CUSTOM;
    paint();
  };

  sel.addEventListener('change', () => {
    const p = byId(sel.value);
    if (p) {
      const before = last;
      model.set(opts.url, p.base_url, sel);
      model.setError(opts.url, null);
      for (const [key, prop] of Object.entries(opts.models)) {
        const want = p[prop];
        const now = model.get(key);
        if (want && model.canEdit(key) && (!now || (before && now === before[prop]))) model.set(key, want, sel);
      }
    }
    paint();
  });
  model.onChange((k, from) => { if (k === opts.url && from !== sel) follow(); });
  follow();

  return { el: el('div', { class: 'cfg-provider-block' }, f, quirks), urlHint, keyHint };
}
