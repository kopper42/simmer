'use strict';
// Settings, Logs (views/settings/logs.js): the server's recent log lines for an administrator,
// oldest first and scrolled to the newest; the level filter and the search (an error id in a
// field finds its line); following new lines with `after`, and stopping once the section is left;
// the notices (since the start, older lines dropped, no buffer kept); a failed load; Copy and
// Download; log text shown as text. The stub's answers are tests/ui/lib/stub-logs.cjs.
const fs = require('node:fs');
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const LINES = [
  { level: 'info', target: 'simmer::server', message: 'listening on 0.0.0.0:8080' },
  { level: 'debug', target: 'simmer::index', message: 'index refreshed', fields: { recipes: '12' } },
  { level: 'warn', target: 'simmer::drafts', message: 'video link took long', fields: { url: 'https://example.org/v/1' } },
  { level: 'error', target: 'simmer::routes', message: 'saving the recipe failed', fields: { uid: 'anna', error_id: 'ab12cd' } },
  { level: 'info', target: 'simmer::routes', message: 'recipe saved', fields: { uid: 'anna' } },
];
const asAdmin = (logs = {}, more = {}) => ({ login: 'alice', hash: '#/settings/logs', stub: { admins: ['alice'], logs: { lines: LINES, ...logs } }, ...more });
const region = (page) => page.getByRole('region', { name: 'Server logs', exact: true });
const list = (page) => region(page).getByRole('list', { name: 'Log lines, oldest first' });
/** The messages of the lines shown, top to bottom. */
const shown = (page) => list(page).locator('.logs-line:not([hidden]) .logs-msg').allTextContents();
const gets = (stub) => stub.requests('GET', '/api/settings/logs');
async function ready(page) {
  await region(page).locator('.logs-controls').waitFor();
  return region(page);
}

// The follow tests run on the page's fake clock (`clock: true`), stopped once the section is
// shown: the follow timer fires only when the test moves the clock on, so no test waits for the
// real tick, and "nothing is asked" holds for every tick the test ran. Answers come in real time.
const FOLLOW_MS = 3000; // FOLLOW_MS of views/settings/logs.js
/** Stop the page's clock; pauseAt refuses a time already past, hence a little ahead. */
const stopClock = async (page) => page.clock.pauseAt(await page.evaluate(() => Date.now() + 100));
/** Run `ticks` follow ticks, then give a request they sent the time to reach the stub. */
async function runTicks(page, ticks) {
  await page.clock.runFor(ticks * FOLLOW_MS);
  await page.waitForTimeout(150);
}
/** Move the clock on one tick at a time until `cond()` holds. */
async function ticksUntil(page, cond, what, max = 20) {
  for (let i = 0; i < max; i++) {
    if (await cond()) return;
    await page.clock.runFor(FOLLOW_MS);
    await page.waitForTimeout(20);
  }
  assert.fail(`${what}: not after ${max} ticks`);
}
/** Whether a line with this text is in the list (shown or scrolled away). */
const hasLine = async (page, text) => (await list(page).locator('.logs-line', { hasText: text }).count()) > 0;

test('in the Server group after Video import tools for an administrator, and not there for an ordinary user', async () => {
  await withPage({ ...asAdmin(), hash: '#/settings' }, async ({ page }) => {
    const nav = page.getByRole('navigation', { name: 'Settings sections' });
    await nav.getByRole('link', { name: 'Logs', exact: true }).waitFor();
    const names = await nav.getByRole('link').allTextContents();
    assert.deepEqual(names.slice(names.indexOf('Video import tools'), names.indexOf('Other settings') + 1), ['Video import tools', 'Logs', 'Other settings']);
  });
  await withPage({ login: 'bob', hash: '#/settings', stub: { users: { alice: 'pw', bob: 'pw' }, admins: ['alice'], access: { levels: { admin: 'user' } } }, allowHttp: [403] }, async ({ page, stub }) => {
    await page.getByRole('navigation', { name: 'Settings sections' }).waitFor();
    assert.equal(await page.getByRole('link', { name: 'Logs', exact: true }).count(), 0);
    assert.equal(gets(stub).length, 0, 'the page does not even ask');
    // the server refuses them as it refuses the other settings
    const r = await page.evaluate(() => fetch('/api/settings/logs').then((x) => x.status));
    assert.equal(r, 403);
  });
});

