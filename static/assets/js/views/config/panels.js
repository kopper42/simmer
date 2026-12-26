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
import { banner, button, select, confirmDialog, disclosure, setBusy } from '../../core/ui.js';
import { icon } from '../../core/icons.js';
import { api, describeError } from '../../core/api.js';
import { fmtDateTime } from '../../core/format.js';
import { LEVELS, PRESETS, SPECS, levelLabel, labelOf, mergeChanges, settingOf } from './model.js';
import { settingField, fixedField, more, choice, testBlock, openAround, say } from './controls.js';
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
const ROW_LABELS = { add: 'Add recipes', modify: 'Change recipes', remove: 'Delete recipes', note: 'Add notes to recipes', ai: 'Use the AI features', shopping_read: 'See the shopping lists', shopping_write: 'Change the shopping lists', meal_plan_read: 'See the meal plan', meal_plan_write: 'Change the meal plan' };
// the groups that change recipes; shopping_write changes the lists and meal_plan_write the plan (docs/ACCESS.md section 5)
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
    // what anyone may change, and what anyone may only see (the household's lists and plan)
    const join = (xs) => (xs.length > 1 ? xs.slice(0, -1).join(', ') + ' and ' + xs[xs.length - 1] : xs[0]);
    const change = [anyone.some((g) => RECIPE_CHANGES.includes(g)) && 'the recipes', anyone.includes('shopping_write') && 'the shopping lists', anyone.includes('meal_plan_write') && 'the meal plan'].filter(Boolean);
    const see = [anyone.includes('shopping_read') && !anyone.includes('shopping_write') && 'the shopping lists', anyone.includes('meal_plan_read') && !anyone.includes('meal_plan_write') && 'the meal plan'].filter(Boolean);
    open.textContent = [
      change.length ? `With "Anyone", everyone who can reach this server may change ${join(change)} without logging in.` : '',
      see.length ? `With "Anyone", everyone who can reach this server may see ${join(see)} without logging in.` : '',
    ].filter(Boolean).join(' ');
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

/** "What does AI add?": the long explanation of the AI switch at setup, folded away as a link. */
function aiAbout() {
  const d = disclosure({ plain: true, summary: 'What does AI add?', body: [
    el('ul', { class: 'cfg-ai-about-list' },
      el('li', {}, el('strong', {}, 'Ask: '), 'questions about a recipe, about cooking, or about using Simmer.'),
      el('li', {}, el('strong', {}, 'Drafts: '), 'a recipe from pasted text, from a web page that has no recipe data, from a photo or from a video.'),
      el('li', {}, el('strong', {}, 'Recipes: '), 'smart scaling, variations of a recipe, and weights for ingredients the built-in table does not know.'),
      el('li', {}, el('strong', {}, 'Shopping lists and the meal plan: '), 'the aisle of an item the rules do not know, and suggestions for the free days of the plan.'),
      el('li', {}, el('strong', {}, 'Pictures: '), 'a picture made for a recipe, by a picture model with its own settings.')),
    el('p', {}, 'It needs an AI service that speaks the OpenAI API: a hosted provider, which asks for a key and may charge, or a model you run yourself.'),
    el('p', {}, 'Without it nothing is ever sent to an AI service. Writing, importing, searching, plain scaling, adding from a web link with recipe data, shopping lists and the meal plan all work without it. You can switch it on in Settings later.'),
  ] });
  d.classList.add('cfg-ai-about');
  return d;
}

