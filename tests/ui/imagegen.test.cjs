'use strict';
// "Create a picture with AI" (docs/IMAGES.md, "Pictures made by AI"): the offer on the recipe page (only when
// logged in, without a main picture and with `images.generate`), the waiting state and Cancel, the
// result dialog (Use this picture / Try again / Cancel), the whole-file update that adds `image:`
// and `image_generated: true` with every save outcome, the "Picture made by AI" label, the editor's
// "Create with AI" (draft request, main picture, `image_generated` on create and edit, removed on
// replace/remove, disabled with the reason), its "Replace with AI" for any main picture (replaces
// it, sets the mark; the old one stays on an error or Cancel), the errors (in the editor right under
// the main picture, in view, gone once the picture changes), keyboard
// and screen-reader behaviour, the optional hint ("how the picture should look") and the prompt
// that was used, the cooktext helpers and the stub's endpoint. The picture is made by a job on the
// server: the page starts it (POST, 202), follows it (GET /api/images/generate/{job}?wait=N) and
// cancels it (DELETE); polls that do not get through are asked again (the connection-lost line),
// and a reload of the recipe page follows the same job again. The stub holds jobs with
// holdImageGen() so no test races a real delay.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PIC, WR, detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
const STALE = '855de33a-5133-54b2-ba9b-cb10a878bf9b';
const RICE = 'rice-1';
const GEN = { pictures: true, imageGen: true };

const gens = (stub) => stub.requests('POST', '/api/images/generate');
const JOB = /^\/api\/images\/generate\/[0-9a-f]{32}$/;
const polls = (stub) => stub.log.filter((r) => r.method === 'GET' && JOB.test(r.path));
const jobPath = (stub, i) => '/api/images/generate/' + stub.genStarted[i];
/** Wait for the DELETE of the `i`th job started (the page cancelled it) and check the answer. */
async function cancelled(stub, i) {
  const [del] = await waitForRequests(stub, 'DELETE', jobPath(stub, i));
  for (let k = 0; k < 100 && del.status == null; k++) await new Promise((r) => setTimeout(r, 20));
  assert.equal(del.status, 204, 'the job was known and is cancelled');
  assert.equal(stub.genJobs.has(stub.genStarted[i]), false);
  return del;
}
const keptJob = (page) => page.evaluate(() => sessionStorage.getItem('simmer-picture-job'));
const offer = (page) => page.getByRole('button', { name: 'Create a picture with AI' });
const active = (page) => page.evaluate(() => { const a = document.activeElement; return a ? (a.getAttribute('aria-label') || a.textContent || a.tagName).trim() : null; });
async function ready(page, title) {
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
}
async function toResult(page) {
  await offer(page).click();
  const d = page.getByRole('dialog', { name: 'A picture for “Lemon Rice”' });
  await d.locator('.gen-pic.is-loaded').waitFor();
  return d;
}
/** A picture file made on a canvas in the page. */
async function pictureFile(page, w, h) {
  const b64 = await page.evaluate(([w, h]) => {
    const c = document.createElement('canvas'); c.width = w; c.height = h;
    const g = c.getContext('2d'); g.fillStyle = '#c84'; g.fillRect(0, 0, w, h); g.fillStyle = '#37a'; g.fillRect(10, 10, w / 2, h / 3);
    return c.toDataURL('image/jpeg', 0.9).split(',')[1];
  }, [w, h]);
  return { name: 'photo.jpg', mimeType: 'image/jpeg', buffer: Buffer.from(b64, 'base64') };
}
/** Where the editor's AI error sits: under the main picture, before "More pictures"; the bottom message area is empty. */
async function nearMainPicture(page, section) {
  const where = await section.evaluate((sec) => {
    const b = sec.querySelector('.gen-problem');
    const more = [...sec.querySelectorAll('h3')].find((h) => h.textContent === 'More pictures');
    return {
      inGenMsg: !!b && !!b.closest('.pics-gen-msg') && !b.closest('.pics-main'),
      beforeMore: !!b && !!(b.compareDocumentPosition(more) & Node.DOCUMENT_POSITION_FOLLOWING),
      bottom: sec.querySelector('.pics-msg').childElementCount,
    };
  });
  assert.deepEqual(where, { inGenMsg: true, beforeMore: true, bottom: 0 });
}
/** The element is wholly in the part of the viewport between the top bar and the editor's save bar. */
const inView = (loc) => loc.evaluate((x) => {
  const r = x.getBoundingClientRect();
  const top = document.querySelector('.topbar')?.getBoundingClientRect().bottom || 0;
  const bar = document.querySelector('.editor-bar')?.getBoundingClientRect().top || innerHeight;
  return r.top >= top && r.bottom <= Math.min(bar, innerHeight);
});
const KEPT = 'Your old picture is still here.';
async function choose(page, button, files) {
  const [fc] = await Promise.all([page.waitForEvent('filechooser'), button.click()]);
  await fc.setFiles(files);
}

// ---- when it is offered ---------------------------------------------------------------------

test('recipe page: offered only when logged in, without a main picture, readable, and the server can make pictures', async () => {
  // logged in, no picture, generate on: offered where the picture would be
  await withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice' }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    await offer(page).waitFor();
    assert.equal(await page.locator('.recipe-head.has-offer > .recipe-gen').count(), 1);
    await page.getByText('No picture yet').waitFor();
    // the capability as the page read it
    const me = await page.evaluate(() => fetch('/api/me').then((r) => r.json()));
    assert.equal(me.images.generate, true);
    assert.equal(gens(stub).length, 0, 'nothing is requested until asked');
  });
  // logged out: nothing
  await withPage({ stub: GEN, hash: '#/r/lemon-rice' }, async ({ page }) => {
    await ready(page, 'Lemon Rice');
    assert.equal(await offer(page).count(), 0);
    assert.equal(await page.locator('.recipe-gen').count(), 0);
  });
  // a recipe with a main picture, one whose picture is on another site, a stale one: nothing
  for (const [hash, title] of [['#/r/' + PASTA, 'Garlic Pasta'], ['#/r/shakshuka', 'Shakshuka'], ['#/r/' + STALE, null]]) {
    await withPage({ login: 'alice', stub: GEN, hash, allowHttp: [404] }, async ({ page }) => {
      if (title) await ready(page, title); else { await page.locator('h1').waitFor(); await page.locator('.recipe-stale').waitFor(); }
      assert.equal(await offer(page).count(), 0, hash);
    });
  }
  // the capability off: nothing (and /api/me says false)
  await withPage({ login: 'alice', stub: { pictures: true }, hash: '#/r/lemon-rice' }, async ({ page }) => {
    await ready(page, 'Lemon Rice');
    assert.equal(await offer(page).count(), 0);
    const me = await page.evaluate(() => fetch('/api/me').then((r) => r.json()));
    assert.equal(me.images.generate, false);
  });
  // an older server without the images object: off
  await withPage({ login: 'alice', stub: { pictures: true, imageGen: true, images: null }, hash: '#/r/lemon-rice' }, async ({ page }) => {
    await ready(page, 'Lemon Rice');
    assert.equal(await offer(page).count(), 0);
  });
});

