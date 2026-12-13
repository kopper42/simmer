// Settings → Shopping lists → "Where lists go" (docs/SHOPPING_LISTS.md section 6, mockups
// 08-admin-ha.png and 09-admin-caldav.png; docs/SHOPPING_API.md "Destinations"). For
// administrators, inside the "Shopping lists" section (views/settings/shopping.js).
//
// Two parts:
// - In the section's form, saved with the other settings (PUT /api/settings): the type, as one
//   card per type the server offers (`types` of GET /api/shopping/destination, so a new type
//   appears without a change here), and the fields of the chosen type (shopping.destination.*):
//   the address, the user, the secret (write-only: "saved" with Replace, never the value; fixed
//   when a variable gives it), the direction, the polling interval, what an item carries, the
//   option for ticked items, what happens to a new list, and a CA certificate. "Test connection"
//   tries the values as typed (POST /api/shopping/destination/test) before they are saved.
//   Saving another type, address or user drops every mapping; when there are mappings the page
//   asks first.
// - Below the form, acting at once: "Which list goes where", one row per Simmer list with the
//   list there (picked from GET /api/shopping/destination/lists, or made there), or for a type
//   without lists (the webhook) an on/off switch; the status, when it last sent and read, the
//   last error and the next try; "Sync now" and "Stop syncing". Under it what happens to a change
//   made there, for the direction in effect.
// The whole part is left out, with one sentence, while the shopping lists are switched off.

import { el, setKids, uid, vh } from '../../core/dom.js';
import { icon } from '../../core/icons.js';
import { api, describeError } from '../../core/api.js';
import { button, field, input, banner, errorBanner, confirmDialog, toast, setBusy, disclosure, loading, skeleton } from '../../core/ui.js';
import { plural } from '../../core/format.js';
import { settingField, fixedField, choice, say } from '../config/controls.js';
import { typeInfo, typeTitle, tagRow, statusTag, statusLines, testFailure, syncList, syncResultText } from '../shopping-sync.js';

const P = 'shopping.destination.';
const K = {
  type: P + 'type', url: P + 'url', user: P + 'user', secret: P + 'secret', direction: P + 'direction',
  poll: P + 'poll_interval_secs', aisle: P + 'aisle_in_title', recipes: P + 'recipes_in_description',
  keep: P + 'keep_ticked_for_a_day', newLists: P + 'new_lists', ca: P + 'tls_ca',
};
const SECRET_VARS = 'SIMMER_SHOPPING_DESTINATION_SECRET or SIMMER_SHOPPING_DESTINATION_SECRET_FILE';

/** The directions (the setting's words), each with one sentence (docs/SHOPPING_API.md). */
const DIRECTIONS = [
  { value: 'two_way', label: 'Two-way', text: (t) => `Ticks, changed text, deleted and new items in ${t} come back to Simmer.` },
  { value: 'send_and_ticks', label: 'Send, and take ticks back', text: (t) => `Only ticks and unticks in ${t} come back. Other changes there are put back as Simmer has them.` },
  { value: 'send_only', label: 'Send only', text: (t) => `${t} mirrors Simmer’s list. A change made there to an item from Simmer is overwritten when Simmer next reads it.` },
];

const POLLS = [
  { value: '15', label: 'Every 15 seconds' }, { value: '30', label: 'Every 30 seconds' }, { value: '60', label: 'Every minute' },
  { value: '120', label: 'Every 2 minutes' }, { value: '300', label: 'Every 5 minutes' }, { value: '900', label: 'Every 15 minutes' },
];

/**
 * What happens to a change made there, by direction (the table of docs/SHOPPING_API.md, "What
 * goes there and what comes back").
 */
const WHAT_HAPPENS = {
  two_way: [
    ['Ticked or unticked', 'The line is ticked or unticked in Simmer too.'],
    ['Text changed', 'Simmer takes the new text. If the line was changed in Simmer as well, Simmer’s text goes back and the other is kept in the line’s history.'],
    ['Deleted', 'The line is removed from Simmer’s list.'],
    ['New item', 'It becomes a new line in Simmer, unless it is ticked already.'],
  ],
  send_and_ticks: [
    ['Ticked or unticked', 'The line is ticked or unticked in Simmer too.'],
    ['Text changed', 'Put back as Simmer has it.'],
    ['Deleted', 'Made again.'],
    ['New item', 'Left alone. It does not come to Simmer.'],
  ],
  send_only: [
    ['Ticked or unticked', 'Put back as Simmer has it.'],
    ['Text changed', 'Put back as Simmer has it.'],
    ['Deleted', 'Made again.'],
    ['New item', 'Left alone. It does not come to Simmer.'],
  ],
};