/** @param {PanelCtx} ctx */
export function aiPanel(ctx) {
  const { model, phase, info } = ctx;
  const E = 'ai.enabled';
  const all = model.keysOf('ai');
  const features = all.filter((k) => k.startsWith('ai.features.'));
  // the picture endpoint's fields in the order of the text endpoint's: address, key, model
  const PIC_FIRST = ['ai.picture_gen.base_url', 'ai.picture_gen.api_key', 'ai.picture_gen.model'];
  const picKeys = all.filter((k) => k.startsWith('ai.picture_gen.'));
  const pictures = [...PIC_FIRST.filter((k) => picKeys.includes(k)), ...picKeys.filter((k) => !PIC_FIRST.includes(k))];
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
    settingField(model, E, { hint: phase === 'setup'
      ? 'Ask about a recipe, turn photos, videos and web pages into recipes, get suggestions for the meal plan. Needs an AI service.'
      : 'Off: nothing is ever sent to an AI endpoint. Writing, importing, searching, plain scaling and adding from a web link with recipe data all work without it.' }),
    phase === 'setup' ? aiAbout() : null,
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
  // sign-in with an OIDC provider: the settings page only, on a server that has the settings
  const running = now && now.oidc && typeof now.oidc === 'object' ? now.oidc : null;
  const signIn = phase === 'settings' && model.keysOf(OIDC_GROUP).length ? oidcPart(ctx, running || {}) : null;
  // the note about the access token follows what the server does now, not the form
  const on = !!(phase === 'settings' && running && running.enabled);
  const tokenOff = on && running.shared_token === false;
  const box = el('div', { class: 'cfg-panel cfg-mcp' },
    lead('MCP lets an AI assistant, such as a chat program on your computer, use this collection of recipes.'),
    picker,
    tokenOff
      ? note('Assistants connect only by signing in: the shared access token is switched off on this server (mcp.oidc.shared_token).')
      : note(on ? 'An assistant connects by signing in (below) or with an access token. ' : 'An assistant connects with an access token. ',
        'Simmer makes the token when this is switched on. An administrator finds it, with set-up to copy, in the menu under "Connect an AI assistant".',
        phase === 'settings' && now ? (now.token_set ? ' A token exists.' : ' No token exists yet.') : null),
    more(model, others, { summary: 'More settings' }),
    signIn ? signIn.el : null);
  return {
    el: box,
    change: () => mergeChanges(model.change([M, ...others], phase === 'setup' ? [M] : []), signIn ? signIn.change() : { set: {}, unset: [], secrets: {} }),
    validate: () => (signIn ? signIn.validate() : true),
    beforeSave: signIn ? (change) => signIn.beforeSave(change) : undefined,
    summary: () => [`${(options.find((c) => c.value === model.get(M)) || { label: model.get(M) }).label}.`, ...(signIn ? signIn.summary() : [])],
  };
}

const OIDC_GROUP = 'mcp_oidc';
const OIDC_EXPERIMENTAL = 'New and little used so far: expect rough edges, and these settings may still change.';
const OIDC_SWITCH = 'Let assistants sign in this way';
const OIDC_DOCS = 'The documentation explains them: docs/MCP.md, section “Sign in with an OIDC provider”.';
const warnLine = (cls, message) => { const b = banner({ kind: 'warn', role: null, message }); b.classList.add(cls); return b; };
const AT_JWT = '“Accept only tokens marked as access tokens”';

/**
 * The permission rules of sign-in in plain words (docs/MCP.md "Who may do what"): scopes,
 * groups, and how they combine.
 * @param {{ scope_read?: string, scope_write?: string, groups_claim?: string, group_read?: string, group_write?: string }} o
 */
function oidcRules(o) {
  const lines = [];
  const read = o.scope_read || null, write = o.scope_write || null;
  if (read || write) {
    lines.push(`Scopes: ${[write ? `${write} allows reading and changing` : null, read ? `${read} allows reading` : null].filter(Boolean).join('; ')}.`);
  } else lines.push('Scopes: none.');
  if (o.groups_claim) {
    lines.push(`Groups, from the claim ${o.groups_claim}: members of ${o.group_write || 'simmer-writer'} may read and change, members of ${o.group_read || 'simmer-reader'} may read.`);
  } else lines.push('Groups: off.');
  if ((read || write) && o.groups_claim) lines.push('An assistant gets the lower of the two.');
  if (!read && !write && !o.groups_claim) lines.push('With neither, nobody can sign in: name a scope or the claim with the groups.');
  return lines;
}

