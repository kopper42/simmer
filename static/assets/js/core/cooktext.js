// .cook header (front matter) handling for the editor.
// The editor edits the existing file text instead of letting the server rebuild the front matter
// from form fields (which drops keys the form does not know). Only keys whose
// form value changed are rewritten; every other line is kept byte for byte.

/**
 * Form field -> front-matter keys. `aliases` are matched after normKey(); `key` is written when
 * the field is added; `minutes` fields get " minutes" appended; `list` fields hold arrays; an
 * `all` field rewrites every entry of its key (a second spelling is removed), like a list field.
 */
/** A repository picture path (core/pictures.js has the same pattern; cooktext imports nothing). */
const PICTURE_PATH_RE = /^images\/[0-9a-f]{2}\/[0-9a-f]{64}\.(jpg|png|webp)$/;

export const FIELD_KEYS = Object.freeze({
  title: { aliases: ['title', 'name'], key: 'title' },
  description: { aliases: ['description', 'introduction', 'summary'], key: 'description' },
  servings: { aliases: ['servings', 'serves', 'yield', 'portions'], key: 'servings' },
  prep: { aliases: ['prep_time', 'prep', 'preparation_time'], key: 'prep time', minutes: true },
  cook: { aliases: ['cook_time', 'cook', 'cooking_time'], key: 'cook time', minutes: true },
  // `source` is the link to the original (or a book title); `author` the name it is credited to.
  // They are separate keys: editing one never rewrites the other. A file
  // with only `author:` gets a new `source:` key when a source is added, right after the author.
  source: { aliases: ['source', 'source_url', 'source_name', 'url'], key: 'source', after: 'author' },
  author: { aliases: ['author'], key: 'author', after: 'source' },
  tags: { aliases: ['tags', 'tag'], key: 'tags', list: true },
  categories: { aliases: ['category', 'categories', 'course'], key: 'category', list: true },
  // recipe pictures (docs/IMAGES.md): the main picture and the gallery. A new `images`
  // key is a YAML block list (a comma string would be one value); items that stay keep their
  // exact text (quotes, comments), so an external URL is never rewritten.
  image: { aliases: ['image'], key: 'image' },
  images: { aliases: ['images'], key: 'images', list: true, block: true, keepRaw: true },
  // a main picture made by AI (docs/IMAGES.md, "Pictures made by AI"): `image_generated: true`,
  // written next to `image:` (`after`) when it is new, removed with an empty value
  image_generated: { aliases: ['image_generated'], key: 'image_generated', after: 'image' },
  // the original pictures (docs/IMAGES.md): the card or page the recipe was read from, kept with
  // it but never shown as its picture. Repository paths, written like `images` (after it when new).
  source_images: { aliases: ['source_images'], key: 'source_images', list: true, block: true, keepRaw: true, after: 'images' },
  // the original of a variation (docs/DRAFTS.md): the editor's "Variation of …" row removes it
  // with an empty value. `all`: every spelling of the key goes, as the server reads any of them.
  adapted_from: { aliases: ['adapted_from'], key: 'adapted_from', all: true },
});

/**
 * Normalise a header key the way src/cooklang.rs does: trimmed, lower case, " .-" -> "_".
 * @param {string} k
 * @returns {string}
 */
export const normKey = (k) => k.trim().toLowerCase().replace(/[ .\-]/g, '_');

/**
 * Remove matching single or double quotes around a YAML key.
 * @param {string} k
 * @returns {string}
 */
export const unquoteKey = (k) => (k.length >= 2 && (k[0] === '"' || k[0] === "'") && k.at(-1) === k[0]) ? k.slice(1, -1) : k;

/**
 * Split a .cook text into its header and body, the way src/cooklang.rs reads it.
 * Returns `{ kind: 'yaml'|'legacy'|'none', head: string[] (header lines without the --- fences),
 * sep: the blank lines between header and body, body, bom }`. CRLF is normalised to LF. A leading
 * UTF-8 BOM is not part of the header or the body (as in src/cooklang.rs and src/metadata_edit.rs):
 * `bom` is '\uFEFF' or '', and patchCookSource writes it back in front of the file.
 * @param {string} src
 * @returns {{ kind: 'yaml'|'legacy'|'none', head: string[], sep: string, body: string, bom: string }}
 */
