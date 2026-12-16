'use strict';
// The setup API and the settings API of the stub (docs/SETUP_API.md; src/setup/).
//
// Every shape comes from tests/ui/fixtures/setup-responses.json, which the REAL server answered
// (tests/ui/tools/capture-setup-fixtures.cjs): the description of each setting (key, kind,
// secret, help, default, where it applies), the errors with their statuses, codes and messages,
// the answers of the Test calls, of finish and of a change. The stub keeps the settings in
// memory and fills those shapes in. Where an answer could not be recorded on a machine with no
// git server and no directory (a git store that answers, a directory that knows a name), it is
// built from the words of src/setup/probe.rs; those places say so.
//
// Setup mode: `opts.setup` ({ code, proxy, fixed, existing, adminNeeded, maxWrong, blockSecs,
// finishFails, restartPending, samplesFail }). The setup code is `opts.setup.code` (default SETUP_CODE); a
// wrong one is counted and over `maxWrong` (default 10, as on the server) every attempt gets
// 429 with Retry-After `blockSecs` (default 60). `fixed` is `{ key: { value, variable } }`: the
// settings an environment variable gives. `proxy: true` answers as to a request that came
// through an HTTPS proxy. `finishFails` ('database', 'store' or `{ status, body }`) makes finish
// fail; set it back to null and the next finish succeeds. After a finish the stub is a server in
// normal operation: the administrator can log in with the password that was chosen. `samples:
// true` in finish answers `samples: {added: 12, skipped: 0}`, or `{error: samplesFail}`.
//
// Normal operation: `opts.settings` ({ file, secrets, fixed, restartPending }): `file` is what
// the config file holds ({ key: value }), `secrets` the keys of the secrets that are saved,
// `restartPending` the keys whose value in the file waits for a restart. Without it the config
// file is what the stub's other options say (`opts.access`, `opts.mcpMode`, `opts.ai`,
// `opts.localAccounts`). A change (PUT /api/settings) is applied to those options, so that
// GET /api/me follows at once, as on the server.
//
// Test calls: `opts.tests` ({ database, store, ai, ldap }: an answer, or a function of the
// request body returning `{ status, body }`) replaces the answers below, which follow the
// request: an address that contains "unreachable" cannot be reached, "locked" wants a key, a
// file whose path contains "missing" cannot be read, and the directory knows `opts.users`.
//
// AI provider presets: both GET /api/setup/state and GET /api/settings carry `ai_providers`
// (`{ list, file, file_found, file_error }`). Without `opts.aiProviders` it is the built-in list
// below (written by hand from the server's contract, not recorded). `opts.aiProviders` replaces
// it: an object whose fields are taken over the default (`{ list: [...] }`, `{ file_error: '...' }`),
// or null, which leaves the key out, as an older server does.

const crypto = require('node:crypto');
const SR = require('../fixtures/setup-responses.json');

// `[shopping.destination]` (docs/SETTINGS.md; src/config/settings.rs, group "shopping" of
// src/setup/change.rs): the server lists these in the group "shopping". The recorded fixture is
// older than them, so their descriptions are written here from src/config/settings.rs, in its
// order, and added to the recorded groups before anything reads them.
const DEST_HELP = {
  type: 'Where the lists go besides Simmer (docs/SHOPPING_LISTS.md section 6): none (Simmer only) or webhook (a signed POST of the whole list after every change). Which lists go there is chosen per list by an administrator (docs/SHOPPING_API.md, "Destinations"). Another type or address drops the links to the old one here; nothing is deleted there. Changed in Settings without a restart.',
  url: 'The destination\'s address (http:// or https://; a private address is fine). For the webhook, the address the POST goes to. Redirects are never followed.',
  user: 'The user name, for a destination that needs one with its secret.',
  secret: 'The destination\'s one secret: the webhook\'s signing secret (HMAC-SHA256 of the body), and later a token or a password. One server has one destination, so it has one secret. Typed into Settings it is kept in <data directory>/secrets/shopping-destination; set by a variable it is fixed. A webhook without a secret sends nothing.',
  direction: 'What comes back from the destination: two_way (ticks, changed text, deleted and new items), send_and_ticks (only ticks) or send_only (nothing; a change made there to an item Simmer made is overwritten when the destination is next read). A type that cannot take changes back (the webhook) is always send_only.',
  poll_interval_secs: 'How often Simmer asks the destination for changes made there, in seconds (at least 15). A destination that tells about changes is asked at once.',
  aisle_in_title: 'Put the aisle in front of an item\'s title ("Produce: 2 lemons") where the destination has no categories.',
  recipes_in_description: 'Send the line\'s note and the recipes it is for as the item\'s description, where the destination has one.',
  keep_ticked_for_a_day: 'A ticked item stays in the destination for a day and is then deleted there (Simmer\'s list is not changed). false: it stays there, ticked, until the cart is cleared in Simmer.',
  new_lists: 'A list created in Simmer: ask (an administrator chooses where it goes) or create (a list of the same name is made there, where the destination can; a webhook is switched on for it).',
  tls_ca: 'CA certificate (PEM) that signed the destination\'s certificate, for one from a private CA. Unset: the system\'s trusted certificates.',
};
const DEST_KIND = { type: ['text', 'none'], url: ['text', null], user: ['text', null], secret: ['text', null], direction: ['text', 'two_way'], poll_interval_secs: ['number', 60], aisle_in_title: ['boolean', false], recipes_in_description: ['boolean', true], keep_ticked_for_a_day: ['boolean', false], new_lists: ['text', 'ask'], tls_ca: ['path', null] };
for (const [name, help] of Object.entries(DEST_HELP)) {
  const key = 'shopping.destination.' + name;
  const [kind, value] = DEST_KIND[name];
  const secret = name === 'secret';
  const d = { key, kind, secret, set: value != null && !secret, value: secret ? null : value, source: 'default', fixed: false, variable: null, editable: true, applies: 'live', help };
  for (const body of [SR.state.body, SR.settings.body]) if (body.groups.shopping && !body.groups.shopping.fields[key]) body.groups.shopping.fields[key] = { ...d };
}
// `shopping.offline` (src/config/settings.rs): the recorded fixture is older than it too, so it is
// added the same way, right after `shopping.unit_hint`.
const OFFLINE_HELP = 'The shopping lists without a connection (docs/SHOPPING_LISTS.md section 8a): a browser that has opened Simmer keeps the page and a copy of the lists, shows them where the server cannot be reached, and sends the ticks made there when it is back. Needs shopping lists on (shopping.enabled) and https. false: browsers are told to remove what they kept. A lost phone shows its copy of the lists for up to 7 days. Changed in Settings without a restart.';
for (const body of [SR.state.body, SR.settings.body]) {
  const g = body.groups.shopping;
  if (!g || g.fields['shopping.offline']) continue;
  const fields = {};
  for (const [k, v] of Object.entries(g.fields)) {
    fields[k] = v;
    if (k === 'shopping.unit_hint') fields['shopping.offline'] = { key: 'shopping.offline', kind: 'boolean', secret: false, set: true, value: false, source: 'default', fixed: false, variable: null, editable: true, applies: 'live', help: OFFLINE_HELP };
  }
  g.fields = fields;
}
/** The destination types the stub's server has besides "none" (stub-shopping-dest.cjs can offer others). */
const DEST_TYPES = ['webhook', 'home_assistant', 'caldav'];