// ---- the journey -------------------------------------------------------------------------------

test('recipe page: Try again sends a second request and the new picture is the one saved; Cancel in the dialog keeps nothing', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice' }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    let d = await toResult(page);
    const first = [...stub.pendingImages.keys()][0];
    const release = stub.holdImageGen();
    await d.getByRole('button', { name: 'Try again' }).click();
    await waitForRequests(stub, 'POST', '/api/images/generate', 2);
    await d.locator('.gen-wait').waitFor();
    assert.equal(await active(page), 'Cancel the new picture', 'the focus is on Cancel while waiting');
    assert.equal(await d.locator('.dialog-foot').isHidden(), true);
    release();
    await d.locator('.gen-pic.is-loaded').waitFor();
    const second = [...stub.pendingImages.keys()][1];
    assert.notEqual(second, first);
    assert.equal(await d.locator('.gen-pic img').getAttribute('src'), '/' + second);
    assert.equal(await active(page), 'Use this picture');
    // Cancel during a second Try again keeps the earlier picture
    const release2 = stub.holdImageGen();
    await d.getByRole('button', { name: 'Try again' }).click();
    await waitForRequests(stub, 'POST', '/api/images/generate', 3);
    await d.getByRole('button', { name: 'Cancel the new picture' }).click();
    await d.locator('.gen-pic.is-loaded').waitFor();
    assert.equal(await d.locator('.gen-pic img').getAttribute('src'), '/' + second);
    await cancelled(stub, 2);
    release2();
    // Cancel: the dialog closes, nothing is saved, the focus is back on the offer
    await d.getByRole('button', { name: 'Cancel', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    assert.equal(stub.requests('PUT').length, 0);
    assert.equal(await active(page), 'Create a picture with AI');
    // again, and keep the newest one
    d = await toResult(page);
    const latest = [...stub.pendingImages.keys()].at(-1);
    await d.getByRole('button', { name: 'Use this picture' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/' + RICE);
    assert.match(put.body.cook, new RegExp(`\\nimage: ${latest}\\nimage_generated: true\\n---\\n`));
  }));

test('recipe page: leaving while a picture is being made cancels the job and stops asking', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', allowHttp: [404] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const release = stub.holdImageGen();
    await offer(page).click();
    await page.locator('.gen-wait').waitFor();
    await waitForRequests(stub, 'GET', JOB);
    assert.notEqual(await keptJob(page), null, 'the running job is kept for a reload');
    await page.evaluate(() => { location.hash = '#/'; });
    await page.getByRole('heading', { name: 'Recipes' }).waitFor();
    await cancelled(stub, 0);
    assert.equal(await keptJob(page), null, 'and forgotten');
    release();
    const n = polls(stub).length;
    await page.waitForTimeout(300);
    assert.equal(polls(stub).length, n, 'no more polls');
  }));

test('recipe page: Cancel cancels the job on the server', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice' }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const release = stub.holdImageGen();
    await offer(page).click();
    await waitForRequests(stub, 'GET', JOB);
    const post = gens(stub)[0];
    assert.equal(post.status, 202);
    assert.equal(polls(stub)[0].path, jobPath(stub, 0));
    assert.equal(polls(stub)[0].query.wait, '10', 'the poll waits on the server');
    await page.getByRole('button', { name: 'Cancel making the picture' }).click();
    await offer(page).waitFor();
    const del = await cancelled(stub, 0);
    assert.equal(del.headers['x-csrf-token'] != null, true, 'with the CSRF token');
    assert.equal(await keptJob(page), null);
    release();
    await page.waitForTimeout(100);
    assert.equal(await page.getByRole('dialog').count(), 0);
    assert.equal(stub.genAnswers, 0, 'no picture was made');
  }));

/** With fake timers: let the page's clock run until `cond()` is true (network answers need real time). */
async function runUntil(page, cond, what, step = 250, max = 400) {
  for (let i = 0; i < max; i++) {
    if (await cond()) return;
    await page.clock.runFor(step);
    await page.waitForTimeout(10);
  }
  assert.fail('timed out waiting for ' + what);
}

test('recipe page: the picture arrives although polls failed in between; the waiting box says the connection was lost, then stops saying it', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', clock: true, allowHttp: [502], allowConsole: [/net::ERR_/] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const release = stub.holdImageGen();
    stub.genMaxWait = 0;   // polls answer at once, so the test sees the "running" answers
    // no answer, a proxy's 502, no answer, no answer, then the server again
    stub.failGenPolls(1, 'network'); stub.failGenPolls(1, 502); stub.failGenPolls(2, 'network');
    await offer(page).click();
    const box = page.locator('.recipe-gen');
    const lost = box.locator('.gen-lost');
    await box.locator('.gen-wait').waitFor();
    assert.equal(await lost.isHidden(), true, 'nothing said at first');
    // a few seconds without the server: it says so, quietly (no alert), and keeps waiting
    await runUntil(page, () => lost.isVisible(), 'the connection-lost line');
    assert.equal(await lost.textContent(), 'Connection lost. Still trying; the picture is being made on the server.');
    assert.equal(await box.locator('[role=alert]').count(), 0);
    assert.equal(await box.getByRole('button', { name: 'Cancel making the picture' }).count(), 1);
    await page.clock.runFor(50);
    assert.match(await page.evaluate(() => [...document.querySelectorAll('[data-announcer]')].map((r) => r.textContent).join(' ')), /Connection lost\./);
    // a poll that gets through takes the line away
    await runUntil(page, () => lost.isHidden(), 'the line to go');
    assert.deepEqual(polls(stub).slice(0, 4).map((p) => p.failed), ['network', 502, 'network', 'network']);
    assert.equal(polls(stub)[4].status, 200);
    release();
    const d = page.getByRole('dialog', { name: 'A picture for “Lemon Rice”' });
    await runUntil(page, () => d.isVisible(), 'the result');
    await d.locator('.gen-pic.is-loaded').waitFor();
    assert.equal(gens(stub).length, 1, 'one picture asked for');
    assert.equal(stub.genAnswers, 1);
    assert.equal(stub.requests('DELETE').length, 0);
    assert.equal(await page.locator('.gen-problem').count(), 0, 'no error');
  }));

