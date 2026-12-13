'use strict';
// Several recipes from one draft (docs/DRAFTS.md; views/draft-queue.js,
// views/add.js, the queue hook in views/editor.js): the chooser for a `kind: "choose"` answer, a
// single pick, "Draft as one recipe", the queue walked in the editor (queue bar, Save and next,
// Skip, Back to list, waiting for the next draft, a failed item with Retry, a busy server asked
// again), the summary, persistence across a reload and the question before leaving.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { DR } = require('./lib/stub-server.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const VIDEO = 'https://www.youtube.com/watch?v=dQw4w9WgXcQ';
const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const VIDEO_ON = { drafts: { ...DR.me_drafts, video: true } };
const CHOICES = DR.choose_video.body.choices;
const choice = (t) => CHOICES.find((c) => c.title === t);
const drafts = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/recipes/draft');
const picks = (stub, title) => drafts(stub).filter((r) => r.body.pick && (!title || r.body.pick.title === title));
const creates = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/recipes');
const box = (page, title) => page.getByRole('checkbox', { name: new RegExp('^' + title) });
const busy = (secs) => ({ status: 429, body: DR.errors.too_many_requests.body, headers: { 'retry-after': String(secs) } });
const titleValue = (page) => page.inputValue('input[name=title]');
const stored = (page) => page.evaluate(() => sessionStorage.getItem('simmer-draft-queue'));

/** Ask for the video and wait for the chooser. */
async function chooseFromVideo(page, stub) {
  stub.chooseAnswers.url = DR.choose_video;
  await page.evaluate(() => { location.hash = '#/new/url'; });
  await page.getByLabel('Web address of a recipe page or a video link').fill(VIDEO);
  await page.getByRole('button', { name: 'Get recipe' }).click();
  await page.getByRole('heading', { level: 2, name: 'This video has 3 recipes' }).waitFor();
}
/** Wait for the editor showing a queue item. */
async function atItem(page, i, n, title) {
  await page.locator('.queue-pos', { hasText: `Recipe ${i} of ${n}: ${title}` }).waitFor();
  await page.waitForFunction((t) => document.querySelector('input[name=title]')?.value === t, title);
}
/**
 * Hold the answers of picks whose title is in `titles` until the returned release(title) is called,
 * and count how many draft requests run at the same time (`stats.max`).
 */
function gate(stub, titles = []) {
  const stats = { now: 0, max: 0 };
  const gates = new Map(titles.map((t) => { let r; const p = new Promise((res) => { r = res; }); return [t, { p, r }]; }));
  const orig = stub.draft.bind(stub);
  stub.draft = async (body) => {
    stats.now++; stats.max = Math.max(stats.max, stats.now);
    try {
      const g = body && body.pick && gates.get(body.pick.title);
      if (g) await g.p;
      return await orig(body);
    } finally { stats.now--; }
  };
  return { stats, release: (t) => gates.get(t).r() };
}
/** Poll `fn` (in Node) until it is truthy. */
async function until(fn, what, timeout = 5000) {
  const t0 = Date.now();
  while (!(await fn())) {
    if (Date.now() - t0 > timeout) throw new Error('timed out waiting for ' + what);
    await new Promise((r) => setTimeout(r, 20));
  }
}
/**
 * Hold POST /api/recipes (a save) in the browser until release() is called; `sent` resolves once
 * the save request has been made.
 */
async function holdSaves(page) {
  let release, sentNow;
  const held = new Promise((r) => { release = r; });
  const sent = new Promise((r) => { sentNow = r; });
  await page.route('**/api/recipes', async (route) => {
    if (route.request().method() === 'POST') { sentNow(); await held; }
    await route.continue();
  });
  return { release, sent };
}
const storedItems = async (page) => { const s = JSON.parse(await stored(page) || 'null'); return s ? s.queue.items.map((it) => it.status) : null; };
const UNAUTHORIZED = { status: 401, body: { error: { code: 'unauthorized', message: 'missing or invalid credentials' } } };

