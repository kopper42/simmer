'use strict';
// Temporary variations ("Use once" in the Variation sheet, core/once.js, views/recipe-once.js):
// the draft is kept only in this browser (localStorage `simmer-once`) and opens as a read-only
// recipe at #/r/<original id>/once/<key>, rendered by POST /api/recipes/preview; nothing is
// written to the server. The view's notice, cook mode, Save as new, Discard, the original's
// Variations section, the 7-day lifetime, the owner rule and the Replace button's rule.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
const STORE = 'simmer-once';
const DAY = 24 * 60 * 60 * 1000;

/** Open the Variation sheet on Bread, ask for `text` with "Use once" and wait for the view. */
async function useOnce(page, text = 'Make it dairy-free.') {
  await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
  await page.getByRole('button', { name: 'More actions' }).click(); await page.getByRole('menuitem', { name: 'Make a variation' }).click();
  const d = page.getByRole('dialog', { name: 'Make a variation' });
  await d.waitFor();
  await d.getByLabel('What should change?').fill(text);
  await d.getByRole('button', { name: 'Use once' }).click();
  await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
  await page.locator('.once-page .recipe-method li').first().waitFor();
}

const stored = (page) => page.evaluate((k) => JSON.parse(localStorage.getItem(k) || '[]'), STORE);
/** Writes to the recipes (anything but the preview and drafts). */
const writes = (stub) => stub.log.filter((r) => r.method !== 'GET' && !/^\/api\/recipes\/(preview|draft)$/.test(r.path) && !/^\/api\/(login|logout)$/.test(r.path));

/** A stored entry as core/once.js writes it, for seeding. */
function entry(over = {}) {
  return {
    key: 'k' + Math.random().toString(36).slice(2, 12), recipeId: BREAD, recipeTitle: 'Bread', revision: null, instruction: 'Less salt.',
    draft: { title: 'Bread with less salt', description: null, servings: 2, servings_text: null, prep_minutes: null, cook_minutes: null, tags: ['baking'], categories: [],
      body: 'Mix @flour{500%g} and @salt{5%g}.\n\nKnead for ~{10%minutes}.\n', adapted_from: BREAD },
    warnings: ['Changed: halved the salt'], method: 'ai', model: 'stub-model', made: Date.now(), owner: 'alice', ...over,
  };
}
async function seed(page, list) {
  await page.evaluate(([k, v]) => localStorage.setItem(k, JSON.stringify(v)), [STORE, list]);
}

test('use once: the answer is kept in this browser and opens as a recipe; nothing is saved; a reload keeps it', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    await useOnce(page);
    const [req] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.deepEqual(req.body, { source: 'variation', recipe: BREAD, instruction: 'Make it dairy-free.' });
    const list = await stored(page);
    assert.equal(list.length, 1);
    const e = list[0];
    assert.match(e.key, /^[A-Za-z0-9_-]{8,}$/);
    assert.equal(e.recipeId, BREAD);
    assert.equal(e.recipeTitle, 'Bread');
    assert.equal(e.instruction, 'Make it dairy-free.');
    assert.equal(e.owner, 'alice');
    assert.equal(e.method, 'ai');
    assert.equal(e.model, 'stub-model');
    assert.equal(e.draft.title, 'Bread (variation)');
    assert.equal(e.draft.adapted_from, BREAD);
    assert.ok(typeof e.revision === 'string' && e.revision.length >= 7, 'the original revision');
    assert.ok(Math.abs(e.made - Date.now()) < 60000);
    assert.equal(new URL(page.url()).hash, `#/r/${BREAD}/once/${e.key}`);
    // rendered by the preview, as a recipe page
    const previews = await waitForRequests(stub, 'POST', /\/api\/recipes\/preview$/);
    assert.equal(previews[0].body.title, 'Bread (variation)');
    assert.deepEqual(previews[0].body.metadata, { adapted_from: BREAD });
    assert.match(await page.locator('.recipe-ingredients').textContent(), /flour/);
    assert.equal(await page.locator('.recipe-method ol.steps > li').count(), 2);
    assert.equal(await page.locator('.recipe-method .chip-timer').count(), 1);
    assert.match(await page.locator('.recipe-meta').textContent(), /Serves 2/);
    assert.equal(await page.title(), 'Bread (variation) · Simmer');
    // nothing written
    assert.deepEqual(writes(stub).map((r) => r.method + ' ' + r.path), []);
    // a reload shows it again
    await page.reload();
    await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
    await page.locator('.once-page .recipe-method li').first().waitFor();
    assert.equal((await stored(page)).length, 1);
  }));