test('recipe page: a poll is asked again at once when the browser is online again or the page is shown again; after two minutes without the server it gives up', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', clock: true, allowConsole: [/net::ERR_/] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const release = stub.holdImageGen();
    stub.genMaxWait = 0;   // polls answer at once
    stub.failGenPolls(1, 'network');
    await offer(page).click();
    await page.locator('.recipe-gen .gen-wait').waitFor();
    await waitForRequests(stub, 'GET', JOB, 1);
    await page.waitForTimeout(100);
    // the page waits a second before asking again, unless the browser says it is online again
    assert.equal(polls(stub).length, 1);
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await waitForRequests(stub, 'GET', JOB, 2);
    // an answer "running" that came back at once: a second before the next, unless the page is shown again
    await page.waitForTimeout(100);
    assert.equal(polls(stub).length, 2);
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await waitForRequests(stub, 'GET', JOB, 3);
    // now the server goes away for good
    stub.failGenPolls(1000, 'network');
    await runUntil(page, () => page.locator('.recipe-gen .gen-problem').isVisible(), 'the problem', 1000, 300);
    const problem = page.locator('.recipe-gen .gen-problem');
    await problem.getByText('The server could not be reached').waitFor();
    await problem.getByText('Check the connection, then try again.').waitFor();
    await problem.getByRole('button', { name: 'Try again' }).waitFor();
    // about two minutes of polls, at most five seconds apart
    const tries = polls(stub).filter((p) => p.failed).length;
    assert.ok(tries >= 24 && tries <= 40, `${tries} polls`);
    assert.equal(await keptJob(page), null);
    release();
  }));

test('recipe page: a job that ends failed shows the same problem as before, with Try again; a job the server forgot says so', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', allowHttp: [404] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    stub.genNext.push({ status: 502, body: { error: { code: 'bad_gateway', message: 'the image service failed' } } });
    await offer(page).click();
    const problem = page.locator('.recipe-gen .gen-problem[role=alert]');
    await problem.getByText('The picture could not be made').waitFor();
    await problem.getByText(/did not send back a picture \(it failed or took too long\)\. Try again in a few minutes\. You can also add a picture yourself\./).waitFor();
    assert.equal(gens(stub)[0].status, 202, 'the job was started');
    assert.equal(await active(page), 'Try again');
    assert.equal(await keptJob(page), null);
    // Try again starts a new job, which the server then forgets (a restart)
    const release = stub.holdImageGen();
    await problem.getByRole('button', { name: 'Try again' }).click();
    await page.locator('.recipe-gen .gen-wait').waitFor();
    await waitForRequests(stub, 'POST', '/api/images/generate', 2);
    await waitForRequests(stub, 'GET', jobPath(stub, 1));
    stub.forgetGenJobs();
    release();
    // the poll that was waiting ends with 404
    const gone = page.locator('.recipe-gen .gen-problem[role=alert]');
    await gone.getByText('The picture was lost').waitFor({ timeout: 15000 });
    await gone.getByText('The server no longer knows about this picture; it may have restarted. Try again to make a new one. You can also add a picture yourself.').waitFor();
    await gone.getByRole('button', { name: 'Try again' }).waitFor();
    // and once more: this time it works
    await gone.getByRole('button', { name: 'Try again' }).click();
    await page.getByRole('dialog', { name: 'A picture for “Lemon Rice”' }).locator('.gen-pic.is-loaded').waitFor();
    assert.equal(gens(stub).length, 3);
  }));

const KEY_REFUSED = { status: 502, body: { error: { code: 'picture_key_refused', message: 'the picture-making AI did not accept its API key, or none is set; an administrator can check it in Settings, under "Pictures made by AI"' } } };
const KEY_TITLE = 'The picture service refused the key';
const KEY_MSG = 'The picture-making AI did not accept its API key, or none is set. An administrator can check it in Settings, under “Pictures made by AI”.';

test('recipe page: a refused key says so, without Try again, and leads to adding a picture by hand', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', allowHttp: [502] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    stub.genNext.push(KEY_REFUSED);
    await offer(page).click();
    const problem = page.locator('.recipe-gen .gen-problem[role=alert]');
    await problem.getByText(KEY_TITLE).waitFor();
    assert.equal(await problem.locator('.banner-msg').textContent(), `${KEY_MSG} You can also add a picture yourself.`);
    assert.equal(await problem.getByRole('button', { name: 'Try again' }).count(), 0, 'trying again cannot help');
    assert.equal(await problem.getByRole('link', { name: 'Add a picture yourself' }).count(), 1);
    assert.equal(await active(page), 'Add a picture yourself');
    assert.equal(await keptJob(page), null);
    assert.equal(gens(stub).length, 1);
  }));

test('recipe page: a reload while the picture is being made waits for the same job; the result opens when it is done', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice' }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const release = stub.holdImageGen();
    await page.locator('.recipe-gen').getByRole('textbox', { name: 'How the picture should look (optional)' }).fill('on a slate board');
    await offer(page).click();
    await page.locator('.recipe-gen .gen-wait').waitFor();
    await waitForRequests(stub, 'GET', JOB);
    // the job has been running for a while
    stub.genJobs.get(stub.genStarted[0]).started -= 65000;
    await page.reload();
    await ready(page, 'Lemon Rice');
    const box = page.locator('.recipe-gen');
    await box.locator('.gen-wait').waitFor();
    // the clock shows the job's real age, from the first poll, which does not wait
    await page.waitForFunction(() => /^1:0\d$/.test(document.querySelector('.recipe-gen .gen-clock').textContent));
    const after = polls(stub).slice(1);
    assert.equal(after[0].query.wait, undefined, 'the first poll after the reload answers at once');
    assert.equal(after[0].path, jobPath(stub, 0));
    assert.equal(gens(stub).length, 1, 'no second picture is asked for');
    assert.equal(stub.requests('DELETE').length, 0, 'the reload did not cancel the job');
    await box.getByRole('button', { name: 'Cancel making the picture' }).waitFor();
    release();
    const d = page.getByRole('dialog', { name: 'A picture for “Lemon Rice”' });
    await d.locator('.gen-pic.is-loaded').waitFor();
    assert.equal(await d.getByRole('textbox', { name: 'How the picture should look (optional)' }).inputValue(), 'on a slate board', 'the hint comes back');
    assert.equal(await keptJob(page), null, 'forgotten once done');
    await d.getByRole('button', { name: 'Use this picture' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/' + RICE);
    assert.match(put.body.cook, new RegExp(`\\nimage: ${[...stub.pendingImages.keys()][0]}\\nimage_generated: true\\n`));
  }));

test('recipe page: after a reload, a job the server no longer knows is forgotten and the normal offer shows, without an error', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', allowHttp: [404] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    // a job kept for this recipe (as a reload during the wait leaves it) that the server forgot
    await page.evaluate((id) => sessionStorage.setItem('simmer-picture-job', JSON.stringify({ job: 'e'.repeat(32), recipe: id, hint: 'moody' })), RICE);
    await page.reload();
    await ready(page, 'Lemon Rice');
    await waitForRequests(stub, 'GET', JOB, 1);
    await offer(page).waitFor();
    assert.equal(polls(stub)[0].status, 404);
    assert.equal(await page.locator('.gen-problem, .recipe-gen [role=alert]').count(), 0, 'no error');
    assert.equal(await keptJob(page), null);
    // a job kept for another recipe is not followed here
    await page.evaluate(() => sessionStorage.setItem('simmer-picture-job', JSON.stringify({ job: 'f'.repeat(32), recipe: 'other', hint: '' })));
    await page.reload();
    await ready(page, 'Lemon Rice');
    await offer(page).waitFor();
    assert.equal(polls(stub).length, 1);
    assert.equal(gens(stub).length, 0);
  }));

