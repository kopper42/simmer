// The parts of the setup screen and of the settings page, one per group of settings the server
// describes (docs/SETUP_API.md section 4): how the server is reached, who may do what, the
// database, the recipe store, the AI features, MCP, and logging in (the directory and the local
// accounts). views/setup.js shows them as steps; views/settings/server.js as sections.
//
// A panel is `{ el, change(), validate(), summary() }`:
// - `change()` is what to send: `{ set, unset, secrets }`, only what differs from the start;
// - `validate()` says what is missing next to the field and returns false, else true;
// - `summary()` is the panel's choices in a few plain lines (the last step of setup).
// The fields of a group come from the server; a setting this file does not place by name is
// shown under "More settings" with the server's own description.

import { el, setKids, uid } from '../../core/dom.js';
import { banner, button, select } from '../../core/ui.js';
import { icon } from '../../core/icons.js';
import { LEVELS, PRESETS, levelLabel, labelOf, mergeChanges } from './model.js';
import { settingField, fixedField, more, choice, testBlock, openAround } from './controls.js';
import { providersOf, providerPicker, providerFileProblem, sameAddress } from './providers.js';
import { modelList } from './models.js';
import { fieldTest, testQueue } from './fieldtest.js';

/**
 * @typedef {Object} PanelCtx
 * @property {ReturnType<import('./model.js').createModel>} model
 * @property {'setup'|'settings'} phase
 * @property {(name: string, body: object) => Promise<object>} test  a Test call
 * @property {object} info   the setup state (GET /api/setup/state) or the settings (GET /api/settings)
 */

const lead = (...kids) => el('p', { class: 'cfg-lead' }, kids);
const note = (...kids) => el('p', { class: 'cfg-note muted' }, kids);
const rest = (model, group, placed) => model.keysOf(group).filter((k) => !placed.includes(k));
const filled = (o) => Object.fromEntries(Object.entries(o).filter(([, v]) => (Array.isArray(v) ? v.length : v !== '' && v != null)));

// ---- how the server is reached ---------------------------------------------------------------

/** The warning of a setup or settings page that was opened over plain HTTP. */
export const plainHttpWarning = () => banner({ kind: 'warn', role: null, title: 'This page is on plain HTTP', message: 'The passwords typed here travel unencrypted on this network. That is fine on a home network you trust. Anywhere else, put an HTTPS proxy in front of the server first, and open this page through it.' });

/** @param {PanelCtx} ctx */
export function reachPanel(ctx) {
  const { model, phase, info } = ctx;
  const keys = model.keysOf('reach');
  const request = info.request || null;
  const sug = request && request.suggestion && request.suggestion.mode === 'https_proxy' ? request.suggestion : null;
  const plain = request ? request.plain_http === true : location.protocol === 'http:';
  const canSuggest = !!sug && Object.keys(sug.set || {}).every((k) => model.canEdit(k));
  const apply = (yes) => { for (const [k, v] of Object.entries(sug.set)) model.set(k, yes ? v : model.initial(k)); };

  let asked = null;
  if (phase === 'setup' && canSuggest) {
    asked = choice({
      legend: `Do people reach this server at ${sug.public_origin}?`, name: 'reach-proxy', value: 'yes',
      options: [
        { value: 'yes', label: `Yes, at ${sug.public_origin}`, text: 'This page came through an HTTPS proxy. Simmer then takes logins over HTTPS only, and believes that proxy about who is asking.' },
        { value: 'no', label: 'No, do not set an address', text: 'Simmer answers at whatever address reaches it, and takes logins over plain HTTP too.' },
      ],
      onChange: (v) => apply(v === 'yes'),
    });
    apply(true);
  }
  const fields = el('div', { class: 'cfg-fields' },
    settingField(model, 'server.public_origin'),
    settingField(model, 'server.trusted_proxies'),
    settingField(model, 'server.cookie_secure'),
    settingField(model, 'server.require_https_login'),
    rest(model, 'reach', ['server.public_origin', 'server.trusted_proxies', 'server.cookie_secure', 'server.require_https_login']).map((k) => settingField(model, k)));
  const now = (info.state && info.state.reach) || null;
  const box = el('div', { class: 'cfg-panel cfg-reach' },
    lead('You opened this page at ', el('strong', {}, location.origin), '.'),
    plain ? plainHttpWarning() : null,
    asked,
    phase === 'setup' && !asked && !sug ? lead('This server is reached directly, without an HTTPS proxy. Nothing needs to be set here.') : null,
    phase === 'setup' && sug && !asked ? lead('The address is set by the environment, so there is nothing to choose here.') : null,
    phase === 'settings' && now ? lead(now.public_origin ? `People reach this server at ${now.public_origin}.` : 'No public address is set: the server answers at whatever address reaches it.') : null,
    phase === 'setup'
      ? el('details', { class: 'disclosure cfg-byhand' }, el('summary', {}, el('span', {}, 'Set the address by hand'), icon('chevron-down')), el('div', { class: 'disclosure-body' }, fields))
      : fields);
  return {
    el: box,
    /** Is this page on plain HTTP? */
    plain,
    /**
     * The address an HTTPS proxy in front of this server suggests (setup only), when its
     * settings can be chosen here: `on()` says whether it is taken, `set(yes)` takes or drops it.
     * The quick setup screen asks the same question as this panel with one tick box.
     */
    proxy: asked ? { origin: sug.public_origin, on: () => asked.value() === 'yes', set(yes) { asked.setValue(yes ? 'yes' : 'no'); apply(yes); } } : null,
    change: () => model.change(keys),
    validate: () => true,
    summary: () => [
      model.get('server.public_origin') ? `People reach it at ${model.get('server.public_origin')}.` : 'No public address is set: the server answers at whatever address reaches it.',
      model.get('server.require_https_login') === true ? 'Logins are taken over HTTPS only.' : null,
      plain ? 'This page is on plain HTTP: passwords travel unencrypted on this network.' : null,
    ],
  };
}