test('use once: the notice folds up to its title line and stays folded after a reload', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page }) => {
    await useOnce(page, 'Less salt.');
    const n = page.locator('.once-notice');
    const hide = n.getByRole('button', { name: 'Hide the details' });
    assert.equal(await hide.getAttribute('aria-expanded'), 'true');
    await hide.click();
    const show = n.getByRole('button', { name: 'Show the details' });
    assert.equal(await show.getAttribute('aria-expanded'), 'false');
    assert.equal(await n.locator('.banner-title').isVisible(), true);
    assert.equal(await n.locator('.banner-msg').isVisible(), false);
    assert.equal((await stored(page))[0].folded, true);
    await page.reload();
    await page.locator('.once-page .recipe-method li').first().waitFor();
    assert.equal(await n.locator('.banner-msg').isVisible(), false);
    await n.getByRole('button', { name: 'Show the details' }).click();
    assert.equal(await n.locator('.banner-msg').isVisible(), true);
    assert.equal((await stored(page))[0].folded, false);
  }));

test('use once: the notice names the original, says it is not saved and until when, the request, the warnings and the AI line', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page }) => {
    await useOnce(page, 'Easier on heartburn, please.');
    const n = page.locator('.once-notice');
    assert.match(await n.locator('.banner-title').textContent(), /^Temporary variation of Bread$/);
    assert.equal(await n.getByRole('link', { name: 'Bread' }).getAttribute('href'), '#/r/' + BREAD);
    const text = await n.textContent();
    assert.match(text, /Not saved\. It is kept only in this browser until .+, or until you discard it\./);
    assert.match(text, /You asked: Easier on heartburn, please\./);
    assert.match(text, /Written by stub-model\./);
    assert.match(text, /AI answer, check it/);
    assert.deepEqual(await n.locator('.draft-warnings li').allTextContents(), [
      'Adapted by AI from "Bread"; check the amounts and that the change does what you asked.',
      'Changed: Left out the lemon juice: citrus is a common reflux trigger',
    ]);
    // the date is seven days from now
    const { made } = (await stored(page))[0];
    const until = await page.evaluate((t) => new Date(t).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' }), made + 7 * DAY);
    assert.ok(text.includes(until), `${until} in ${text}`);
    // the actions of the view
    const row = page.locator('.once-actions');
    assert.deepEqual((await row.locator('.btn').allTextContents()).map((s) => s.trim()), ['Cook', 'Print', 'Save as new', 'Replace original…', 'Discard']);
    // no Scale or Ask here, and no More menu (where "Make a variation" is)
    for (const name of ['Scale', 'Ask', 'More actions']) assert.equal(await page.getByRole('button', { name, exact: true }).count(), 0, name);
  }));

test('use once: the sheet waits on both buttons, Cancel keeps the text, and an error is shown', () =>
  withPage({ hash: '#/r/bread', login: 'alice', allowHttp: [429] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    await page.getByRole('button', { name: 'More actions' }).click(); await page.getByRole('menuitem', { name: 'Make a variation' }).click();
    const d = page.getByRole('dialog', { name: 'Make a variation' });
    assert.match(await d.textContent(), /“Use once” shows it to cook from without saving it; it is kept in this browser for 7 days/);
    await d.getByLabel('What should change?').fill('Less salt.');
    const release = stub.holdDrafts();
    await d.getByRole('button', { name: 'Use once' }).click();
    await d.locator('.draft-status').waitFor();
    assert.equal(await d.getByRole('button', { name: 'Use once' }).isDisabled(), true);
    assert.equal(await d.getByRole('button', { name: 'Make the variation' }).isDisabled(), true);
    await d.getByRole('button', { name: 'Cancel' }).click();
    await d.locator('.draft-cancelled').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Use once', 'focus back on the button pressed');
    release();
    assert.equal(await d.getByLabel('What should change?').inputValue(), 'Less salt.');
    assert.equal((await stored(page)).length, 0);
    stub.variationAnswer = { status: 429, body: { error: { code: 'busy', message: 'the AI is answering another request; try again in a moment' } } };
    await d.getByRole('button', { name: 'Use once' }).click();
    await d.locator('.variation-error .banner').waitFor();
    assert.match(await d.locator('.variation-error').textContent(), /another request/);
    assert.equal((await stored(page)).length, 0);
  }));