test('recipe page: a conflict on save says so and offers Reload; nothing is resent by itself', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', allowHttp: [409] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const d = await toResult(page);
    // someone else saved the recipe meanwhile
    const r = stub.recipes.get(RICE);
    stub.addRecipe(detailFromSource({ id: r.id, path: r.path, slug: r.slug, created_at: r.created_at, commit_sha: r.commit_sha }, r.cook_source.replace('servings: 4', 'servings: 6')));
    await d.getByRole('button', { name: 'Use this picture' }).click();
    await d.getByText('Not saved: the recipe was changed').waitFor();
    await d.getByText(/Someone changed this recipe since you opened it \(it is now at version [0-9a-f]{8}\)/).waitFor();
    assert.equal(await d.getByRole('button', { name: 'Use this picture' }).isDisabled(), true);
    assert.equal(await active(page), 'Reload');
    assert.equal(stub.requests('PUT').length, 1);
    await d.getByRole('button', { name: 'Reload' }).click();
    await page.getByText('Serves 6').waitFor();
    await offer(page).waitFor();
  }));

test('recipe page: outcome unknown checks the operation and retries safely with the same key', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', allowHttp: [502] }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const d = await toResult(page);
    stub.override('PUT', '/api/recipes/' + RICE, 502, (e) => ({ error: { ...WR.update_outcome_unknown.body.error, operation_id: e.headers['idempotency-key'] } }));
    await d.getByRole('button', { name: 'Use this picture' }).click();
    // GET /api/operations/{key} says not saved (the stub's default)
    await d.getByRole('button', { name: 'Retry save' }).waitFor();
    const [put1] = stub.requests('PUT');
    assert.equal(stub.requests('GET', '/api/operations/' + put1.headers['idempotency-key']).length >= 1, true);
    await d.getByRole('button', { name: 'Retry save' }).click();
    const put2 = (await waitForRequests(stub, 'PUT', '/api/recipes/' + RICE, 2))[1];
    assert.equal(put2.headers['idempotency-key'], put1.headers['idempotency-key'], 'the same key: it cannot save twice');
    assert.equal(put2.body.cook, put1.body.cook);
    await page.locator('.recipe-hero .pic.is-loaded').waitFor();
    assert.equal(await page.locator('.recipe-hero-ai').count(), 1);
  }));

// ---- keyboard and screen reader ------------------------------------------------------------------

test('recipe page by keyboard: Enter starts, the focus goes to Cancel and back; the dialog is named, described, traps Tab and Escape returns focus', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', clock: true }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const release = stub.holdImageGen();
    await offer(page).focus();
    await page.keyboard.press('Enter');
    await page.locator('.gen-wait').waitFor();
    assert.equal(await active(page), 'Cancel making the picture');
    // the clock is for the eye: hidden from screen readers, so nothing is read out every second
    const box = page.locator('.recipe-gen');
    assert.equal(await box.locator('.gen-clock').getAttribute('aria-hidden'), 'true');
    const before = await box.ariaSnapshot();
    await page.clock.runFor(5000);
    assert.equal(await box.locator('.gen-clock').textContent(), '0:05');
    assert.equal(await box.ariaSnapshot(), before);
    assert.match(await page.evaluate(() => [...document.querySelectorAll('[data-announcer]')].map((r) => r.textContent).join(' ')), /This can take a minute or two\./);
    await page.keyboard.press('Enter'); // Cancel
    await offer(page).waitFor();
    assert.equal(await active(page), 'Create a picture with AI');
    release();
    await page.keyboard.press('Enter');
    const d = page.getByRole('dialog', { name: 'A picture for “Lemon Rice”' });
    await d.waitFor();
    assert.equal(await d.getAttribute('aria-describedby') != null, true);
    const desc = await d.evaluate((x) => document.getElementById(x.getAttribute('aria-describedby')).textContent);
    assert.equal(desc, 'Made by AI; it shows what the dish might look like, not your cooking.');
    assert.equal(await active(page), 'Use this picture');
    const seen = new Set();
    for (let i = 0; i < 6; i++) { await page.keyboard.press('Tab'); seen.add(await active(page)); assert.equal(await d.evaluate((x) => x.contains(document.activeElement)), true, 'focus stays in the dialog'); }
    assert.deepEqual([...seen].sort(), ['Cancel', 'Cancel, do not use the picture', 'INPUT', 'Prompt that was used', 'Try again', 'Use this picture']);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await active(page), 'Create a picture with AI');
    assert.equal(stub.requests('PUT').length, 0);
  }));

test('recipe page: the hint is sent, the dialog shows the prompt that was used, and Try again sends the hint as edited there', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice' }, async ({ page, stub }) => {
    await ready(page, 'Lemon Rice');
    const field = page.locator('.recipe-gen').getByRole('textbox', { name: 'How the picture should look (optional)' });
    assert.equal(await field.getAttribute('maxlength'), '300');
    await field.fill('  rustic wooden table, moody lighting  ');
    const d = await toResult(page);
    assert.equal(gens(stub)[0].body.hint, 'rustic wooden table, moody lighting', 'trimmed');
    assert.equal(gens(stub)[0].body.recipe, RICE);
    // the prompt, collapsed
    const details = d.locator('details.gen-prompt');
    assert.equal(await details.getAttribute('open'), null);
    await d.getByText('Prompt that was used').click();
    await d.getByText(/rustic wooden table, moody lighting\. Food photography/).waitFor();
    // the hint is there to change before trying again
    const again = d.getByRole('textbox', { name: 'How the picture should look (optional)' });
    assert.equal(await again.inputValue(), '  rustic wooden table, moody lighting  ');
    await again.fill('shown sliced, on a slate board');
    await d.getByRole('button', { name: 'Try again' }).click();
    await waitForRequests(stub, 'POST', '/api/images/generate', 2);
    await d.locator('.gen-pic.is-loaded').waitFor();
    assert.equal(gens(stub)[1].body.hint, 'shown sliced, on a slate board');
    await d.getByText('Prompt that was used').click();
    await d.getByText(/shown sliced, on a slate board\. Food photography/).waitFor();
    // Enter in the hint is "Try again", not a submit
    await again.fill('');
    await again.press('Enter');
    await waitForRequests(stub, 'POST', '/api/images/generate', 3);
    await d.locator('.gen-pic.is-loaded').waitFor();
    assert.equal('hint' in gens(stub)[2].body, false, 'a blank hint is not sent');
    // closing keeps the edited hint on the offer
    await d.getByRole('button', { name: 'Cancel', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    await page.waitForFunction(() => document.querySelector('.recipe-gen-hint input').value === '');
    assert.equal(await active(page), 'Create a picture with AI');
  }));

