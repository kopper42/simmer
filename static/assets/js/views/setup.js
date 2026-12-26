// The first-run setup screen (docs/SETUP_API.md). main.js shows it, and nothing
// else of the app, while the server is in setup mode: GET /api/me answers 503 `setup_required`.
//
// 1. The setup code. It is printed in the server's log at start; the screen says where to look.
//    The code is sent in the header GET /api/setup/state names (X-Setup-Code) and is kept in
//    this module's memory only: never in localStorage, a cookie or the address.
// 2. The quick screen: everything a new server must be told, on one page. The administrator's
//    password, the database (SQLite or PostgreSQL), the recipe store (on this server or a git
//    repository) and, when the page came through an HTTPS proxy, one tick box for its address.
//    A choice the environment has made already is not asked: it is one line that says so. On a
//    server whose database and store are both set by variables only the password is left.
//    Under "Features" are three tick boxes: shopping lists (`shopping.enabled = true` in `set`)
//    and the meal plan (`meal_plan.enabled = true`), both ticked, and "Use AI features"
//    (`ai.enabled`), unticked, which is the AI step's own panel: ticked, it opens the provider,
//    the address, the key and the models here. Each is not shown when a variable gives that
//    setting. A tick box adds the sample recipes (`samples` of finish): ticked for a new
//    repository on this server, unticked when the repository has recipes already or the store is
//    a git server. "Finish setup" sends it all (POST /api/setup/finish).
// 3. "More options" opens the same settings as steps, listed as a menu on the left in which
//    every step can be opened at any time, in this order: how the server is reached,
//    who may do what, the administrator's password, the database, the recipe store, the AI
//    features, MCP, and the directory (LDAP) folded away as advanced; then a summary and Finish.
//    Both ways work on one model and on the same panels (views/config/panels.js, over the
//    settings the server describes in `groups`), so whatever was filled in on one is there on
//    the other, a setting a variable gives is shown as fixed, and a secret is never shown.
// 4. An error of Finish is shown next to the setting it names and the screen stays; a success
//    shows what the server reports and a button that loads the app.
//
// A wrong or outdated code (the server was restarted), too many wrong codes (the wait from
// Retry-After) and a setup that was finished elsewhere (410, or the setup routes gone) each get
// their own words wherever they happen.

import { el, setKids } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, describeError } from '../core/api.js';
import { button, field, input, banner, setBusy } from '../core/ui.js';
import { passwordField } from './password.js';
import { createModel, mergeChanges, settingOf, detailOf } from './config/model.js';
import { say, openAround } from './config/controls.js';
import { reachPanel, accessPanel, databasePanel, storePanel, aiPanel, mcpPanel, loginPanel, plainHttpWarning } from './config/panels.js';

const TITLE = 'Set up · Simmer';

/**
 * Show the setup screen in `main` and keep it there until setup is finished.
 * @param {HTMLElement} main
 * @param {{ open: () => void }} opts `open()` loads the app once setup is finished
 */