test('the chooser: rows with hints, an existing recipe unticked with its link, select all/none, the count announced', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    assert.deepEqual(drafts(stub)[0].body, { source: 'url', url: VIDEO, choices: true });
    const set = page.getByRole('group', { name: 'Recipes to draft' });
    assert.equal(await set.evaluate((f) => f.tagName), 'FIELDSET');
    assert.equal(await set.getByRole('checkbox').count(), 3);
    assert.ok(await box(page, 'Garlic confit').isChecked());
    assert.ok(!(await box(page, 'Confit garlic pasta').isChecked()), 'a recipe already in the collection starts unticked');
    assert.ok(await box(page, 'Garlic bread').isChecked());
    // the hint and the existing recipe describe the checkbox
    assert.match(await box(page, 'Garlic confit').evaluate((b) => b.labels[0].textContent), /0:45 to 6:10/);
    const desc = await box(page, 'Confit garlic pasta').getAttribute('aria-describedby');
    assert.equal(desc.split(' ').length, 2);
    const existing = page.locator('.choose-existing');
    assert.equal(await existing.textContent(), 'Already in your collection: Garlic Pasta');
    assert.equal(await existing.getByRole('link').getAttribute('href'), '#/r/' + PASTA);
    const go = page.getByRole('button', { name: /^Draft \d recipes?$|^Draft recipes$/ });
    assert.equal(await go.textContent(), 'Draft 2 recipes');
    assert.equal(await page.locator('.choose-count').textContent(), '2 of 3 chosen');
    await page.getByRole('button', { name: 'Select none' }).click();
    assert.ok(await go.isDisabled(), 'nothing to draft');
    assert.equal(await go.textContent(), 'Draft recipes');
    await page.waitForFunction(() => document.querySelector('[data-announcer=polite]')?.textContent === '0 of 3 recipes chosen.');
    await page.getByRole('button', { name: 'Select all' }).click();
    assert.equal(await go.textContent(), 'Draft 3 recipes');
    await page.waitForFunction(() => document.querySelector('[data-announcer=polite]')?.textContent === '3 of 3 recipes chosen.');
    // keyboard: Space toggles a row
    await box(page, 'Garlic bread').focus();
    await page.keyboard.press('Space');
    assert.equal(await go.textContent(), 'Draft 2 recipes');
    assert.equal(await page.getByRole('button', { name: 'Draft as one recipe' }).isEnabled(), true);
    assert.equal(picks(stub).length, 0, 'nothing is drafted before a button is pressed');
  }));

test('the chooser and the queue list pass the accessibility checks (light and dark, phone)', () =>
  withPage({ login: 'alice', stub: VIDEO_ON, viewport: { width: 360, height: 740 }, context: { hasTouch: true }, allowHttp: [502] }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    const problems = [];
    for (const scheme of ['light', 'dark']) {
      await page.emulateMedia({ colorScheme: scheme });
      await page.waitForTimeout(250);   // colour transitions settle
      problems.push(...(await audit(page, { targets: true, primary: '.btn' })).map((x) => `chooser ${scheme}: ${x}`));
    }
    // the list, with a failed row and one being drafted
    const g = gate(stub, ['Garlic bread']);
    stub.pickAnswers['Garlic confit'] = [{ status: 502, body: DR.errors.fetch_failed.body }];
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await page.locator('.queue-row[data-status=failed]').waitFor();
    await page.locator('.queue-row[data-status=drafting]').waitFor();
    for (const scheme of ['light', 'dark']) {
      await page.emulateMedia({ colorScheme: scheme });
      await page.waitForTimeout(250);   // colour transitions settle
      problems.push(...(await audit(page, { targets: true, primary: '.btn' })).map((x) => `list ${scheme}: ${x}`));
    }
    g.release('Garlic bread');
    await page.getByRole('button', { name: 'Open Garlic bread' }).click();
    await atItem(page, 2, 2, 'Garlic bread');
    for (const scheme of ['light', 'dark']) {
      await page.emulateMedia({ colorScheme: scheme });
      await page.waitForTimeout(250);   // colour transitions settle
      problems.push(...(await audit(page, { targets: true, primary: '.btn' })).map((x) => `editor ${scheme}: ${x}`));
    }
    assert.deepEqual(problems, []);
  }));