test('use once: the original picture is copied when ticked, and shown on the view', () =>
  withPage({ hash: '#/r/bread', login: 'alice', stub: { pictures: true } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    await page.getByRole('button', { name: 'More actions' }).click(); await page.getByRole('menuitem', { name: 'Make a variation' }).click();
    const d = page.getByRole('dialog', { name: 'Make a variation' });
    await d.getByLabel('What should change?').fill('Less salt.');
    await d.getByLabel('Copy the original main picture').check();
    await d.getByRole('button', { name: 'Use once' }).click();
    await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
    const [req] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.equal(req.body.copy_image, true);
    await page.locator('.once-page .recipe-hero-pic img').waitFor();
    assert.match(await page.locator('.once-page .recipe-hero-pic img').getAttribute('src'), /images\//);
  }));

test('use once: cook mode of the variation, with its own step, ticks and timers; Exit goes back to it', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page }) => {
    await useOnce(page);
    const { key } = (await stored(page))[0];
    // a tick here is not a tick on the original
    await page.locator('.once-page .recipe-ingredients input[type=checkbox]').first().check();
    await page.getByRole('link', { name: 'Cook' }).click();
    await page.locator('.cook-text').waitFor();
    assert.equal(new URL(page.url()).hash, `#/r/${BREAD}/once/${key}/cook`);
    assert.equal(await page.locator('.cook-recipe').textContent(), 'Bread (variation)');
    await page.getByRole('button', { name: 'Next' }).click();
    assert.equal(await page.locator('.cook-count').textContent(), 'Step 2 of 2');
    await page.locator('.cook-text .chip-timer').click();
    await page.locator('.timer-item').waitFor();
    assert.match(await page.locator('.timer-item .timer-sub').textContent(), /Bread \(variation\)/);
    const keys = await page.evaluate(() => ({ step: Object.keys(sessionStorage).filter((k) => k.startsWith('simmer-cook-step:')), timers: JSON.parse(sessionStorage.getItem('simmer-timers')).map((t) => t.key) }));
    assert.deepEqual(keys.step, ['simmer-cook-step:once-' + key]);
    assert.ok(keys.timers.every((k) => k.startsWith('once-' + key + ':')), JSON.stringify(keys.timers));
    await page.getByRole('link', { name: 'Exit' }).click();
    await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
    assert.equal(new URL(page.url()).hash, `#/r/${BREAD}/once/${key}`);
    assert.equal(await page.locator('.once-page .recipe-ingredients input[type=checkbox]').first().isChecked(), true);
    // the original's ticks and cook step are its own
    await page.goto('/#/r/' + BREAD);
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    assert.equal(await page.locator('.recipe-ingredients input[type=checkbox]:checked').count(), 0);
    await page.goto('/#/r/' + BREAD + '/cook');
    await page.locator('.cook-text').waitFor();
    assert.equal(await page.locator('.cook-count').textContent(), 'Step 1 of 2');
  }));

test('use once: Save as new opens the editor with the draft and saves it with adapted_from; the copy stays', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    await useOnce(page);
    await page.getByRole('button', { name: 'Save as new' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.inputValue('input[name=title]'), 'Bread (variation)');
    assert.match(await page.inputValue('textarea[name=body]'), /^Mix @flour\{500%g\}/);
    assert.match(await page.locator('.draft-notice').textContent(), /AI variation of “Bread” \(written by stub-model\)\./);
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
    await page.locator('.recipe-adapted').waitFor();
    const post = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.deepEqual(post.body.metadata, { adapted_from: BREAD });
    assert.equal((await stored(page)).length, 1, 'kept until discarded');
  }));