/** "Who decides what an assistant may do?": not a setting, it is read from the values. */
const RULE_CHOICES = [
  { value: 'groups', label: 'The person\'s groups (recommended)', text: 'Each person gets their own rights from their groups at the provider, whichever assistant they use.' },
  { value: 'scopes', label: 'The scopes the provider gives the app', text: 'Each app gets its own rights, and everyone who can sign in through that app gets the same.' },
  { value: 'both', label: 'Both; the lower of the two counts', text: 'For example, a person who may change recipes can only read through an app that was given the read scope alone.' },
];
/** The rule the values say: a groups claim alone is groups, scope names alone scopes, both both, neither groups. */
const ruleOf = (scopes, claim) => (scopes && claim ? 'both' : scopes ? 'scopes' : 'groups');

const word = (v) => (typeof v === 'string' && v.trim() ? v.trim() : null);
/**
 * `providers` of `state.mcp.oidc` (the provider table of the server), checked; null when the
 * server sends none (a server from before it).
 * @param {object} o
 */
function oidcProviders(o) {
  if (!Array.isArray(o.providers)) return null;
  const seen = new Set();
  const texts = (a) => (Array.isArray(a) ? a.filter((x) => typeof x === 'string' && x.trim()) : []);
  return o.providers.filter((p) => p && word(p.id) && word(p.name) && !seen.has(p.id) && seen.add(p.id)).map((p) => ({
    id: p.id, name: word(p.name), issuer_example: word(p.issuer_example), issuer_hint: word(p.issuer_hint),
    at_jwt: p.at_jwt === true, scopes: texts(p.scopes), audience: p.audience === 'client_id' ? 'client_id' : 'resource',
    groups_claim: word(p.groups_claim), username_claim: word(p.username_claim), setup: texts(p.setup),
  }));
}

/** A list in words: "a", "a and b", "a, b and c". */
const andList = (xs) => (xs.length < 2 ? xs.join('') : `${xs.slice(0, -1).join(', ')} and ${xs[xs.length - 1]}`);
const groupsWords = (g) => (Array.isArray(g) && g.length ? `the groups ${andList(g)}` : 'no groups');
const scopesWords = (s) => (Array.isArray(s) && s.length ? `the scopes ${andList(s)}` : 'no scopes');

/**
 * What to do about a refused sign-in or one that got no rights, from the server's reason; null
 * for a reason without advice. `o` is what the server does now: the names it looks for.
 * @param {{ reason?: string|null, groups?: string[]|null, scopes?: string[] }} e
 * @param {object} o
 */
function oidcAdvice(e, o) {
  const r = String(e.reason || '').trim();
  if (!r) return null;
  if (/^wrong audience/i.test(r)) {
    // the server names the token's audience when it could read it: "wrong audience (the token is for: a, b)"
    const named = r.match(/\(the token is for: (.+)\)$/);
    const accepted = Array.isArray(o.audience) ? o.audience.filter((x) => typeof x === 'string' && x) : [];
    return `${named ? `The token is for ${named[1]}` : 'The token is for another audience'}, and this server accepts ${accepted.length ? accepted.join(', ') : 'another'}. Put the token's audience into “Audiences a token may carry”, or make the provider issue tokens for the address of /mcp.`;
  }
  if (/no matching group/i.test(r)) {
    return `The token carried ${groupsWords(e.groups)}. Simmer looks in the claim ${o.groups_claim || 'groups'} for ${o.group_write || 'simmer-writer'} or ${o.group_read || 'simmer-reader'}, compared exactly, capitals included.`;
  }
  if (/no matching scope/i.test(r)) {
    const names = [o.scope_write, o.scope_read].filter(Boolean);
    return `The token carried ${scopesWords(e.scopes)}. Simmer looks in the claim scope for ${names.length ? names.join(' or ') : 'the scope names set above'}, compared exactly, capitals included.`;
  }
  if (/^(typ is not at\+jwt|no typ)/i.test(r)) return `The provider does not mark its tokens as at+jwt. Switch ${AT_JWT} off, under “More sign-in settings”.`;
  if (/^(an ID token|not marked as an access token)/i.test(r)) return 'The assistant sent an ID token, or a token without a scope claim. Simmer takes access tokens only.';
  if (/^wrong issuer/i.test(r)) return 'The token names another issuer than the address of the provider above. The two must be equal to the letter, a slash at the end included.';
  if (/^not a JWT/i.test(r)) return 'The provider issues opaque tokens. Simmer needs JWT access tokens.';
  if (/^alg none and HMAC/i.test(r)) return 'The provider signs with a shared secret. Choose a signing key at the provider.';
  return null;
}