export function splitHeader(src) {
  src = (src || '').replace(/\r\n/g, '\n');
  const bom = src.startsWith('\uFEFF') ? '\uFEFF' : '';
  src = src.slice(bom.length);
  const lines = src.split('\n');
  const finish = (kind, head, rest) => {
    const lead = rest.match(/^\n*/)[0];
    return { kind, head, sep: lead, body: rest.slice(lead.length), bom };
  };
  if (lines[0].trimEnd() === '---') {
    for (let i = 1; i < lines.length; i++) {
      if (lines[i].trimEnd() === '---') return finish('yaml', lines.slice(1, i), lines.slice(i + 1).join('\n'));
    }
  }
  let i = 0;
  while (i < lines.length && (lines[i].trim().startsWith('>>') || lines[i].trim() === '')) i++;
  const head = lines.slice(0, i);
  if (head.some((l) => l.trim().startsWith('>>'))) {
    while (head.length && head.at(-1).trim() === '') head.pop();
    return finish('legacy', head, lines.slice(head.length).join('\n'));
  }
  return finish('none', [], src);
}

/**
 * The step body shown in the text area (header removed).
 * @param {string} src
 * @returns {string}
 */
export const splitCook = (src) => splitHeader(src).body;

/**
 * A YAML scalar, double-quoted (with escapes) only when it needs to be.
 * @param {string} v
 * @returns {string}
 */