const identityOf = (type, url, user) => (type === 'none' ? 'none' : `${type} ${String(url || '').trim().replace(/\/+$/, '')} ${String(user || '').trim()}`);

/**
 * The destination part of the "Shopping lists" section.
 * @param {import('../config/panels.js').PanelCtx} ctx
 * @param {{ on: () => boolean }} opts `on()`: the switch, as the form has it now
 * @returns {{ el: HTMLElement, after: HTMLElement|null, validate: () => boolean, beforeSave: (change: object) => Promise<boolean> }|null}
 */
export function destinationPart(ctx, opts) {
  const { model } = ctx;
  if (!model.field(K.type)) return null;   // a server without destinations
  const savedOn = model.initial('shopping.enabled') === true;
  const saved = { type: model.initial(K.type) || 'none', url: model.initial(K.url) || '', user: model.initial(K.user) || '' };
  const savedIdentity = identityOf(saved.type, saved.url, saved.user);

  const box = el('section', { class: 'dest', 'aria-labelledby': 'dest-title' },
    el('h3', { id: 'dest-title', class: 'dest-title' }, 'Where lists go'));
  if (!savedOn) {
    box.append(el('p', { class: 'muted dest-off' }, 'Switch the shopping lists on and save; then you can choose another app the lists are kept in sync with.'));
    return { el: box, after: null, validate: () => true, beforeSave: async () => true };
  }

  const st = {
    status: null,        // GET /api/shopping/destination
    caps: new Map(),     // type name -> capabilities the server told (status, a test)
    lastTest: null,      // { identity, node }
    byType: new Map(),   // type name -> { url, user } typed while that type was chosen
  };
  const offNote = el('p', { class: 'muted dest-off', hidden: true }, 'The lists are being switched off. Nothing goes anywhere while they are off.');
  const body = el('div', { class: 'dest-body' }, loading('Loading where the lists go…', skeleton('text', { lines: 3 })));
  const after = el('section', { class: 'dest-map-wrap', 'aria-labelledby': 'dest-map-title' });
  after.hidden = true;
  box.append(offNote, body);

  const typeNow = () => model.get(K.type) || 'none';
  const capsOf = (name) => st.caps.get(name) || typeInfo(name).caps || null;
  const identityNow = () => identityOf(typeNow(), model.get(K.url), usesUser(typeNow()) ? model.get(K.user) : '');
  const usesUser = (name) => name === 'caldav' || !!typeInfo(name).generic;
  const mapped = () => (st.status && Array.isArray(st.status.lists) ? st.status.lists : []);
  const titleOf = (name) => {
    const t = st.status && (st.status.types || []).find((x) => x.name === name);
    return typeTitle(name, t && t.title);
  };

  const followSwitch = () => {
    const on = opts.on();
    offNote.hidden = on;
    body.hidden = !on;
    after.hidden = !on || !afterReady;
  };
  let afterReady = false;
  model.onChange((k) => { if (k === 'shopping.enabled') followSwitch(); });

  // ---- loading ----

  async function load() {
    setKids(body, loading('Loading where the lists go…', skeleton('text', { lines: 3 })));
    try {
      st.status = await api('/api/shopping/destination');
    } catch (e) {
      setKids(body, errorBanner(e, ' ', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: load })));
      return;
    }
    if (st.status.capabilities && st.status.type !== 'none') st.caps.set(st.status.type, st.status.capabilities);
    drawForm();
    mapping.load();
  }

  // ---- the form part: the type and its fields ----

  const fieldsBox = el('div', { class: 'dest-fields' });
  const dropNote = el('div', { class: 'dest-drop-note' });

  function drawForm() {
    const types = (st.status.types && st.status.types.length ? st.status.types : [{ name: 'none', title: 'Simmer only' }]);
    // a saved type the server no longer has is still shown, so it can be seen and changed
    const all = types.some((t) => t.name === saved.type) ? types : [...types, { name: saved.type, title: saved.type }];
    let picker;
    if (!model.canEdit(K.type)) {
      picker = fixedField(model, K.type, { label: 'Keep the lists in sync with', options: all.map((t) => ({ value: t.name, label: titleOf(t.name) })) });
    } else {
      picker = el('fieldset', { class: 'dest-types' },
        el('legend', { class: 'label' }, 'Keep the lists in sync with'),
        el('div', { class: 'dest-type-grid' }, all.map((t) => typeCard(t))));
    }
    setKids(body,
      el('p', { class: 'cfg-lead dest-lead' }, 'Simmer always keeps the lists itself. Choose one other app they are also kept in sync with: the one your household shops from. Everyone can still copy a list as text or print it.'),
      st.status.problem && saved.type !== 'none' ? banner({ kind: 'warn', role: null, title: 'The saved destination does not work', message: say(st.status.problem) }) : null,
      picker, dropNote, fieldsBox);
    drawFields();
  }

  function typeCard(t) {
    const info = typeInfo(t.name, t.title);
    const nameId = uid('dt'), textId = uid('dtd');
    const radio = el('input', { type: 'radio', name: 'dest-type', value: t.name, 'aria-labelledby': nameId, 'aria-describedby': textId });
    radio.checked = t.name === typeNow();
    radio.addEventListener('change', () => { if (radio.checked) chooseType(t.name); });
    const tags = t.name === 'none' ? el('span', { class: 'dest-tags' }, el('span', { class: 'dest-tag is-plain' }, 'Nothing to set up')) : tagRow(capsOf(t.name));
    return el('label', { class: 'dest-type', dataset: { type: t.name } },
      radio,
      el('span', { class: 'dest-type-body' },
        el('span', { class: 'dest-type-name', id: nameId }, icon(info.icon, { class: 'icon-sm' }), info.title),
        el('span', { class: 'dest-type-text', id: textId }, info.blurb, tags ? [' ', vh('It can: '), tags] : null)));
  }

  function chooseType(name) {
    const was = typeNow();
    if (was === name) return;
    // what was typed for the type that is left is kept, and the type chosen gets its own back
    st.byType.set(was, { url: model.get(K.url) || '', user: model.get(K.user) || '' });
    model.set(K.type, name);
    drawFields();
    // "Simmer only" needs no address: what is typed stays, in case another type is chosen again
    if (name === 'none') return;
    const back = name === saved.type ? { url: saved.url, user: saved.user } : st.byType.get(name) || { url: '', user: '' };
    model.set(K.url, back.url);
    model.set(K.user, usesUser(name) ? back.user : '');
    drawFields();
  }

  function drawFields() {
    const name = typeNow();
    const info = typeInfo(name, (st.status.types || []).find((x) => x.name === name)?.title);
    const caps = capsOf(name);
    const title = titleOf(name);
    paintDropNote();
    if (name === 'none') {
      setKids(fieldsBox, el('p', { class: 'muted dest-none' }, 'The lists stay in Simmer only. Nothing is sent anywhere.'));
      return;
    }
    const twoWay = !caps || caps.two_way;
    const hasLists = !caps || caps.lists;
    const hint = (h) => (Array.isArray(h) ? h.map((line) => el('span', { class: 'dest-hint-line' }, line)) : h);
    const url = settingField(model, K.url, { label: info.address.label, placeholder: info.address.placeholder, hint: hint(info.address.hint), class: 'dest-url' });
    const user = usesUser(name) ? settingField(model, K.user, { label: info.user.label, hint: info.user.hint, class: 'dest-user' }) : null;
    const poll = twoWay ? settingField(model, K.poll, {
      label: 'Check for changes there',
      options: POLLS,
      hint: caps && caps.push_changes ? `${title} also tells Simmer about a change at once; this is how often Simmer checks anyway.` : `How often Simmer asks ${title} what changed there.`,
      class: 'dest-poll',
    }) : null;
    const direction = twoWay ? directionChoice(title) : el('p', { class: 'muted dest-oneway' }, `${title} only receives: nothing comes back to Simmer.`);
    const carries = hasLists ? carriesBlock(caps, title) : null;
    const newLists = !caps || caps.create_lists || !caps.lists ? settingField(model, K.newLists, {
      label: 'A new list made in Simmer',
      options: caps && !caps.lists
        ? [{ value: 'ask', label: 'Is not sent until it is switched on below' }, { value: 'create', label: `Is sent to the ${title.toLowerCase()} at once` }]
        : [{ value: 'ask', label: 'Waits until an administrator picks a list for it below' }, { value: 'create', label: `Gets a list of the same name in ${title}` }],
      hint: null,
      class: 'dest-new',
    }) : null;
    const ca = settingField(model, K.ca, { label: 'Certificate file (PEM)', hint: `Only when ${title} has a certificate from your own certificate authority. A path on the server, such as /data/ca.pem.` });
    const test = testBlock(name, title);
    setKids(fieldsBox,
      el('h4', { class: 'dest-fields-title' }, icon(info.icon), title),
      el('div', { class: 'dest-grid' }, url, user, secretField(info, title), poll),
      direction, carries, newLists,
      disclosure({ summary: 'A certificate from a private certificate authority', open: !!model.get(K.ca), body: ca }),
      test);
  }

  /** The note that saving drops the mappings, while the form names another destination. */
  function paintDropNote() {
    const n = mapped().length;
    const drops = n > 0 && identityNow() !== savedIdentity;
    setKids(dropNote, drops ? banner({ kind: 'warn', role: null, title: 'Saving stops syncing the lists',
      message: `${plural(n, 'list is', 'lists are')} kept in sync with ${titleOf(saved.type)} now. Another type, address or user drops those links when you save; the items there stay as they are. You then pick the lists again below.` }) : null);
  }
  model.onChange((k) => { if (k === K.url || k === K.user || k === K.type) { paintDropNote(); mapping.paintStale(); } });

  function directionChoice(title) {
    if (!model.canEdit(K.direction)) return fixedField(model, K.direction, { label: 'Direction', options: DIRECTIONS.map((d) => ({ value: d.value, label: d.label })) });
    const value = model.get(K.direction) || 'two_way';
    const c = choice({ legend: 'Direction', name: 'dest-direction', value, class: 'dest-direction',
      options: DIRECTIONS.map((d) => ({ value: d.value, label: d.label, text: d.text(title) })),
      onChange: (v) => { model.set(K.direction, v); mapping.paintExplainer(); } });
    model.register(K.direction, { isConnected: () => c.isConnected, setError: () => {}, focus: () => c.focusChoice() });
    return c;
  }

  function carriesBlock(caps, title) {
    const fields = [];
    fields.push(el('p', { class: 'dest-carries-fixed' }, icon('check', { class: 'icon-sm' }), 'The amount and name as the title (“8 lb pork butt roast”)'));
    if (!caps || caps.description) fields.push(settingField(model, K.recipes, { label: 'The recipes and notes in the description', hint: null }));
    if (caps && caps.categories) fields.push(el('p', { class: 'dest-carries-fixed' }, icon('check', { class: 'icon-sm' }), `The aisle as a category (${title} can group by it)`));
    else fields.push(settingField(model, K.aisle, { label: 'The aisle in front of the title (“Produce: 2 lemons”)', hint: `${title} has no categories, so this is the only way to show the aisle there.` }));
    fields.push(settingField(model, K.keep, { label: 'Remove ticked items there after a day', hint: `Only in ${title}. Simmer’s own list keeps them until the cart is cleared.` }));
    return el('fieldset', { class: 'cfg-choice dest-carries' }, el('legend', { class: 'label' }, 'Each item carries'), el('div', { class: 'dest-carries-list' }, fields.filter(Boolean)));
  }

  // ---- the secret: write-only, as the AI key is kept; fixed when a variable gives it ----

  function secretField(info, title) {
    const d = model.field(K.secret);
    if (!d) return null;
    const label = info.secret.label;
    const fixed = d.fixed === true || (st.status.secret && st.status.secret.fixed === true);
    if (fixed) {
      const f = fixedField(model, K.secret, { label, class: 'dest-secret' });
      f.querySelector('.cfg-fixed-value').textContent = 'Set by a variable';
      return f;
    }
    const isSaved = d.set === true || (st.status.secret && st.status.secret.set === true);
    const wrap = el('div', { class: 'field cfg-field dest-secret', dataset: { setting: K.secret } });
    const where = `Kept on the server in its secrets folder and never shown again. It can also be given by the variable ${SECRET_VARS} where the server is started.`;
    const typed = () => model.secret(K.secret);

    const entry = (canKeep) => {
      const target = input({ name: K.secret, type: 'password', autocomplete: 'new-password', autocapitalize: 'none', spellcheck: 'false' });
      target.value = typed();
      const toggle = button({ label: 'Show', icon: 'eye', size: 'sm', variant: 'quiet', class: 'pw-toggle', attrs: { 'aria-pressed': 'false', 'aria-label': `Show ${label}` } });
      toggle.addEventListener('click', () => {
        const on = target.type === 'password';
        target.type = on ? 'text' : 'password';
        toggle.setAttribute('aria-pressed', String(on));
        toggle.setAttribute('aria-label', `${on ? 'Hide' : 'Show'} ${label}`);
        toggle.querySelector(':scope > span').textContent = on ? 'Hide' : 'Show';
      });
      const pw = el('div', { class: 'pw-wrap' }, target, toggle);
      pw.input = target;
      const changed = () => identityNow() !== savedIdentity;
      const f = field({ label, control: pw, hint: [info.secret.hint, ' ', isSaved ? (changed() ? 'The saved one is used after saving, unless you type a new one; a test of a new address needs it typed here.' : 'Leave this empty to keep the saved one.') : 'Nothing is saved yet.', ' ', where] });
      target.addEventListener('input', () => { f.setError(null); model.setSecret(K.secret, target.value); });
      if (canKeep) {
        f.append(button({ label: 'Keep the saved one', size: 'sm', variant: 'quiet', class: 'dest-secret-keep', onClick: () => { model.setSecret(K.secret, ''); paintSaved(true); } }));
      }
      model.register(K.secret, { isConnected: () => f.isConnected, setError: (m) => f.setError(m), focus: () => target.focus() });
      return { f, target };
    };

    const paintSaved = (focus) => {
      const id = uid('sec');
      const replace = button({ label: 'Replace', icon: 'pencil', size: 'sm', class: 'dest-secret-replace', attrs: { 'aria-describedby': id } });
      replace.addEventListener('click', () => {
        const { f, target } = entry(true);
        setKids(wrap, f);
        target.focus();
      });
      setKids(wrap,
        el('div', { class: 'label', id: id + '-l' }, label),
        el('div', { class: 'dest-secret-saved', role: 'group', 'aria-labelledby': id + '-l' },
          el('span', { class: 'dest-saved', id }, icon('check', { class: 'icon-sm' }), 'Saved. It is not shown.'), replace),
        el('div', { class: 'hint' }, where));
      model.register(K.secret, { isConnected: () => wrap.isConnected, setError: () => {}, focus: () => replace.focus() });
      if (focus) replace.focus();
    };

    if (isSaved && !typed()) paintSaved(false);
    else setKids(wrap, entry(isSaved).f);
    return wrap;
  }

  // ---- Test connection ----

  function testBlock(name, title) {
    const out = el('div', { class: 'cfg-test-result dest-test-result', 'aria-live': 'polite' });
    if (st.lastTest && st.lastTest.identity === identityNow()) out.append(st.lastTest.node);
    const btn = button({ label: 'Test connection', icon: 'refresh', class: 'cfg-test dest-test' });
    btn.addEventListener('click', async () => {
      setKids(out);
      model.clearErrors();
      const url = String(model.get(K.url) || '').trim();
      if (!url) { model.setError(K.url, `Enter the ${typeInfo(name).address.label.toLowerCase()} first.`); return; }
      const req = { type: name, url, user: usesUser(name) ? String(model.get(K.user) || '').trim() : '', tls_ca: String(model.get(K.ca) || '').trim() };
      const secret = model.secret(K.secret).trim();
      if (secret) req.secret = secret;
      const ident = identityNow();
      setBusy(btn, true, 'Testing…');
      let node;
      try {
        const r = await api('/api/shopping/destination/test', { method: 'POST', body: req });
        if (!btn.isConnected) return;
        node = testResult(r, title);
        if (r.ok && r.capabilities) {
          const before = JSON.stringify(capsOf(name));
          st.caps.set(name, r.capabilities);
          st.lastTest = { identity: ident, node };
          // what the type can do decides which fields are offered: drawn again with the answer
          if (JSON.stringify(r.capabilities) !== before) { refreshCards(); drawFields(); fieldsBox.querySelector('.dest-test')?.focus(); return; }
          refreshCards();
        }
      } catch (e) {
        if (!btn.isConnected) return;
        node = banner({ kind: 'error', title: 'The test could not be run', message: e && e.status === 400 ? say(e.message) : describeError(e || {}) });
      } finally {
        if (btn.isConnected) setBusy(btn, false);
      }
      st.lastTest = { identity: ident, node };
      setKids(out, node);
    });
    return el('div', { class: 'cfg-test-block dest-test-block' },
      el('div', { class: 'btn-row' }, btn, el('span', { class: 'muted small' }, 'Tries the values as typed here. Nothing is saved.')), out);
  }

  function refreshCards() {
    for (const card of body.querySelectorAll('.dest-type')) {
      const name = card.dataset.type;
      if (name === 'none') continue;
      const text = card.querySelector('.dest-type-text');
      text.querySelectorAll('.dest-tags, .vh').forEach((n) => n.remove());
      const tags = tagRow(capsOf(name));
      if (tags) text.append(vh('It can: '), tags);
    }
  }

  function testResult(r, title) {
    if (r.ok) {
      const found = Array.isArray(r.found) ? r.found : [];
      return banner({ kind: 'ok', title: `Connected to ${r.product || title}${r.version ? ' ' + r.version : ''}`,
        message: [found.length ? el('ul', { class: 'cfg-checks' }, found.map((f) => el('li', { class: 'is-ok' }, say(f)))) : null,
          r.capabilities ? el('p', { class: 'dest-test-caps' }, 'It can: ', tagRow(r.capabilities)) : null,
          el('p', {}, 'Nothing is saved yet. Save to use these settings.')] });
    }
    const w = testFailure(r.kind);
    return banner({ kind: 'error', title: w.title, message: [el('p', {}, w.text), r.error ? el('p', { class: 'dest-test-said' }, 'It said: ', say(r.error)) : null] });
  }

  // ---- the mapping table, below the form; it acts at once ----

  const mapping = mappingPart(after, {
    status: () => st.status,
    reload: async () => { st.status = await api('/api/shopping/destination'); return st.status; },
    caps: () => (st.status && st.status.capabilities) || null,
    titleOf,
    stale: () => identityNow() !== savedIdentity,
    // the direction as the form has it (the saved one until it is changed)
    direction: () => model.get(K.direction) || (st.status && st.status.direction) || 'two_way',
    savedTitle: () => titleOf(saved.type),
    pollSecs: () => Number(model.initial(K.poll)) || 60,
    ready: (yes) => { afterReady = yes; followSwitch(); },
  });

  load();
  followSwitch();

  return {
    el: box,
    after,
    validate() {
      if (!opts.on() || typeNow() === 'none' || !model.canEdit(K.url)) return true;
      if (!String(model.get(K.url) || '').trim()) {
        model.setError(K.url, `Enter the ${typeInfo(typeNow()).address.label.toLowerCase()}, or choose “Simmer only”.`);
        return false;
      }
      return true;
    },
    /** Ask before a save that drops the mappings (another type, address or user). */
    async beforeSave() {
      const n = mapped().length;
      if (!n || identityNow() === savedIdentity) return true;
      const names = mapped().map((l) => `“${l.name || 'a list'}”`).join(', ');
      return confirmDialog({
        title: 'Stop syncing these lists?',
        message: `Saving another type, address or user stops syncing ${plural(n, 'list')} with ${titleOf(saved.type)}: ${names}. The items there stay as they are. After saving, pick the lists again under “Which list goes where”.`,
        confirmLabel: 'Save and stop syncing', cancelLabel: 'Keep editing', danger: true,
      });
    },
  };
}