/** One sign-in of GET /api/mcp/oidc/recent in words, with advice where the reason is known. */
function oidcEvent(e, o) {
  const who = word(e.name) || word(e.principal) || 'Someone';
  const reason = word(e.reason);
  let text;
  if (e.outcome === 'accepted') text = `${who} signed in and may ${e.grant === 'read-write' ? 'read and change' : 'read'} recipes.`;
  else if (e.outcome === 'no_grant') text = `${who} signed in, but was given no rights. The token carried ${groupsWords(e.groups)} and ${scopesWords(e.scopes)}.`;
  else text = reason ? `Refused: ${reason}${/[.!?]$/.test(reason) ? '' : '.'}` : 'Refused. The server gave no reason.';
  const advice = e.outcome === 'accepted' ? null : oidcAdvice(e, o);
  const when = fmtDateTime(e.at);
  return el('li', { class: 'cfg-oidc-event', dataset: { outcome: e.outcome === 'accepted' || e.outcome === 'no_grant' ? e.outcome : 'refused' } },
    when ? el('time', { class: 'cfg-oidc-when', datetime: e.at }, when) : null,
    el('span', { class: 'cfg-oidc-what' }, text),
    advice ? el('span', { class: 'cfg-oidc-advice' }, advice) : null);
}

/**
 * "Recent sign-ins" (GET /api/mcp/oidc/recent): the last sign-in tokens the server judged, with a
 * Refresh button. Null while sign-in is off on the server; hidden by a server without the call.
 * @param {object} o `state.mcp.oidc`
 */
function oidcRecent(o) {
  if (!o.enabled) return null;
  const id = uid('recent');
  const list = el('div', { class: 'cfg-oidc-recent-list' });
  const refresh = button({ label: 'Refresh', icon: 'refresh', size: 'sm', class: 'cfg-oidc-refresh' });
  const box = el('section', { class: 'cfg-oidc-recent', 'aria-labelledby': id },
    el('h4', { class: 'cfg-oidc-recent-head', id }, 'Recent sign-ins'),
    el('p', { class: 'hint' }, 'What the server made of the last tokens assistants signed in with, newest first.'),
    list, el('div', { class: 'btn-row' }, refresh));
  const paint = (r) => {
    const events = Array.isArray(r && r.events) ? r.events.filter((e) => e && typeof e === 'object') : [];
    setKids(list, events.length
      ? el('ul', { class: 'cfg-oidc-events' }, events.map((e) => oidcEvent(e, o)))
      : el('p', { class: 'cfg-note muted cfg-oidc-none' }, 'No assistant has tried to sign in since these settings were saved or the server started.'));
  };
  const load = async () => {
    setBusy(refresh, true, 'Refreshing…');
    try {
      paint(await api('/api/mcp/oidc/recent'));
    } catch (e) {
      if (e && e.aborted) return;
      // a server from before the call
      if (e && e.status === 404) { box.hidden = true; return; }
      setKids(list, el('p', { class: 'cfg-note cfg-oidc-recent-error' }, 'The recent sign-ins could not be loaded: ', say(describeError(e || {}))));
    } finally {
      setBusy(refresh, false);
    }
  };
  refresh.addEventListener('click', load);
  load();
  return box;
}