test('use once: Discard asks, then removes it and opens the original, whose Variations no longer list it', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page }) => {
    await useOnce(page);
    const { key } = (await stored(page))[0];
    // the original lists it, marked, with a link to it
    await page.getByRole('link', { name: 'Back to the original' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    const sec = page.locator('.recipe-variations');
    await sec.waitFor();
    assert.equal(await sec.getByRole('heading', { name: 'Variations' }).count(), 1);
    const item = sec.locator('.once-item');
    assert.equal(await item.count(), 1);
    assert.match(await item.textContent(), /Bread \(variation\) Temporary, not saved kept in this browser until /);
    await item.getByRole('link', { name: 'Bread (variation)' }).click();
    await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
    assert.equal(new URL(page.url()).hash, `#/r/${BREAD}/once/${key}`);
    // Discard: Cancel keeps it
    await page.getByRole('button', { name: 'Discard' }).click();
    const dlg = page.getByRole('dialog', { name: 'Discard this variation?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /removed from this browser\. “Bread” is not changed\./);
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    assert.equal((await stored(page)).length, 1);
    await page.getByRole('button', { name: 'Discard' }).click();
    await page.getByRole('dialog', { name: 'Discard this variation?' }).getByRole('button', { name: 'Discard' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    assert.equal(new URL(page.url()).hash, '#/r/' + BREAD);
    assert.equal((await stored(page)).length, 0);
    await page.waitForTimeout(150);
    assert.equal(await page.locator('.once-item').count(), 0);
    assert.equal(await page.locator('.recipe-variations').isHidden(), true, 'no saved variations either');
    // the old address says it is gone
    await page.goto('/#/r/' + BREAD + '/once/' + key);
    await page.getByRole('heading', { name: 'Variation not found', level: 1 }).waitFor();
  }));

test('use once: the Variations section lists it next to saved ones, and when the list request fails', () =>
  withPage({ hash: '#/', login: 'alice', allowHttp: [500] }, async ({ page }) => {
    const e = entry();
    await seed(page, [e]);
    let fail = true;
    await page.route(/\/api\/recipes\?.*adapted_from=/, (route) => (fail
      ? route.fulfill({ status: 500, contentType: 'application/json', body: JSON.stringify({ error: { code: 'internal', message: 'boom' } }) })
      : route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ recipes: [{ id: 'aa000000-0000-4000-8000-000000000001', title: 'Seeded bread' }], total: 1 }) })));
    await page.goto('/#/r/' + BREAD);
    await page.locator('.recipe-variations .once-item').waitFor();
    assert.equal(await page.locator('.recipe-variations').isVisible(), true);
    fail = false;
    await page.goto('/#/');
    await page.goto('/#/r/' + BREAD);
    await page.locator('.recipe-variations .once-item').waitFor();
    await page.locator('.recipe-variations a', { hasText: 'Seeded bread' }).waitFor();
    assert.deepEqual(await page.locator('.recipe-variations a').allTextContents(), ['Seeded bread', 'Bread with less salt']);
  }));

test('use once: an entry older than 7 days is gone, and dropped from the store', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page }) => {
    const old = entry({ made: Date.now() - 7 * DAY - 60000 });
    const young = entry({ made: Date.now() - 6 * DAY });
    await seed(page, [young, old]);
    await page.goto(`/#/r/${BREAD}/once/${old.key}`);
    await page.getByRole('heading', { name: 'Variation not found', level: 1 }).waitFor();
    assert.deepEqual((await stored(page)).map((x) => x.key), [young.key]);
    await page.goto(`/#/r/${BREAD}/once/${young.key}`);
    await page.getByRole('heading', { name: 'Bread with less salt', level: 1 }).waitFor();
    assert.match(await page.locator('.once-notice').textContent(), /You asked: Less salt\./);
  }));