// ---- who may do what -------------------------------------------------------------------------

const PRESET_CHOICES = [
  { value: 'kiosk', label: 'Open (kiosk)', text: 'Nobody logs in to read. Changes are off until you open them in the table below.' },
  { value: 'shared', label: 'Shared', text: 'Anyone can read. People log in to add or change recipes.' },
  { value: 'private', label: 'Private', text: 'People log in for everything, reading too. Shared links and printed QR codes then need an account.' },
];
const ROW_LABELS = { add: 'Add recipes', modify: 'Change recipes', remove: 'Delete recipes', note: 'Add notes to recipes', ai: 'Use the AI features', shopping_read: 'See the shopping lists', shopping_write: 'Change the shopping lists' };
// the groups that change recipes; shopping_write changes the lists (docs/ACCESS.md section 5)
const RECIPE_CHANGES = ['add', 'modify', 'remove', 'note'];

/** @param {PanelCtx} ctx */
export function accessPanel(ctx) {
  const { model, phase } = ctx;
  const P = 'access.preset';
  const fold = ['access.read', 'access.admin'];
  const rowKeys = rest(model, 'access', [P, ...fold]);
  const group = (key) => key.slice('access.'.length);
  const presetLevel = (preset, key) => (PRESETS[preset] && PRESETS[preset][group(key)]) || '';
  // the level in effect at the start: the setting's own value, else what the preset says
  const startOf = (key) => model.initial(key) || presetLevel(model.initial(P), key);
  const levels = new Map(rowKeys.map((k) => [k, startOf(k)]));
  const selects = new Map();
  const open = el('p', { class: 'cfg-note cfg-open-note', role: 'status' });
  const reading = el('td', { class: 'cfg-reading' });
  const paintNotes = () => {
    const anyone = rowKeys.filter((k) => levels.get(k) === 'anyone').map(group);
    const recipes = anyone.some((g) => RECIPE_CHANGES.includes(g)), lists = anyone.includes('shopping_write');
    const what = recipes && lists ? 'the recipes and the shopping lists' : lists ? 'the shopping lists' : 'the recipes';
    open.textContent = recipes || lists ? `With "Anyone", everyone who can reach this server may change ${what} without logging in.`
      : anyone.includes('shopping_read') ? 'With "Anyone", everyone who can reach this server may see the shopping lists without logging in.' : '';
    const read = model.get('access.read') || presetLevel(model.get(P), 'access.read');
    reading.textContent = levelLabel(read || 'anyone');
  };
  const fill = (preset) => {
    if (!PRESETS[preset]) return;
    for (const k of rowKeys) {
      if (!model.canEdit(k) || !presetLevel(preset, k)) continue;
      levels.set(k, presetLevel(preset, k));
      if (selects.has(k)) selects.get(k).value = levels.get(k);
    }
    paintNotes();
  };

  const presetNow = model.get(P);
  const presets = !model.field(P) ? null : !model.canEdit(P) ? fixedField(model, P, { label: 'How open this server is', options: PRESET_CHOICES })
    : choice({
      legend: 'How open is this server?', name: 'access-preset', value: presetNow, class: 'cfg-presets',
      options: PRESET_CHOICES.some((c) => c.value === presetNow) ? PRESET_CHOICES : [...PRESET_CHOICES, { value: presetNow, label: presetNow }],
      onChange: (v) => { model.set(P, v); fill(v); },
    });
  if (presets && presets.focusChoice) model.register(P, { isConnected: () => presets.isConnected, setError: () => {}, focus: () => presets.focusChoice() });

  const rows = rowKeys.map((k) => {
    const d = model.field(k);
    const label = ROW_LABELS[group(k)] || labelOf(k);
    const id = uid('lvl');
    let cell;
    if (!model.canEdit(k)) {
      cell = [el('span', { class: 'cfg-fixed-value' }, levelLabel(levels.get(k))), ' ', el('span', { class: 'hint' }, d.fixed ? `Set by the environment (${d.variable}). It cannot be changed here.` : 'It cannot be changed here.')];
    } else {
      const now = levels.get(k);
      const options = LEVELS.some((l) => l.value === now) ? LEVELS : [{ value: now, label: now || 'As the preset says' }, ...LEVELS];
      const s = select({ name: k, 'aria-labelledby': id, class: 'cfg-level' }, options, now);
      const err = el('div', { class: 'field-error', hidden: true, id: uid('err') });
      s.addEventListener('change', () => { levels.set(k, s.value); err.hidden = true; s.removeAttribute('aria-invalid'); s.removeAttribute('aria-describedby'); paintNotes(); });
      selects.set(k, s);
      model.register(k, {
        isConnected: () => s.isConnected,
        setError: (m) => {
          if (m) { setKids(err, icon('alert'), el('span', {}, m)); err.hidden = false; s.setAttribute('aria-invalid', 'true'); s.setAttribute('aria-describedby', err.id); }
          else { setKids(err); err.hidden = true; s.removeAttribute('aria-invalid'); s.removeAttribute('aria-describedby'); }
        },
        focus: () => s.focus(),
      });
      cell = [s, err];
    }
    return el('tr', { dataset: { setting: k } }, el('th', { scope: 'row', id }, label), el('td', {}, cell));
  });
  model.onChange((k) => { if (k === 'access.read' || k === P) paintNotes(); });
  paintNotes();

  const box = el('div', { class: 'cfg-panel cfg-access' },
    presets,
    el('div', { class: 'cfg-table-wrap' }, el('table', { class: 'cfg-table' },
      el('caption', {}, 'Who may do what. The choice above fills this table; change any line.'),
      el('thead', {}, el('tr', {}, el('th', { scope: 'col' }, 'What'), el('th', { scope: 'col' }, 'Who may'))),
      el('tbody', {}, el('tr', { dataset: { setting: 'access.read' } }, el('th', { scope: 'row' }, 'Read recipes'), reading), rows))),
    open,
    note('The settings always need an administrator, whatever is chosen here. Importing files follows "Add recipes"; tags and pictures follow "Change recipes".'),
    more(model, fold, { summary: 'More choices', lead: 'These follow the choice at the top unless you set them here.' }));

  const dirty = () => model.get(P) !== model.initial(P) || rowKeys.some((k) => levels.get(k) !== startOf(k));
  return {
    el: box,
    change() {
      const extra = model.change(fold);
      if (phase === 'settings' && !dirty()) return extra;
      const out = { set: {}, unset: [], secrets: {} };
      // on the settings page with the preset as it was, only the lines that changed are sent;
      // with a new preset (and at setup) every line is, so that the table is what is saved
      const whole = phase !== 'settings' || model.get(P) !== model.initial(P);
      if (whole && model.canEdit(P) && model.get(P)) out.set[P] = model.get(P);
      for (const k of rowKeys) if (model.canEdit(k) && levels.get(k) && (whole || levels.get(k) !== startOf(k))) out.set[k] = levels.get(k);
      return mergeChanges(out, extra);
    },
    validate: () => true,
    summary: () => [
      `${(PRESET_CHOICES.find((c) => c.value === model.get(P)) || { label: model.get(P) }).label}. Read recipes: ${reading.textContent}.`,
      ...rowKeys.map((k) => `${ROW_LABELS[group(k)] || labelOf(k)}: ${levelLabel(levels.get(k))}.`),
    ],
  };
}

