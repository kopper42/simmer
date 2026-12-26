// Temporary variations ("Use once" in the Variation sheet, views/recipe-variation.js): an AI
// variation of a saved recipe that is not saved to the collection. The draft lives only in this
// browser (localStorage) and opens as a read-only recipe (views/recipe-once.js, #/r/:id/once/:key)
// with cook mode (#/r/:id/once/:key/cook). Nothing is written to the server.
//
// One localStorage item holds a JSON array of entries, newest first:
//   { key, recipeId, recipeTitle, revision, instruction, draft, warnings, method, model, made, owner }
// `key` is random and URL-safe, `recipeId` the original's id, `recipeTitle` its title when the
// variation was made, `revision` WriteContract.revisionOf(original) then, `draft` the draft exactly
// as POST /api/recipes/draft answered it, `made` ms since the epoch, `owner` the uid of whoever made
// it (null for a visitor who is not logged in).
//
// An entry is kept for LIFETIME_MS (7 days) or until it is discarded; older entries are dropped on
// every read. When a user's session ends (they log out, or the server ends it: a 401) their
// entries are deleted from this browser (followSession(), started by shell.js), so the next person
// at it finds nothing of theirs; a visitor's entries stay (a visitor never logs out). At most MAX_ENTRIES are kept (the oldest goes). Like the draft queue
// (core/state.js checkQueueOwner) an entry belongs to its owner: only the user who made it sees it,
// and a visitor's entries only a visitor. A full or unavailable localStorage never throws: add()
// then keeps the entry in memory for this page, so the view still opens.
//
// Kept for this browser (localStorage):
//   simmer-once   the entries (JSON array)

import * as state from './state.js';
import { api } from './api.js';
import { isPicturePath, refFromPath } from './pictures.js';

const KEY = 'simmer-once';
/** How long a temporary variation is kept: 7 days. */
export const LIFETIME_MS = 7 * 24 * 60 * 60 * 1000;
/** The most entries kept (all users of this browser together); the oldest goes first. */
export const MAX_ENTRIES = 20;

/** Entries that could not be stored (a full or unavailable localStorage): this page only. */
let memory = [];

const isObj = (x) => !!x && typeof x === 'object' && !Array.isArray(x);
const valid = (e) => isObj(e) && typeof e.key === 'string' && !!e.key && typeof e.recipeId === 'string' && !!e.recipeId
  && isObj(e.draft) && Number.isFinite(e.made);
const fresh = (e, now) => e.made + LIFETIME_MS > now && e.made <= now + 60000;
const mine = (e) => (e.owner ?? null) === (state.user() ?? null);

/** Every stored entry that is still valid and fresh (all owners); writes back what was dropped. */
function readStored() {
  let raw = null;
  try { raw = localStorage.getItem(KEY); } catch { return []; }
  if (raw == null) return [];
  let list;
  try { list = JSON.parse(raw); } catch { list = null; }
  if (!Array.isArray(list)) { write([]); return []; }
  const now = Date.now();
  const kept = list.filter((e) => valid(e) && fresh(e, now));
  if (kept.length !== list.length) write(kept);
  return kept;
}

/** Store the list; false when this browser keeps nothing (or not that much). */
function write(list) {
  try {
    if (list.length) localStorage.setItem(KEY, JSON.stringify(list));
    else localStorage.removeItem(KEY);
    return true;
  } catch { return false; }
}

/** Stored and in-memory entries, fresh only, newest first (all owners). */
function all() {
  const now = Date.now();
  memory = memory.filter((e) => fresh(e, now));
  const stored = readStored();
  const seen = new Set(stored.map((e) => e.key));
  return [...stored, ...memory.filter((e) => !seen.has(e.key))].sort((a, b) => b.made - a.made);
}