test('one ticked recipe is a queue of one: drafted with `pick`, no queue bar, saved as today', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Select none' }).click();
    await box(page, 'Garlic bread').check();
    await page.getByRole('button', { name: 'Draft 1 recipe' }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
    await page.waitForFunction(() => document.querySelector('input[name=title]')?.value === 'Garlic bread');
    const [req] = picks(stub);
    assert.deepEqual(req.body, { source: 'url', url: VIDEO, choices: true, pick: choice('Garlic bread') }, 'the choice is echoed back unchanged');
    assert.equal(await page.locator('.queue-bar').count(), 0);
    assert.equal(await stored(page), null, 'no queue');
    assert.match(await page.locator('.draft-notice').textContent(), /read the video/);
    await page.getByRole('button', { name: 'Save recipe' }).click();
    await page.getByRole('heading', { level: 1, name: 'Garlic bread' }).waitFor();
    assert.equal(creates(stub).length, 1);
  }));

test('"Draft as one recipe" asks again with combine and without choices', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft as one recipe' }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
    const last = drafts(stub).at(-1);
    assert.deepEqual(last.body, { source: 'url', url: VIDEO, combine: true });
    await page.waitForFunction((t) => document.querySelector('input[name=title]')?.value === t, DR.url_structured.body.draft.title);
    assert.equal(await page.locator('.queue-bar').count(), 0);
  }));

test('the queue: one request at a time, the next drafted in the background, Save and next, Skip, the summary', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    const ALL = ['Garlic confit', 'Confit garlic pasta', 'Garlic bread'];
    const g = gate(stub, ALL);
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Select all' }).click();
    await page.getByRole('button', { name: 'Draft 3 recipes' }).click();
    // every pick is held: while one is unanswered no other is asked for
    await waitForRequests(stub, 'POST', '/api/recipes/draft', 2);
    await page.waitForTimeout(300);
    assert.deepEqual(picks(stub).map((r) => r.body.pick.title), ['Garlic confit'], 'only the first while it is held');
    g.release('Garlic confit');
    await atItem(page, 1, 3, 'Garlic confit');
    await waitForRequests(stub, 'POST', '/api/recipes/draft', 3);
    await page.waitForTimeout(300);
    assert.deepEqual(picks(stub).map((r) => r.body.pick.title), ['Garlic confit', 'Confit garlic pasta'], 'the second only after the first answered');
    g.release('Confit garlic pasta');
    await waitForRequests(stub, 'POST', '/api/recipes/draft', 4);
    await page.waitForTimeout(300);
    assert.equal(picks(stub).length, 3);
    assert.equal(g.stats.max, 1, 'never two at once');
    g.release('Garlic bread');
    assert.equal(await page.evaluate(() => location.hash), '#/new/type');
    const bar = page.getByRole('region', { name: 'Recipes from one source' });
    assert.ok(await bar.getByRole('button', { name: 'Skip' }).isVisible());
    assert.ok(await bar.getByRole('button', { name: 'Back to list' }).isVisible());
    assert.equal(await page.locator('.editor-save').textContent(), 'Save and next');
    assert.match(await page.locator('.draft-notice').textContent(), /until you press “Save and next”/);
    // the next one is drafted while this one is checked
    await page.locator('.queue-next', { hasText: 'Next: Confit garlic pasta (ready).' }).waitFor();
    for (const t of ['Garlic confit', 'Confit garlic pasta']) {
      const [r] = picks(stub, t);
      assert.deepEqual(r.body, { source: 'url', url: VIDEO, choices: true, pick: choice(t) });
    }
    await page.getByRole('button', { name: 'Save and next' }).click();
    await atItem(page, 2, 3, 'Confit garlic pasta');
    assert.equal(creates(stub).length, 1);
    assert.equal(creates(stub)[0].body.title, 'Garlic confit');
    await page.locator('.queue-bar').getByRole('button', { name: 'Skip' }).click();
    await atItem(page, 3, 3, 'Garlic bread');
    assert.match(await page.locator('.queue-next').textContent(), /This is the last one/);
    await page.getByRole('button', { name: 'Save and next' }).click();
    // the summary, in the panel the queue came from: focused and announced
    const done = page.getByRole('heading', { level: 2, name: 'Saved 2, skipped 1.' });
    await done.waitFor();
    await page.waitForFunction(() => document.activeElement?.matches('.queue-summary h2'));
    await page.waitForFunction(() => document.querySelector('[data-announcer=polite]')?.textContent === 'Saved 2, skipped 1.');
    assert.equal(await page.evaluate(() => location.hash), '#/new/url');
    const links = page.locator('.queue-saved a');
    assert.deepEqual(await links.allTextContents(), ['Garlic confit', 'Garlic bread']);
    for (const href of await links.evaluateAll((ls) => ls.map((l) => l.getAttribute('href')))) assert.match(href, /^#\/r\/[\w-]+$/);
    assert.equal(await page.getByRole('link', { name: 'All recipes' }).last().getAttribute('href'), '#/');
    assert.equal(creates(stub).length, 2);
    assert.equal(picks(stub).length, 3);
    assert.equal(g.stats.max, 1, 'at most one draft request at a time');
    assert.equal(await stored(page), null, 'the queue ended');
    // "Add another recipe" brings the form back, empty
    await page.getByRole('button', { name: 'Add another recipe' }).click();
    await page.getByLabel('Web address of a recipe page or a video link').waitFor();
    assert.equal(await page.inputValue('#draft-url'), '');
  }));