// ---- the database ----------------------------------------------------------------------------

/** @param {PanelCtx} ctx */
export function databasePanel(ctx) {
  const { model, phase, info } = ctx;
  const K = 'database.url';
  const d = model.field(K) || {};
  const dir = info.data_dir || 'the data directory';
  const editable = phase === 'setup' && model.canEdit(K);
  let kind = 'sqlite';
  const address = editable ? settingField(model, K, { hint: 'The address holds the password, so it is kept as a secret and never shown again.' }) : null;
  const pg = el('div', { class: 'cfg-sub', hidden: true }, address);
  const picker = editable ? choice({
    legend: 'Where does Simmer keep its index?', name: 'database-kind', value: kind,
    options: [
      { value: 'sqlite', label: 'SQLite (recommended)', text: `A file in the data directory (${dir}/simmer.db). Nothing to set up.` },
      { value: 'postgres', label: 'PostgreSQL', text: 'A PostgreSQL server you run yourself. You give its address.' },
    ],
    onChange: (v) => { kind = v; pg.hidden = v !== 'postgres'; if (v === 'postgres') address.input.focus(); },
  }) : null;
  const needAddress = () => {
    if (kind !== 'postgres' || model.secret(K).trim()) return true;
    model.setError(K, 'Enter the address of the PostgreSQL database, or choose SQLite.');
    return false;
  };
  const now = (info.state && info.state.database) || null;
  const said = editable ? null
    : now ? lead(now.kind === 'sqlite' ? `SQLite: the file simmer.db in the data directory (${dir}).` : 'A PostgreSQL server. Its address holds a password, so it is not shown.')
    : lead('The database is set by the environment, so there is nothing to choose here.');
  const box = el('div', { class: 'cfg-panel cfg-database' },
    info.existing && info.existing.database ? banner({ kind: 'info', role: null, message: 'The data directory already holds a database from an earlier installation. Simmer keeps it and uses it.' }) : null,
    picker, pg, said,
    !editable && (d.fixed || d.set) ? fixedField(model, K, { label: 'Database address' }) : null,
    testBlock({
      label: 'Test the database',
      run: async () => {
        if (!editable) return ctx.test('database', {});
        if (!needAddress()) return null;
        return ctx.test('database', kind === 'postgres' ? { kind, url: model.secret(K).trim() } : { kind });
      },
    }),
    note('The recipes themselves are not in the database: they are files in the recipe store. The database is an index that Simmer can build again.'));
  return {
    el: box,
    change: () => (editable && kind === 'postgres' ? model.change([K]) : { set: {}, unset: [], secrets: {} }),
    validate: needAddress,
    summary: () => [!editable ? 'Set by the environment.' : kind === 'postgres' ? 'A PostgreSQL server (the address is kept as a secret).' : `SQLite: a file in the data directory (${dir}/simmer.db).`],
  };
}

// ---- the recipe store ------------------------------------------------------------------------

const isLocalStore = (url) => !url || /^file:\/\//.test(url);