test('stub: the hint is checked like the server does', () =>
  withPage({ stub: GEN, hash: '#/r/lemon-rice' }, async ({ stub }) => {
    const picture = async (r) => { assert.equal(r.status, 202, JSON.stringify(r.body)); const job = stub.genJobs.get(r.body.job); await job.ended; return job.picture; };
    let r = await stub.generateImage({ recipe: 'lemon-rice', hint: '  ' + 'é'.repeat(300) + '  ' });
    assert.match((await picture(r)).prompt, /\. é{300}\. Food photography/);
    r = await stub.generateImage({ recipe: 'lemon-rice', hint: 'x'.repeat(301) });
    assert.equal(r.status, 400);
    assert.match(r.body.error.message, /the limit is 300 characters/);
    r = await stub.generateImage({ recipe: 'lemon-rice', hint: 5 });
    assert.equal(r.status, 400);
    r = await stub.generateImage({ recipe: 'lemon-rice', hint: ' \n ' });
    assert.match((await picture(r)).prompt, /^A plate of Lemon Rice[^.]*\. Food photography, natural light, no text\.$/);
    r = await stub.generateImage({ recipe: 'lemon-rice', hint: 'On a slate board.' });
    assert.match((await picture(r)).prompt, /\. On a slate board\. Food photography/);
  }));

test('stub: picture jobs follow the contract (202, the job states, wait, DELETE, 404 for an unknown job or someone else\'s)', () =>
  withPage({ login: 'alice', stub: GEN, hash: '#/r/lemon-rice', allowHttp: [404, 429] }, async ({ page, stub }) => {
    const call = (method, path, body) => page.evaluate(async ([method, path, body]) => {
      const { csrf } = await import('/assets/js/core/state.js');
      const r = await fetch(path, { method, headers: { 'content-type': 'application/json', 'x-csrf-token': csrf(), 'x-requested-with': 'simmer-ui' }, body: body ? JSON.stringify(body) : undefined });
      const t = await r.text();
      return { status: r.status, body: t ? JSON.parse(t) : null };
    }, [method, path, body || null]);
    const release = stub.holdImageGen();
    const started = await call('POST', '/api/images/generate', { recipe: RICE });
    assert.equal(started.status, 202);
    assert.match(started.body.job, /^[0-9a-f]{32}$/);
    assert.deepEqual(started.body, { job: started.body.job, state: 'running', elapsed_secs: 0 });
    const path = '/api/images/generate/' + started.body.job;
    let st = await call('GET', path);
    assert.deepEqual(st, { status: 200, body: { job: started.body.job, state: 'running', elapsed_secs: 0 } });
    // a waiting poll answers when the job ends
    const waiting = call('GET', path + '?wait=20');
    await new Promise((r) => setTimeout(r, 100));
    release();
    st = await waiting;
    assert.equal(st.body.state, 'done');
    assert.deepEqual(Object.keys(st.body.picture).sort(), ['bytes', 'generated', 'height', 'model', 'path', 'pending', 'prompt', 'thumb', 'width']);
    assert.equal(stub.genAnswers, 1);
    // a 502 ends the job failed; a 429 is the start's own answer
    stub.genNext.push({ status: 502, body: { error: { code: 'bad_gateway', message: 'the image service failed' } } });
    const failed = await call('POST', '/api/images/generate', { recipe: RICE });
    st = await call('GET', '/api/images/generate/' + failed.body.job + '?wait=5');
    assert.deepEqual(st.body.error, { status: 502, code: 'bad_gateway', message: 'the image service failed' });
    assert.equal(st.body.state, 'failed');
    stub.genNext.push({ status: 429, body: { error: { code: 'busy', message: 'busy' } } });
    assert.equal((await call('POST', '/api/images/generate', { recipe: RICE })).status, 429);
    // DELETE forgets a job: then 404, and a second DELETE is 404 too
    assert.equal((await call('DELETE', path)).status, 204);
    assert.equal((await call('GET', path)).status, 404);
    assert.equal((await call('DELETE', path)).status, 404);
    // someone else's job is unknown
    const other = await stub.generateImage({ recipe: RICE }, 'bob');
    assert.equal((await call('GET', '/api/images/generate/' + other.body.job)).status, 404);
    assert.equal((await call('DELETE', '/api/images/generate/' + other.body.job)).status, 404);
  }));

// ---- editor ------------------------------------------------------------------------------------

test('editor: the hint is sent with Create with AI and Replace with AI, the prompt used is shown, and the hint does not make the form dirty', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/r/bread/edit' }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    const field = () => section.getByRole('textbox', { name: 'How the picture should look (optional)' });
    await section.getByRole('button', { name: 'Create with AI' }).waitFor();
    // typing a hint into a clean form changes nothing that would be saved
    await field().fill('rustic wooden table, moody lighting');
    await page.waitForTimeout(400);
    assert.equal(await page.locator('.editor-bar-status').textContent(), '', 'still nothing changed');
    // Enter in the hint makes the picture (it does not save the form)
    await field().press('Enter');
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    assert.equal(stub.requests('PUT').length, 0, 'Enter did not save');
    assert.equal(gens(stub)[0].body.hint, 'rustic wooden table, moody lighting');
    assert.equal(gens(stub)[0].body.draft.title, 'Bread');
    // the prompt that was used, collapsed, under the label
    await section.getByText('Picture made by AI').waitFor();
    const details = section.locator('.pics-main-side details.gen-prompt');
    assert.equal(await details.getAttribute('open'), null);
    await details.getByText('Prompt that was used').click();
    assert.match(await details.locator('.gen-prompt-text').textContent(), /^A plate of Bread, made with .*rustic wooden table, moody lighting\. Food photography, natural light, no text\.$/);
    // the hint survives the repaint and is offered with Replace with AI; an edited one is sent
    assert.equal(await field().inputValue(), 'rustic wooden table, moody lighting');
    await field().fill('shown sliced');
    await section.getByRole('button', { name: 'Replace the main picture with one made by AI' }).click();
    await waitForRequests(stub, 'POST', '/api/images/generate', 2);
    await page.waitForFunction(() => document.querySelector('.pics-main .gen-prompt-text')?.textContent.includes('shown sliced.'));
    assert.equal(gens(stub)[1].body.hint, 'shown sliced');
    // a blank hint is not sent
    await field().fill('   ');
    await section.getByRole('button', { name: 'Replace the main picture with one made by AI' }).click();
    await waitForRequests(stub, 'POST', '/api/images/generate', 3);
    assert.equal('hint' in gens(stub)[2].body, false);
  }));

test('editor: a hint alone does not count as an unsaved change on a new recipe', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/new/type' }, async ({ page }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.getByRole('textbox', { name: 'How the picture should look (optional)' }).fill('moody light');
    await page.waitForTimeout(400);
    assert.equal(await page.locator('.editor-bar-status').textContent(), '');
    // leaving does not ask about unsaved changes
    await page.evaluate(() => { location.hash = '#/'; });
    await page.locator('.editor-pictures').waitFor({ state: 'detached' });
    assert.equal(await page.getByRole('dialog').count(), 0);
  }));