const SETUP_CODE = 'K7QM-2XWD-9RTA-HB4N';
const clone = (x) => JSON.parse(JSON.stringify(x));
const normalCode = (s) => String(s || '').replace(/[\s-]/g, '').toUpperCase();
const err = (status, code, message, extra = {}) => ({ status, body: { error: { code, message, ...extra } } });
const LEVEL_KEYS = ['read', 'add', 'modify', 'remove', 'note', 'ai', 'admin', 'shopping_read', 'shopping_write'];
const UNIT_HINTS = ['off', 'metric', 'us'];
const LEVELS = ['anyone', 'user', 'admin', 'off'];
const AI_MODELS = SR.test.ai_ok.body.models;
// The setup state shows a setting that finishing writes for a new installation with THAT value
// (`defaults.set`: MCP off, AI off). The defaults of a server that runs with nothing set are
// these (docs/SETTINGS.md); the stub needs them for a server in normal operation.
const SERVER_DEFAULT = { 'ai.enabled': true, 'mcp.mode': 'read-write' };
/** The description of every setting as a server gives it with nothing set (all defaults), by key. */
const BASE = {};
for (const [group, g] of Object.entries(SR.state.body.groups)) {
  for (const [key, d0] of Object.entries(g.fields)) {
    const d = clone(d0);
    if (key in SERVER_DEFAULT) d.value = SERVER_DEFAULT[key];
    BASE[key] = { group, d };
  }
}
const OTHER = SR.settings.body.other;
/** Keys in the order the server lists them: the groups of GET /api/settings, each in its own order. */
const ORDER = Object.keys(BASE);
const inOrder = (keys) => ORDER.filter((k) => keys.includes(k));

// the built-in provider presets of the server (`ai_providers.list`), in display order
const preset = (id, name, base_url, key_url, pictures = false, paths = [null, null], keyCheck = null, pictureQuirks = []) => ({ id, name, base_url, needs_key: true, key_url, model: null, vision_model: null, pictures, picture_model: null, picture_path: paths[0], picture_models_path: paths[1], key_check_path: keyCheck, quirks: [], picture_quirks: pictureQuirks });
const AI_PROVIDERS = Object.freeze({
  list: [
    preset('anthropic', 'Anthropic', 'https://api.anthropic.com/v1', 'https://console.anthropic.com/settings/keys'),
    preset('google', 'Google Gemini', 'https://generativelanguage.googleapis.com/v1beta/openai', 'https://aistudio.google.com/apikey', true),
    preset('mistral', 'Mistral', 'https://api.mistral.ai/v1', 'https://console.mistral.ai/api-keys'),
    preset('openai', 'OpenAI', 'https://api.openai.com/v1', 'https://platform.openai.com/api-keys', true, undefined, null, ['no_response_format']),
    preset('openrouter', 'OpenRouter', 'https://openrouter.ai/api/v1', 'https://openrouter.ai/keys', true, ['images', 'images/models'], 'key'),
    preset('xai', 'xAI', 'https://api.x.ai/v1', 'https://console.x.ai', true, undefined, null, ['no_size']),
  ],
  file: '/var/lib/simmer/ai-providers.toml',
  file_found: false,
  file_error: null,
});
/** `ai_providers` of the two answers, or undefined to leave it out. */
function providersOf(stub) {
  const o = stub.opts.aiProviders;
  if (o === null) return undefined;
  return { ...clone(AI_PROVIDERS), ...clone(o || {}) };
}

/** The settings a new stub starts with. */
function init(stub) {
  const o = stub.opts;
  const given = o.settings || {};
  const conf = {
    file: new Map(Object.entries(given.file || {})),
    secrets: new Set(given.secrets || []),
    fixed: { ...((o.setup && o.setup.fixed) || {}), ...(given.fixed || {}) },
    generation: 0,
    wrong: 0,
    blockedUntil: 0,
  };
  if (o.setup) {
    if (o.mcpToken === undefined) o.mcpToken = null;   // a server that is not set up has no token
  } else if (!o.settings) {
    // the config file that makes the server behave as the stub's other options say
    const a = o.access || {};
    if (a.preset) conf.file.set('access.preset', a.preset);
    for (const [g, v] of Object.entries(a.levels || {})) conf.file.set('access.' + g, v);
    conf.file.set('mcp.mode', stub.mcpMode());
    if (o.localAccounts === false) conf.file.set('auth.local.enabled', false);
    const ai = stub.aiFeatures();
    conf.file.set('ai.base_url', 'http://ai.example.org:8080/v1');
    conf.file.set('ai.model', AI_MODELS[0]);
    for (const [f, on] of Object.entries(ai)) if (!on && f !== 'picture_gen') conf.file.set('ai.features.' + f, false);
    const shop = stub.shopping();
    if (shop.enabled) conf.file.set('shopping.enabled', true);
    if (shop.unit_hint !== 'off') conf.file.set('shopping.unit_hint', shop.unit_hint);
    if (shop.offline) conf.file.set('shopping.offline', true);
  }
  // the destination of stub-shopping-dest.cjs: `opts.shoppingDest.settings` ({ type, url, ... }
  // without the prefix) goes into the config file, `secret: true` saves a secret, `secretFixed`
  // gives it by a variable
  const dest = o.shoppingDest || {};
  for (const [k, v] of Object.entries(dest.settings || {})) conf.file.set('shopping.destination.' + k, v);
  if (dest.secret) conf.secrets.add('shopping.destination.secret');
  if (dest.secretFixed) conf.fixed['shopping.destination.secret'] = { value: 'from-a-variable', variable: dest.secretFixed === true ? 'SIMMER_SHOPPING_DESTINATION_SECRET_FILE' : dest.secretFixed };
  return conf;
}

/** The destination types the server offers besides none (`opts.shoppingDest.types`, names or `{ name, title }`). */
function destTypes(stub) {
  const t = (stub.opts.shoppingDest || {}).types;
  return Array.isArray(t) ? t.map((x) => (typeof x === 'string' ? x : x.name)).filter((n) => n !== 'none') : DEST_TYPES;
}

/** The value in effect: what a variable gives, else the config file, else the default. */
function effective(stub, key, file = stub.conf.file) {
  const fx = stub.conf.fixed[key];
  if (fx) return fx.value === undefined ? null : fx.value;
  if (file.has(key)) return file.get(key);
  return BASE[key] ? BASE[key].d.value : null;
}

/** `defaults.set` of the setup state: what finishing writes when the request does not name these keys. */
function setupDefaults(stub) {
  const defaults = clone(SR.state.body.defaults.set);
  // a setting a variable gives is not among them, and AI is not switched off where an endpoint is given
  for (const k of Object.keys(defaults)) if (stub.conf.fixed[k]) delete defaults[k];
  if (effective(stub, 'ai.base_url')) delete defaults['ai.enabled'];
  return defaults;
}