/** @param {PanelCtx} ctx */
export function storePanel(ctx) {
  const { model, phase, info } = ctx;
  const U = 'storage.repo_url';
  const git = [U, 'storage.repo_branch', 'storage.ssh_key', 'storage.known_hosts'];
  const others = rest(model, 'store', git);
  const dir = info.data_dir || 'the data directory';
  const editable = phase === 'setup' && model.canEdit(U);
  let kind = isLocalStore(model.get(U)) ? 'local' : 'git';
  const need = () => {
    if (!editable || kind !== 'git' || model.get(U)) return true;
    model.setError(U, 'Enter the git address, or choose the store on this server.');
    return false;
  };
  const body = () => {
    if (phase === 'settings') return {};
    if (kind === 'local' && editable) return { kind: 'local' };
    if (isLocalStore(model.get(U))) return {};
    return filled({ kind: 'git', url: model.get(U), branch: model.get('storage.repo_branch'), ssh_key: model.get('storage.ssh_key'), known_hosts: model.get('storage.known_hosts') });
  };
  const test = testBlock({ label: 'Test the recipe store', run: async () => (need() ? ctx.test('store', body()) : null) });

  let top;
  if (editable) {
    const fields = el('div', { class: 'cfg-sub cfg-fields', hidden: kind !== 'git' },
      settingField(model, U, { hint: 'For example ssh://git@git.example.org/me/recipes.git or git@git.example.org:me/recipes.git. An address with a password in it is refused: use an SSH key.' }),
      settingField(model, 'storage.repo_branch', { hint: 'The branch the recipes are on. It must exist already: push a first commit if the repository is new.' }),
      settingField(model, 'storage.ssh_key', { hint: `A file on the server that holds the private key; the key itself is never typed here. In a container, put it in the data directory, for example ${dir}/ssh/id_ed25519.` }),
      settingField(model, 'storage.known_hosts', { hint: 'A file on the server with the host key of the git server. The host key is always checked.' }));
    const urlInput = fields.querySelector('[name="storage.repo_url"]');
    top = [choice({
      legend: 'Where are the recipes kept?', name: 'store-kind', value: kind,
      options: [
        { value: 'local', label: 'On this server (recommended)', text: `A git repository in the data directory (${dir}/recipes.git). Nothing to set up.` },
        { value: 'git', label: 'On a git server', text: 'A repository on a server such as Forgejo, Gitea or GitHub. Every change is pushed there, so the recipes and their history are kept in a second place.' },
      ],
      onChange: (v) => {
        kind = v; fields.hidden = v !== 'git';
        // the address of the local store is the default; a git address starts empty
        if (v === 'git') { if (isLocalStore(model.get(U))) model.set(U, ''); if (urlInput) urlInput.focus(); } else model.set(U, model.initial(U));
      },
    }), fields];
  } else {
    const now = (info.state && info.state.store) || null;
    const url = model.get(U);
    top = [
      lead(phase === 'setup' ? 'The recipe store is set by the environment, so there is nothing to choose here.'
        : (now ? now.kind === 'local' : isLocalStore(url)) ? 'A git repository on this server\'s disk.' : 'A repository on a git server. Every change is pushed there.'),
      el('div', { class: 'cfg-fields' }, git.map((k) => settingField(model, k))),
    ];
  }
  const box = el('div', { class: 'cfg-panel cfg-store' },
    info.existing && info.existing.repository ? banner({ kind: 'info', role: null, message: 'The data directory already holds a recipe repository from an earlier installation. Simmer keeps it and uses it.' }) : null,
    top, test,
    phase === 'setup' ? more(model, others, { summary: 'More settings' }) : el('div', { class: 'cfg-fields' }, others.map((k) => settingField(model, k))),
    phase === 'settings' ? null : note('The recipes are plain text files in a git repository, so every change is kept and can be undone.'));
  return {
    el: box,
    change: () => (phase !== 'setup' ? { set: {}, unset: [], secrets: {} } : model.change(editable && kind === 'local' ? others : [...git, ...others])),
    validate: need,
    summary: () => [!editable ? 'Set by the environment.' : kind === 'git' ? `A git server: ${model.get(U)}, branch ${model.get('storage.repo_branch') || 'main'}.` : `On this server: a git repository in the data directory (${dir}/recipes.git).`],
  };
}

// ---- the AI features -------------------------------------------------------------------------

// What each model of the text endpoint is used for, by feature switch (docs/SETTINGS.md).
const TEXT_USES = [['ai.features.ask', 'Ask'], ['ai.features.smart_scale', 'smart scaling'], ['ai.features.drafts', 'drafts from text and web pages'], ['ai.features.shopping', 'shopping list suggestions']];
const VISION_USES = [['ai.features.drafts', 'drafts from pictures and video']];
const sentence = (words) => (words.length ? words.join(', ') + '.' : '');

/**
 * The name the endpoint serves where it lists another (`better` of a test answer: the name
 * without its prefix): a button that puts it in the field and tests it.
 */
function betterName(r, model, key, field, test) {
  const better = r && r.better && typeof r.better === 'object' ? r.better[field] : null;
  if (typeof better !== 'string' || !model.canEdit(key)) return [];
  return [el('span', { class: 'cfg-better' }, button({ label: `Use ${better} for ${labelOf(key)}`, size: 'sm', class: 'cfg-use-better', onClick: () => {
    model.set(key, better);
    test.run();
  } }))];
}