/** A random URL-safe key (16 characters). */
function newKey() {
  const bytes = new Uint8Array(12);
  crypto.getRandomValues(bytes);
  return btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/**
 * Keep a new temporary variation, made now by the user logged in now.
 * @param {{ recipeId: string, recipeTitle?: string, revision?: string|null, instruction?: string, draft: object,
 *   warnings?: string[], method?: string, model?: string|null }} fields
 * @returns {object} the entry
 */
export function add(fields) {
  const entry = {
    key: newKey(),
    recipeId: String(fields.recipeId),
    recipeTitle: String(fields.recipeTitle || ''),
    revision: fields.revision || null,
    instruction: String(fields.instruction || ''),
    draft: fields.draft,
    warnings: Array.isArray(fields.warnings) ? fields.warnings.map(String) : [],
    method: fields.method || 'ai',
    model: fields.model ?? null,
    made: Date.now(),
    owner: state.user() ?? null,
  };
  const stored = readStored();
  stored.unshift(entry);
  stored.sort((a, b) => b.made - a.made);
  if (!write(stored.slice(0, MAX_ENTRIES))) {
    memory.unshift(entry);
    memory = memory.slice(0, MAX_ENTRIES);
  }
  return entry;
}

/**
 * The entry with this key when it is fresh and belongs to the visitor now, else null.
 * @param {string} key
 * @returns {object|null}
 */
export function get(key) {
  return all().find((e) => e.key === key && mine(e)) || null;
}

/**
 * The visitor's entries, newest first; only those of one original with `recipeId`.
 * @param {string} [recipeId]
 * @returns {object[]}
 */
export function list(recipeId) {
  return all().filter((e) => mine(e) && (recipeId == null || e.recipeId === recipeId));
}

/**
 * Forget an entry (no error when it is not there).
 * @param {string} key
 */
export function remove(key) {
  memory = memory.filter((e) => e.key !== key);
  const stored = readStored();
  const left = stored.filter((e) => e.key !== key);
  if (left.length !== stored.length) write(left);
  // its ticks and its cook-mode step in this tab (core/render.js, views/cook-mode.js)
  try { for (const k of ['simmer-ticks:', 'simmer-cook-step:']) sessionStorage.removeItem(k + onceId(key)); } catch { /* storage unavailable */ }
}

/**
 * Forget every entry of one user (their uid), with its ticks and cook-mode step in this tab.
 * @param {string} owner
 */
export function forgetOwner(owner) {
  if (!owner) return;
  const gone = all().filter((e) => e.owner === owner);
  if (!gone.length) return;
  memory = memory.filter((e) => e.owner !== owner);
  const stored = readStored();
  write(stored.filter((e) => e.owner !== owner));
  try {
    for (const e of gone) for (const k of ['simmer-ticks:', 'simmer-cook-step:']) sessionStorage.removeItem(k + onceId(e.key));
  } catch { /* storage unavailable */ }
}

let following = false;
/** Delete a user's entries when their session ends (state.onSessionEnd). Called once by shell.js. */
export function followSession() {
  if (following) return;
  following = true;
  state.onSessionEnd(forgetOwner);
  // the meal plan suggestions kept in this tab (views/meal-plan-suggest.js) were made for the
  // user whose session ends: the next person at this tab must not be shown them
  state.onSessionEnd(() => { try { sessionStorage.removeItem('simmer-plan-suggest'); } catch { /* storage unavailable */ } });
}

/**
 * Remember whether an entry's notice is folded up (views/recipe-once.js), with the entry.
 * @param {string} key
 * @param {boolean} folded
 */
export function setFolded(key, folded) {
  const m = memory.find((e) => e.key === key);
  if (m) m.folded = !!folded;
  const stored = readStored();
  const e = stored.find((x) => x.key === key);
  if (e) { e.folded = !!folded; write(stored); }
}

/**
 * Until when an entry is kept (ms since the epoch).
 * @param {object} entry
 * @returns {number}
 */
export const keptUntil = (entry) => entry.made + LIFETIME_MS;

/**
 * The date an entry is kept until, short and in the browser's language ("Fri 18 Dec").
 * @param {object} entry
 * @returns {string}
 */
export const keptUntilText = (entry) => new Date(keptUntil(entry)).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' });

/**
 * The id a temporary variation goes by wherever the UI keys things by recipe id (ingredient ticks,
 * the cook-mode step, timer keys), so nothing is shared with the original.
 * @param {string} key
 * @returns {string}
 */
export const onceId = (key) => 'once-' + key;

const str = (v) => (v == null ? '' : String(v).trim());
const num = (v) => (v == null || v === '' || !Number.isFinite(Number(v)) ? undefined : Number(v));

/**
 * The POST /api/recipes/preview body for a draft, built like the editor builds a new recipe's
 * (views/editor.js buildRequest).
 * @param {object} dr the draft
 * @returns {object}
 */
export function previewPayload(dr) {
  const servings = str(dr.servings_text) || str(dr.servings);
  const intServings = /^\d+$/.test(servings) ? Number(servings) : undefined;
  const payload = {
    title: str(dr.title) || 'Variation',
    description: str(dr.description) || undefined,
    servings: intServings,
    prep_minutes: num(dr.prep_minutes),
    cook_minutes: num(dr.cook_minutes),
    source: str(dr.source) || undefined,
    author: str(dr.author) || undefined,
    tags: Array.isArray(dr.tags) ? dr.tags.filter((x) => typeof x === 'string') : [],
    categories: Array.isArray(dr.categories) ? dr.categories.filter((x) => typeof x === 'string') : [],
    body: str(dr.body),
  };
  const metadata = {};
  if (servings && intServings === undefined) metadata.servings = servings;
  if (typeof dr.image === 'string' && dr.image) {
    payload.image = dr.image;
    if (dr.image_generated === true) metadata.image_generated = true;
  }
  if (typeof dr.adapted_from === 'string' && dr.adapted_from) metadata.adapted_from = dr.adapted_from;
  if (Object.keys(metadata).length) payload.metadata = metadata;
  return payload;
}

/**
 * The entry as a recipe for the shared rendering (core/render.js): the preview answer with the
 * draft's own words, `id` from onceId() and the draft's main picture.
 * @param {object} entry
 * @param {object} p the POST /api/recipes/preview answer
 * @returns {object}
 */
export function recipeOf(entry, p) {
  const dr = entry.draft || {};
  const image = p.image || (isPicturePath(dr.image) ? { ...refFromPath(dr.image), ...(dr.image_generated === true ? { generated: true } : {}) } : null);
  return {
    ...p,
    id: onceId(entry.key),
    title: str(p.title) || str(dr.title) || 'Variation',
    description: str(dr.description) || null,
    // the preview's `source` is the file text; the source of the recipe is `source_name`
    source: p.source_name ?? (str(dr.source) || null),
    author: p.author ?? (str(dr.author) || null),
    servings_text: p.servings_text ?? (str(dr.servings_text) || null),
    image,
    images: Array.isArray(p.images) ? p.images : [],
    cook_source: p.source,
  };
}

/**
 * Ask the server to render the entry's draft (POST /api/recipes/preview: nothing is saved) and
 * return it as a recipe (recipeOf).
 * @param {object} entry
 * @param {{ signal?: AbortSignal }} [opts]
 * @returns {Promise<object>}
 */
export async function loadRecipe(entry, opts = {}) {
  const p = await api('/api/recipes/preview', { method: 'POST', body: previewPayload(entry.draft || {}), signal: opts.signal });
  return recipeOf(entry, p || {});
}