/** `groups` of GET /api/setup/state and GET /api/settings. */
function describeGroups(stub, phase) {
  const pending = (stub.opts.settings && stub.opts.settings.restartPending) || [];
  const out = {};
  for (const [group, g] of Object.entries(SR.state.body.groups)) {
    const running = SR.settings.body.groups[group];
    const fields = {};
    for (const key of Object.keys(g.fields)) {
      const d = clone(BASE[key].d);
      // setup: a setting among the defaults of a new installation is shown with that value
      if (phase === 'setup' && key in setupDefaults(stub)) d.value = setupDefaults(stub)[key];
      if (phase === 'settings') {
        d.editable = running.fields[key].editable;
        if ('restart_pending' in running.fields[key]) d.restart_pending = pending.includes(key);
      }
      const fx = stub.conf.fixed[key];
      if (fx) {
        Object.assign(d, { source: 'variable', fixed: true, variable: fx.variable, editable: false, set: true, value: d.secret ? null : fx.value });
      } else if (d.secret) {
        if (stub.conf.secrets.has(key)) Object.assign(d, { set: true, source: 'file' });
      } else if (stub.conf.file.has(key)) {
        const v = stub.conf.file.get(key);
        Object.assign(d, { value: v, set: !(v === '' || v == null || (Array.isArray(v) && !v.length)), source: 'file' });
      }
      fields[key] = d;
    }
    out[group] = { title: g.title, applies: phase === 'settings' ? running.applies : g.applies, fields };
  }
  return out;
}

const ldapMethod = (get) => (!get('auth.ldap.url') ? 'off' : get('auth.ldap.bind_dn') ? 'advanced' : get('auth.ldap.name_pattern') ? 'simple' : 'off');

/** Make the stub's other options say what the settings say, so GET /api/me follows a change. */
function apply(stub) {
  const o = stub.opts;
  const get = (k) => effective(stub, k);
  const named = (k) => stub.conf.file.has(k) || !!stub.conf.fixed[k];
  o.access = { ...(o.access || {}), preset: get('access.preset') || 'shared', levels: Object.fromEntries(LEVEL_KEYS.filter((g) => get('access.' + g) && (named('access.' + g))).map((g) => [g, get('access.' + g)])) };
  o.mcpMode = get('mcp.mode');
  o.localAccounts = get('auth.local.enabled') !== false;
  const on = get('ai.enabled') === true && !!get('ai.base_url') && !!get('ai.model');
  o.ai = {
    ask: on && get('ai.features.ask') !== false,
    smart_scale: on && get('ai.features.smart_scale') !== false,
    drafts: on && get('ai.features.drafts') !== false,
    picture_gen: on && get('ai.features.picture_gen') !== false && (!!get('ai.picture_gen.base_url') || !!o.imageGen),
    shopping: on && get('ai.features.shopping') !== false,
  };
  o.shopping = { enabled: get('shopping.enabled') === true, unit_hint: get('shopping.unit_hint') || 'off', offline: get('shopping.offline') === true };
}

// ---- a change: `{ set, unset, secrets }` (src/setup/change.rs parse and plan) ------------------

const WRONG_KIND = { text: 'must be text', path: 'must be text', number: 'must be a whole number', boolean: 'must be true or false', list: 'must be a list of strings', path_list: 'must be a list of strings' };
function kindProblem(d, v) {
  if (d.kind === 'boolean') return typeof v === 'boolean' ? null : WRONG_KIND.boolean;
  if (d.kind === 'number') return Number.isInteger(v) && v >= 0 ? null : WRONG_KIND.number;
  if (d.kind === 'list' || d.kind === 'path_list') return Array.isArray(v) && v.every((x) => typeof x === 'string') ? null : WRONG_KIND.list;
  if (typeof v !== 'string') return WRONG_KIND.text;
  return /[\n\r\0]/.test(v) ? 'must be one line of text' : null;
}

/** The recorded error `from` with the recorded setting's key replaced by `key`. */
function like(from, was, key, extra = {}) {
  const e = clone(from);
  e.body.error.message = e.body.error.message.split(was).join(key);
  if ('setting' in e.body.error) e.body.error.setting = key;
  Object.assign(e.body.error, extra);
  return e;
}
/** `setting` when the error is about one setting, `settings` when it is about several (as the server does). */
function about(e, keys) {
  delete e.body.error.setting; delete e.body.error.settings;
  if (keys.length === 1) e.body.error.setting = keys[0];
  else if (keys.length > 1) e.body.error.settings = keys;
  return e;
}

/**
 * Check a change and work out the config file it leads to. Resolves to `{ error }` or to
 * `{ file, secrets, names }`.
 */