test('Save and next waits for a recipe still being drafted, then opens it', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    const g = gate(stub, ['Garlic bread']);
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.locator('.queue-next', { hasText: 'being drafted' }).waitFor();
    await page.getByRole('button', { name: 'Save and next' }).click();
    await page.locator('.queue-pos', { hasText: 'Recipe 2 of 2: Garlic bread' }).waitFor();
    await page.getByRole('status').filter({ hasText: 'Drafting the next recipe…' }).waitFor();
    assert.equal(await page.locator('input[name=title]').count(), 0, 'no form until the draft is there');
    g.release('Garlic bread');
    await atItem(page, 2, 2, 'Garlic bread');
    await page.getByRole('button', { name: 'Save and next' }).click();
    await page.getByRole('heading', { level: 2, name: 'Saved 2.' }).waitFor();
  }));

test('a failed recipe shows its error with Retry and Skip; Retry drafts it again', () =>
  withPage({ login: 'alice', stub: VIDEO_ON, allowHttp: [502] }, async ({ page, stub }) => {
    stub.pickAnswers['Garlic bread'] = [{ status: 502, body: DR.errors.fetch_failed.body }];
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.locator('.queue-next', { hasText: 'Next: Garlic bread (could not be drafted).' }).waitFor();
    await page.getByRole('button', { name: 'Save and next' }).click();
    const err = page.locator('.queue-wait .banner[role=alert]');
    await err.waitFor();
    assert.match(await err.textContent(), /Garlic bread could not be drafted\. The page could not be fetched/);
    await err.getByRole('button', { name: 'Retry' }).click();
    await atItem(page, 2, 2, 'Garlic bread');
    assert.equal(picks(stub, 'Garlic bread').length, 2);
  }));

test('a busy server (429) is asked again after Retry-After, at most 5 times, then the recipe failed', () =>
  withPage({ login: 'alice', stub: VIDEO_ON, allowHttp: [429] }, async ({ page, stub }) => {
    stub.pickAnswers['Garlic confit'] = [busy(1), busy(0)];
    stub.pickAnswers['Garlic bread'] = Array.from({ length: 6 }, () => busy(0));
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    const gc = picks(stub, 'Garlic confit');
    assert.equal(gc.length, 3, 'asked three times');
    const t = gc.map((r) => r.at);
    assert.ok(t[1] - t[0] >= 900, `Retry-After: 1 was waited for (${t[1] - t[0]} ms)`);
    await page.locator('.queue-next', { hasText: '(could not be drafted)' }).waitFor();
    assert.equal(picks(stub, 'Garlic bread').length, 6, 'the first request and 5 retries');
    await page.locator('.queue-bar').getByRole('button', { name: 'Back to list' }).click();
    const row = page.locator('.queue-row[data-status=failed]');
    await row.waitFor();
    assert.match(await row.textContent(), /The AI model stayed busy/);
    assert.ok(await row.getByRole('button', { name: 'Retry Garlic bread' }).isVisible());
  }));