/** @param {PanelCtx} ctx */
export function aiPanel(ctx) {
  const { model, phase, info } = ctx;
  const E = 'ai.enabled';
  const all = model.keysOf('ai');
  const features = all.filter((k) => k.startsWith('ai.features.'));
  const pictures = all.filter((k) => k.startsWith('ai.picture_gen.'));
  const main = ['ai.base_url', 'ai.api_key', 'ai.model', 'ai.vision_model'];
  const others = rest(model, 'ai', [E, ...main, ...features, ...pictures]);
  const on = () => model.get(E) === true;
  const has = (k) => !!model.field(k);
  const text = (k) => String(model.get(k) ?? '').trim();
  const providers = providersOf(info);
  const saveWord = phase === 'setup' ? 'finish setup' : 'save';

  // ---- one Test per model field (`part` of POST .../test/ai), and one for the second address.
  // A model picked with "Choose…" is tested at once; where the endpoint serves the name only
  // without its prefix (`better` of the answer), that name goes in the field and is tested
  // again, so the answer shown is about what will be saved.
  const tests = {};
  // one test at a time (config/fieldtest.js): one model server may hold one model at a time
  const queue = testQueue();
  // the time a model may take, as the server applies it: the saved value (a setting changed in
  // the config file only, so it is among `other` of GET /api/settings, not a field here)
  const timeoutOf = () => {
    const o = info && info.other && info.other['ai.timeout_secs'];
    if (o && typeof o === 'object' && Number(o.value) > 0) return Number(o.value);
    return model.field('ai.timeout_secs') ? Number(model.initial('ai.timeout_secs')) || 0 : 0;
  };
  const textLimit = () => timeoutOf();
  const textKey = () => model.secret('ai.api_key').trim();
  const modelTest = (key, part, field) => async (how) => {
    if (!model.filled('ai.base_url')) { model.setError('ai.base_url', 'Enter the address of the AI endpoint first.'); return null; }
    const name = text(key);
    if (!name) { model.setError(key, 'Enter the name of the model first, or pick one with "Choose…".'); return null; }
    const ask = (n) => ctx.test('ai', filled({ base_url: model.get('ai.base_url'), api_key: textKey(), part, [field]: n }));
    const r = await ask(name);
    const better = r && r.better && typeof r.better[field] === 'string' ? r.better[field] : '';
    if (!how.picked || !better || text(key) !== name) return r;
    model.set(key, better);
    return { ...(await ask(better)), switched: { from: name, to: better } };
  };
  const summaryLine = el('div', { class: 'cfg-ai-summary' });
  // called by the tests from the start on; `paintReady` is defined below
  const paintSummary = () => paintReady();
  const WAIT = 'Loading a model can take a minute the first time.';
  tests['ai.model'] = fieldTest(model, { key: 'ai.model', watch: ['ai.base_url', 'ai.api_key', 'ai.model'], waiting: WAIT, onState: paintSummary, queue, limit: textLimit,
    run: modelTest('ai.model', 'text', 'model'), extra: (r) => betterName(r, model, 'ai.model', 'model', tests['ai.model']) });
  tests['ai.vision_model'] = fieldTest(model, { key: 'ai.vision_model', watch: ['ai.base_url', 'ai.api_key', 'ai.vision_model'], waiting: 'A test picture is shown to the model. ' + WAIT, onState: paintSummary, queue, limit: textLimit,
    run: modelTest('ai.vision_model', 'vision', 'vision_model'), extra: (r) => betterName(r, model, 'ai.vision_model', 'vision_model', tests['ai.vision_model']) });
  if (has('ai.base_url_fallback')) tests['ai.base_url_fallback'] = fieldTest(model, { key: 'ai.base_url_fallback', watch: ['ai.base_url', 'ai.api_key', 'ai.base_url_fallback', 'ai.model'], waiting: 'The model for text is asked a small task there. ' + WAIT, onState: paintSummary, queue, limit: textLimit,
    run: async () => {
      if (!model.filled('ai.base_url_fallback')) { model.setError('ai.base_url_fallback', 'Enter the second address first.'); return null; }
      if (!model.filled('ai.base_url')) { model.setError('ai.base_url', 'Enter the address of the AI endpoint first.'); return null; }
      if (!text('ai.model')) { model.setError('ai.model', 'Enter the name of the model first: the second address is tested with it.'); return null; }
      return ctx.test('ai', filled({ base_url: model.get('ai.base_url'), base_url_fallback: model.get('ai.base_url_fallback'), api_key: textKey(), part: 'fallback', model: text('ai.model') }));
    } });
  const picBody = (extra) => filled({ kind: 'pictures', base_url: model.get('ai.picture_gen.base_url'), model: text('ai.picture_gen.model'), api_key: model.secret('ai.picture_gen.api_key').trim(), ...extra });
  const picReady = () => {
    if (!model.filled('ai.picture_gen.base_url')) { model.setError('ai.picture_gen.base_url', 'Enter the address of the picture endpoint first.'); return false; }
    if (!text('ai.picture_gen.model')) { model.setError('ai.picture_gen.model', 'Enter the name of the picture model first, or pick one with "Choose…".'); return false; }
    return true;
  };
  const PIC_WATCH = ['ai.picture_gen.base_url', 'ai.picture_gen.api_key', 'ai.picture_gen.model', 'ai.api_key'];
  // the name check asks without a model too: the address and the key are then still checked
  if (has('ai.picture_gen.model')) tests['ai.picture_gen.model'] = fieldTest(model, { key: 'ai.picture_gen.model', watch: PIC_WATCH, onState: paintSummary, queue,
    run: async () => {
      if (!model.filled('ai.picture_gen.base_url')) { model.setError('ai.picture_gen.base_url', 'Enter the address of the picture endpoint first.'); return null; }
      return ctx.test('ai', picBody());
    },
    // said with the answer, where a passed test could be read as "pictures work"; the key is
    // named only where the server checked it (a provider with a key check)
    extra: (r) => [((Array.isArray(r.checks) && r.checks.some((c) => c.id === 'key'))
      ? 'This checks the address, the key and the model name. To be sure, make a test picture.'
      : 'This checks the address and the model name. To be sure, make a test picture.')] });
  // the test picture: kept with the values it was made with, for the summary
  let made = null;   // { values, ok }
  const madeState = () => (!made || !tests['ai.picture_gen.model'] || made.values !== tests['ai.picture_gen.model'].values() ? 'untested' : made.ok ? 'ok' : 'failed');

  const textModels = modelList(ctx, { kind: 'text', url: 'ai.base_url', key: 'ai.api_key', fields: ['ai.model', 'ai.vision_model'], active: on,
    wants: { 'ai.model': 'text', 'ai.vision_model': 'vision' }, onPick: (key, name) => tests[key] && tests[key].run({ picked: name }) });
  const picModels = modelList(ctx, { kind: 'pictures', url: 'ai.picture_gen.base_url', key: 'ai.picture_gen.api_key', fields: ['ai.picture_gen.model'], active: on,
    wants: { 'ai.picture_gen.model': 'pictures' }, onPick: (key, name) => tests[key] && tests[key].run({ picked: name }) });

  // ---- the summary at the end of the section: what the field tests say about the features
  // switched on, in three groups
  const paintReady = () => {
    const works = [], broken = [], untested = [];
    const sort = (s, words) => (s === 'ok' ? works : s === 'failed' ? broken : untested).push(...words);
    const uses = (list) => list.filter(([k]) => !model.field(k) || model.get(k) === true).map(([, w]) => w);
    if (on() && model.filled('ai.base_url')) {
      if (text('ai.model')) sort(tests['ai.model'].state(), uses(TEXT_USES));
      if (text('ai.vision_model')) sort(tests['ai.vision_model'].state(), uses(VISION_USES));
      if (tests['ai.base_url_fallback'] && model.filled('ai.base_url_fallback')) sort(tests['ai.base_url_fallback'].state(), ['the second endpoint']);
    }
    if (on() && tests['ai.picture_gen.model'] && model.filled('ai.picture_gen.base_url') && text('ai.picture_gen.model')) {
      const name = tests['ai.picture_gen.model'].state(), pic = madeState();
      // only a picture made proves the picture endpoint; a passed name check alone leaves it "not tried"
      if (pic === 'ok') works.push('pictures made by AI');
      else if (pic === 'failed' || name === 'failed') broken.push('pictures made by AI');
      else untested.push(name === 'ok' ? 'pictures made by AI (make a test picture to be sure)' : 'pictures made by AI');
    }
    const checking = Object.values(tests).some((t) => t.state() === 'checking');
    setKids(summaryLine,
      works.length ? el('p', { class: 'cfg-ready' }, el('strong', {}, 'Ready: '), sentence(works)) : null,
      broken.length ? el('p', { class: 'cfg-not-ready' }, el('strong', {}, 'Will not work until this is fixed: '), sentence(broken)) : null,
      untested.length ? el('p', { class: 'cfg-not-tested' }, el('strong', {}, checking ? 'Being tested or not tested yet: ' : 'Not tested yet: '), sentence(untested),
        ' Press "Test" beside a model to check it.') : null);
  };

  const need = () => {
    if (!on()) return true;
    for (const [k, what] of [['ai.base_url', 'Enter the address of the AI endpoint, or switch the AI features off.'], ['ai.model', 'Enter the name of the model, or switch the AI features off. Pick one with "Choose…" from the models the endpoint offers.']]) {
      if (model.field(k) && !model.filled(k)) { model.setError(k, what); return false; }
    }
    return true;
  };
  const pick = providers && providerPicker(model, {
    presets: providers.list, label: 'Provider', url: 'ai.base_url', key: 'ai.api_key', saveWord,
    models: { 'ai.model': 'model', 'ai.vision_model': 'vision_model' },
    urlHint: 'Any endpoint that speaks the OpenAI API, usually ending in /v1. It can be a model you run yourself.',
    keyHint: 'Only if the endpoint asks for one.',
  });
  // the picture endpoint without a key of its own at the address of the AI endpoint uses that
  // endpoint's key (src/config.rs `text_key_for_pictures`): said under the picture key's field
  const sharedKey = el('span', { class: 'cfg-key-shared', hidden: true }, 'Empty: the key of the AI endpoint above is used, because the address is the same.');
  const paintShared = () => {
    sharedKey.hidden = !(sameAddress(model.get('ai.base_url'), model.get('ai.picture_gen.base_url'))
      && model.filled('ai.api_key') && !model.filled('ai.picture_gen.api_key'));
  };
  model.onChange((k) => { if (['ai.base_url', 'ai.api_key', 'ai.picture_gen.base_url', 'ai.picture_gen.api_key'].includes(k)) paintShared(); });
  paintShared();
  const picPick = providers && providerPicker(model, {
    presets: providers.list.filter((p) => p.pictures), label: 'Picture provider', url: 'ai.picture_gen.base_url', key: 'ai.picture_gen.api_key', saveWord, pictures: true,
    models: { 'ai.picture_gen.model': 'picture_model' },
    urlHint: (model.field('ai.picture_gen.base_url') || {}).help || null,
    keyHint: (model.field('ai.picture_gen.api_key') || {}).help || null,
  });
  const fileProblem = phase === 'settings' ? providerFileProblem(providers) : null;
  // said above "Make a test picture": it is real work, and a hosted provider charges for it
  const picCost = el('p', { class: 'cfg-note muted cfg-picture-cost' });
  const paintCost = () => {
    const url = model.get('ai.picture_gen.base_url');
    const p = providers && url ? providers.list.find((x) => x.pictures && sameAddress(x.base_url, url)) : null;
    setKids(picCost, 'Makes one small picture with these settings and shows it. ', p ? `${p.name} charges for each picture it makes.` : 'A paid service charges for it as for any picture.');
  };
  model.onChange((k) => { if (k === 'ai.picture_gen.base_url') paintCost(); });
  paintCost();
  const makePicture = has('ai.picture_gen.model') ? testBlock({
    label: 'Make a test picture',
    icon: 'image',
    class: 'cfg-picture-make',
    busyLabel: 'Making a picture…',
    waiting: 'Making one small picture, once any test still running has finished. This can take a minute.',
    before: picCost,
    run: async () => {
      if (!picReady()) return null;
      const values = tests['ai.picture_gen.model'].values();
      let r;
      // in the same queue: the picture model may be on the same machine as the others
      try { r = await queue.run('make-picture', 'the test picture', () => ctx.test('ai', picBody({ make_picture: true }))); }
      catch (e) { made = { values, ok: false }; paintReady(); throw e; }
      made = { values, ok: !!(r && r.ok && typeof r.picture === 'string' && r.picture.startsWith('data:image/')) };
      paintReady();
      return r;
    },
    onResult: (r) => [typeof r.picture === 'string' && r.picture.startsWith('data:image/')
      ? el('img', { class: 'cfg-test-picture', src: r.picture, alt: 'The test picture: a bowl of tomato soup, if the model followed the prompt' }) : null],
  }) : null;
  const inner = el('div', { class: 'cfg-sub', hidden: !on() },
    pick ? pick.el : null,
    el('div', { class: 'cfg-fields' },
      settingField(model, 'ai.base_url', { hint: pick ? pick.urlHint : 'Any endpoint that speaks the OpenAI API, usually ending in /v1. It can be a model you run yourself.' }),
      settingField(model, 'ai.api_key', { hint: pick ? pick.keyHint : 'Only if the endpoint asks for one.' }),
      settingField(model, 'ai.model', { hint: 'The name of the model for text. "Test" asks it a small task.' }),
      settingField(model, 'ai.vision_model', { hint: 'A model that reads pictures, on the same endpoint. Empty: no drafts from pictures. "Test" shows it a test picture.' }),
      // below the model fields, not between them and the address: the line changes as the list
      // is read when the address or key is left, and must not move "Choose…" under the pointer
      textModels.status),
    features.length ? el('fieldset', { class: 'cfg-choice cfg-features' }, el('legend', { class: 'label' }, 'What the AI is used for'),
      features.map((k) => settingField(model, k))) : null,
    more(model, pictures, {
      summary: 'Pictures made by AI: their own endpoint', lead: 'Pictures are made by a different kind of model. Leave this empty and no pictures are made by AI; uploading pictures always works.', open: pictures.some((k) => model.filled(k) && !model.field(k).secret),
      before: picPick ? picPick.el : null,
      after: [picModels.status, makePicture],
      fieldOpts: {
        ...(picPick ? { 'ai.picture_gen.base_url': { hint: picPick.urlHint } } : {}),
        'ai.picture_gen.api_key': { hint: [picPick ? picPick.keyHint : ((model.field('ai.picture_gen.api_key') || {}).help || null), ' ', sharedKey] },
      },
    }),
    more(model, others, { summary: 'More settings' }),
    summaryLine);
  const sync = () => { inner.hidden = !on(); paintReady(); };
  model.onChange((k) => { if (k === E) sync(); });
  textModels.attach(inner);
  picModels.attach(inner);
  // the Test buttons go beside their fields, after "Choose…"
  for (const [k, t] of Object.entries(tests)) t.place(inner.querySelector(`[data-setting="${k}"]`));
  // a field filled or emptied, or a feature switched, changes what the summary names
  model.onChange((k) => { if (k.startsWith('ai.')) paintReady(); });
  paintReady();
  const now = (info.state && info.state.ai) || null;
  const box = el('div', { class: 'cfg-panel cfg-ai' },
    fileProblem ? banner({ kind: 'warn', role: null, title: 'The provider file was not used', message: fileProblem }) : null,
    phase === 'settings' && now ? lead(!now.enabled ? 'The AI features are off.' : now.configured ? 'The AI features are on.' : 'The AI features are switched on, but no endpoint and model are set, so nothing is offered yet.') : null,
    settingField(model, E, { hint: 'Off: nothing is ever sent to an AI endpoint. Writing, importing, searching, plain scaling and adding from a web link with recipe data all work without it.' }),
    inner);
  return {
    el: box,
    change: () => model.change(on() ? all : [E], phase === 'setup' ? [E] : []),
    validate: need,
    summary: () => (on()
      ? [`On: ${model.get('ai.base_url')}, model ${model.get('ai.model')}.`, `Used for: ${features.filter((k) => model.get(k) === true).map((k) => labelOf(k).split(':')[0].toLowerCase()).join(', ') || 'nothing'}.`]
      : ['Off. Nothing is sent to an AI endpoint.']),
  };
}