function plan(stub, body, phase, allowed) {
  body = body || {};
  // a body of another shape: 400 bad_request with the field (src/setup/mod.rs Body)
  const shape = phase === 'setup' ? SR.finish_errors : SR.settings_errors;
  const unknown = Object.keys(body).find((k) => !allowed.includes(k));
  if (unknown) {
    const was = shape.not_json_shape.body.error.field;
    const e = clone(shape.not_json_shape);
    e.body.error.message = e.body.error.message.replace(`"${was}"`, `"${unknown}"`);
    e.body.error.field = unknown;
    return { error: e };
  }
  const wrong = ['set', 'secrets'].find((k) => body[k] != null && (typeof body[k] !== 'object' || Array.isArray(body[k]))) || (body.unset != null && !Array.isArray(body.unset) ? 'unset' : null);
  if (wrong) {
    // recorded for "set" given as text; for another field or type only the field's name is exact
    const e = clone(shape.wrong_type);
    e.body.error.message = e.body.error.message.replace('"set"', `"${wrong}"`);
    e.body.error.field = wrong;
    return { error: e };
  }
  const E = SR.settings_errors;
  const find = (key) => (BASE[key] ? BASE[key].d : OTHER[key] || null);
  const bad = (key, why) => ({ error: err(400, 'invalid_value', `${key} ${why}`, { setting: key }) });
  const editable = (key) => {
    if (OTHER[key]) return like(E.setting_not_editable, 'server.bind', key);
    const applies = SR.settings.body.groups[BASE[key].group].fields[key].applies;
    if (applies === 'locked' && phase === 'settings') return like(E.setting_locked, 'storage.repo_branch', key);
    return null;
  };
  const file = new Map(stub.conf.file);
  const secrets = new Set(stub.conf.secrets);
  const names = new Set();
  const typed = new Map();
  for (const [key, v] of Object.entries(body.set || {})) {
    const d = find(key);
    if (!d) return { error: like(E.unknown_setting, 'nothing.here', key) };
    if (d.secret) return { error: like(E.secret_in_set, 'ai.api_key', key) };
    const no = editable(key); if (no) return { error: no };
    names.add(key);
    if (v === null) { file.delete(key); continue; }
    const why = kindProblem(d, v); if (why) return bad(key, why);
    if (typeof v === 'string' && !v.trim()) file.delete(key); else file.set(key, typeof v === 'string' ? v.trim() : v);
  }
  for (const key of body.unset || []) {
    const d = find(key);
    if (!d) return { error: like(E.unknown_setting, 'nothing.here', key) };
    const no = editable(key); if (no) return { error: no };
    if (key in (body.set || {}) && body.set[key] !== null) return bad(key, 'is in both "set" and "unset"');
    names.add(key);
    if (d.secret) secrets.delete(key); else file.delete(key);
  }
  for (const [key, v] of Object.entries(body.secrets || {})) {
    const d = find(key);
    if (!d) return { error: like(E.unknown_setting, 'nothing.here', key) };
    if (!d.secret) return { error: like(E.not_a_secret, 'ai.model', key) };
    const no = editable(key); if (no) return { error: no };
    names.add(key);
    if (v === null || (typeof v === 'string' && !v.trim())) secrets.delete(key);
    else if (typeof v !== 'string') return bad(key, 'must be text, or null to remove it');
    else { secrets.add(key); typed.set(key, v.trim()); }
  }
  if (phase === 'setup' && file.has('storage.repo_url') && /:\/\/[^/@]*:[^/@]*@/.test(file.get('storage.repo_url'))) return { error: clone(SR.finish_errors.repo_password) };
  // a setting a variable gives cannot be changed
  for (const key of names) {
    const fx = stub.conf.fixed[key];
    if (fx) return { error: like(SR.fixed.setting_fixed, 'mcp.mode', key, { variable: fx.variable, message: SR.fixed.setting_fixed.body.error.message.split('mcp.mode').join(key).split('SIMMER_MCP_MODE').join(fx.variable) }) };
  }
  // the loader's checks: the recorded errors (422 invalid_settings, the setting named by its key
  // in `setting` and in the message), with the key and the value at hand
  const get = (k) => effective(stub, k, file);
  const said = (from, wasKey, key, wasValue, value) => {
    const e = like(from, wasKey, key);
    e.body.error.message = e.body.error.message.split(JSON.stringify(wasValue)).join(JSON.stringify(value));
    return { error: e };
  };
  for (const g of LEVEL_KEYS) {
    const v = get('access.' + g);
    if (v && !LEVELS.includes(v)) return said(E.bad_level, 'access.add', 'access.' + g, 'everyone', v);
  }
  if (get('access.admin') === 'anyone') return { error: clone(E.admin_anyone) };
  const origin = get('server.public_origin');
  if (origin && !/^https?:\/\//.test(origin)) return said(E.bad_origin, 'server.public_origin', 'server.public_origin', 'recipes.example.org/path', origin);
  if (!['off', 'read-only', 'read-write'].includes(get('mcp.mode'))) return said(E.bad_mcp_mode, 'mcp.mode', 'mcp.mode', 'everything', get('mcp.mode'));
  if (get('shopping.unit_hint') && !UNIT_HINTS.includes(get('shopping.unit_hint'))) return said(E.bad_unit_hint, 'shopping.unit_hint', 'shopping.unit_hint', 'imperial', get('shopping.unit_hint'));
  // the destination (src/shopping_sync/mod.rs DestinationSettings::from_lookup and check; not
  // recorded: the server's words, as 422 invalid_settings naming the setting)
  const bad422 = (key, message) => ({ error: err(422, 'invalid_settings', message, { setting: key }) });
  const kind = get('shopping.destination.type') || 'none';
  const offered = destTypes(stub);
  if (kind !== 'none' && !offered.includes(kind)) return bad422('shopping.destination.type', `SHOPPING_DESTINATION_TYPE=${JSON.stringify(kind)} is not a destination this server has; it has: ${['none', ...offered].join(', ')}`);
  const durl = String(get('shopping.destination.url') || '').trim();
  if (kind !== 'none' && !durl) return bad422('shopping.destination.url', `SHOPPING_DESTINATION_URL is needed for the destination type ${kind}`);
  if (durl && !/^https?:\/\/[^/]/i.test(durl)) return bad422('shopping.destination.url', `SHOPPING_DESTINATION_URL=${JSON.stringify(durl)} must start with https:// or http://`);
  const poll = get('shopping.destination.poll_interval_secs');
  if (poll != null && Number(poll) < 15) return bad422('shopping.destination.poll_interval_secs', `SHOPPING_DESTINATION_POLL_INTERVAL_SECS=${poll} is below the smallest interval, 15 seconds`);
  if (get('shopping.destination.direction') && !['two_way', 'send_and_ticks', 'send_only'].includes(get('shopping.destination.direction'))) return bad422('shopping.destination.direction', `SHOPPING_DESTINATION_DIRECTION=${JSON.stringify(get('shopping.destination.direction'))} is not one of two_way, send_and_ticks, send_only`);
  if (get('shopping.destination.new_lists') && !['ask', 'create'].includes(get('shopping.destination.new_lists'))) return bad422('shopping.destination.new_lists', `SHOPPING_DESTINATION_NEW_LISTS=${JSON.stringify(get('shopping.destination.new_lists'))} is not one of ask, create`);
  // two settings that do not fit together: both are named, in `settings`
  if (get('server.cookie_secure') === true && !/^https:\/\//.test(origin || '')) return { error: clone(E.two_settings) };
  // in the order of the groups of GET /api/settings (src/setup/change.rs keys_in_order)
  return { file, secrets, typed, names: inOrder([...names]) };
}

/**
 * The server's remarks about the settings, in plain words (`warnings` of finish and of a change;
 * src/setup/change.rs notes): the recorded ones of a new installation, the ones about changes
 * without a login, and the ones about a feature that is on and cannot work.
 */
function warningsOf(stub, names = []) {
  const get = (k) => effective(stub, k);
  const base = clone(SR.finish.body.warnings);
  const open = ['add', 'modify', 'remove', 'note'].filter((g) => get('access.' + g) === 'anyone');
  const out = open.length ? [...base, ...SR.settings_put.body.warnings.slice(base.length).map((w) => w.replace('access.add = anyone', open.map((g) => 'access.' + g).join(', ') + ' = anyone'))] : base;
  const A = SR.accepted_as_they_are;
  const note = (from, has) => from.warnings.find((w) => w.includes(has));
  // on is the default of ai.enabled, so this is said only where the settings name AI: in the
  // request at hand, in the config file, or by a variable
  const named = ORDER.filter((k) => BASE[k].group === 'ai').some((k) => names.includes(k) || stub.conf.fixed[k] || stub.conf.secrets.has(k) || (stub.conf.file.has(k) && stub.conf.file.get(k) !== BASE[k].d.value));
  const [endpoint, model] = [!!get('ai.base_url'), !!get('ai.model')];
  if (get('ai.enabled') === true && !(endpoint && model) && named) {
    // (a model without an endpoint was not recorded: the server names ai.base_url then)
    out.push(endpoint ? note(A.ai_on_without_model, 'AI is switched on') : note(A.ai_on_without_endpoint, 'AI is switched on'));
  }
  if (ldapMethod(get) === 'off' && get('auth.ldap.url')) out.push(note(A.ldap_address_without_a_method, 'LDAP login is off'));
  return out;
}

// ---- setup mode --------------------------------------------------------------------------------

/** Is the code of this request right? Null, or the refusal (src/setup/mod.rs check_code). */
function checkCode(stub, req) {
  const s = stub.opts.setup, c = stub.conf;
  const now = Date.now();
  if (c.blockedUntil > now) {
    const wait = Math.max(1, Math.ceil((c.blockedUntil - now) / 1000));
    return { ...err(429, 'too_many_attempts', `too many wrong setup codes; try again in ${wait} seconds`), headers: { 'retry-after': String(wait) } };
  }
  const given = normalCode(req.headers['x-setup-code']);
  if (!given) return clone(SR.code_required);
  if (given === normalCode(s.code || SETUP_CODE)) return null;
  c.wrong += 1;
  if (c.wrong >= (s.maxWrong || 10)) { c.wrong = 0; c.blockedUntil = now + (s.blockSecs || 60) * 1000; }
  return clone(SR.code_invalid);
}

function setupState(stub, req) {
  const s = stub.opts.setup;
  const body = clone((s.proxy ? SR.fixed.state : SR.state).body);
  body.request.host = s.proxy ? body.request.host : req.headers.host;
  body.defaults = { set: setupDefaults(stub) };
  body.existing = { database: false, repository: false, ...(s.existing || {}) };
  body.admin.needed = s.adminNeeded !== false;
  body.groups = describeGroups(stub, 'setup');
  const providers = providersOf(stub);
  // the recorded answer carries the server's list; the stub's own (or none) replaces it
  if (providers) body.ai_providers = providers;
  else delete body.ai_providers;
  return { status: 200, body };
}

function finish(stub, body) {
  const s = stub.opts.setup;
  const p = plan(stub, body, 'setup', ['admin_password', 'set', 'unset', 'secrets', 'samples']);
  if (p.error) return p.error;

  const password = body && typeof body.admin_password === 'string' && body.admin_password ? body.admin_password : null;
  const local = s.adminNeeded !== false && effective(stub, 'auth.local.enabled', p.file) !== false;
  if (password && local && [...password].length < 8) return clone(SR.finish_errors.invalid_password);
  if (!password && local) return clone(SR.finish_errors.admin_password_required);
  if (password && !local) return err(400, 'invalid_settings', 'local accounts are switched off (auth.local.enabled), so there is no administrator account to give a password to', { setting: 'auth.local.enabled' });
  if (s.finishFails) return typeof s.finishFails === 'string' ? clone(SR.finish_errors['setup_failed_' + s.finishFails]) : clone(s.finishFails);
  // a new installation: MCP off, and AI off unless an endpoint was given (src/setup/mod.rs new_install_defaults)
  const named = new Set(p.names);
  if (!named.has('mcp.mode') && !stub.conf.fixed['mcp.mode']) p.file.set('mcp.mode', 'off');
  if (!named.has('ai.enabled') && !stub.conf.fixed['ai.enabled'] && !effective(stub, 'ai.base_url', p.file)) p.file.set('ai.enabled', false);
  stub.conf.file = p.file;
  stub.conf.secrets = p.secrets;
  stub.finished = { body: clone(body), password };
  if (password) {
    const at = new Date().toISOString();
    stub.accounts.set('admin', { name: 'admin', password, role: 'admin', created_at: at, updated_at: at });
  }
  const restart = s.restartPending || (named.has('server.bind') ? ['server.bind'] : []);
  stub.opts.settings = { restartPending: restart };
  stub.opts.setup = null;
  apply(stub);
  let generated = false;
  if (stub.mcpMode() !== 'off' && stub.mcpToken() == null) { stub.opts.mcpToken = crypto.randomBytes(32).toString('base64url'); generated = true; }
  const get = (k) => effective(stub, k);
  return { status: 200, body: {
    ok: true, setup_required: false, admin: password ? 'admin' : null,
    login: { local: stub.localOn(), ldap: ldapMethod(get) !== 'off' },
    access: { preset: stub.opts.access.preset, levels: stub.levels() },
    mcp: { mode: stub.mcpMode(), token_generated: generated },
    shopping: { enabled: stub.shopping().enabled },
    restart_pending: restart, warnings: warningsOf(stub, p.names),
    // the sample recipes (src/setup/mod.rs sample_summary); `samplesFail` is the error text
    ...(body && body.samples === true ? { samples: s.samplesFail ? { error: s.samplesFail } : { added: 12, skipped: 0 } } : {}),
  } };
}

/**
 * Everything a server in setup mode answers besides the page and its files (src/setup/mod.rs
 * router): the setup API, /health, /ready, and 503 `setup_required` for the rest.
 */
function setupRoute(stub, req, pathname, body) {
  if (req.method === 'GET' && pathname === '/health') return clone(SR.health_in_setup);
  if (req.method === 'GET' && pathname === '/ready') return { status: 503, body: { ready: false, setup_required: true, reason: 'setup_required', message: 'this server is not set up yet: open it in a browser and enter the setup code from the server\'s log' } };
  if (req.method === 'GET' && pathname === '/api/setup/state') {
    if (!String(req.headers['x-setup-code'] || '').trim()) return clone(SR.state_open);
    return checkCode(stub, req) || setupState(stub, req);
  }
  const m = pathname.match(/^\/api\/setup\/(test\/(database|store|ai|ldap)|finish)$/);
  if (m && req.method === 'POST') {
    const no = checkCode(stub, req);
    if (no) return no;
    return m[2] ? testAnswer(stub, m[2], body || {}, 'setup') : finish(stub, body);
  }
  return clone(SR.me_in_setup);
}

/**
 * The setup API of a server in normal operation: the state says that setup is not needed, and
 * the other setup routes answer 410 `setup_finished` (src/routes.rs settings_routes).
 */
function setupGone(pathname, method) {
  if (method === 'GET' && pathname === '/api/setup/state') return clone(SR.after_finish.state);
  if (method === 'POST' && /^\/api\/setup\/(test\/(database|store|ai|ldap)|finish)$/.test(pathname)) return clone(SR.after_finish.finish_again);
  return { status: 404, raw: '', headers: {} };
}

// ---- the settings API --------------------------------------------------------------------------

function settingsAnswer(stub) {
  const get = (k) => effective(stub, k);
  const pending = (stub.opts.settings && stub.opts.settings.restartPending) || [];
  const other = clone(OTHER);
  for (const k of pending) if (other[k]) other[k].restart_pending = true;
  const origin = get('server.public_origin');
  const aiOn = get('ai.enabled') === true;
  const configured = !!get('ai.base_url') && !!get('ai.model');
  const method = ldapMethod(get);
  return {
    data_dir: SR.settings.body.data_dir, config_file: SR.settings.body.config_file, config_found: true,
    groups: describeGroups(stub, 'settings'), other, restart_pending: [...pending],
    state: {
      reach: { mode: origin && origin.startsWith('https://') ? 'https_proxy' : 'http', public_origin: origin || null },
      access: { preset: (stub.opts.access || {}).preset || 'shared', levels: stub.levels() },
      database: { kind: 'sqlite' },
      store: { kind: 'local', branch: get('storage.repo_branch') },
      ai: { enabled: aiOn, configured, features: Object.fromEntries(Object.entries(stub.aiFeatures()).map(([f, on]) => [f, on && aiOn && configured])) },
      mcp: { mode: stub.mcpMode(), token_set: stub.mcpToken() != null, token_fixed: !!stub.opts.mcpTokenFixed && stub.mcpToken() != null },
      ldap: { method },
      login: { local: stub.localOn(), ldap: method !== 'off' },
    },
    generation: stub.conf.generation,
    ...(providersOf(stub) ? { ai_providers: providersOf(stub) } : {}),
  };
}

// the settings that decide a lock-out (src/setup/settings.rs): of these, the ones a change names
// are reported in `setting` / `settings`
const LOGIN_KEYS = ['auth.local.enabled', 'auth.ldap.url', 'auth.ldap.name_pattern', 'auth.ldap.bind_dn', 'auth.ldap.bind_password'];
const ADMIN_KEYS = [...LOGIN_KEYS, 'auth.ldap.admin_group', 'auth.admin_users'];
const HOST_KEYS = ['server.public_origin', 'server.allowed_hosts'];

function lockOut(stub, file, host, names) {
  const get = (k) => effective(stub, k, file);
  const E = SR.settings_errors;
  const causes = (deciding) => inOrder(names.filter((k) => deciding.includes(k)));
  const local = get('auth.local.enabled') !== false;
  const method = ldapMethod(get);
  if (!local && method === 'off') return about(clone(E.lock_out_no_login), causes(LOGIN_KEYS));
  if (!local && !(method === 'advanced' && (get('auth.ldap.admin_group') || (get('auth.admin_users') || []).length))) return about(clone(E.lock_out_no_admin), causes(ADMIN_KEYS));
  const origin = get('server.public_origin');
  if (origin && host) {
    let ok = false;
    try { ok = new URL(origin).host === host; } catch { ok = false; }
    const more = get('server.allowed_hosts') || [];
    if (!ok && !more.includes(host) && !more.includes(host.split(':')[0])) {
      const was = E.lock_out_host.body.error.message.match(/reaching this server as (\S+),/)[1];
      return about(like(E.lock_out_host, was, host), causes(HOST_KEYS));
    }
  }
  return null;
}

/** GET and PUT /api/settings and the Test calls, for an administrator (src/setup/settings.rs). */
function settingsRoute(stub, method, pathname, body, sess, req) {
  // the gate let a session through; the handlers ask for an administrator themselves
  if (!sess || !stub.isAdmin(sess.uid, sess)) return err(403, 'forbidden', 'only an administrator may see or change the settings');
  if (pathname === '/api/settings' && method === 'GET') return { status: 200, body: settingsAnswer(stub) };
  if (pathname === '/api/settings' && method === 'PUT') {
    const b = body || {};
    if (!Object.keys(b.set || {}).length && !(b.unset || []).length && !Object.keys(b.secrets || {}).length && Object.keys(b).every((k) => ['set', 'unset', 'secrets'].includes(k))) return clone(SR.settings_errors.empty);
    const p = plan(stub, b, 'settings', ['set', 'unset', 'secrets']);
    if (p.error) return p.error;
    const no = lockOut(stub, p.file, req.headers.host, p.names);
    if (no) return no;
    stub.conf.file = p.file;
    stub.conf.secrets = p.secrets;
    stub.conf.generation += 1;
    apply(stub);
    let generated = false;
    if (stub.mcpMode() !== 'off' && stub.mcpToken() == null && !stub.opts.mcpTokenFixed) { stub.opts.mcpToken = crypto.randomBytes(32).toString('base64url'); generated = true; }
    return { status: 200, body: { ...settingsAnswer(stub), changed: p.names, warnings: warningsOf(stub, p.names), mcp_token_generated: generated } };
  }
  const m = pathname.match(/^\/api\/settings\/test\/(database|store|ai|ldap)$/);
  if (m && method === 'POST') return testAnswer(stub, m[1], body || {}, 'settings');
  return err(405, 'method_not_allowed', 'method not allowed');
}

// ---- the Test calls (src/setup/probe.rs) -------------------------------------------------------

const report = (checks, details = {}) => {
  const failed = checks.find((c) => !c.ok);
  return { status: 200, body: { ...details, ok: !failed, summary: (failed || checks[checks.length - 1]).message, checks } };
};

/** Two endpoint addresses compared as the server compares them (src/providers.rs `same_address`). */
function sameAddress(a, b) {
  const n = (u) => {
    const t = String(u || '').trim();
    try { return new URL(t).href.replace(/\/+$/, ''); } catch { return t.replace(/\/+$/, '').toLowerCase(); }
  };
  const x = n(a);
  return x !== '' && x === n(b);
}

/**
 * The end of an AI test after the model list (src/setup/probe.rs test_ai, check_key; not
 * recorded, it needs a provider with a key check): where a preset with the address has a key
 * check the key is checked (a key with "wrong" in it is refused, an address with "flaky" in it
 * answers 500 there), else a picture endpoint says its key was not checked; a picture endpoint
 * that uses the AI endpoint's key says so. `res` is the answer so far; `key` the key sent.
 */
/** The key check of a provider preset with a key check address (src/setup/probe.rs check_key): a check, a note, or nothing. */
function keyCheck(stub, base, key) {
  const p = (providersOf(stub) || { list: [] }).list.find((x) => x.key_check_path && sameAddress(x.base_url, base));
  if (!p) return null;
  if (!key) return { check: { id: 'key', ok: false, message: `no key is set for this endpoint, and ${p.name} needs one` } };
  if (/flaky/.test(base)) return { note: `the key was not checked: ${p.name} answered 500 when asked about it` };
  if (/wrong/.test(key)) return { check: { id: 'key', ok: false, message: `${p.name} answered 401: it does not accept this key` } };
  return { check: { id: 'key', ok: true, message: `${p.name} accepts the key` } };
}

function keyEnd(stub, res, { base, key, pictures, shared, making }) {
  const b = res.body;
  if (!b || !Array.isArray(b.checks)) return res;
  const notes = [];
  const k = keyCheck(stub, base, key);
  if (k && k.check) b.checks.push(k.check);
  else if (k && k.note) notes.push(k.note);
  else if (!k && pictures && !making) notes.push('the key was not checked for certain: a provider can list its models without a key, and this test does not make a picture');
  if (shared) notes.push('no key is set for the picture endpoint, so the key of the AI endpoint above is used: the address is the same');
  const failed = b.checks.find((c) => !c.ok);
  b.ok = !failed;
  b.summary = (failed || b.checks[b.checks.length - 1]).message;
  if (notes.length) b.notes = notes;
  return res;
}

// what the stub's models are for (src/setup/probe.rs kinds_said)
const KINDS_SAID = { pictures: 'making pictures', audio: 'speech or sound', embeddings: 'embeddings (search)', vision: 'reading pictures' };
const kindsSaid = (kinds) => kinds.map((k) => KINDS_SAID[k] || k).join(' and ');
// a tiny JPEG, as the answer of "Make a test picture" carries one
const TEST_PICTURE = 'data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AKp//2Q==';

/**
 * The Test of an AI endpoint, as src/setup/probe.rs test_ai answers it, in the words recorded in
 * the fixture. The stub's endpoint lists `stub.opts.aiModels` (else the recorded list) with
 * `stub.opts.aiModelInfo` (else the recorded kinds); the models in `stub.opts.aiServes` (else every
 * listed one) answer the text task, those in `stub.opts.aiSees` (else the ones said to read
 * pictures) read the test picture. `stub.opts.aiPictureFails` makes "Make a test picture" fail.
 */
function aiAnswer(stub, body, { base, key, pictures, shared, get }) {
  const text = (v) => (typeof v === 'string' ? v.trim() : '');
  const offered = Array.isArray(stub.opts.aiModels) ? stub.opts.aiModels : AI_MODELS;
  const about = Array.isArray(stub.opts.aiModelInfo) ? stub.opts.aiModelInfo : Array.isArray(stub.opts.aiModels) ? [] : SR.test.ai_ok.body.model_info;
  const kinds = (n) => ((about.find((m) => m.id === n) || {}).kinds || []);
  const serves = stub.opts.aiServes || offered;
  const sees = stub.opts.aiSees || about.filter((m) => (m.kinds || []).includes('vision')).map((m) => m.id);
  const checks = [{ id: 'endpoint', ok: true, message: `the endpoint answers and lists ${offered.length} models` }];
  const details = { models: offered, ...(about.length ? { model_info: about } : {}) };
  if (body.list_only) return report(checks, details);
  const savedBase = text(get(pictures ? 'ai.picture_gen.base_url' : 'ai.base_url'));
  const same = sameAddress(base, savedBase);
  const named = text(body.model) || text(body.vision_model);
  const model = text(body.model) || (same ? text(get(pictures ? 'ai.picture_gen.model' : 'ai.model')) : '');

  if (pictures) {
    const making = !!body.make_picture;
    if (model && offered.includes(model)) {
      const k = kinds(model);
      checks.push(k.length && !k.includes('pictures')
        ? { id: 'model', ok: false, message: `the endpoint lists ${model} as a model for ${kindsSaid(k)}, not for making pictures` }
        : { id: 'model', ok: true, message: `the model ${model} is offered` });
    } else if (model && !making) {
      checks.push({ id: 'model', ok: false, message: `the endpoint does not list a model named ${model}` });
    }
    const res = keyEnd(stub, { status: 200, body: { ...details, checks } }, { base, key, pictures, shared, making });
    if (making && res.body.ok) {
      if (stub.opts.aiPictureFails) res.body.checks.push({ id: 'picture', ok: false, message: 'no picture was made: the endpoint answered 500 Internal Server Error: the model crashed' });
      else { res.body.checks.push({ id: 'picture', ok: true, message: `the model ${model} made a test picture in 1.2 s` }); res.body.picture = TEST_PICTURE; }
      const failed = res.body.checks.find((c) => !c.ok);
      res.body.ok = !failed;
      res.body.summary = (failed || res.body.checks[res.body.checks.length - 1]).message;
    }
    return res;
  }

  const part = text(body.part);
  if (part && part !== 'text' && part !== 'vision' && part !== 'fallback') return { status: 400, body: { error: { code: 'bad_request', message: `part is "text", "vision" or "fallback", not ${JSON.stringify(part)}` } } };
  // the second address, tested with the text model as the main one (src/setup/probe.rs ai_target
  // swaps them); "unreachable" in it makes it not answer
  if (part === 'fallback') {
    const fb = text(body.base_url_fallback) || (!text(body.base_url) ? text(get('ai.base_url_fallback')) : '');
    if (!fb) return { status: 400, body: { error: { code: 'bad_request', message: 'base_url_fallback is required for part "fallback": no second address is given or saved' } } };
    if (fb.replace(/\/+$/, '') === String(base).replace(/\/+$/, '')) return { status: 400, body: { error: { code: 'bad_request', message: 'base_url_fallback is the same address as base_url: a second address only helps when it is another one' } } };
    if (!model) return { status: 400, body: { error: { code: 'bad_request', message: 'model is required for part "fallback": the second address is tested with the text model' } } };
    if (/unreachable/.test(fb)) return report([{ id: 'endpoint', ok: false, message: 'the endpoint did not answer: cannot reach the AI service' }], {});
    const c = serves.includes(model) ? { id: 'model', ok: true, message: `the model ${model} answered a test task correctly in 1.2 s` } : { id: 'model', ok: false, message: `the model ${model} did not answer: The AI service returned 404 Not Found: {"error":"no router for requested model"}. The endpoint does not serve a model by this name, even if it lists it; try another name from the list (some servers want it without a prefix such as "org/")` };
    const r = report([...checks, c], { ...details, ready: { text: c.ok } });
    const host = (u) => { try { return new URL(u).hostname; } catch { return u; } };
    if (host(fb) === host(base)) r.body.notes = ['The fallback address is the same machine as the main address, so it does not help when that machine is down.'];
    return r;
  }
  const vision = text(body.vision_model) || (same && !named ? text(get('ai.vision_model')) : '');
  const notes = [];
  const k = keyCheck(stub, base, key);
  if (k && k.check) checks.push(k.check);
  if (k && k.note) notes.push(k.note);
  const ready = {};
  const done = () => {
    const r = report(checks, { ...details, ready, ...(Object.keys(better).length ? { better } : {}) });
    if (notes.length) r.body.notes = notes;
    return r;
  };
  if (k && k.check && !k.check.ok) return report(checks, details);
  // a name not served, whose name without the prefix is: said, and named in `better`
  const better = {};
  const bareOf = (m) => { const b = m.split('/').pop().trim(); return b && b !== m ? b : ''; };
  const viaBare = (id, field, m, answers) => {
    const b = bareOf(m);
    if (!b || !answers(b)) return null;
    better[field] = b;
    return { id, ok: false, message: `the endpoint lists ${m}, but does not serve that name; it answers to ${b} (correctly, in 1.2 s). Use ${b} instead.` };
  };
  const routed = (m) => `the model ${m} did not answer: The AI service returned 404 Not Found: {"error":"no router for requested model"}. The endpoint does not serve a model by this name, even if it lists it; try another name from the list (some servers want it without a prefix such as "org/")`;
  if (part !== 'vision') {
    if (model) {
      const kk = kinds(model);
      const c = kk.length && !kk.includes('text') ? { id: 'model', ok: false, message: `the endpoint lists ${model} as a model for ${kindsSaid(kk)}, not for text` }
        : serves.includes(model) ? { id: 'model', ok: true, message: `the model ${model} answered a test task correctly in 1.2 s${offered.includes(model) ? '' : ' (the endpoint does not list it, but it answers)'}` }
          : viaBare('model', 'model', model, (b) => serves.includes(b)) || { id: 'model', ok: false, message: routed(model) };
      checks.push(c);
      ready.text = c.ok;
    } else notes.push('No text model is set, so Ask, smart scaling and drafts cannot work.');
  }
  if (part !== 'text') {
    if (vision) {
      const kk = kinds(vision);
      const c = kk.length && !kk.includes('vision') ? { id: 'vision', ok: false, message: `the endpoint lists ${vision} as a model for ${kindsSaid(kk)}: it does not read pictures` }
        : sees.includes(vision) ? { id: 'vision', ok: true, message: `the model ${vision} read a test picture correctly in 1.2 s` }
          : serves.includes(vision) ? { id: 'vision', ok: false, message: `the model ${vision} answered, but did not see the test picture of three coloured stripes (it said \u201c{"colours":[]}\u201d): it does not seem to read pictures` }
            : viaBare('vision', 'vision_model', vision, (b) => sees.includes(b)) || { id: 'vision', ok: false, message: routed(vision).replace(' did not answer: ', ' could not take the test picture: ') };
      checks.push(c);
      ready.vision = c.ok;
    } else if (!part) notes.push('No model for pictures is set, so drafts from pictures and video are off.');
  }
  const fallback = text(body.base_url_fallback) || (!text(body.base_url) ? text(get('ai.base_url_fallback')) : '');
  if (!part && fallback && fallback !== base && model) {
    checks.push(/unreachable/.test(fallback)
      ? { id: 'fallback', ok: false, message: `the fallback address: the model ${model} did not answer: cannot reach the AI service` }
      : { id: 'fallback', ok: true, message: `the fallback address answers too: ${model} answered the test task in 1.2 s` });
  }
  return done();
}

function testAnswer(stub, name, body, phase) {
  const custom = (stub.opts.tests || {})[name];
  if (typeof custom === 'function') return custom(body);
  if (custom) return { status: 200, body: clone(custom) };
  const T = SR.test;
  const text = (v) => (typeof v === 'string' ? v.trim() : '');
  const get = (k) => effective(stub, k);

  if (name === 'database') {
    const url = text(body.url);
    if (!body.kind && !url) return clone(phase === 'settings' ? SR.settings_test.database : T.database_sqlite);
    if (body.kind === 'sqlite') return clone(T.database_sqlite);
    if (!url) return clone(T.database_postgres_no_url);
    if (!/^postgres(ql)?:\/\//.test(url)) return clone(T.database_bad_address);
    return clone(/unreachable/.test(url) ? T.database_postgres_unreachable : T.database_postgres);
  }

  if (name === 'store') {
    const url = text(body.url);
    if (!body.kind && !url) return clone(phase === 'settings' ? SR.settings_test.store : T.store_local);
    if (body.kind === 'local') return clone(T.store_local);
    if (!url) return clone(T.store_git_no_url);
    if (/:\/\/[^/@]*:[^/@]*@/.test(url)) return clone(T.store_git_password);
    const branch = text(body.branch) || 'main';
    if (/missing/.test(text(body.ssh_key))) return like(T.store_git_missing_key, '/data/ssh/id_ed25519', text(body.ssh_key), { message: undefined });
    if (/unreachable/.test(url)) return clone(T.store_git_unreachable);
    // not recorded (it needs a git server): the checks and words of src/setup/probe.rs test_remote_store
    const checks = [];
    if (text(body.ssh_key)) checks.push({ id: 'ssh_key', ok: true, message: `the SSH key file ${text(body.ssh_key)} can be read` });
    if (text(body.known_hosts)) checks.push({ id: 'known_hosts', ok: true, message: `the known-hosts file ${text(body.known_hosts)} can be read` });
    checks.push({ id: 'reach', ok: true, message: 'the repository can be reached and read' });
    const branches = ['main', 'drafts'];
    checks.push(branches.includes(branch)
      ? { id: 'branch', ok: true, message: `the branch ${branch} exists` }
      : { id: 'branch', ok: false, message: `there is no branch ${branch} (the repository has: ${branches.join(', ')})` });
    checks.push({ id: 'push', ok: true, message: 'the server may push here (asked with a dry run; nothing was sent)' });
    return report(checks, { branch, kind: 'git', branches });
  }

  if (name === 'ai') {
    // `kind: "pictures"` tries the picture endpoint; `list_only` reads the list of models and
    // checks no model (src/setup/probe.rs ai_target, test_ai)
    const pictures = body.kind === 'pictures';
    if (body.make_picture && !pictures) return { status: 400, body: { error: { code: 'bad_request', message: 'make_picture is for the picture endpoint only (kind "pictures")' } } };
    const base = text(body.base_url) || text(get(pictures ? 'ai.picture_gen.base_url' : 'ai.base_url'));
    if (!base) return clone(T.ai_no_endpoint);
    if (!/^https?:\/\/[^/]+/i.test(base)) return clone(T.ai_bad_endpoint);   // the server's URL parser takes HTTPS:// too
    if (/unreachable/.test(base)) return clone(T.ai_unreachable);
    if (/locked/.test(base) && !text(body.api_key)) return clone(T.ai_wants_key);
    // the key sent: the one typed, the saved one of the saved address, or for a picture endpoint
    // without a key of its own at the AI endpoint's address the AI endpoint's (a saved key is
    // "saved-key" here; the stub keeps no secret values)
    const savedBase = text(get(pictures ? 'ai.picture_gen.base_url' : 'ai.base_url'));
    const savedKey = stub.conf.secrets.has(pictures ? 'ai.picture_gen.api_key' : 'ai.api_key') && sameAddress(base, savedBase) ? 'saved-key' : '';
    const shared = pictures && !text(body.api_key) && !stub.conf.secrets.has('ai.picture_gen.api_key') && stub.conf.secrets.has('ai.api_key') && sameAddress(base, text(get('ai.base_url')));
    const key = text(body.api_key) || savedKey || (shared ? 'saved-key' : '');
    return aiAnswer(stub, body, { base, key, pictures, shared, get });
  }

  // ldap
  const who = text(body.name);
  if (!who) return clone(T.ldap_no_name);
  const url = text(body.url) || text(get('auth.ldap.url'));
  if (!url) return clone(T.ldap_no_url);
  const pattern = text(body.name_pattern) || text(get('auth.ldap.name_pattern'));
  const dn = text(body.bind_dn) || text(get('auth.ldap.bind_dn'));
  if (!pattern && !dn) return clone(T.ldap_no_method);
  const users = stub.opts.users || {};
  if (!dn) {
    const as = pattern.split('{name}').join(who);
    if (/unreachable/.test(url)) return like(T.ldap_simple_unreachable, 'uid=alice,ou=users,dc=example,dc=org', as, { message: undefined });
    if (!body.password) return like(T.ldap_simple_no_password, 'uid=alice,dc=example,dc=org', as, { message: undefined });
    // not recorded (it needs a directory): the words of src/setup/probe.rs test_ldap
    return report([users[who] !== undefined && users[who] === body.password
      ? { id: 'bind', ok: true, message: `the directory accepted ${as} with this password; ${who} could log in as a user` }
      : { id: 'bind', ok: false, message: `the directory refused ${as} with this password (wrong password, or the name pattern does not fit this directory)` }], { method: 'simple', bind_as: as });
  }
  if (/unreachable/.test(url)) return clone(T.ldap_advanced_unreachable);
  if (users[who] === undefined) {
    return report([{ id: 'find', ok: false, message: `the service account can search, but found nobody named ${who} (check the user base and the filter)` }], { method: 'advanced', found: false });
  }
  const found = `uid=${who},${text(body.user_base) || text(get('auth.ldap.user_base')) || 'dc=example,dc=org'}`;
  const admins = body.admin_users || get('auth.admin_users') || [];
  const admin = admins.includes(who) || (stub.opts.admins || []).includes(who);
  const checks = [{ id: 'find', ok: true, message: `found ${who} at ${found}` }, { id: 'allowed', ok: true, message: `${who} may log in${admin ? ', as an administrator' : ', as a user'}` }];
  if (body.password) checks.push(users[who] === body.password ? { id: 'bind', ok: true, message: 'the password is right' } : { id: 'bind', ok: false, message: 'the directory refused this password' });
  return report(checks, { method: 'advanced', found: true, dn: found, allowed: true, admin });
}

module.exports = { AI_PROVIDERS, SETUP_CODE, DEST_TYPES, init, setupRoute, setupGone, settingsRoute, effective, destTypes };