test('the lines are shown oldest first, at info and above by default, scrolled to the newest', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await ready(page);
    assert.deepEqual(await shown(page), ['listening on 0.0.0.0:8080', 'video link took long', 'saving the recipe failed', 'recipe saved']);
    assert.equal(await r.getByLabel('Show').inputValue(), 'info');
    assert.equal(await r.locator('.logs-count').textContent(), '4 of 5 lines shown.');
    const err = list(page).locator('.logs-line[data-level=error]');
    assert.equal(await err.locator('.logs-level-word').textContent(), 'ERROR', 'the level is a word, not only a colour');
    assert.equal(await err.locator('.logs-target').textContent(), 'simmer::routes');
    assert.equal(await err.locator('.logs-fields').textContent(), 'uid=anna error_id=ab12cd');
    const time = err.locator('time');
    assert.match(await time.getAttribute('datetime'), /^2026-12-09T10:00:04\.000Z$/);
    assert.match(await time.getAttribute('title'), /2026-12-09T10:00:04\.000Z/);
    // the first request asks for everything the server holds, every level
    const q = gets(stub)[0].query;
    assert.equal(q.limit, '2000');
    assert.equal(q.level, undefined);
    assert.equal(q.after, undefined);
    assert.match(await r.locator('.logs-since').textContent(), /since the server last started .*kept in memory only.*at most the newest 2000 lines or 1\.0 MB/);
    assert.equal(await r.getByText(/Older lines were dropped/).count(), 0);
  }));

test('the newest line is in view: a long list opens scrolled to the bottom', () =>
  withPage(asAdmin({ lines: Array.from({ length: 300 }, (_, i) => ({ message: `line ${i + 1}` })) }), async ({ page }) => {
    await ready(page);
    const pos = await list(page).evaluate((n) => ({ gap: n.scrollHeight - n.scrollTop - n.clientHeight, scrolls: n.scrollHeight > n.clientHeight }));
    assert.ok(pos.scrolls, 'the list has its own bounded height');
    assert.ok(pos.gap <= 2, `at the bottom (${pos.gap}px from it)`);
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth), 'the page does not scroll sideways');
  }));

test('the level filter shows the chosen level and the more severe ones', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await ready(page);
    const n = gets(stub).length;
    await r.getByLabel('Show').selectOption('error');
    assert.deepEqual(await shown(page), ['saving the recipe failed']);
    await r.getByLabel('Show').selectOption('warn');
    assert.deepEqual(await shown(page), ['video link took long', 'saving the recipe failed']);
    await r.getByLabel('Show').selectOption('trace');
    assert.equal((await shown(page)).length, 5);
    assert.equal(await r.locator('.logs-count').textContent(), '5 lines.');
    assert.equal(gets(stub).length - n <= 1, true, 'the filter works on the lines in the page (at most a follow request meanwhile)');
  }));

test('the search matches message, target and fields without case; an error id finds its line', () =>
  withPage(asAdmin(), async ({ page }) => {
    const r = await ready(page);
    const box = r.getByRole('searchbox', { name: 'Search the lines' });
    await box.fill('AB12CD');
    assert.deepEqual(await shown(page), ['saving the recipe failed']);
    assert.equal(await r.locator('.logs-count').textContent(), '1 of 5 lines shown.');
    await box.fill('simmer::drafts');
    assert.deepEqual(await shown(page), ['video link took long']);
    await box.fill('uid=anna');
    assert.deepEqual(await shown(page), ['saving the recipe failed', 'recipe saved']);
    await box.fill('nothing like this');
    assert.deepEqual(await shown(page), []);
    await r.getByText('No line matches the level and the search.').waitFor();
    assert.ok(await r.getByRole('button', { name: 'Copy' }).isDisabled());
    await box.fill('');
    assert.equal((await shown(page)).length, 4);
  }));

test('follow asks for the lines after the newest one held and appends them, without a live region', () =>
  withPage(asAdmin({}, { clock: true }), async ({ page, stub }) => {
    const r = await ready(page);
    await stopClock(page);
    assert.ok(await r.getByLabel('Follow new lines').isChecked(), 'on by default');
    assert.equal(await r.getByRole('button', { name: 'Refresh' }).isVisible(), false, 'Refresh is for when follow is off');
    stub.addLogLines([{ level: 'warn', message: 'disk nearly full' }, { level: 'info', message: 'backup done' }]);
    await ticksUntil(page, () => hasLine(page, 'backup done'), 'the new lines');
    assert.deepEqual((await shown(page)).slice(-2), ['disk nearly full', 'backup done']);
    const followed = gets(stub).filter((x) => x.query.after);
    assert.equal(followed[0].query.after, '5');
    assert.ok(followed.every((x) => x.query.level === undefined));
    // no live region around the lines: following stays quiet for a screen reader
    assert.equal(await region(page).locator('[aria-live], [role=log], [role=status]').count(), 0);
    // a quiet server: the next answer is empty, nothing changes (the page asks again only once it
    // has taken the answer before, so two more requests mean the first was taken)
    const n = await list(page).locator('.logs-line').count();
    const asked = gets(stub).length;
    await ticksUntil(page, async () => gets(stub).length >= asked + 2, 'two more follow requests');
    assert.equal(await list(page).locator('.logs-line').count(), n);
    assert.equal(gets(stub).at(-1).query.after, '7');
  }));