test('Back to list: the statuses, the not picked choices, edits kept when the item is opened again; discard', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.fill('input[name=title]', 'Garlic confit, my way');
    await page.locator('.queue-next', { hasText: '(ready)' }).waitFor();
    await page.locator('.queue-bar').getByRole('button', { name: 'Back to list' }).click();
    await page.getByRole('heading', { level: 2, name: 'This video has 3 recipes' }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/new/url');
    assert.equal(await page.getByRole('dialog').count(), 0, 'no question inside the add flow');
    assert.equal(await page.locator('#draft-url').count(), 0, 'the list takes the place of the form');
    const rows = page.getByRole('list', { name: 'Picked recipes' }).locator('.queue-row');
    assert.deepEqual(await rows.evaluateAll((rs) => rs.map((r) => r.dataset.status)), ['ready', 'ready']);
    assert.match(await page.locator('.queue-progress').textContent(), /^2 ready to check\.$/);
    // a choice that was not picked can be added
    await page.getByRole('button', { name: 'Add Confit garlic pasta to the list' }).click();
    await page.waitForFunction(() => document.querySelectorAll('.queue-items .queue-row[data-index]').length === 3);
    await page.locator('.queue-row[data-index="2"][data-status=ready]').waitFor();
    assert.equal(picks(stub, 'Confit garlic pasta').length, 1);
    // opening the first again keeps what was typed
    await page.getByRole('button', { name: 'Open Garlic confit' }).click();
    await page.locator('.queue-pos', { hasText: 'Recipe 1 of 3: Garlic confit' }).waitFor();
    assert.equal(await titleValue(page), 'Garlic confit, my way');
    // discarding asks, then the form is back and the queue is gone
    await page.locator('.queue-bar').getByRole('button', { name: 'Back to list' }).click();
    await page.getByRole('button', { name: 'Discard the remaining recipes' }).click();
    const dlg = page.getByRole('dialog', { name: 'Discard the remaining recipes?' });
    assert.match(await dlg.textContent(), /3 drafted recipes that are not saved will be lost/);
    await dlg.getByRole('button', { name: 'Discard' }).click();
    await page.getByLabel('Web address of a recipe page or a video link').waitFor();
    assert.equal(await stored(page), null);
    assert.equal(creates(stub).length, 0);
  }));

test('a reload keeps the queue and the edits; picture data is never stored', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.locator('.queue-next', { hasText: '(ready)' }).waitFor();
    await page.fill('input[name=title]', 'Confit, reloaded');
    const s = JSON.parse(await stored(page));
    assert.equal(s.user, 'alice');
    assert.deepEqual(s.queue.request, { source: 'url', url: VIDEO });
    assert.deepEqual(s.queue.items.map((it) => it.status), ['ready', 'ready']);
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.locator('.queue-pos', { hasText: 'Recipe 1 of 2: Garlic confit' }).waitFor();
    assert.equal(await titleValue(page), 'Confit, reloaded');
    await page.getByRole('button', { name: 'Save and next' }).click();
    await atItem(page, 2, 2, 'Garlic bread');
    assert.equal(creates(stub)[0].body.title, 'Confit, reloaded');
    assert.equal(picks(stub).length, 2, 'nothing was drafted twice');
  }));

test('a queue from pictures stays in memory only', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    stub.chooseAnswers.image = { status: 200, body: { ...DR.choose_text.body } };
    await page.evaluate(() => { location.hash = '#/new/picture'; });
    const b64 = await page.evaluate(() => { const c = document.createElement('canvas'); c.width = 80; c.height = 60; c.getContext('2d').fillRect(0, 0, 40, 40); return c.toDataURL('image/png').split(',')[1]; });
    await page.setInputFiles('#way-panel-image input[type=file]', { name: 'p.png', mimeType: 'image/png', buffer: Buffer.from(b64, 'base64') });
    await page.locator('.thumb canvas').waitFor();
    await page.getByRole('button', { name: 'Read the picture' }).click();
    await page.getByRole('heading', { level: 2, name: 'This picture has 2 recipes' }).waitFor();
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Pancakes');
    const [p1] = picks(stub, 'Pancakes');
    assert.deepEqual(Object.keys(p1.body).sort(), ['choices', 'images', 'pick', 'source']);
    assert.equal(p1.body.images[0].data, b64, 'the pictures are sent again with the pick');
    assert.equal(await stored(page), null, 'nothing stored');
    assert.ok(!(await page.evaluate(() => JSON.stringify(Object.entries(sessionStorage)))).includes(b64.slice(0, 40)));
  }));