test('editor: "Create with AI" asks for a title first, then sends the form as a draft and puts the picture in as the main picture; create carries image_generated', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/new/type' }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    const gen = section.getByRole('button', { name: 'Create with AI' });
    await gen.click();
    await page.getByText('Add a title first, so the AI knows which dish to picture.').waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.name), 'title');
    assert.equal(gens(stub).length, 0);
    await page.fill('input[name=title]', 'Plum Cake');
    await page.fill('input[name=description]', 'Soft and sticky.');
    await page.fill('textarea[name=body]', 'Bake @plums{6} with @flour{200%g}.');
    await page.getByRole('combobox', { name: /^Tags/ }).fill('cake'); await page.keyboard.press('Enter');
    const release = stub.holdImageGen();
    await gen.click();
    await section.locator('.gen-wait').waitFor();
    assert.equal(await active(page), 'Cancel making the picture');
    // Save waits for the picture
    await page.getByRole('button', { name: 'Save recipe' }).click();
    await page.getByText('The AI is still making the picture.', { exact: false }).waitFor();
    assert.equal(stub.requests('POST', '/api/recipes').filter((r) => r.path === '/api/recipes').length, 0);
    release();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    const [g] = gens(stub);
    assert.deepEqual(g.body, { draft: { title: 'Plum Cake', description: 'Soft and sticky.', body: 'Bake @plums{6} with @flour{200%g}.', tags: ['cake'], categories: [] } });
    const path = [...stub.pendingImages.keys()][0];
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), '/' + path.replace(/\.jpg$/, '.thumb.jpg'));
    await section.getByText('Picture made by AI').waitFor();
    assert.equal(await active(page), 'Replace the main picture');
    await page.getByRole('region', { name: 'Preview' }).locator('.preview-hero img').waitFor();
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [post] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal(post.body.image, path);
    assert.deepEqual(post.body.metadata, { image_generated: true });
    await page.getByRole('heading', { name: 'Plum Cake', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-hero-ai').textContent(), 'Picture made by AI');
  }));

test('editor: on an edit the update writes image and image_generated; replacing the picture removes the mark, and so does removing it', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/r/bread/edit' }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    // an edited title goes into the draft (unsaved edits count)
    await page.fill('input[name=title]', 'Country Bread');
    await section.getByRole('button', { name: 'Create with AI' }).click();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    assert.equal(gens(stub)[0].body.draft.title, 'Country Bread');
    assert.match(gens(stub)[0].body.draft.body, /^Mix @flour\{500%g\}/);
    const path = [...stub.pendingImages.keys()][0];
    await page.getByRole('button', { name: 'Save changes' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/' + BREAD);
    assert.equal(put.body.cook, `>> title: Country Bread\n>> servings: 2\n>> tags: baking\n>> image: ${path}\n>> image_generated: true\n\nMix @flour{500%g}, @water{350%ml}, @yeast{7%g} and @salt{10%g}.\n\nDust the counter with @flour{20%g} and knead for ~{10%minutes}.\n`);
    await page.getByRole('heading', { name: 'Country Bread', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-hero-ai').count(), 1);
    // back in the editor the picture is still marked; an unchanged form sends the same file
    await page.evaluate(() => { location.hash = '#/r/bread/edit'; });
    await section.getByText('Picture made by AI').waitFor();
    assert.equal(await page.locator('.editor-bar-status').textContent(), '', 'nothing changed');
    // replace it with an upload: the mark goes
    await choose(page, section.getByRole('button', { name: 'Replace the main picture', exact: true }), await pictureFile(page, 600, 400));
    await page.waitForFunction(() => !document.querySelector('.pics-main .pics-progress') && document.querySelector('[aria-label="Replace the main picture"]'));
    assert.equal(await section.getByText('Picture made by AI').count(), 0);
    const upload = [...stub.pendingImages.keys()][1];
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put2 = (await waitForRequests(stub, 'PUT', '/api/recipes/' + BREAD, 2))[1];
    assert.match(put2.body.cook, new RegExp(`>> tags: baking\\n>> image: ${upload}\\n\\nMix`));
    assert.doesNotMatch(put2.body.cook, /image_generated/);
    await page.getByRole('heading', { name: 'Country Bread', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-hero-ai').count(), 0);
    // make one again, save, then remove it: both keys go
    await page.evaluate(() => { location.hash = '#/r/bread/edit'; });
    await section.getByRole('button', { name: 'Remove the main picture' }).click();
    await section.getByRole('button', { name: 'Create with AI' }).click();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put3 = (await waitForRequests(stub, 'PUT', '/api/recipes/' + BREAD, 3))[2];
    assert.match(put3.body.cook, /\n>> image: \S+\n>> image_generated: true\n\nMix/);
    await page.getByRole('heading', { name: 'Country Bread', level: 1 }).waitFor();
    await page.evaluate(() => { location.hash = '#/r/bread/edit'; });
    await section.getByRole('button', { name: 'Remove the main picture' }).click();
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put4 = (await waitForRequests(stub, 'PUT', '/api/recipes/' + BREAD, 4))[3];
    assert.equal(put4.body.cook, '>> title: Country Bread\n>> servings: 2\n>> tags: baking\n\nMix @flour{500%g}, @water{350%ml}, @yeast{7%g} and @salt{10%g}.\n\nDust the counter with @flour{20%g} and knead for ~{10%minutes}.\n');
  }));

test('editor: without the capability "Create with AI" is not offered; uploading stays', () =>
  withPage({ login: 'alice', hash: '#/new/type' }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.waitFor();
    assert.equal(await section.getByRole('button', { name: 'Create with AI' }).count(), 0);
    assert.doesNotMatch(await section.textContent(), /AI/);
    assert.equal(await section.locator('input[type=file]').count() > 0, true, 'a picture can still be uploaded');
    assert.equal(gens(stub).length, 0, 'nothing is sent');
  }));

test('editor: errors keep the form; Cancel by keyboard aborts and returns the focus', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/new/type', allowHttp: [429] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await page.fill('input[name=title]', 'Soup');
    stub.genNext.push({ status: 429, body: { error: { code: 'busy', message: 'busy' } } });
    await section.getByRole('button', { name: 'Create with AI' }).click();
    const alert = section.locator('.gen-problem[role=alert]');
    await alert.getByText('The picture-making AI is busy').waitFor();
    assert.equal(await active(page), 'Try again');
    assert.equal(await page.inputValue('input[name=title]'), 'Soup');
    // under the drop area, before More pictures; there was no picture, so nothing was kept
    await nearMainPicture(page, section);
    assert.doesNotMatch(await alert.textContent(), /old picture/);
    assert.equal(await inView(alert), true);
    // "Add a picture yourself" opens the picker
    const [fc] = await Promise.all([page.waitForEvent('filechooser'), alert.getByRole('button', { name: 'Add a picture yourself' }).click()]);
    assert.ok(fc);
    // Try again, then Cancel by keyboard
    const release = stub.holdImageGen();
    await alert.getByRole('button', { name: 'Try again' }).click();
    await section.locator('.gen-wait').waitFor();
    assert.equal(await active(page), 'Cancel making the picture');
    await page.keyboard.press('Enter');
    await section.getByRole('button', { name: 'Create with AI' }).waitFor();
    assert.equal(await active(page), 'Create with AI');
    assert.equal(await section.locator('.gen-problem').count(), 0, 'the error went with the new try');
    // the first request was refused (429) before a job was started: this is the first job
    await cancelled(stub, 0);
    release();
    await page.waitForTimeout(100);
    assert.equal(await section.locator('.pics-main img').count(), 0, 'a late answer is not used');
    await page.fill('textarea[name=body]', 'Stir.');
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [post] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal('image' in post.body, false);
    assert.equal('metadata' in post.body, false);
  }));

test('editor: any main picture can be replaced by one made by AI from the form as it is now; the new one keeps the mark', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/r/bread/edit' }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    const again = section.getByRole('button', { name: 'Replace the main picture with one made by AI' });
    await section.getByRole('button', { name: 'Create with AI' }).click();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    const first = [...stub.pendingImages.keys()][0];
    await page.getByRole('button', { name: 'Save changes' }).click();
    await waitForRequests(stub, 'PUT', '/api/recipes/' + BREAD);
    await page.locator('.recipe-hero-ai').waitFor();
    // a loaded picture made by AI offers it, beside Replace and Remove
    await page.evaluate(() => { location.hash = '#/r/bread/edit'; });
    await section.getByText('Picture made by AI').waitFor();
    assert.equal(await again.textContent(), 'Replace with AI');
    assert.equal(await section.getByRole('button', { name: 'Replace the main picture', exact: true }).count(), 1);
    assert.equal(await section.getByRole('button', { name: 'Remove the main picture' }).count(), 1);
    // the edited form goes into the draft
    await page.fill('input[name=title]', 'Rye Bread');
    const release = stub.holdImageGen();
    await again.click();
    await section.locator('.gen-wait').waitFor();
    assert.equal(await active(page), 'Cancel making the picture');
    release();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    assert.equal(gens(stub).length, 2);
    assert.equal(gens(stub)[1].body.draft.title, 'Rye Bread');
    assert.match(gens(stub)[1].body.draft.body, /^Mix @flour\{500%g\}/);
    const second = [...stub.pendingImages.keys()][1];
    assert.notEqual(second, first);
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), '/' + second.replace(/\.jpg$/, '.thumb.jpg'));
    await section.getByText('Picture made by AI').waitFor();
    assert.equal(await active(page), 'Replace the main picture with one made by AI');
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put = (await waitForRequests(stub, 'PUT', '/api/recipes/' + BREAD, 2))[1];
    assert.match(put.body.cook, new RegExp(`\\n>> image: ${second}\\n>> image_generated: true\\n\\nMix`));
    // a picture added by hand offers it too
    await page.getByRole('heading', { name: 'Rye Bread', level: 1 }).waitFor();
    await page.evaluate(() => { location.hash = '#/r/bread/edit'; });
    await section.getByText('Picture made by AI').waitFor();
    await choose(page, section.getByRole('button', { name: 'Replace the main picture', exact: true }), await pictureFile(page, 600, 400));
    await page.waitForFunction(() => !document.querySelector('.pics-main .pics-progress') && document.querySelector('[aria-label="Replace the main picture"]'));
    assert.equal(await again.count(), 1);
    assert.equal(gens(stub).length, 2);
  }));