test('someone who scrolled up is not moved by new lines; at the bottom the view follows', () =>
  withPage(asAdmin({ lines: Array.from({ length: 200 }, (_, i) => ({ message: `line ${i + 1}` })) }, { clock: true }), async ({ page, stub }) => {
    await ready(page);
    await stopClock(page);
    await list(page).evaluate((n) => { n.scrollTop = 0; });
    stub.addLogLines([{ message: 'while reading' }]);
    await ticksUntil(page, () => hasLine(page, 'while reading'), 'the line read while scrolled up');
    assert.equal(await list(page).evaluate((n) => n.scrollTop), 0, 'left where it was');
    await list(page).evaluate((n) => { n.scrollTop = n.scrollHeight; });
    stub.addLogLines([{ message: 'at the bottom' }]);
    await ticksUntil(page, () => hasLine(page, 'at the bottom'), 'the line at the bottom');
    await page.waitForTimeout(50);
    assert.ok(await list(page).evaluate((n) => n.scrollHeight - n.scrollTop - n.clientHeight <= 2), 'kept at the bottom');
  }));

test('follow stops once the section is left, and Refresh asks when follow is off', () =>
  withPage(asAdmin({}, { clock: true }), async ({ page, stub }) => {
    const r = await ready(page);
    await stopClock(page);
    await r.getByLabel('Follow new lines').uncheck();
    const refresh = r.getByRole('button', { name: 'Refresh' });
    await refresh.waitFor();
    stub.addLogLines([{ message: 'only on refresh' }]);
    await runTicks(page, 3);
    assert.equal(await list(page).locator('.logs-line', { hasText: 'only on refresh' }).count(), 0, 'nothing is asked while follow is off');
    await refresh.click();
    await list(page).locator('.logs-line', { hasText: 'only on refresh' }).waitFor();
    await r.getByLabel('Follow new lines').check();
    await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Backup', exact: true }).click();
    await page.getByRole('region', { name: 'Backup', exact: true }).waitFor();
    const n = gets(stub).length;
    await runTicks(page, 3);
    assert.equal(gets(stub).length, n, 'no request after leaving');
  }));

test('follow asks nothing while the tab is hidden, and never sends a request while one runs', () =>
  withPage(asAdmin({}, { clock: true }), async ({ page, stub }) => {
    await ready(page);
    await stopClock(page);
    // the tab is hidden: no request at the next ticks
    await page.evaluate(() => Object.defineProperty(document, 'hidden', { configurable: true, get: () => true }));
    const n = gets(stub).length;
    await runTicks(page, 3);
    assert.equal(gets(stub).length, n, 'nothing asked while hidden');
    await page.evaluate(() => { delete document.hidden; });
    // shown again, with a server that answers only when the test lets it, after several ticks
    let running = 0, most = 0, done = 0, answer;
    const held = new Promise((ok) => { answer = ok; });
    await page.route('**/api/settings/logs*', async (route) => {
      running++; most = Math.max(most, running);
      await held;
      await route.continue().catch(() => {});
      running--; done++;
    });
    stub.addLogLines([{ message: 'slow to come' }]);
    await ticksUntil(page, async () => running === 1, 'the follow request');
    await runTicks(page, 3);
    assert.equal(most, 1, 'one request at a time');
    answer();
    await list(page).locator('.logs-line', { hasText: 'slow to come' }).waitFor();
    // and following carries on afterwards, still one at a time
    await ticksUntil(page, async () => done >= 2, 'the next follow request');
    assert.equal(most, 1, 'one request at a time');
    assert.ok(done >= 1);
    await page.unrouteAll({ behavior: 'ignoreErrors' });
  }));

test('a restart of the server: the lines held are thrown away and loaded afresh', () =>
  withPage(asAdmin({}, { clock: true }), async ({ page, stub }) => {
    await ready(page);
    await stopClock(page);
    stub.restartLogs([{ message: 'started again' }]);
    await ticksUntil(page, () => hasLine(page, 'started again'), 'the lines after the restart');
    assert.deepEqual(await shown(page), ['started again']);
  }));

test('older lines dropped: the notice says so', () =>
  withPage(asAdmin({ dropped: 120 }), async ({ page }) => {
    const r = await ready(page);
    await r.getByText('Older lines were dropped to stay within that limit, so the first 120 lines of this run are no longer here.').waitFor();
  }));

test('nothing logged yet: an empty state', () =>
  withPage(asAdmin({ lines: [] }), async ({ page }) => {
    const r = await ready(page);
    await r.getByRole('heading', { name: 'No log lines yet' }).waitFor();
    assert.equal(await list(page).count(), 0);
  }));