test('use once: a missing entry says so plainly, with a link to the original; cook mode too', () =>
  withPage({ hash: `#/r/${BREAD}/once/nothing-here` }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Variation not found', level: 1 }).waitFor();
    assert.match(await page.locator('main').textContent(), /kept only in the browser it was made in, for 7 days or until it is discarded/);
    assert.equal(await page.getByRole('link', { name: 'Open the original recipe' }).getAttribute('href'), '#/r/' + BREAD);
    await page.goto(`/#/r/${BREAD}/once/nothing-here/cook`);
    await page.getByRole('heading', { name: 'This temporary variation is not in this browser' }).waitFor();
    await page.getByRole('link', { name: 'Open the original recipe' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
  }));

test('use once: another user does not see it, nor does a visitor see a user\'s', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page }) => {
    const bobs = entry({ owner: 'bob' });
    const visitors = entry({ owner: null, draft: { ...entry().draft, title: 'Visitor bread' } });
    const alices = entry({ owner: 'alice', draft: { ...entry().draft, title: 'Alice bread' } });
    await seed(page, [bobs, visitors, alices]);
    await page.goto(`/#/r/${BREAD}/once/${bobs.key}`);
    await page.getByRole('heading', { name: 'Variation not found', level: 1 }).waitFor();
    await page.goto(`/#/r/${BREAD}/once/${visitors.key}`);
    await page.getByRole('heading', { name: 'Variation not found', level: 1 }).waitFor();
    await page.goto('/#/r/' + BREAD);
    // waited for by name: the list of the page before can still be there while this one is drawn
    await page.locator('.recipe-variations .once-item a', { hasText: 'Alice bread' }).waitFor();
    assert.deepEqual(await page.locator('.once-item a').allTextContents(), ['Alice bread']);
    // logged out: only the visitor's
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.getByRole('button', { name: 'Menu', exact: true }).waitFor();
    await page.goto('/#/');
    // Home is waited for: the recipe page left behind shows the visitor's variation already (it
    // was drawn again at the logout), and would answer the wait below before it is replaced
    await page.locator('.recipe-card').first().waitFor();
    await page.goto('/#/r/' + BREAD);
    await page.locator('.recipe-variations .once-item a', { hasText: 'Visitor bread' }).waitFor();
    assert.deepEqual(await page.locator('.once-item a').allTextContents(), ['Visitor bread']);
    await page.goto(`/#/r/${BREAD}/once/${alices.key}`);
    await page.getByRole('heading', { name: 'Variation not found', level: 1 }).waitFor();
    await page.goto(`/#/r/${BREAD}/once/${visitors.key}`);
    await page.getByRole('heading', { name: 'Visitor bread', level: 1 }).waitFor();
    // a visitor may not add here: no Save as new, no Replace
    assert.equal(await page.getByRole('button', { name: 'Save as new' }).count(), 0);
    assert.equal(await page.getByRole('button', { name: 'Replace original…' }).count(), 0);
    // alice's entry left this browser with her session; the others' are still there
    assert.deepEqual((await stored(page)).map((e) => e.key).sort(), [bobs.key, visitors.key].sort(), 'only the entries of the user who logged out are deleted');
  }));

test('use once: logging out deletes the entries of the user who logs out, with their ticks', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page }) => {
    const a1 = entry({ owner: 'alice' });
    const a2 = entry({ owner: 'alice', recipeId: 'other-recipe' });
    const bobs = entry({ owner: 'bob' });
    const visitors = entry({ owner: null });
    await seed(page, [a1, a2, bobs, visitors]);
    await page.evaluate((k) => sessionStorage.setItem('simmer-ticks:once-' + k, '[1]'), a1.key);
    await page.evaluate(() => sessionStorage.setItem('simmer-plan-suggest', JSON.stringify({ days: [], shelf: [], asked: 'x', offered: [], until: Date.now() + 600000 })));
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.getByRole('button', { name: 'Menu', exact: true }).waitFor();
    assert.deepEqual((await stored(page)).map((e) => e.key).sort(), [bobs.key, visitors.key].sort());
    assert.equal(await page.evaluate((k) => sessionStorage.getItem('simmer-ticks:once-' + k), a1.key), null, 'the ticks of a deleted entry go too');
    assert.equal(await page.evaluate(() => sessionStorage.getItem('simmer-plan-suggest')), null, 'the meal plan suggestions made for that user go too');
    // a reload as a visitor brings nothing back
    await page.reload();
    await page.getByRole('button', { name: 'Menu', exact: true }).waitFor();
    assert.equal((await stored(page)).length, 2);
  }));

test('use once: when the server ends the session (401), that user\'s entries are deleted', () =>
  withPage({ hash: '#/r/bread', login: 'alice', allowHttp: [401] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    const mine = entry({ owner: 'alice' });
    const bobs = entry({ owner: 'bob' });
    await seed(page, [mine, bobs]);
    stub.sessions.clear(); // the server no longer knows the session
    const status = await page.evaluate(async () => {
      const { api, describeError } = await import('/assets/js/core/api.js');
      try { await api('/api/recipes/bread/ask', { method: 'POST', body: { question: 'Spelt?', history: [] } }); return 'ok'; } catch (e) { describeError(e); return e.status; }
    });
    assert.equal(status, 401);
    await page.getByRole('button', { name: 'Menu', exact: true }).waitFor();
    assert.deepEqual((await stored(page)).map((e) => e.key), [bobs.key]);
  }));