test('editor: a refused key says so under the main picture, without Try again, and the old picture is still there', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/new/type', allowHttp: [502] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await page.fill('input[name=title]', 'Soup');
    // no picture yet: no sentence about an old one
    stub.genNext.push(KEY_REFUSED);
    await section.getByRole('button', { name: 'Create with AI' }).click();
    const alert = section.locator('.gen-problem[role=alert]');
    await alert.getByText(KEY_TITLE).waitFor();
    assert.equal(await alert.locator('.banner-msg').textContent(), `${KEY_MSG} You can also add a picture yourself.`);
    assert.equal(await alert.getByRole('button', { name: 'Try again' }).count(), 0);
    assert.equal(await active(page), 'Add a picture yourself');
    await nearMainPicture(page, section);
    // with a picture: replacing it fails the same way, and the old picture is still here
    await section.getByRole('button', { name: 'Create with AI' }).click();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    const src = await section.locator('.pics-main img').getAttribute('src');
    stub.genNext.push(KEY_REFUSED);
    await section.getByRole('button', { name: 'Replace the main picture with one made by AI' }).click();
    await alert.getByText(KEY_TITLE).waitFor();
    assert.equal(await alert.locator('.banner-msg').textContent(), `${KEY_MSG} You can also add a picture yourself. ${KEPT}`);
    assert.equal(await alert.getByRole('button', { name: 'Try again' }).count(), 0);
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), src);
    await nearMainPicture(page, section);
  }));

test('editor: when making a new picture fails or is cancelled, the old picture made by AI stays', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/new/type', allowHttp: [502] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    const again = section.getByRole('button', { name: 'Replace the main picture with one made by AI' });
    await page.fill('input[name=title]', 'Soup');
    await page.fill('textarea[name=body]', 'Stir @leeks{2}.');
    await section.getByRole('button', { name: 'Create with AI' }).click();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    const first = [...stub.pendingImages.keys()][0];
    const src = '/' + first.replace(/\.jpg$/, '.thumb.jpg');
    // a failure: the error with its next steps, the old picture still in place
    stub.genNext.push({ status: 502, body: { error: { code: 'upstream', message: 'model failed' } } });
    await again.click();
    const alert = section.locator('.gen-problem[role=alert]');
    await alert.getByText('The picture could not be made').waitFor();
    assert.equal(await active(page), 'Try again');
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), src);
    await section.getByText('Picture made by AI').waitFor();
    await nearMainPicture(page, section);
    assert.match(await alert.locator('.banner-msg').textContent(), /did not send back a picture \(it failed or took too long\)\. Try again in a few minutes\. You can also add a picture yourself\. Your old picture is still here\.$/);
    // Try again, then Cancel by keyboard: the old picture comes back and the focus goes to the button
    const release = stub.holdImageGen();
    await alert.getByRole('button', { name: 'Try again' }).click();
    await section.locator('.gen-wait').waitFor();
    assert.equal(await section.locator('.gen-problem').count(), 0, 'the error went with the new try');
    assert.equal(await active(page), 'Cancel making the picture');
    await page.keyboard.press('Enter');
    await again.waitFor();
    assert.equal(await active(page), 'Replace the main picture with one made by AI');
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), src);
    await section.getByText('Picture made by AI').waitFor();
    await cancelled(stub, 2);
    release();
    await page.waitForTimeout(100);
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), src, 'a late answer is not used');
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [post] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal(post.body.image, first);
    assert.deepEqual(post.body.metadata, { image_generated: true });
  }));