/**
 * "Which list goes where": the mapping of each Simmer list, acting at once.
 * @param {HTMLElement} wrap
 * @param {object} o
 */
function mappingPart(wrap, o) {
  let lists = [];       // GET /api/shopping/lists
  let remote = null;    // GET /api/shopping/destination/lists, or null for a type without lists
  let remoteError = null;
  const msg = el('div', { class: 'dest-map-msg' });
  const staleNote = el('div', { class: 'dest-map-stale' });
  const explainer = el('div', { class: 'dest-explainer' });
  const table = el('div', { class: 'dest-map-table' });
  let focusKey = null;

  async function load() {
    const st = o.status();
    if (!st || st.type === 'none' || !st.configured) { setKids(wrap); o.ready(false); return; }
    const caps = o.caps() || {};
    try {
      const [l, r] = await Promise.all([
        api('/api/shopping/lists'),
        caps.lists ? api('/api/shopping/destination/lists').catch((e) => { remoteError = e; return null; }) : Promise.resolve(null),
      ]);
      lists = Array.isArray(l.lists) ? l.lists : [];
      remote = r;
      if (r) remoteError = null;
    } catch (e) {
      setKids(wrap, el('h3', { id: 'dest-map-title' }, 'Which list goes where'), errorBanner(e, ' ', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: load })));
      o.ready(true);
      return;
    }
    draw();
    o.ready(true);
  }

  async function reload() {
    try {
      await o.reload();
      await load();
    } catch (e) {
      setKids(msg, errorBanner(e));
    }
  }

  function draw() {
    const st = o.status();
    const caps = o.caps() || {};
    const title = o.titleOf(st.type);
    const a = document.activeElement;
    const keep = focusKey || (a && wrap.contains(a) ? a.dataset.fkey : null);
    focusKey = null;
    const byList = new Map((st.lists || []).map((m) => [m.list_id, m]));
    // the lists that are not archived, and archived ones that are still synced
    const rows = lists.filter((l) => !l.archived || byList.has(l.id));
    const head = caps.lists ? `List in ${title}` : `Sent to the ${title.toLowerCase()}`;
    paintStale();
    setKids(table, el('table', { class: 'cfg-table dest-table' },
      el('caption', { class: 'vh' }, `Which Simmer list goes to which list in ${title}`),
      el('thead', {}, el('tr', {}, el('th', { scope: 'col' }, 'Simmer list'), el('th', { scope: 'col' }, head), el('th', { scope: 'col' }, 'Sync status'), el('th', { scope: 'col' }, vh('Actions')))),
      el('tbody', {}, rows.map((l) => rowOf(l, byList.get(l.id) || null, caps, title)))));
    setKids(wrap,
      el('h3', { id: 'dest-map-title', class: 'dest-title' }, 'Which list goes where'),
      el('p', { class: 'muted dest-map-lead' }, caps.lists
        ? `Pick the list in ${title} for each Simmer list. A change here applies at once. A list there goes with one Simmer list at most.`
        : `Switch the webhook on for each list it should get. A change here applies at once.`),
      staleNote, msg,
      remoteError ? banner({ kind: 'warn', role: null, title: `The lists in ${title} could not be read`, message: [describeError(remoteError), ' ', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: load })] }) : null,
      table, explainer);
    paintExplainer();
    if (keep) wrap.querySelector(`[data-fkey="${CSS.escape(keep)}"]`)?.focus({ preventScroll: true });
  }

  function paintStale() {
    setKids(staleNote, o.stale() ? banner({ kind: 'info', role: null, message: `This table is for the destination that is saved: ${o.savedTitle()}. Save the settings above to use the new one.` }) : null);
  }

  function paintExplainer() {
    const st = o.status();
    if (!st || !st.configured) return;
    const caps = o.caps() || {};
    const title = o.titleOf(st.type);
    if (!caps.two_way) {
      setKids(explainer, el('h4', {}, 'What happens'), el('p', { class: 'muted' }, `Each change of a list sends the whole list to the ${title.toLowerCase()}, signed with the secret. Nothing comes back to Simmer.`));
      return;
    }
    const want = o.direction();
    const dir = want in WHAT_HAPPENS ? want : 'two_way';
    const label = DIRECTIONS.find((d) => d.value === dir).label;
    const secs = o.pollSecs();
    const every = secs === 60 ? 'minute' : secs % 60 === 0 ? plural(secs / 60, 'minute') : plural(secs, 'second');
    setKids(explainer,
      el('h4', {}, `What happens to a change made in ${title}`, el('span', { class: 'muted dest-explainer-dir' }, ` (${label.toLowerCase()})`)),
      el('dl', { class: 'dest-what' }, WHAT_HAPPENS[dir].flatMap(([k, v]) => [el('dt', {}, k), el('dd', {}, v)])),
      el('p', { class: 'muted small' }, `Simmer reads ${title} every ${every}${caps.push_changes ? ', and at once when it tells about a change' : ''}. Clearing the cart in Simmer deletes the items Simmer made there. Items that were there before are never deleted.`));
  }

  function rowOf(l, m, caps, title) {
    const label = l.is_default ? `${l.name} (default)` : l.name;
    const status = m ? el('div', { class: 'dest-status' }, statusTag(m.status), ...statusLines(m)) : el('span', { class: 'muted' }, 'Not synced');
    const actions = el('div', { class: 'dest-row-actions' });
    if (m) {
      actions.append(
        button({ label: 'Sync now', icon: 'refresh', size: 'sm', attrs: { 'data-fkey': `sync-${l.id}`, 'aria-label': `Sync “${l.name}” now` }, onClick: (e) => syncNow(l, e.currentTarget) }),
        button({ label: 'Stop syncing', size: 'sm', variant: 'danger-quiet', attrs: { 'data-fkey': `stop-${l.id}`, 'aria-label': `Stop syncing “${l.name}”` }, onClick: () => stop(l, m, title) }));
    }
    return el('tr', { dataset: { listId: l.id, status: m ? m.status : 'none' } },
      el('th', { scope: 'row', class: 'dest-list-name' }, label),
      el('td', { class: 'dest-pick', dataset: { label: caps.lists ? `List in ${title}` : 'Sent' } }, caps.lists ? picker(l, m, caps, title) : webhookSwitch(l, m, title)),
      el('td', { class: 'dest-status-cell', dataset: { label: 'Status' } }, status),
      el('td', { class: 'dest-actions-cell' }, actions));
  }

  function picker(l, m, caps, title) {
    const id = uid('pick');
    const names = new Map(lists.map((x) => [x.id, x.name]));
    const rl = (remote && remote.lists) || [];
    const opts = [el('option', { value: '' }, 'Not synced')];
    for (const r of rl) {
      const other = r.mapped_to && r.mapped_to !== l.id;
      const why = !r.writable ? ' (read only)' : other ? ` (used by “${names.get(r.mapped_to) || 'another list'}”)` : '';
      opts.push(el('option', { value: 'list:' + r.id, disabled: !r.writable || other }, r.name + (r.name !== r.id ? ` · ${r.id}` : '') + why));
    }
    if (m && !rl.some((r) => r.id === m.remote_list)) opts.push(el('option', { value: 'list:' + m.remote_list }, m.remote_name || m.remote_list));
    if (caps.create_lists && !m) opts.push(el('option', { value: 'create' }, `Make “${l.name}” there`));
    const sel = el('select', { class: 'select dest-select', id, 'aria-label': `List in ${title} for “${l.name}”`, dataset: { fkey: `pick-${l.id}` } }, opts);
    const current = m ? 'list:' + m.remote_list : '';
    sel.value = current;
    const apply = button({ label: m ? 'Use this list' : 'Link', size: 'sm', variant: 'primary', class: 'dest-apply', attrs: { 'data-fkey': `apply-${l.id}`, 'aria-label': `${m ? 'Use this list' : 'Link'} for “${l.name}”` } });
    apply.hidden = true;
    sel.addEventListener('change', () => {
      apply.hidden = sel.value === current || (sel.value === '' && !m);
      const span = apply.querySelector(':scope > span');
      span.textContent = sel.value === '' ? 'Stop syncing' : sel.value === 'create' ? 'Make it' : m ? 'Use this list' : 'Link';
      apply.setAttribute('aria-label', `${span.textContent} for “${l.name}”`);
    });
    apply.addEventListener('click', async () => {
      const v = sel.value;
      if (v === '') return stop(l, m, title);
      if (m) {
        const ok = await confirmDialog({ title: `Use another list for “${l.name}”?`, message: `“${l.name}” stops syncing with ${m.remote_name || m.remote_list}. The items there stay as they are.`, confirmLabel: 'Use the other list', cancelLabel: 'Cancel' });
        if (!ok) { apply.focus(); return; }
      }
      setBusy(apply, true, v === 'create' ? 'Making it…' : 'Linking…');
      setKids(msg);
      try {
        if (m) await api(`/api/shopping/lists/${encodeURIComponent(l.id)}/destination`, { method: 'DELETE' });
        const r = await api(`/api/shopping/lists/${encodeURIComponent(l.id)}/destination`, { method: 'PUT', body: v === 'create' ? { create: true, name: l.name } : { remote_list: v.slice(5) } });
        toast(`“${l.name}” is kept in sync with ${r && r.remote_name ? r.remote_name : title} now.`);
        focusKey = `pick-${l.id}`;
        await reload();
      } catch (e) {
        if (!apply.isConnected) return;
        setBusy(apply, false);
        failed(e);
      }
    });
    return el('div', { class: 'dest-pick-row' }, sel, apply);
  }

  function webhookSwitch(l, m, title) {
    const box = el('input', { type: 'checkbox', role: 'switch', class: 'dest-switch', dataset: { fkey: `on-${l.id}` }, 'aria-label': `Send “${l.name}” to the ${title.toLowerCase()}` });
    box.checked = !!m;
    box.addEventListener('change', async () => {
      box.disabled = true;
      setKids(msg);
      try {
        if (box.checked) {
          await api(`/api/shopping/lists/${encodeURIComponent(l.id)}/destination`, { method: 'PUT', body: {} });
          toast(`“${l.name}” is sent to the ${title.toLowerCase()} now.`);
        } else {
          await api(`/api/shopping/lists/${encodeURIComponent(l.id)}/destination`, { method: 'DELETE' });
          toast(`“${l.name}” is no longer sent to the ${title.toLowerCase()}.`);
        }
        focusKey = `on-${l.id}`;
        await reload();
      } catch (e) {
        if (!box.isConnected) return;
        box.disabled = false;
        box.checked = !box.checked;
        failed(e);
      }
    });
    return el('label', { class: 'check dest-switch-label' }, box, el('span', {}, box.checked ? 'On' : 'Off'));
  }

  async function stop(l, m, title) {
    const ok = await confirmDialog({
      title: `Stop syncing “${l.name}”?`,
      message: `Simmer stops sending “${l.name}” to ${m.remote_name ? `${m.remote_name} in ${title}` : title}${(o.caps() || {}).two_way ? ' and taking changes from there' : ''}. The items there stay as they are.`,
      confirmLabel: 'Stop syncing', cancelLabel: 'Keep syncing', danger: true,
    });
    if (!ok) { wrap.querySelector(`[data-fkey="stop-${CSS.escape(l.id)}"]`)?.focus(); return; }
    setKids(msg);
    try {
      await api(`/api/shopping/lists/${encodeURIComponent(l.id)}/destination`, { method: 'DELETE' });
      toast(`“${l.name}” is no longer synced. The items there stay.`);
      focusKey = `pick-${l.id}`;
      await reload();
    } catch (e) {
      failed(e);
    }
  }

  async function syncNow(l, btn) {
    setBusy(btn, true, 'Syncing…');
    setKids(msg);
    try {
      const r = await syncList(l.id);
      toast(syncResultText(r), { kind: r && r.destination && r.destination.status === 'error' ? 'info' : 'ok' });
      focusKey = `sync-${l.id}`;
      await reload();
    } catch (e) {
      if (btn.isConnected) setBusy(btn, false);
      failed(e);
    }
  }

  function failed(e) {
    const b = e && (e.status === 400 || e.status === 409)
      ? banner({ kind: 'error', focusable: true, title: e.status === 409 ? 'Already taken' : 'Not done', message: say(e.message) })
      : errorBanner(e);
    setKids(msg, b);
    if (b.tabIndex === -1) b.focus();
    // what the server has now: another administrator may have changed it
    if (e && e.status === 409) reload();
  }

  return { load, paintStale, paintExplainer };
}