test('leaving the add and editor screens with drafted recipes asks; Add a recipe leads back to the list', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.evaluate(() => { location.hash = '#/library'; });
    const dlg = page.getByRole('dialog', { name: 'Leave the drafted recipes?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /not saved yet/);
    await dlg.getByRole('button', { name: 'Stay' }).click();
    await page.waitForFunction(() => location.hash === '#/new/type');
    assert.ok(await page.locator('.queue-bar').isVisible());
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.getByRole('dialog', { name: 'Leave the drafted recipes?' }).getByRole('button', { name: 'Leave' }).click();
    await page.getByRole('heading', { level: 1, name: 'Library' }).waitFor();
    // the queue is kept: Add a recipe says so and leads back
    await page.evaluate(() => { location.hash = '#/new'; });
    const note = page.locator('.add-queue-note');
    await note.waitFor();
    assert.match(await note.textContent(), /You are adding 2 recipes from the video/);
    await note.getByRole('link', { name: 'Back to the list' }).click();
    await page.getByRole('heading', { level: 2, name: 'This video has 3 recipes' }).waitFor();
    // "Type it in" is a plain new recipe, not a queue item
    await page.evaluate(() => { location.hash = '#/new/type'; });
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
    assert.equal(await page.locator('.queue-bar').count(), 0);
    assert.equal(await titleValue(page), '');
    assert.equal(await page.locator('.editor-save').textContent(), 'Save recipe');
  }));

test('a save that comes back after the user went to the list only marks the recipe saved; Skip and Back to list wait for a save', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.locator('.queue-next', { hasText: '(ready)' }).waitFor();
    const { release, sent } = await holdSaves(page);
    await page.getByRole('button', { name: 'Save and next' }).click();
    const bar = page.locator('.queue-bar');
    await sent;
    assert.ok(await bar.getByRole('button', { name: 'Skip' }).isDisabled(), 'Skip waits for the save');
    assert.ok(await bar.getByRole('button', { name: 'Back to list' }).isDisabled(), 'Back to list waits for the save');
    // the user goes to the list another way while the save runs
    await page.evaluate(() => { location.hash = '#/new/url'; });
    await page.getByRole('heading', { level: 2, name: 'This video has 3 recipes' }).waitFor();
    release();
    await until(async () => (await storedItems(page))?.[0] === 'saved', 'the first recipe marked saved');
    await page.locator('.queue-row[data-index="0"][data-status=saved]').waitFor();
    await page.waitForTimeout(300);
    assert.equal(await page.evaluate(() => location.hash), '#/new/url', 'the list stays: no jump to the next recipe');
    assert.equal(await page.locator('.queue-bar').count(), 0);
    assert.equal(creates(stub).length, 1);
    // the next one is still there to open
    await page.getByRole('button', { name: 'Open Garlic bread' }).click();
    await atItem(page, 2, 2, 'Garlic bread');
  }));

test('Skip on a recipe still being drafted cancels its request and drafts the next one', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    const g = gate(stub, ['Confit garlic pasta']);
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Select all' }).click();
    await page.getByRole('button', { name: 'Draft 3 recipes' }).click();
    await atItem(page, 1, 3, 'Garlic confit');
    await page.locator('.queue-next', { hasText: 'Next: Confit garlic pasta (being drafted).' }).waitFor();
    await page.getByRole('button', { name: 'Save and next' }).click();
    await page.locator('.queue-pos', { hasText: 'Recipe 2 of 3: Confit garlic pasta' }).waitFor();
    await page.getByRole('status').filter({ hasText: 'Drafting the next recipe…' }).waitFor();
    assert.equal(picks(stub, 'Garlic bread').length, 0);
    await page.locator('.queue-bar').getByRole('button', { name: 'Skip' }).click();
    // the skipped one never answered, yet the next is drafted and opens
    await atItem(page, 3, 3, 'Garlic bread');
    const [held] = picks(stub, 'Confit garlic pasta');
    await until(() => held.aborted, 'the skipped request cancelled');
    g.release('Confit garlic pasta');
    await page.getByRole('button', { name: 'Save and next' }).click();
    await page.getByRole('heading', { level: 2, name: 'Saved 2, skipped 1.' }).waitFor();
    assert.equal(picks(stub, 'Confit garlic pasta').length, 1, 'not asked again');
  }));