// ---- MCP ------------------------------------------------------------------------------------

const MCP_CHOICES = [
  { value: 'off', label: 'Off', text: 'AI assistants cannot connect.' },
  { value: 'read-only', label: 'Read only', text: 'Assistants can search and read the recipes. They cannot change anything.' },
  { value: 'read-write', label: 'Read and write', text: 'Assistants can also add, change and delete recipes.' },
];

/** @param {PanelCtx} ctx */
export function mcpPanel(ctx) {
  const { model, phase, info } = ctx;
  const M = 'mcp.mode';
  const others = rest(model, 'mcp', [M]);
  const value = model.get(M);
  const options = MCP_CHOICES.some((c) => c.value === value) ? MCP_CHOICES : [...MCP_CHOICES, { value, label: value }];
  const picker = !model.field(M) ? null : !model.canEdit(M) ? fixedField(model, M, { label: 'What AI assistants may do', options })
    : choice({ legend: 'What may AI assistants do?', name: 'mcp-mode', value, options, onChange: (v) => model.set(M, v) });
  if (picker && picker.focusChoice) model.register(M, { isConnected: () => picker.isConnected, setError: () => {}, focus: () => picker.focusChoice() });
  const now = (info.state && info.state.mcp) || null;
  const box = el('div', { class: 'cfg-panel cfg-mcp' },
    lead('MCP lets an AI assistant, such as a chat program on your computer, use this collection of recipes.'),
    picker,
    note('An assistant connects with an access token. Simmer makes the token when this is switched on. An administrator finds it, with set-up to copy, in the menu under "Connect an AI assistant".',
      phase === 'settings' && now ? (now.token_set ? ' A token exists.' : ' No token exists yet.') : null),
    more(model, others, { summary: 'More settings' }));
  return {
    el: box,
    change: () => model.change([M, ...others], phase === 'setup' ? [M] : []),
    validate: () => true,
    summary: () => [`${(options.find((c) => c.value === model.get(M)) || { label: model.get(M) }).label}.`],
  };
}