export async function showSetup(main, opts) {
  let code = null;            // the setup code, in memory only
  let header = 'X-Setup-Code';
  let wizard = null;          // the quick screen and the steps, kept while the code is asked for again
  document.title = TITLE;

  const page = el('div', { class: 'setup-page' });
  const frame = (...kids) => {
    setKids(page,
      el('header', { class: 'setup-head' }, el('span', { class: 'wordmark setup-wordmark' }, icon('steam', { class: 'mark' }), el('span', {}, 'Simmer'))),
      kids);
    window.scrollTo(0, 0);
  };
  setKids(main, page);

  // ---- calls with the code ---------------------------------------------------------------------
  /** A setup call. What every call can meet (the code, the limit, a finished setup) is handled
   *  here; the error then carries `handled: true` and the caller has nothing more to do. */
  async function call(path, o = {}) {
    try {
      return await api(path, { ...o, headers: { [header]: code || '' } });
    } catch (e) {
      if (e.status === 401 && (e.code === 'setup_code_invalid' || e.code === 'setup_code_required')) {
        e.handled = true;
        askCode({ message: 'The setup code no longer works: the server was restarted and made a new one. Take the new code from the server\'s log and enter it. What you filled in is kept.' });
      } else if (e.status === 429 && e.code === 'too_many_attempts') {
        e.handled = true;
        askCode({ wait: e.retryAfter || 60 });
      } else if (e.status === 410 || e.status === 404) {
        // the setup routes are gone once setup is finished
        if (e.status === 410 || await finishedElsewhere()) { e.handled = true; showFinishedElsewhere(); }
      }
      throw e;
    }
  }
  async function finishedElsewhere() {
    try { const s = await api('/api/setup/state'); return !s || s.setup_required !== true; } catch { return false; }
  }

  // ---- step 0: the setup code ------------------------------------------------------------------
  let waitTimer = null;
  function askCode({ message = null, wait = 0 } = {}) {
    clearTimeout(waitTimer);
    const box = input({ name: 'setup-code', autocomplete: 'off', autocapitalize: 'characters', spellcheck: 'false', placeholder: 'K7QM-2XWD-9RTA-HB4N', inputmode: 'text', maxlength: '64' });
    const f = field({ label: 'Setup code', control: box, hint: 'Sixteen letters and digits in four groups. Capitals, dashes and spaces do not matter.' });
    const errBox = el('div', { class: 'form-error' });
    const go = button({ label: 'Continue', variant: 'primary', type: 'submit', size: 'lg', block: true });
    const form = el('form', { class: 'stack setup-code-form', novalidate: true }, f, errBox, go);

    const holdOff = (secs) => {
      go.disabled = true;
      setKids(errBox, banner({ kind: 'error', title: 'Too many wrong codes', message: `Wait ${secs} ${secs === 1 ? 'second' : 'seconds'}, then enter the code again. The code is in the server's log, in the line printed when the server started.` }));
      waitTimer = setTimeout(() => {
        if (!go.isConnected) return;
        go.disabled = false;
        setKids(errBox, banner({ kind: 'info', message: 'You can enter the code again now.' }));
      }, secs * 1000);
    };

    box.addEventListener('input', () => f.setError(null));
    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (go.disabled) return;
      f.setError(null);
      const typed = box.value.trim();
      if (!typed) { f.setError('Enter the setup code from the server\'s log.'); box.focus(); return; }
      setKids(errBox);
      setBusy(go, true, 'Checking…');
      try {
        const state = await api('/api/setup/state', { headers: { [header]: typed } });
        if (!state || state.setup_required !== true) { showFinishedElsewhere(); return; }
        code = typed;
        if (!wizard) wizard = buildWizard(state);
        wizard.show();
      } catch (ex) {
        setBusy(go, false);
        if (ex.status === 401) {
          f.setError('That is not the setup code. Copy it from the server\'s log, from the line printed when the server started. A restart makes a new code.');
          box.select(); box.focus();
        } else if (ex.status === 429) {
          holdOff(ex.retryAfter || 60);
        } else if (ex.status === 410) {
          showFinishedElsewhere();
        } else {
          setKids(errBox, banner({ kind: 'error', message: [describeError(ex), ' Check that the server is running, then try again.'] }));
        }
        return;
      }
      setBusy(go, false);
    });

    frame(el('div', { class: 'card card-lg setup-card setup-code' },
      el('h1', { tabindex: '-1' }, 'Set up Simmer'),
      el('p', { class: 'lead' }, 'This server is new. A few questions and it is ready.'),
      message ? banner({ kind: 'warn', message }) : null,
      el('p', {}, 'First, the setup code. It proves that the server is yours: Simmer printed it when it started.'),
      el('ul', { class: 'setup-where' },
        el('li', {}, 'Look in the server\'s log for the line that begins ', el('q', {}, 'This server is not set up yet.'), ' The code is at its end.'),
        el('li', {}, 'In a container: ', el('code', {}, 'docker logs simmer'), ' (use the name of your container).'),
        el('li', {}, 'As a service: ', el('code', {}, 'journalctl -u simmer'), '.'),
        el('li', {}, 'A restart makes a new code. The code stops working when setup is finished.')),
      form));
    if (wait > 0) holdOff(wait);
    box.focus();
  }

  // ---- the steps -----------------------------------------------------------------------------
  function buildWizard(info) {
    const groups = info.groups || {};
    const model = createModel(groups, { phase: 'setup', defaults: (info.defaults && info.defaults.set) || {} });
    const ctx = { model, phase: 'setup', info, test: (name, body) => call('/api/setup/test/' + name, { method: 'POST', body }) };
    const title = (group, fallback) => (groups[group] && groups[group].title) || fallback;
    const admin = info.admin || { name: 'admin', min_password_length: 8, needed: true };

    // the administrator's password
    const min = Number(admin.min_password_length) || 8;
    const first = passwordField({ label: 'Password', name: 'admin-password', autocomplete: 'new-password', hint: `At least ${min} characters.` });
    const again = passwordField({ label: 'Password, again', name: 'admin-password-again', autocomplete: 'new-password' });
    const adminPanel = {
      el: el('div', { class: 'cfg-panel cfg-admin' },
        el('p', { class: 'cfg-lead' }, 'The administrator account is called ', el('strong', {}, admin.name), '. It is the way back to these settings, however open or closed the server is. Choose its password.'),
        el('input', { type: 'text', name: 'username', autocomplete: 'username', value: admin.name, hidden: true, readonly: true, tabindex: '-1' }),
        el('div', { class: 'cfg-fields' }, first, again),
        el('p', { class: 'cfg-note muted' }, 'The password is kept as a hash in the database, never in a file. If you lose it, set a new one on the server with ', el('code', {}, 'simmer set-admin-password'), '.')),
      change: () => ({ set: {}, unset: [], secrets: {} }),
      validate() {
        first.setError(null); again.setError(null);
        const v = first.value();
        if (!v) { first.setError('Enter a password for the administrator.'); first.input.focus(); return false; }
        if ([...v].length < min) { first.setError(`The password must be at least ${min} characters long.`); first.input.focus(); return false; }
        if (again.value() !== v) { again.setError('The two passwords are not the same. Type the password again.'); again.input.focus(); return false; }
        return true;
      },
      summary: () => [`The administrator is called ${admin.name}. You log in with the password you chose.`],
    };

    const steps = [
      { id: 'reach', title: title('reach', 'How this server is reached'), panel: reachPanel(ctx) },
      { id: 'access', title: title('access', 'Who may do what'), panel: accessPanel(ctx) },
      admin.needed === false ? null : { id: 'admin', title: 'The administrator\'s password', panel: adminPanel },
      { id: 'database', title: title('database', 'Database'), panel: databasePanel(ctx) },
      { id: 'store', title: title('store', 'Recipe store'), panel: storePanel(ctx) },
      { id: 'ai', title: title('ai', 'AI features'), panel: aiPanel(ctx) },
      { id: 'mcp', title: title('mcp', 'MCP (AI assistants)'), panel: mcpPanel(ctx) },
      { id: 'ldap', title: 'Logging in', panel: loginPanel(ctx) },
      { id: 'summary', title: 'Check and finish', panel: null },
    ].filter(Boolean);
    const allKeys = Object.keys(groups).flatMap((g) => model.keysOf(g));
    let at = 0;
    const seen = new Set();     // the steps that were opened: marked in the menu

    const nav = el('ol', { class: 'setup-steps' });
    const sections = steps.map((s, i) => {
      const errBox = el('div', { class: 'form-error' });
      const back = i > 0 ? button({ label: 'Back', icon: 'back', onClick: () => go(i - 1) }) : null;
      const next = s.panel ? button({ label: 'Continue', variant: 'primary', onClick: () => { if (s.panel.validate()) go(i + 1); } }) : null;
      s.errBox = errBox;
      s.body = el('div', { class: 'setup-step-body' });
      s.actions = el('div', { class: 'btn-row setup-actions' }, back, next);
      s.el = el('section', { class: 'card card-lg setup-card setup-step', hidden: true, 'aria-labelledby': `setup-${s.id}-title`, dataset: { step: s.id } },
        el('p', { class: 'setup-count muted small' }, `Step ${i + 1} of ${steps.length}`),
        el('h2', { id: `setup-${s.id}-title`, tabindex: '-1' }, s.title),
        s.body, errBox, s.actions);
      return s.el;
    });

    function paintNav() {
      setKids(nav, steps.map((s, i) => {
        // a menu: every step can be opened at any time. Finish checks them all (validateAll).
        const b = el('button', { type: 'button', class: 'setup-step-link', 'aria-current': i === at ? 'step' : null }, el('span', { class: 'setup-step-n', 'aria-hidden': 'true' }, String(i + 1)), el('span', { class: 'setup-step-name' }, s.title));
        b.addEventListener('click', () => go(i));
        return el('li', { class: i !== at && seen.has(i) ? 'is-done' : null }, b);
      }));
    }
    function go(i, { focus = true } = {}) {
      at = Math.max(0, Math.min(steps.length - 1, i));
      seen.add(at);
      if (steps[at].id === 'summary') paintSummary();
      steps.forEach((s, n) => { s.el.hidden = n !== at; });
      paintNav();
      window.scrollTo(0, 0);
      if (focus) steps[at].el.querySelector('h2').focus({ preventScroll: true });
    }

    // ---- the quick screen: what must be chosen, on one page ------------------------------------
    const stepOf = (id) => steps.find((x) => x.id === id);
    const reach = stepOf('reach').panel;
    const envNote = (key) => { const d = model.field(key) || {}; return d.fixed && d.variable ? `set by the environment (${d.variable})` : 'set by the environment'; };
    const D = 'database.url', U = 'storage.repo_url';
    const storeKeys = model.keysOf('store');
    const local = (url) => !url || /^file:\/\//.test(url);
    // the sample recipes: ticked for a new repository on this server; unticked when the
    // repository has recipes already, or when the store is a git server, which may have some.
    // The default follows the store choice until the box is touched.
    const hasRecipes = !!(info.existing && info.existing.repository);
    const gitStore = () => { const u = model.get(U); return !!u && !local(u); };
    let samplesTouched = false, wantSamples = !hasRecipes;
    const samplesBoxes = [], samplesNotes = [];
    const samplesNote = () => (hasRecipes ? ' This repository already has recipes.' : gitStore() ? ' The recipe store is on a git server, which may have recipes already.' : '');
    function refreshSamples() {
      if (!samplesTouched) wantSamples = !hasRecipes && !gitStore();
      for (const b of samplesBoxes) b.checked = wantSamples;
      for (const n of samplesNotes) n.textContent = samplesNote();
    }
    model.onChange(refreshSamples);
    function samplesField(id) {
      const box = el('input', { type: 'checkbox', id, name: 'samples', 'aria-describedby': `${id}-hint` });
      box.checked = wantSamples;
      box.addEventListener('change', () => { samplesTouched = true; wantSamples = box.checked; refreshSamples(); });
      samplesBoxes.push(box);
      const note = el('span', {}, samplesNote());
      samplesNotes.push(note);
      return el('div', { class: 'field cfg-check setup-samples', dataset: { part: 'samples' } },
        el('label', { class: 'check', for: id }, box, el('span', {}, 'Add the sample recipes')),
        el('div', { class: 'hint', id: `${id}-hint` },
          'Twelve recipes to explore the app with. They are tagged sample, so you can find them again later.', note));
    }
    // shopping lists: ticked, and finishing then writes `shopping.enabled = true`; unticked,
    // nothing is sent and the server leaves them off. Not offered when a variable gives the
    // setting, which setup then cannot change.
    const SHOP = 'shopping.enabled';
    const canShop = !!model.field(SHOP) && model.canEdit(SHOP);
    let wantShopping = true;
    const shoppingBoxes = [];
    function shoppingField(id) {
      if (!canShop) return null;
      const box = el('input', { type: 'checkbox', id, name: 'shopping', 'aria-describedby': `${id}-hint` });
      box.checked = wantShopping;
      box.addEventListener('change', () => { wantShopping = box.checked; for (const b of shoppingBoxes) b.checked = wantShopping; });
      shoppingBoxes.push(box);
      return el('div', { class: 'field cfg-check setup-shopping', dataset: { part: 'shopping' } },
        el('label', { class: 'check', for: id }, box, el('span', {}, 'Shopping lists')),
        el('div', { class: 'hint', id: `${id}-hint` },
          'A shopping list for the household: add the ingredients of a recipe, tick them off in the store. You can switch it on or off in Settings later.'));
    }
    // the meal plan: the same as the shopping lists, with `meal_plan.enabled`
    const PLAN = 'meal_plan.enabled';
    const canPlan = !!model.field(PLAN) && model.canEdit(PLAN);
    let wantPlan = true;
    const planBoxes = [];
    function planField(id) {
      if (!canPlan) return null;
      const box = el('input', { type: 'checkbox', id, name: 'meal-plan', 'aria-describedby': `${id}-hint` });
      box.checked = wantPlan;
      box.addEventListener('change', () => { wantPlan = box.checked; for (const b of planBoxes) b.checked = wantPlan; });
      planBoxes.push(box);
      return el('div', { class: 'field cfg-check setup-meal-plan', dataset: { part: 'meal-plan' } },
        el('label', { class: 'check', for: id }, box, el('span', {}, 'Meal plan')),
        el('div', { class: 'hint', id: `${id}-hint` },
          'A week of what the household cooks on which day. You can switch it on or off in Settings later.'));
    }
    // The database is asked unless a variable gives it. The store is asked unless a variable gives
    // its address and nothing else of it is left to choose: a git address from a variable with,
    // say, no key file yet still needs the panel, because these settings cannot be changed later.
    const askDatabase = model.canEdit(D);
    const askStore = model.canEdit(U) || (!local(model.get(U)) && storeKeys.some((k) => model.canEdit(k)));
    const parts = [
      admin.needed === false ? null : { id: 'admin', title: 'The administrator\'s password' },
      askDatabase ? { id: 'database', title: title('database', 'Database') } : null,
      askStore ? { id: 'store', title: title('store', 'Recipe store') } : null,
    ].filter(Boolean);
    for (const part of parts) {
      part.slot = el('div', { class: 'setup-step-body' });
      part.el = el('section', { class: 'setup-part', 'aria-labelledby': `setup-quick-${part.id}`, dataset: { part: part.id } },
        el('h2', { id: `setup-quick-${part.id}` }, part.title), part.slot);
    }
    // "Features": shopping lists, the meal plan and the AI switch. The AI switch is the AI
    // step's panel, which stands here while the quick screen is shown (place()).
    const AI = 'ai.enabled';
    const aiOnQuick = !!model.field(AI) && model.canEdit(AI);
    const aiSlot = aiOnQuick ? el('div', { class: 'setup-step-body setup-ai', dataset: { part: 'ai' } }) : null;
    const quickShopping = shoppingField('setup-quick-shopping'), quickPlan = planField('setup-quick-meal-plan');
    const features = quickShopping || quickPlan || aiSlot
      ? el('section', { class: 'setup-part setup-features', 'aria-labelledby': 'setup-quick-features', dataset: { part: 'features' } },
        el('h2', { id: 'setup-quick-features' }, 'Features'), quickShopping, quickPlan, aiSlot)
      : null;
    /** Whether the step's panel stands on the quick screen. */
    const onQuick = (id) => parts.some((x) => x.id === id) || (id === 'ai' && aiOnQuick);
    const fixedLines = [
      askDatabase || !model.field(D) ? null : el('li', { dataset: { fixed: 'database' } }, el('strong', {}, 'Database: '), `${envNote(D)}.`),
      askStore || !model.field(U) ? null : el('li', { dataset: { fixed: 'store' } }, el('strong', {}, 'Recipe store: '),
        local(model.get(U)) ? `on this server (${model.get(U)}), ` : `a git repository (${model.get(U)}), `, `${envNote(U)}.`),
      reach.proxy || !(model.field('server.public_origin') || {}).fixed ? null : el('li', { dataset: { fixed: 'reach' } }, el('strong', {}, 'Address: '),
        `${model.get('server.public_origin')}, ${envNote('server.public_origin')}.`),
    ].filter(Boolean);
    // an HTTPS proxy was seen: one tick box, ticked. Unticked, nothing about the address is sent.
    let proxyBox = null, proxyLine = null;
    if (reach.proxy) {
      proxyBox = el('input', { type: 'checkbox', id: 'setup-quick-proxy', name: 'quick-proxy', 'aria-describedby': 'setup-quick-proxy-hint' });
      proxyBox.addEventListener('change', () => reach.proxy.set(proxyBox.checked));
      proxyLine = el('div', { class: 'field cfg-check setup-proxy', dataset: { part: 'reach' } },
        el('label', { class: 'check', for: 'setup-quick-proxy' }, proxyBox, el('span', {}, 'This server is reached through ', el('strong', {}, reach.proxy.origin), ' (an HTTPS proxy was detected)')),
        el('div', { class: 'hint', id: 'setup-quick-proxy-hint' }, 'Simmer then answers at this address, takes logins over HTTPS only, and believes that proxy about who is asking. Without the tick it answers at whatever address reaches it.'));
    }
    const quickFinish = button({ label: 'Finish setup', variant: 'primary', size: 'lg' });
    const moreOptions = button({ label: 'More options', variant: 'quiet', class: 'setup-more', onClick: () => showFull() });
    const quickErr = el('div', { class: 'form-error' });
    const quickLead = parts.length ? 'Choose these and Simmer is ready. Everything else starts with safe defaults and can be changed in Settings later.'
      : 'Nothing is left to choose here. Everything else starts with safe defaults and can be changed in Settings later.';
    const quick = el('div', { class: 'setup-wizard setup-quick' },
      el('h1', { class: 'setup-title', tabindex: '-1' }, 'Set up Simmer'),
      el('div', { class: 'card card-lg setup-card setup-quick-card' },
        el('p', { class: 'lead' }, quickLead),
        reach.plain ? plainHttpWarning() : null,
        parts.map((x) => x.el),
        proxyLine,
        features,
        samplesField('setup-quick-samples'),
        fixedLines.length ? el('ul', { class: 'setup-fixed', 'aria-label': 'Already set' }, fixedLines) : null,
        el('p', { class: 'cfg-note muted' }, 'The database and the recipe store cannot be changed here after setup. Who may do what, what the AI is used for, MCP and logging in with a directory are under "More options", and in Settings afterwards.'),
        quickErr,
        el('div', { class: 'btn-row setup-actions' }, moreOptions, quickFinish)));

    // The panels are made once and stand where the person is: on the quick screen or in the steps.
    let mode = 'quick';
    function place() {
      for (const st of steps) if (st.panel) st.body.append(st.panel.el);
      if (mode === 'quick') for (const part of parts) part.slot.append(stepOf(part.id).panel.el);
      if (mode === 'quick' && aiSlot) aiSlot.append(stepOf('ai').panel.el);
    }
    function showQuick({ focus = true } = {}) {
      mode = 'quick';
      place();
      if (proxyBox) proxyBox.checked = reach.proxy.on();
      frame(quick);
      if (focus) quick.querySelector('h1').focus({ preventScroll: true });
    }
    function showFull(i = at, o = {}) {
      mode = 'full';
      place();
      frame(box);
      go(i, o);
    }

    // the summary and Finish
    const finish = button({ label: 'Finish setup', variant: 'primary', size: 'lg' });
    const summary = steps[steps.length - 1];
    function paintSummary() {
      setKids(summary.errBox);
      // the summary's box is made anew each time; the quick screen's stays
      samplesBoxes.splice(1); samplesNotes.splice(1); shoppingBoxes.splice(1); planBoxes.splice(1);
      setKids(summary.body,
        el('p', { class: 'cfg-lead' }, 'This is what you chose. Nothing is saved until you finish.'),
        el('dl', { class: 'setup-summary' }, steps.filter((s) => s.panel).map((s) => {
          const i = steps.indexOf(s);
          return el('div', { class: 'setup-summary-row', dataset: { step: s.id } },
            el('dt', {}, s.title),
            el('dd', {}, el('ul', {}, s.panel.summary().filter(Boolean).map((line) => el('li', {}, line))),
              button({ label: 'Change', size: 'sm', attrs: { 'aria-label': `Change: ${s.title}` }, onClick: () => go(i) })));
        })),
        samplesField('setup-summary-samples'),
        shoppingField('setup-summary-shopping'),
        planField('setup-summary-meal-plan'),
        el('p', { class: 'cfg-note muted' }, 'Finishing writes the settings', info.config_file ? [' to ', el('code', {}, info.config_file)] : null,
          ' and starts the server with them: it opens the database and the recipe store, and makes the administrator. That can take a moment.'));
    }
    summary.actions.append(finish);

    /** Show a message of the server next to the setting it is about; false when no step has it. */
    function showAt(key, message) {
      const s = steps.find((x) => x.panel && x.panel.el.querySelector(`[data-setting="${CSS.escape(key)}"]`));
      if (!s) return false;
      // on the quick screen when the setting is asked there, else on its step
      if (mode === 'quick' && !onQuick(s.id)) showFull(steps.indexOf(s), { focus: false });
      else if (mode === 'full') go(steps.indexOf(s), { focus: false });
      const node = s.panel.el.querySelector(`[data-setting="${CSS.escape(key)}"]`);
      openAround(node);
      for (let p = node; p && p !== s.panel.el; p = p.parentElement) if (p.hidden) p.hidden = false;
      // a setting the quick screen leaves out of a panel it shows (what the AI is used for)
      if (mode === 'quick' && !node.getClientRects().length) showFull(steps.indexOf(s), { focus: false });
      if (model.setError(key, message)) return true;
      const errBox = mode === 'quick' ? quickErr : s.errBox;
      setKids(errBox, banner({ kind: 'error', message, focusable: true }));
      errBox.firstChild.focus();
      return true;
    }

    /** Check every panel. One with something missing is shown, with the reason next to the field
     *  (a field can only take the focus while it is on the screen). */
    function validateAll() {
      if (mode === 'quick') {
        for (const part of parts) if (!stepOf(part.id).panel.validate()) return false;
        if (aiOnQuick && !stepOf('ai').panel.validate()) return false;
        // what is not on the quick screen is as the server suggests unless the steps changed it
        const other = steps.find((st) => st.panel && !onQuick(st.id) && !st.panel.validate());
        if (!other) return true;
        showFull(steps.indexOf(other), { focus: false });
        other.panel.validate();
        return false;
      }
      for (const st of steps) {
        if (!st.panel) continue;
        go(steps.indexOf(st), { focus: false });
        if (!st.panel.validate()) return false;
      }
      go(steps.length - 1, { focus: false });
      return true;
    }

    async function submit(btn) {
      if (!validateAll()) return;
      const errBox = mode === 'quick' ? quickErr : summary.errBox;
      model.clearErrors();
      steps.forEach((st) => setKids(st.errBox));
      setKids(quickErr);
      const body = mergeChanges(...steps.filter((st) => st.panel).map((st) => st.panel.change()));
      if (admin.needed !== false) body.admin_password = first.value();
      body.samples = wantSamples;
      if (canShop && wantShopping) body.set = { ...(body.set || {}), [SHOP]: true };
      if (canPlan && wantPlan) body.set = { ...(body.set || {}), [PLAN]: true };
      setBusy(btn, true, 'Setting up…');
      try {
        const done = await call('/api/setup/finish', { method: 'POST', body });
        first.clear(); again.clear(); model.clearSecrets();
        code = null;
        wizard = null;
        showDone(done || {}, { ai: model.field(AI) ? model.get(AI) === true : null });
      } catch (e) {
        setBusy(btn, false);
        if (e.handled) return;
        // the server's sentence, and what git or the database said where it passes that on
        const detail = detailOf(e);
        const message = say(e.message) + (detail ? ` The details: ${say(detail)}` : '');
        if (e.code === 'admin_password_required' || e.code === 'invalid_password') {
          if (mode === 'full') go(steps.findIndex((st) => st.id === 'admin'), { focus: false });
          first.setError(message); first.input.focus();
          return;
        }
        // a setting the server refuses is shown where it is filled in. A start that failed
        // (422 setup_failed) is about the database or the store as a whole: it stays here.
        const key = e.code === 'setup_failed' ? null : settingOf(e, allKeys);
        if (key && showAt(key, message)) return;
        const text = e.status === 0 ? [describeError(e), ' Check that the server is running, then press "Finish setup" again. Nothing you filled in is lost.']
          // a request of a shape the server does not know is a fault of this page, not of what was typed
          : e.code && !(e.code === 'bad_request' && e.status === 400) ? message
          : 'The server did not take the settings as this page sent them, and saved nothing. Reload the page and go through the steps again.';
        setKids(errBox, banner({ kind: 'error', title: 'Setup could not be finished', message: text, focusable: true }));
        errBox.firstChild.focus();
      }
    }
    finish.addEventListener('click', () => submit(finish));
    quickFinish.addEventListener('click', () => submit(quickFinish));

    // the steps: a menu of all of them on the left (above the step on a narrow screen), the
    // step that is open beside it
    const box = el('div', { class: 'setup-wizard setup-full' },
      el('h1', { class: 'setup-title', tabindex: '-1' }, 'Set up Simmer'),
      el('div', { class: 'setup-layout' },
        el('nav', { class: 'setup-nav', 'aria-label': 'Steps' }, nav,
          el('p', { class: 'setup-switch' }, button({ label: 'Back to quick setup', icon: 'back', variant: 'quiet', size: 'sm', onClick: () => showQuick() }))),
        el('div', { class: 'setup-main' }, sections)));
    return {
      show() { if (mode === 'quick') showQuick(); else showFull(); },
    };
  }

  // ---- the end -------------------------------------------------------------------------------
  function showDone(done, chosen = {}) {
    const mcp = done.mcp || {};
    const login = done.login || {};
    const pending = Array.isArray(done.restart_pending) ? done.restart_pending : [];
    const warnings = Array.isArray(done.warnings) ? done.warnings : [];
    const open = button({ label: 'Open Simmer', variant: 'primary', size: 'lg', onClick: () => opts.open() });
    frame(el('div', { class: 'card card-lg setup-card setup-done' },
      el('h1', { tabindex: '-1' }, 'Simmer is set up'),
      el('p', { class: 'lead' }, 'The settings are saved and the server is running with them.'),
      el('ul', { class: 'setup-report' },
        done.admin ? el('li', { dataset: { report: 'admin' } }, 'Log in as ', el('strong', {}, done.admin), ' with the password you chose. The login is in the menu at the top right.')
          : el('li', { dataset: { report: 'admin' } }, login.ldap ? 'No administrator account was made here: administrators log in with the directory.' : 'No administrator account was made here.'),
        done.access && done.access.preset ? el('li', { dataset: { report: 'access' } }, `Access: ${done.access.preset}. You can change it in Settings at any time.`) : null,
        mcp.mode && mcp.mode !== 'off' ? el('li', { dataset: { report: 'mcp' } }, `AI assistants (MCP): ${mcp.mode}.`,
          mcp.token_generated ? ' An access token was made. Once you are logged in, you find it in the menu under "Connect an AI assistant".' : ' No new access token was made.') : null,
        done.shopping && done.shopping.enabled === true ? el('li', { dataset: { report: 'shopping' } }, 'Shopping lists are on. Who may use them is in Settings, under "Who may do what".') : null,
        done.meal_plan && done.meal_plan.enabled === true ? el('li', { dataset: { report: 'meal-plan' } }, 'The meal plan is on. Who may use it is in Settings, under "Who may do what".') : null,
        chosen.ai === true ? el('li', { dataset: { report: 'ai' } }, 'The AI features are on.')
          : chosen.ai === false ? el('li', { dataset: { report: 'ai' } }, 'The AI features are off. You can switch them on in Settings, under "AI features".') : null,
        samplesLine(done.samples)),
      pending.length ? banner({ kind: 'warn', role: null, title: 'Restart the server to finish', message: ['These settings are saved and apply after the server is restarted: ', el('code', {}, pending.join(', ')), '. Until then the server keeps running as it was started.'] }) : null,
      warnings.length ? el('div', { class: 'setup-warnings' }, el('h2', {}, 'Notes from the server'), el('ul', {}, warnings.map((w) => el('li', {}, say(w))))) : null,
      el('div', { class: 'btn-row' }, open)));
    page.querySelector('h1').focus();
  }

  /** The line of the report about the sample recipes; nothing when they were not asked for. */
  function samplesLine(s) {
    if (!s || typeof s !== 'object') return null;
    const li = (...kids) => el('li', { dataset: { report: 'samples' } }, ...kids);
    if (s.error) return li(say(s.error));
    const added = Number(s.added) || 0;
    if (added) return li(`${added} sample ${added === 1 ? 'recipe was' : 'recipes were'} added. They are tagged sample.`);
    return li('The sample recipes were here already, so none were added.');
  }

  function showFinishedElsewhere() {
    clearTimeout(waitTimer);
    code = null;
    wizard = null;
    frame(el('div', { class: 'card card-lg setup-card setup-finished' },
      el('h1', { tabindex: '-1' }, 'This server is already set up'),
      el('p', {}, 'Setup was finished in another window or by someone else, so the setup code no longer works. Nothing you entered here was saved.'),
      el('p', {}, 'Open Simmer and log in as the administrator to see or change the settings.'),
      el('div', { class: 'btn-row' }, button({ label: 'Open Simmer', variant: 'primary', size: 'lg', onClick: () => opts.open() }))));
    page.querySelector('h1').focus();
  }

  // what the server says without the code: that setup is needed, and the name of the header
  try {
    const s = await api('/api/setup/state');
    if (s && typeof s.code_header === 'string' && s.code_header) header = s.code_header;
    if (!s || s.setup_required !== true) { showFinishedElsewhere(); return; }
  } catch { /* the code step reports a server that does not answer */ }
  askCode();
}