export function yamlScalar(v) {
  const needs = v === '' || /^[ \-\[{&*!|>'"%@`#?]/.test(v) || v.endsWith(' ') || v.includes(': ') || v.includes(' #') || v.includes('\n') || v.endsWith(':');
  return needs ? '"' + v.replace(/\\/g, '\\\\').replace(/"/g, '\\"').replace(/\n/g, '\\n') + '"' : v;
}

/**
 * The header entries whose key is one of `aliases`: `{ start, end, rawKey, alias, value, block? }`
 * (line indexes into `head`; `block` holds the indented continuation lines of a YAML key).
 * @param {'yaml'|'legacy'|'none'} kind
 * @param {string[]} head
 * @param {string[]} aliases
 * @returns {Array<{ start: number, end: number, rawKey: string, alias: string, value: string, block?: string[] }>}
 */
export function headerEntries(kind, head, aliases) {
  const out = [];
  for (let i = 0; i < head.length; i++) {
    const l = head[i];
    if (kind === 'legacy') {
      const t = l.trim();
      if (!t.startsWith('>>')) continue;
      const c = t.indexOf(':');
      if (c < 0) continue;
      const rawKey = t.slice(2, c).trim();
      if (aliases.includes(normKey(rawKey))) out.push({ start: i, end: i + 1, rawKey, alias: normKey(rawKey), value: t.slice(c + 1).trim() });
      continue;
    }
    if (!l || /^[\s#\-]/.test(l)) continue;
    const c = l.indexOf(':');
    if (c < 0) continue;
    const rawKey = l.slice(0, c).trim();
    const alias = normKey(unquoteKey(rawKey));
    if (!aliases.includes(alias)) continue;
    let j = i + 1;
    while (j < head.length && head[j].trim() !== '' && /^[\s\-]/.test(head[j])) j++;
    out.push({ start: i, end: j, rawKey, alias, value: l.slice(c + 1).trim(), block: head.slice(i + 1, j) });
  }
  return out;
}

/**
 * A YAML scalar's value: quotes removed (with their escapes), a trailing ` # comment` dropped.
 * @param {string} raw
 * @returns {string}
 */
export function yamlValue(raw) {
  const t = String(raw).trim();
  if (t.length >= 2 && t[0] === '"') {
    const end = t.indexOf('"', 1) > 0 ? t.search(/"(?=\s*(#.*)?$)/) : -1;
    const body = end > 0 ? t.slice(1, end) : t.slice(1, -1);
    return body.replace(/\\(.)/g, (m, c) => (c === 'n' ? '\n' : c === 't' ? '\t' : c));
  }
  if (t.length >= 2 && t[0] === "'") {
    const m = t.match(/^'((?:[^']|'')*)'/);
    return m ? m[1].replace(/''/g, "'") : t.slice(1, -1);
  }
  return t.replace(/\s+#.*$/, '');
}

/** Split a flow list's inside on commas outside quotes. */
function splitFlow(inner) {
  const out = [];
  let cur = '', q = null;
  for (const ch of inner) {
    if (q) { cur += ch; if (ch === q) q = null; continue; }
    if (ch === '"' || ch === "'") { q = ch; cur += ch; continue; }
    if (ch === ',') { out.push(cur); cur = ''; continue; }
    cur += ch;
  }
  if (cur.trim() !== '' || out.length) out.push(cur);
  return out.map((x) => x.trim()).filter((x) => x !== '');
}

/**
 * The items of a list entry (from headerEntries) as `{ value, raw }`, whatever its style: a block
 * list (`- x` lines), a flow list (`[a, "b"]`), a legacy comma list or a single scalar.
 * @param {'yaml'|'legacy'} kind
 * @param {{ value: string, block?: string[] }} entry
 * @returns {Array<{ value: string, raw: string }>}
 */
export function listItems(kind, entry) {
  const v = entry.value.replace(/\s+#.*$/, '').trim();
  if (kind === 'legacy') return v.split(',').map((x) => x.trim()).filter(Boolean).map((x) => ({ value: x, raw: x }));
  if (v === '' && entry.block && entry.block.length) {
    return entry.block.map((l) => l.match(/^\s*-\s?(.*)$/)).filter(Boolean).map((m) => m[1].trim()).filter((x) => x !== '').map((raw) => ({ value: yamlValue(raw), raw }));
  }
  if (v.startsWith('[') && v.endsWith(']')) return splitFlow(v.slice(1, -1)).map((raw) => ({ value: yamlValue(raw), raw }));
  // a plain `images: a, b` is a comma list when every part is a picture path (as the server reads it)
  const parts = v.split(',').map((x) => x.trim()).filter(Boolean);
  if (parts.length > 1 && parts.every((x) => PICTURE_PATH_RE.test(x))) return parts.map((x) => ({ value: x, raw: x }));
  return v === '' ? [] : [{ value: yamlValue(entry.value), raw: entry.value.trim() }];
}

/**
 * The picture keys of a .cook text as values: `{ image: string ('' when none), images: string[],
 * source_images: string[] }` (`source_images`: the original pictures). Paths and external URLs
 * alike; the editor tells them apart.
 * @param {string} src
 * @returns {{ image: string, images: string[], source_images: string[] }}
 */
export function readPictureFields(src) {
  const { kind, head } = splitHeader(src);
  if (kind === 'none') return { image: '', images: [], source_images: [] };
  const main = headerEntries(kind, head, FIELD_KEYS.image.aliases)[0];
  const image = main ? (kind === 'legacy' ? main.value : yamlValue(main.value)) : '';
  const list = (field) => headerEntries(kind, head, FIELD_KEYS[field].aliases).flatMap((e) => listItems(kind, e).map((x) => x.value));
  return { image, images: list('images'), source_images: list('source_images') };
}

/**
 * Whether the header marks the main picture as made by AI (`image_generated: true`, also
 * `yes`/`on`, any case, quoted or not): 'true' or ''. The editor compares it like a text field.
 * @param {string} src
 * @returns {'true'|''}
 */
export function readGeneratedFlag(src) {
  const { kind, head } = splitHeader(src);
  if (kind === 'none') return '';
  const e = headerEntries(kind, head, FIELD_KEYS.image_generated.aliases)[0];
  if (!e) return '';
  const v = kind === 'legacy' ? e.value : yamlValue(e.value);
  return /^(true|yes|on)$/i.test(v.trim()) ? 'true' : '';
}

/**
 * The value of a text field's front-matter key (the first alias found, as patchCookSource picks
 * it), or null when the header has no such key.
 * @param {string} src
 * @param {string} field a key of FIELD_KEYS that is not a list
 * @returns {string|null}
 */
export function readField(src, field) {
  const spec = FIELD_KEYS[field];
  const { kind, head } = splitHeader(src);
  if (!spec || kind === 'none') return null;
  const entries = headerEntries(kind, head, spec.aliases);
  const e = spec.aliases.map((a) => entries.find((x) => x.alias === a)).find(Boolean);
  if (!e) return null;
  return kind === 'legacy' ? e.value : yamlValue(e.value);
}

/**
 * The file with `path` as its main picture and, when `generated`, `image_generated: true` next to
 * it (a whole-file update from the recipe page). Only those two header keys change; every other
 * byte of the file stays as it was. A file without a header gets YAML front matter.
 * @param {string} src
 * @param {string} path
 * @param {{ generated?: boolean }} [opts]
 * @returns {string}
 */
export function withMainPicture(src, path, { generated = false } = {}) {
  return patchCookSource(src, splitCook(src), { image: path, image_generated: generated ? 'true' : '' }).text;
}

/**
 * The header line(s) for one field, in the style of the entry it replaces (`like`): block list,
 * flow list or comma list for lists; `>> key: value` for legacy headers.
 * @param {'yaml'|'legacy'} kind
 * @param {string} key
 * @param {{ list?: boolean }} spec
 * @param {string|string[]} value
 * @param {object} [like]
 * @returns {string[]}
 */
export function formatEntry(kind, key, spec, value, like) {
  if (kind === 'legacy') return [`>> ${key}: ${spec.list ? value.join(', ') : value}`];
  if (!spec.list) return [`${key}: ${yamlScalar(value)}`];
  // keepRaw: an item that was already there is written exactly as it was
  const raws = new Map();
  if (spec.keepRaw && like) for (const it of listItems(kind, like)) if (!raws.has(it.value)) raws.set(it.value, it.raw);
  const item = (v) => (raws.has(v) ? raws.get(v) : yamlScalar(v));
  if (like && like.value === '' && like.block.length) {
    const indent = like.block[0].match(/^\s*/)[0];
    return [`${key}:`, ...value.map((v) => `${indent}- ${item(v)}`)];
  }
  if (spec.block && !(like && like.value.startsWith('['))) return [`${key}:`, ...value.map((v) => `  - ${item(v)}`)];
  const simple = value.every((v) => !v.includes(',') && yamlScalar(v) === v);
  if (like && like.value.startsWith('[')) return [`${key}: [${value.map(item).join(', ')}]`];
  return [simple ? `${key}: ${value.join(', ')}` : `${key}: [${value.map(yamlScalar).join(', ')}]`];
}

/**
 * Rewrite the header of `source` so the fields in `changes` ({field: newValue}, keys of
 * FIELD_KEYS) take effect, leaving every other line untouched; `body` replaces the body.
 * Returns { text, bodyLine, warnings } where bodyLine is the number of lines before the body
 * (to map preview line numbers back to the text area) and warnings explains list keys that are
 * also set by ">>" lines inside the steps.
 * @param {string} source the file as loaded
 * @param {string} body the edited body
 * @param {Object<string, string|string[]>} changes
 * @returns {{ text: string, bodyLine: number, warnings: string[] }}
 */
export function patchCookSource(source, body, changes) {
  const parts = splitHeader(source);
  let { kind, head } = parts;
  head = head.slice();
  const warnings = [];
  const fields = Object.keys(changes);
  if (kind === 'none' && fields.length) kind = 'yaml';
  for (const f of fields) {
    const spec = FIELD_KEYS[f];
    let value = changes[f];
    if (spec.minutes && value !== '') value = `${value} minutes`;
    const entries = headerEntries(kind, head, spec.aliases);
    const empty = spec.list ? !value.length : value === '';
    let target;
    if (spec.list || spec.all) target = entries;
    else { const pick = spec.aliases.map((a) => entries.find((e) => e.alias === a)).find(Boolean); target = pick ? [pick] : []; }
    const replacement = empty ? [] : formatEntry(kind, target[0] ? target[0].rawKey : spec.key, spec, value, target[0]);
    if (target.length) {
      // remove from the bottom up so earlier indexes stay valid; the first entry gets the new lines
      for (let k = target.length - 1; k >= 0; k--) head.splice(target[k].start, target[k].end - target[k].start, ...(k === 0 ? replacement : []));
    } else if (replacement.length) {
      let at = head.length;
      while (at > 0 && head[at - 1].trim() === '') at--;
      // a key that belongs with another one goes right after it when that one is there
      const anchor = spec.after ? headerEntries(kind, head, FIELD_KEYS[spec.after].aliases)[0] : null;
      if (anchor) at = anchor.end;
      head.splice(at, 0, ...replacement);
    }
    if (spec.list && new RegExp('^\\s*>>\\s*(' + spec.aliases.join('|') + ')\\s*:', 'im').test(body)) {
      warnings.push(`This recipe also sets ${spec.key} in a ">>" line inside the steps text; edit that line too, or the old values stay.`);
    }
  }
  let prefix;
  if (kind === 'yaml') prefix = ['---', ...head, '---'].join('\n') + '\n' + (parts.kind === 'yaml' ? parts.sep : '\n');
  else if (kind === 'legacy') prefix = head.join('\n') + '\n' + parts.sep;
  else prefix = parts.sep;
  prefix = parts.bom + prefix;
  return { text: prefix + body, bodyLine: prefix.split('\n').length - 1, warnings };
}