test('a server that keeps no buffer says so plainly, offers no controls and asks nothing more', () =>
  withPage(asAdmin({ capturing: false }, { clock: true }), async ({ page, stub }) => {
    const r = region(page);
    await r.getByText('This server keeps no log lines').waitFor();
    await stopClock(page);
    assert.equal(await r.locator('.logs-controls').isVisible(), false);
    assert.equal(await r.getByRole('heading', { name: 'No log lines yet' }).count(), 0);
    await runTicks(page, 3);
    assert.equal(gets(stub).length, 1);
  }));

test('a failed first load shows the error with Try again', () =>
  withPage({ ...asAdmin(), allowHttp: [500] }, async ({ page, stub }) => {
    // the override is set after the first load; open the section again so it fails
    await ready(page);
    stub.override('GET', '/api/settings/logs', 500, { error: { code: 'internal', message: 'something broke', error_id: 'ff00ee' } });
    await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Backup', exact: true }).click();
    await page.getByRole('region', { name: 'Backup', exact: true }).waitFor();
    await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Logs', exact: true }).click();
    const r = region(page);
    await r.getByRole('alert').waitFor();
    await r.getByRole('button', { name: 'Try again' }).click();
    await r.locator('.logs-line').first().waitFor();
    assert.equal((await shown(page)).length, 4);
  }));

test('a failed request while following keeps the lines, says so once, and follow carries on', () =>
  withPage(asAdmin({}, { clock: true, allowHttp: [502] }), async ({ page, stub }) => {
    const r = await ready(page);
    await stopClock(page);
    stub.override('GET', '/api/settings/logs', 502, { error: { code: 'bad_gateway', message: 'the server is busy' } });
    await ticksUntil(page, async () => (await r.locator('.logs-problem').getByRole('alert').count()) > 0, 'the error');
    assert.equal((await shown(page)).length, 4, 'the lines are kept');
    stub.addLogLines([{ message: 'after the failure' }]);
    await ticksUntil(page, () => hasLine(page, 'after the failure'), 'the line after the failure');
    assert.equal(await r.locator('.logs-problem').getByRole('alert').count(), 0, 'the error goes once an answer comes');
  }));

test('Copy and Download give the lines shown, one plain line each', () =>
  withPage({ ...asAdmin(), context: { permissions: ['clipboard-read', 'clipboard-write'] } }, async ({ page }) => {
    const r = await ready(page);
    await r.getByLabel('Show').selectOption('warn');
    const want = [
      '2026-12-09T10:00:03.000Z WARN simmer::drafts video link took long url=https://example.org/v/1',
      '2026-12-09T10:00:04.000Z ERROR simmer::routes saving the recipe failed uid=anna error_id=ab12cd',
      '',
    ].join('\n');
    await r.getByRole('button', { name: 'Copy' }).click();
    await page.locator('#toasts .toast', { hasText: '2 lines copied.' }).waitFor();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), want);
    const [dl] = await Promise.all([page.waitForEvent('download'), r.getByRole('button', { name: 'Download' }).click()]);
    assert.match(dl.suggestedFilename(), /^simmer-log-\d{8}T\d{6}Z\.txt$/);
    assert.equal(fs.readFileSync(await dl.path(), 'utf8'), want);
  }));

test('log text is shown as text, never as HTML', () =>
  withPage(asAdmin({ lines: [{ level: 'warn', target: 'simmer::routes', message: 'bad title <script>window.__pwned = 1</script><b>bold</b>', fields: { q: '<img src=x onerror="window.__pwned=2">' } }] }), async ({ page }) => {
    await ready(page);
    const line = list(page).locator('.logs-line').first();
    assert.match(await line.locator('.logs-msg').textContent(), /<script>window\.__pwned = 1<\/script><b>bold<\/b>/);
    assert.equal(await list(page).locator('script, b, img').count(), 0);
    assert.equal(await page.evaluate(() => window.__pwned), undefined);
  }));

test('at phone width the controls and the lines fit without sideways scrolling', () =>
  withPage({ ...asAdmin({ lines: [...LINES, { message: 'x'.repeat(400), fields: { long: 'y'.repeat(300) } }] }), viewport: { width: 360, height: 740 }, context: { hasTouch: true } }, async ({ page }) => {
    await ready(page);
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth));
    assert.ok(await list(page).evaluate((n) => n.scrollWidth <= n.clientWidth), 'long lines wrap');
  }));

for (const colorScheme of ['light', 'dark']) {
  test(`logs a11y (${colorScheme}): names, labels and contrast, with every level, a filter and a notice`, () =>
    withPage(asAdmin({ dropped: 3 }, { colorScheme }), async ({ page }) => {
      const r = await ready(page);
      await r.getByLabel('Show').selectOption('trace');
      const problems = (await audit(page)).map((x) => `${colorScheme}: ${x}`);
      assert.deepEqual(problems, []);
    }));
}