test('editor: a failed "Replace with AI" shows its error right under the picture, in view, and it goes when the picture is replaced or removed', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/new/type', allowHttp: [502], viewport: { width: 800, height: 600 } }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    const again = section.getByRole('button', { name: 'Replace the main picture with one made by AI' });
    const alert = section.locator('.gen-problem[role=alert]');
    await page.fill('input[name=title]', 'Soup');
    await section.getByRole('button', { name: 'Create with AI' }).click();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    const src = await section.locator('.pics-main img').getAttribute('src');
    // the button just above the save bar: the error under it starts out of view
    const fail = async () => {
      await again.evaluate((b) => {
        const bar = document.querySelector('.editor-bar').getBoundingClientRect().top;
        window.scrollBy(0, b.getBoundingClientRect().bottom - bar + 8);
      });
      stub.genNext.push({ status: 502, body: { error: { code: 'upstream', message: 'model failed' } } });
      await again.click();
      await alert.waitFor();
    };
    await fail();
    assert.equal(await active(page), 'Try again');
    await nearMainPicture(page, section);
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), src, 'the old picture is shown again');
    assert.match(await alert.textContent(), new RegExp(KEPT.replace(/\./g, '\\.')));
    assert.equal(await inView(alert), true, 'scrolled into view');
    assert.equal(await again.isEnabled(), true, 'Replace with AI can be pressed again');
    // replaced by hand: the error goes
    await choose(page, section.getByRole('button', { name: 'Replace the main picture', exact: true }), await pictureFile(page, 600, 400));
    await page.waitForFunction(() => !document.querySelector('.pics-main .pics-progress') && document.querySelector('[aria-label="Replace the main picture"]'));
    assert.equal(await alert.count(), 0, 'gone once the picture is replaced');
    // fails again, then removed by hand: the error goes
    await fail();
    await nearMainPicture(page, section);
    await section.getByRole('button', { name: 'Remove the main picture' }).click();
    await section.getByRole('button', { name: 'Create with AI' }).waitFor();
    assert.equal(await alert.count(), 0, 'gone once the picture is removed');
    assert.equal(await section.locator('.pics-msg').textContent(), '');
  }));

test('editor: polls that do not get through do not lose the picture; the waiting box says so meanwhile', () =>
  withPage({ login: 'alice', stub: { imageGen: true }, hash: '#/r/bread/edit', clock: true, allowConsole: [/net::ERR_/] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    const release = stub.holdImageGen();
    stub.genMaxWait = 0;
    stub.failGenPolls(4, 'network');
    await section.getByRole('button', { name: 'Create with AI' }).click();
    const lost = section.locator('.pics-main .gen-lost');
    await section.locator('.gen-wait').waitFor();
    await runUntil(page, () => lost.isVisible(), 'the connection-lost line');
    await runUntil(page, () => lost.isHidden(), 'the line to go');
    release();
    await runUntil(page, () => section.locator('.pics-main .pic').isVisible(), 'the picture');
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    assert.equal(gens(stub).length, 1);
    assert.equal(stub.requests('DELETE').length, 0);
    assert.equal(await section.locator('.gen-problem').count(), 0);
  }));

// ---- cooktext ----------------------------------------------------------------------------------

test('cooktext: withMainPicture adds image and image_generated losslessly to front matter, ">>" lines and files without a header', () =>
  withPage({}, async ({ page }) => {
    const A = PIC.pic('pasta'), B = PIC.pic('bread');
    const out = await page.evaluate(async ([A, B]) => {
      const { withMainPicture, readGeneratedFlag, patchCookSource, splitCook } = await import('/assets/js/core/cooktext.js');
      const yaml = '---\ntitle: X  # the name\ntags:\n  - a\n# a comment\nx-other: "1"\n---\n\n\nStep one.\n\nStep two.\n';
      const legacy = '>> title: X\n>> servings: 2\n\nStep one.\n>> tags: late\n';
      const none = 'Step one.\n\nStep two.\n';
      const withImage = `---\ntitle: X\nimage: ${A}\nx-other: 1\n---\n\nStep.\n`;
      const crlfLess = '---\ntitle: X\nimage_generated: false\n---\n\nStep.\n';
      return {
        yaml: withMainPicture(yaml, A, { generated: true }),
        legacy: withMainPicture(legacy, A, { generated: true }),
        none: withMainPicture(none, A, { generated: true }),
        plain: withMainPicture(none, A),
        replace: withMainPicture(withImage, B, { generated: true }),
        stale: withMainPicture(crlfLess, A, { generated: true }),
        unmark: patchCookSource(withMainPicture(withImage, B, { generated: true }), 'Step.\n', { image_generated: '' }).text,
        flags: [readGeneratedFlag(withMainPicture(yaml, A, { generated: true })), readGeneratedFlag(withMainPicture(legacy, A, { generated: true })),
          readGeneratedFlag(none), readGeneratedFlag(crlfLess), readGeneratedFlag('---\nimage_generated: "True"\n---\n\nx\n'), readGeneratedFlag('---\nimage_generated: yes # ai\n---\n\nx\n')],
        same: withMainPicture(yaml, A, { generated: true }).endsWith('---\n\n\nStep one.\n\nStep two.\n') && splitCook(yaml) === 'Step one.\n\nStep two.\n',
      };
    }, [A, B]);
    assert.equal(out.yaml, `---\ntitle: X  # the name\ntags:\n  - a\n# a comment\nx-other: "1"\nimage: ${A}\nimage_generated: true\n---\n\n\nStep one.\n\nStep two.\n`);
    assert.equal(out.legacy, `>> title: X\n>> servings: 2\n>> image: ${A}\n>> image_generated: true\n\nStep one.\n>> tags: late\n`);
    assert.equal(out.none, `---\nimage: ${A}\nimage_generated: true\n---\n\nStep one.\n\nStep two.\n`);
    assert.equal(out.plain, `---\nimage: ${A}\n---\n\nStep one.\n\nStep two.\n`);
    // an existing image is replaced in place and the mark goes right after it, not at the end
    assert.equal(out.replace, `---\ntitle: X\nimage: ${B}\nimage_generated: true\nx-other: 1\n---\n\nStep.\n`);
    assert.equal(out.stale, `---\ntitle: X\nimage_generated: true\nimage: ${A}\n---\n\nStep.\n`);
    assert.equal(out.unmark, `---\ntitle: X\nimage: ${B}\nx-other: 1\n---\n\nStep.\n`);
    assert.deepEqual(out.flags, ['true', 'true', '', '', 'true', 'true']);
    assert.equal(out.same, true);
  }));

// ---- the stub follows the contract ------------------------------------------------------------------