test('use once: a failed request without an answer keeps the entries', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    const mine = entry({ owner: 'alice' });
    await seed(page, [mine]);
    // the session is forgotten here without the server saying so (no logout, no 401)
    await page.evaluate(async () => { (await import('/assets/js/core/state.js')).clearSession(); });
    await page.getByRole('button', { name: 'Menu', exact: true }).waitFor();
    assert.deepEqual((await stored(page)).map((e) => e.key), [mine.key]);
  }));

test('use once: "Replace original…" only for the Modify group', async () => {
  const e = entry();
  for (const [stub, has] of [[{}, 1], [{ access: { levels: { modify: 'admin' } } }, 0]]) {
    await withPage({ hash: '#/', login: 'alice', stub }, async ({ page }) => {
      await seed(page, [e]);
      await page.goto(`/#/r/${BREAD}/once/${e.key}`);
      await page.getByRole('heading', { name: 'Bread with less salt', level: 1 }).waitFor();
      await page.getByRole('button', { name: 'Discard' }).waitFor();
      assert.equal(await page.getByRole('button', { name: 'Replace original…' }).count(), has, JSON.stringify(stub));
      assert.equal(await page.getByRole('button', { name: 'Save as new' }).count(), 1);
    });
  }
});

test('use once: a failed preview shows the error with Try again', () =>
  withPage({ hash: '#/', login: 'alice', allowHttp: [429] }, async ({ page }) => {
    const e = entry();
    await seed(page, [e]);
    let busy = true;
    await page.route('**/api/recipes/preview', (route) => (busy
      ? route.fulfill({ status: 429, contentType: 'application/json', body: JSON.stringify({ error: { code: 'busy', message: 'too many previews; try again in a moment' } }) })
      : route.continue()));
    await page.goto(`/#/r/${BREAD}/once/${e.key}`);
    await page.locator('main .banner-error').waitFor();
    busy = false;
    await page.getByRole('button', { name: 'Try again' }).click();
    await page.getByRole('heading', { name: 'Bread with less salt', level: 1 }).waitFor();
    await page.locator('.once-page .recipe-method li').first().waitFor();
  }));

test('use once: a full localStorage still opens the view for this page', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page }) => {
    await page.evaluate(() => { Storage.prototype.setItem = function () { throw new DOMException('full', 'QuotaExceededError'); }; });
    await useOnce(page);
    assert.equal((await stored(page)).length, 0);
    assert.match(await page.locator('.once-notice').textContent(), /Temporary variation of Bread/);
  }));

test('use once: Replace the original from the view saves it, removes the copy and opens the original', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    // a variation made from the recipe as it is now (the stub's own draft is a plain copy: nothing to replace)
    const revision = await page.evaluate(() => fetch('/api/recipes/bread').then((r) => r.json()).then((r) => r.blob_sha));
    const e = entry({ revision, instruction: 'Less salt.' });
    await seed(page, [e]);
    await page.goto(`/#/r/${BREAD}/once/${e.key}`);
    await page.getByRole('heading', { name: 'Bread with less salt', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Replace original…' }).click();
    const d = page.getByRole('dialog', { name: /^Replace/ });
    await d.waitFor();
    await d.getByRole('button', { name: 'Replace', exact: true }).click();
    const [put] = await waitForRequests(stub, 'PUT', /\/api\/recipes\/[^/]+$/);
    assert.equal(put.body.expected_revision, revision);
    assert.equal(put.body.variation_instruction, 'Less salt.');
    assert.match(put.body.cook, /@salt\{5%g\}/);
    // back on the original, which keeps its title, shows the new steps and lists no temporary variation
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    assert.equal(new URL(page.url()).hash, `#/r/${BREAD}`);
    await page.locator('.recipe-method', { hasText: 'Knead for' }).waitFor();
    assert.deepEqual(await stored(page), []);
    assert.equal(await page.locator('.once-item').count(), 0);
  }));