test('saved without a recipe id: the item counts as saved; the summary names it without a link', () =>
  withPage({ login: 'alice', stub: VIDEO_ON }, async ({ page, stub }) => {
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.route('**/api/recipes', (route) => route.request().method() === 'POST'
      ? route.fulfill({ status: 201, contentType: 'application/json', body: JSON.stringify({ outcome: 'saved_indexed', indexed: true, path: 'garlic-confit.cook', commit: 'c0ffee' }) })
      : route.continue());
    await page.getByRole('button', { name: 'Save and next' }).click();
    const note = page.locator('.banner', { hasText: 'did not return a recipe id' });
    await note.waitFor();
    await until(async () => (await storedItems(page))?.[0] === 'saved', 'the item marked saved');
    await page.unroute('**/api/recipes');
    await note.getByRole('button', { name: 'Next recipe' }).click();
    await atItem(page, 2, 2, 'Garlic bread');
    await page.getByRole('button', { name: 'Save and next' }).click();
    await page.getByRole('heading', { level: 2, name: 'Saved 2.' }).waitFor();
    const items = page.locator('.queue-saved li');
    assert.deepEqual(await items.allTextContents(), ['Garlic confit', 'Garlic bread']);
    assert.equal(await items.nth(0).locator('a').count(), 0, 'no link without an id (a path is not a recipe address)');
    assert.match(await items.nth(1).locator('a').getAttribute('href'), /^#\/r\/[\w-]+$/);
  }));

test('a 401 pauses the queue instead of failing every recipe; after logging in, Continue drafting goes on', () =>
  withPage({ login: 'alice', stub: VIDEO_ON, allowHttp: [401] }, async ({ page, stub }) => {
    stub.pickAnswers['Garlic confit'] = [UNAUTHORIZED];
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Select all' }).click();
    await page.getByRole('button', { name: 'Draft 3 recipes' }).click();
    const paused = page.locator('.queue-pause .banner');
    await paused.waitFor();
    assert.match(await paused.textContent(), /Drafting is paused\..*not logged in/);
    assert.equal(await paused.getByRole('link', { name: 'Log in' }).getAttribute('href'), '#/login?next=%23%2Fnew%2Furl');
    await page.waitForTimeout(300);
    assert.equal(picks(stub).length, 1, 'the other recipes were not asked for');
    assert.deepEqual(await storedItems(page), ['waiting', 'waiting', 'waiting'], 'nothing failed');
    await paused.getByRole('link', { name: 'Log in' }).click();
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.waitForFunction(() => location.hash === '#/new/url');
    await page.locator('.queue-pause .banner').getByRole('button', { name: 'Continue drafting' }).click();
    await atItem(page, 1, 3, 'Garlic confit');
    assert.equal(picks(stub, 'Garlic confit').length, 2);
  }));

test('logging out drops the queue and cancels its request; the next user in the tab does not see it', () =>
  withPage({ login: 'alice', stub: { ...VIDEO_ON, users: { alice: 'pw', bob: 'pw2' } } }, async ({ page, stub }) => {
    const g = gate(stub, ['Garlic bread']);
    await chooseFromVideo(page, stub);
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await atItem(page, 1, 2, 'Garlic confit');
    await page.locator('.queue-next', { hasText: 'being drafted' }).waitFor();
    assert.ok(await stored(page));
    await page.getByRole('button', { name: /^Menu, logged in as / }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
    assert.equal(await stored(page), null, 'the stored copy is gone');
    const [held] = picks(stub, 'Garlic bread');
    await until(() => held.aborted, 'the running request cancelled');
    g.release('Garlic bread');
    await page.evaluate(() => { location.hash = '#/login?next=%23%2Fnew%2Furl'; });
    await page.getByLabel('User name').fill('bob');
    await page.getByLabel('Password').fill('pw2');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByLabel('Web address of a recipe page or a video link').waitFor();
    assert.equal(await page.locator('.queue-view').count(), 0, 'no list for bob');
    assert.equal(await page.evaluate(() => location.hash), '#/new/url');
    await page.evaluate(() => { location.hash = '#/new'; });
    await page.getByRole('heading', { level: 1, name: 'Add a recipe' }).waitFor();
    assert.equal(await page.locator('.add-queue-note').count(), 0);
  }));