/**
 * The settings page's form for sign-in with an OIDC provider (the group mcp_oidc, docs/MCP.md
 * "Sign in with an OIDC provider"): a switch; under it the provider (from the server's table,
 * which shows what to set up there and fills in what it knows), its address, who decides what
 * an assistant may do (groups, scopes or both), and the rest; a Test of the values in the form
 * before they are saved (POST /api/settings/test/oidc, with the same change a save would send);
 * and the recent sign-ins. The last test is kept with the values it tried: a save that switches
 * the shared token off asks first unless the test passed for these values.
 * @param {PanelCtx} ctx
 * @param {object} o `state.mcp.oidc`: what the server does now
 */
function oidcPart(ctx, o) {
  const { model } = ctx;
  const P = 'mcp.oidc.';
  const E = P + 'enabled', I = P + 'issuer', R = P + 'resource', ST = P + 'shared_token', PV = P + 'provider';
  const AUD = P + 'audience', ADV = P + 'scopes_advertised', JWT = P + 'require_at_jwt', UN = P + 'username_claim', GC = P + 'groups_claim';
  const keys = model.keysOf(OIDC_GROUP);
  const scopeKeys = [P + 'scope_read', P + 'scope_write'];
  const groupKeys = [GC, P + 'group_read', P + 'group_write'];
  const ruleKeys = [...scopeKeys, ...groupKeys];
  const extraKeys = [AUD, P + 'tls_ca', JWT];
  const placed = [E, PV, I, R, ...ruleKeys, ADV, UN, ST, ...extraKeys];
  const on = () => model.get(E) === true;
  const text = (k) => String(model.get(k) ?? '').trim();
  const editable = (k) => !!model.field(k) && model.canEdit(k);
  // what a save would send of this group: everything while sign-in is on, else the switch
  // alone (the fields under it are hidden then, as in the AI section)
  const sent = () => model.change(on() ? keys : [E]);
  const need = () => {
    if (!on() || text(I)) return true;
    model.setError(I, 'Enter the address of the OIDC provider, or switch sign-in off.');
    return false;
  };

  // ---- the provider: offered when the server has the setting and the table
  const providers = model.field(PV) ? oidcProviders(o) : null;
  const current = () => (providers && providers.find((p) => p.id === text(PV))) || null;

  // the address of /mcp that an empty field stands for
  const origin = String(model.get('server.public_origin') || '').trim().replace(/\/+$/, '');
  const auto = origin ? origin + '/mcp' : !text(R) && o.resource ? o.resource : '';

  // ---- the fields, with the hints that follow the provider and the rule
  const issuerHint = el('span', {});
  const audHint = el('span', {});
  const advHint = el('span', {});
  const said = el('p', { class: 'cfg-note cfg-oidc-provider-said', role: 'status' });
  const setupBox = el('div', { class: 'cfg-oidc-setup', hidden: true });
  const providerField = providers ? settingField(model, PV, {
    options: [...providers.map((p) => ({ value: p.id, label: p.name })), { value: '', label: 'Another provider' }],
    hint: 'Choosing one shows what to set up there and fills in what Simmer knows about it.',
  }) : null;
  const issuerField = settingField(model, I, { hint: issuerHint });
  const resourceField = settingField(model, R, {
    placeholder: auto || null,
    hint: auto ? `The address assistants connect to, and the one the provider's tokens are issued for. Empty: ${auto}, the server's public address with /mcp.`
      : 'The address assistants connect to, and the one the provider\'s tokens are issued for. Empty: the server\'s public address with /mcp. This server has no public address set, so enter it here.',
  });
  const audField = settingField(model, AUD, { hint: audHint });
  const advField = settingField(model, ADV, { hint: advHint });
  const ruleFields = Object.fromEntries([
    [P + 'scope_read', 'A token with this scope may read.'],
    [P + 'scope_write', 'A token with this scope may read and change.'],
    [GC, 'The claim in the token that lists the groups of the account, for example groups.'],
    [P + 'group_read', 'Members of this group may read. The name is compared exactly, capitals included.'],
    [P + 'group_write', 'Members of this group may read and change.'],
  ].map(([k, hint]) => [k, settingField(model, k, { hint })]));

  const mainFields = el('div', { class: 'cfg-fields' }, issuerField, resourceField);
  const moreFields = el('div', { class: 'cfg-fields' }, advField, audField,
    extraKeys.slice(1).map((k) => settingField(model, k, {
      [P + 'tls_ca']: { hint: 'A certificate file on the server, for a provider whose certificate comes from your own CA. Empty: the system\'s trusted certificates.' },
      [JWT]: { hint: 'For providers that mark their access tokens as at+jwt (RFC 9068), such as Authelia.' },
    }[k])),
    rest(model, OIDC_GROUP, placed).map((k) => settingField(model, k)));
  const audMain = () => !!current() && current().audience === 'client_id';

  const paintProvider = () => {
    const p = current();
    setKids(setupBox, p && p.setup.length ? [el('p', { class: 'cfg-oidc-setup-head' }, `Set up at ${p.name}:`), el('ul', {}, p.setup.map((s) => el('li', {}, s)))] : null);
    setupBox.hidden = !(p && p.setup.length);
    setKids(issuerHint, (p && p.issuer_hint) || 'Exactly the issuer the provider names for itself, a trailing slash included.');
    if (issuerField && issuerField.input) issuerField.input.placeholder = p && p.issuer_example ? `Example: ${p.issuer_example}` : SPECS[I].placeholder;
    // a provider that puts its Client ID into the audience: the field belongs to the main part
    setKids(audHint, audMain()
      ? `For ${p.name} this is the Client ID of the application made for assistants, because ${p.name} puts that into its tokens instead of the address of /mcp.`
      : 'What the provider puts into a token\'s audience (aud). Empty: the address of /mcp.');
    if (audField) {
      if (audMain() && audField.parentNode !== mainFields) mainFields.append(audField);
      else if (!audMain() && audField.parentNode !== moreFields) moreFields.insertBefore(audField, advField ? advField.nextSibling : moreFields.firstChild);
    }
    paintAdvertised();
  };
  /** What an empty "Scopes assistants ask for" means now: the scope names above, then the provider's. */
  const paintAdvertised = () => {
    const p = current();
    const names = scopeKeys.map(text).filter(Boolean);
    const empty = names.length && p && p.scopes.length ? `the scope names above (${andList(names)}), then the scopes of ${p.name} (${andList(p.scopes)})`
      : names.length ? `the scope names above (${andList(names)})`
      : p && p.scopes.length ? `the scopes of ${p.name} (${andList(p.scopes)})`
      : 'none are named, so assistants are told no scopes';
    setKids(advHint, 'What assistants are told to ask for. ',
      p ? null : 'Some providers put the groups and the name into a token only when the scopes groups and profile are asked for, and hand out a refresh token only for offline_access. ',
      `Empty: ${empty}.`, p && p.id === 'keycloak' ? ' Keycloak refuses a sign-in that asks for a scope it does not know.' : null);
    // the example names only scopes the chosen provider knows
    if (advField && advField.input) {
      advField.input.placeholder = p ? `Example: ${[...(names.length ? names : ['simmer:read', 'simmer:write']), ...p.scopes].join(' ')}` : SPECS[ADV].placeholder;
    }
  };

  // ---- who decides what an assistant may do
  const rules = el('div', { class: 'cfg-oidc-rules' });
  const paintRules = () => setKids(rules, el('p', { class: 'label' }, 'In short'),
    el('ul', {}, oidcRules(Object.fromEntries(ruleKeys.map((k) => [k.slice(P.length), text(k)]))).map((t) => el('li', {}, t))));
  let rule = ruleOf(scopeKeys.some((k) => text(k)), !!text(GC));
  const groupsCount = () => rule !== 'scopes';
  const kept = {};   // what the fields of a rule left out held, to be restored when it is chosen again
  const paintRule = () => {
    for (const k of scopeKeys) if (ruleFields[k]) ruleFields[k].hidden = rule === 'groups';
    for (const k of groupKeys) if (ruleFields[k]) ruleFields[k].hidden = rule === 'scopes';
  };
  const setRule = (v) => {
    rule = v;
    // of the group rule only the claim is emptied: it is the switch, and the two names keep their values
    const out = v === 'groups' ? scopeKeys : v === 'scopes' ? [GC] : [];
    for (const k of out) if (editable(k) && text(k)) { kept[k] = model.get(k); model.set(k, ''); }
    for (const k of ruleKeys) if (!out.includes(k) && k in kept) { if (!text(k)) model.set(k, kept[k]); delete kept[k]; }
    if (groupsCount() && !text(GC)) model.set(GC, (current() && current().groups_claim) || 'groups');
    paintRule();
  };
  const ruleChoice = choice({ legend: 'Who decides what an assistant may do?', name: 'mcp-oidc-rule', value: rule, options: RULE_CHOICES, class: 'cfg-oidc-rule', onChange: setRule });
  paintRule();
  paintRules();

  // ---- a provider chosen by the person (not when the page loads): fill in what it is known for
  const chosen = () => {
    const p = current();
    paintProvider();
    if (!p) { setKids(said); return; }
    const done = [];
    if (editable(JWT)) {
      model.set(JWT, p.at_jwt);
      done.push(`${AT_JWT} is ${p.at_jwt ? 'on' : 'off'}, because ${p.name} ${p.at_jwt ? 'marks' : 'does not mark'} its tokens that way`);
    }
    if (p.username_claim && editable(UN) && !text(UN)) {
      model.set(UN, p.username_claim);
      done.push(`the name for the history comes from the claim ${p.username_claim}`);
    }
    if (groupsCount() && p.groups_claim && editable(GC) && !text(GC)) {
      model.set(GC, p.groups_claim);
      done.push(`the groups come from the claim ${p.groups_claim}`);
    }
    setKids(said, done.length ? `Set for ${p.name}: ${done.join('; ')}. Nothing else was changed.` : `Nothing needed changing for ${p.name}.`);
  };

  // ---- the test: kept with the values it tried
  let last = null;   // { values, ok }
  const values = () => JSON.stringify(sent());
  const passed = () => !!last && last.ok && last.values === values();
  const stale = el('p', { class: 'cfg-note cfg-untested', hidden: true }, 'Not tested since the change.');
  const paintStale = () => { stale.hidden = !last || last.values === values(); };
  const tryable = () => text(I) !== '' || !!o.issuer || o.enabled === true;
  const test = testBlock({
    label: 'Test the sign-in provider',
    class: 'cfg-oidc-test',
    before: el('p', { class: 'hint' }, 'Tries these settings without saving them, also while sign-in is off. One test every 10 seconds.'),
    run: async () => {
      if (!need()) return null;
      const body = sent();
      const tried = JSON.stringify(body);
      let r;
      try { r = await ctx.test('oidc', body); }
      catch (e) {
        // what a save would refuse: said at the field it names, where that field is on the page
        const key = e && (e.status === 400 || e.status === 422) ? settingOf(e, keys) : null;
        if (key && model.setError(key, say(e.message))) return null;
        throw e;
      }
      // "wait a moment" says nothing about the settings
      const checks = r && Array.isArray(r.checks) ? r.checks : [];
      if (r && !(checks.length === 1 && checks[0].id === 'wait')) last = { values: tried, ok: r.ok === true };
      paintStale();
      return r;
    },
  });
  test.append(stale);
  const paintTest = () => { test.hidden = !tryable(); };
  paintTest();
  paintProvider();

  const moreOpen = [ADV, ...extraKeys].some((k) => model.field(k) && model.field(k).source !== 'default' && !(k === AUD && audMain()));
  const inner = el('div', { class: 'cfg-sub', hidden: !on() },
    providerField ? el('div', { class: 'cfg-oidc-provider' }, providerField, said, setupBox) : null,
    mainFields,
    el('div', { class: 'cfg-oidc-group' },
      ruleChoice,
      el('p', { class: 'hint' }, '"What may AI assistants do?" above stays the upper limit.'),
      el('div', { class: 'cfg-fields' }, ruleKeys.map((k) => ruleFields[k])),
      rules),
    el('div', { class: 'cfg-fields' },
      settingField(model, UN, { hint: 'The claim that names the person in the history, for example preferred_username. Choose one people cannot change themselves at the provider. Empty: the provider\'s fixed id of the account.' }),
      settingField(model, ST, { hint: 'On: the access token keeps working beside sign-in. Off: only assistants that sign in can connect, and the token is no longer shown or made.' })),
    moreFields.children.length ? disclosure({ summary: 'More sign-in settings', open: moreOpen, body: moreFields }) : null,
    o.require_https === false ? warnLine('cfg-oidc-http', 'HTTPS is not required (mcp.oidc.require_https), so sign-in tokens travel unencrypted on this network.') : null,
    o.allow_insecure_provider === true ? warnLine('cfg-oidc-insecure', 'The OIDC provider may be reached over plain HTTP (mcp.oidc.allow_insecure_provider), so what it answers can be changed on the way.') : null,
    note('A few further settings are changed in the config file and apply after a restart; they are listed under “Other settings”. ', OIDC_DOCS));
  model.onChange((k) => {
    if (k === E) inner.hidden = !on();
    if (k === I) paintTest();
    if (k === PV) chosen();
    if (ruleKeys.includes(k)) paintRules();
    if (scopeKeys.includes(k)) paintAdvertised();
    if (keys.includes(k)) paintStale();
  });

  const issuerNow = o.enabled && o.issuer ? o.issuer : null;
  const part = el('div', { class: 'cfg-oidc' },
    // the mark is part of the heading, so that a screen reader says it with the name
    el('h3', { class: 'cfg-subhead' }, 'Sign in with an OIDC provider', ' ', el('span', { class: 'cfg-experimental' }, 'Experimental')),
    el('p', { class: 'cfg-note muted cfg-experimental-note' }, OIDC_EXPERIMENTAL),
    // while it is off the empty box under the heading says so: no line that repeats it
    issuerNow ? lead(o.shared_token === false ? `Sign-in is on: assistants connect by signing in at ${issuerNow}. The access token is switched off.` : `Sign-in is on: assistants can also connect by signing in at ${issuerNow}.`) : null,
    // the heading names the subject, so the box does not repeat it (the long label stays for "Saved: …")
    settingField(model, E, { label: OIDC_SWITCH, hint: 'Assistants can then connect by signing in with an account at your OIDC provider (Authelia, Authentik, Keycloak and the like). Simmer runs no sign-in of its own: it only checks the tokens that provider issues. Off: nothing about /mcp changes.' }),
    inner,
    test,
    oidcRecent(o));
  return {
    el: part,
    change: sent,
    validate: need,
    /** A save that switches the shared token off asks first, unless the provider passed the test with these values. */
    async beforeSave() {
      const tokenNow = !o.enabled || o.shared_token !== false;
      if (!on() || model.get(ST) !== false || !tokenNow || passed()) return true;
      return confirmDialog({
        title: 'Switch the access token off without a test?',
        message: 'Assistants that connect with the access token will stop working. The sign-in provider has not been tested with these settings, so nobody may be able to connect until they are fixed here.',
        confirmLabel: 'Save anyway', cancelLabel: 'Go back', danger: true,
      });
    },
    summary: () => (on()
      ? [`Sign-in with an OIDC provider is on: ${text(I)}.`, model.get(ST) === false ? 'Only assistants that sign in can connect.' : 'The access token works as well.']
      : ['Sign-in with an OIDC provider is off.']),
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