// ---- logging in: the directory (LDAP) and the local accounts -------------------------------

// the names the LDAP Test call uses for the settings it tries
const LDAP_TEST = { 'auth.ldap.url': 'url', 'auth.ldap.name_pattern': 'name_pattern', 'auth.ldap.bind_dn': 'bind_dn', 'auth.ldap.user_base': 'user_base', 'auth.ldap.user_filter': 'user_filter', 'auth.ldap.allowed_group': 'allowed_group', 'auth.ldap.allowed_users': 'allowed_users', 'auth.ldap.admin_group': 'admin_group', 'auth.admin_users': 'admin_users', 'auth.ldap.tls_ca': 'tls_ca' };

/** @param {PanelCtx} ctx */
export function loginPanel(ctx) {
  const { model, phase, info } = ctx;
  const URL = 'auth.ldap.url', PATTERN = 'auth.ldap.name_pattern', DN = 'auth.ldap.bind_dn';
  const ldap = model.keysOf('ldap');
  const local = phase === 'settings' ? model.keysOf('local_accounts') : [];
  const search = rest(model, 'ldap', [URL, PATTERN]);
  // something about the directory is set already (by the environment, or on the settings page)
  const used = () => ldap.some((k) => model.field(k).source !== 'default');
  const need = () => {
    const url = model.filled(URL), method = model.filled(PATTERN) || model.filled(DN);
    if (url && !method) { model.setError(PATTERN, 'Enter a name pattern, or a service account under the search settings. Without one of them nobody can log in with the directory.'); return false; }
    if (!url && method && model.canEdit(URL)) { model.setError(URL, 'Enter the address of the directory server, or clear the other directory fields.'); return false; }
    return true;
  };
  const name = el('input', { class: 'input', type: 'text', name: 'ldap-test-name', autocomplete: 'off', autocapitalize: 'none', spellcheck: 'false', id: uid('f') });
  const password = el('input', { class: 'input', type: 'password', name: 'ldap-test-password', autocomplete: 'new-password', id: uid('f') });
  const nameErr = el('div', { class: 'field-error', hidden: true, id: uid('err') });
  name.addEventListener('input', () => { nameErr.hidden = true; name.removeAttribute('aria-invalid'); name.removeAttribute('aria-describedby'); });
  const tryIt = el('fieldset', { class: 'cfg-choice cfg-ldap-test' }, el('legend', { class: 'label' }, 'Try a name'),
    el('p', { class: 'hint' }, 'Tries these settings without saving them. With a service account, the password may stay empty: the test then says whether the name is found, may log in and is an administrator.'),
    el('div', { class: 'cfg-fields' },
      el('div', { class: 'field' }, el('label', { class: 'label', for: name.id }, 'Name to try'), name, nameErr),
      el('div', { class: 'field' }, el('label', { class: 'label', for: password.id }, 'Password of that name'), password)),
    testBlock({
      label: 'Test the directory',
      run: async () => {
        if (!need()) return null;
        if (!name.value.trim()) {
          setKids(nameErr, icon('alert'), el('span', {}, 'Enter a name to try.')); nameErr.hidden = false;
          name.setAttribute('aria-invalid', 'true'); name.setAttribute('aria-describedby', nameErr.id); name.focus();
          return null;
        }
        const body = { name: name.value.trim() };
        for (const [k, as] of Object.entries(LDAP_TEST)) if (model.field(k) && model.filled(k)) body[as] = model.get(k);
        if (model.secret('auth.ldap.bind_password')) body.bind_password = model.secret('auth.ldap.bind_password');
        if (password.value) body.password = password.value;
        try { return await ctx.test('ldap', body); } finally { password.value = ''; }
      },
      onResult: (r) => (r.method === 'simple'
        ? [r.bind_as ? `Tried as ${r.bind_as}.` : null]
        : [r.found === true && r.dn ? `Found as ${r.dn}.` : null, typeof r.allowed === 'boolean' ? `May log in: ${r.allowed ? 'yes' : 'no'}.` : null, typeof r.admin === 'boolean' ? `Administrator: ${r.admin ? 'yes' : 'no'}.` : null]),
    }));
  const directory = [
    lead('People can log in with their account in a directory (LDAP). Leave the directory server empty to use none.'),
    el('div', { class: 'cfg-fields' },
      settingField(model, URL, { hint: 'The address of the directory, for example ldap://ldap.example.org:389. The connection is always encrypted (StartTLS).' }),
      settingField(model, PATTERN, { hint: 'What a person is called in the directory, with {name} for the name typed at the login. For Active Directory: {name}@example.org. Everyone the directory accepts may log in, as a user.' })),
    more(model, search, { summary: 'Search settings: a service account, groups and administrators', lead: 'With a service account Simmer looks the person up first. That is needed to limit who may log in, and to make people from the directory administrators.', open: search.some((k) => !model.field(k).secret ? model.field(k).source !== 'default' : model.field(k).set) }),
    tryIt,
  ];
  const now = (info.state && info.state.login) || null;
  const box = el('div', { class: 'cfg-panel cfg-login' },
    phase === 'setup' ? lead('You log in as the administrator with the password you chose. You add other people later, in Settings under People: each gets a name, a password and a role. Nothing needs to be set here.') : null,
    phase === 'settings' && now ? lead(now.local && now.ldap ? 'People log in with an account kept on this server, or with the directory.' : now.ldap ? 'People log in with the directory.' : now.local ? 'People log in with an account kept on this server.' : 'Nobody can log in at the moment.') : null,
    local.map((k) => settingField(model, k, { hint: 'Names and passwords kept by this server; you look after them under People. Switching this off needs a directory that names an administrator, or nobody could open the settings.' })),
    phase === 'setup'
      ? el('details', { class: 'disclosure cfg-advanced', open: used() }, el('summary', {}, el('span', {}, 'Advanced: let people log in with a directory (LDAP)'), icon('chevron-down')), el('div', { class: 'disclosure-body' }, directory))
      : [el('h3', { class: 'cfg-subhead' }, 'Directory (LDAP)'), directory]);
  return {
    el: box,
    change: () => model.change([...ldap, ...local]),
    validate: () => { const ok = need(); if (!ok) openAround(tryIt); return ok; },
    summary: () => [model.filled(URL) ? `People can also log in with the directory at ${model.get(URL)}.` : 'No directory. People log in with accounts kept on this server.'],
  };
}
