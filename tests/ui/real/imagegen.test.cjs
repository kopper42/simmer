'use strict';
// "Create a picture with AI" (docs/IMAGES.md, "Pictures made by AI") in a real browser against the REAL server
// (examples/ui_server.rs started with `--image-gen sd-test`): the server's real image client calls
// a stand-in OpenAI images service that this test runs (lib/image-service.cjs: a drawn PNG as
// `b64_json`, a holdable gate, failure modes). The text model is not reachable in the harness, so
// the server's template prompt is used (asserted). Commits, files and the pending area are checked
// through the harness's Git helpers (/__test/git/*, /__test/pending). The picture is made by a job:
// POST /api/images/generate answers 202 with its id, the page follows it with
// GET /api/images/generate/{job}?wait=N and cancels it with DELETE; a reload of the recipe page
// follows the same job again.
const { test, after } = require('node:test');
const { withRealPage, closeBrowser, available, assert } = require('../lib/real-server.cjs');
const { startImageService } = require('../lib/image-service.cjs');
after(closeBrowser);

const skip = available() ? false : 'dev/cargo.sh not found (set RECIPE_CARGO)';
const PATH_RE = /^images\/([0-9a-f]{2})\/([0-9a-f]{64})\.jpg$/;
const GEN_ARGS = ['--image-gen', 'sd-test', '--image-gen-timeout', '60'];

// ---- helpers ------------------------------------------------------------------------------------

const git = (server) => ({
  log: async () => (await (await fetch(server.url + '/__test/git/log')).json()).commits,
  show: async (p) => { const r = await fetch(server.url + `/__test/git/show?path=${encodeURIComponent(p)}`); return r.ok ? r.text() : null; },
  pending: async () => (await (await fetch(server.url + '/__test/pending')).json()).files,
});
const thumbOf = (p) => p.replace(/\.jpg$/, '.thumb.jpg');
const base = (p) => p.split('/').pop();
const files = (commit) => commit.files.map((f) => `${f.status} ${f.path}`).sort();
const JOB_RE = /^\/api\/images\/generate\/([0-9a-f]{32})$/;
/**
 * Record how every picture the page asks for ends, in order: `{ kind: 'done', status: 200, body:
 * picture }` from the poll that saw the job done, `{ kind: 'failed', status, body: { error } }` from
 * one that saw it failed (the job's error status), `{ kind: 'refused', status, body }` for a start
 * the server refused at once. `out.starts` holds the POST answers, `out.polls` the job polls and
 * `out.deletes` the DELETEs (`{ path, status }`).
 */
function recordGenerations(page) {
  const out = [];
  out.starts = []; out.polls = []; out.deletes = [];
  page.on('response', async (resp) => {
    const method = resp.request().method();
    const path = new URL(resp.url()).pathname;
    if (method === 'DELETE' && JOB_RE.test(path)) { out.deletes.push({ path, status: resp.status() }); return; }
    const start = method === 'POST' && path === '/api/images/generate';
    const poll = method === 'GET' && JOB_RE.test(path);
    if (!start && !poll) return;
    let body = null; try { body = await resp.json(); } catch {}
    if (start) {
      out.starts.push({ status: resp.status(), body });
      if (resp.status() !== 202) out.push({ kind: 'refused', status: resp.status(), body });
      return;
    }
    out.polls.push({ path, query: new URL(resp.url()).search, status: resp.status(), body });
    if (resp.status() === 200 && body && body.state === 'done') out.push({ kind: 'done', status: 200, body: body.picture });
    if (resp.status() === 200 && body && body.state === 'failed') out.push({ kind: 'failed', status: body.error.status, body: { error: body.error } });
  });
  return out;
}
const detail = async (page, id) => (await page.request.get('/api/recipes/' + encodeURIComponent(id))).json();
async function ready(page) {
  await page.waitForFunction(() => document.documentElement.dataset.ready === 'true' && document.querySelector('#account')?.dataset.user === 'alice');
}
async function go(page, hash, heading) {
  await page.evaluate((h) => { location.hash = h; }, hash);
  if (heading) await page.getByRole('heading', { name: heading, level: 1 }).waitFor();
}
const offer = (page) => page.getByRole('button', { name: 'Create a picture with AI' });
const pics = (page) => page.getByRole('region', { name: 'Pictures' });
/** The prompt the server builds without a text model (src/imagegen.rs template_prompt). */
const template = (title, ings) => `A plate of ${title}, made with ${ings.join(', ')}. Food photography, natural light, no text.`;
/** The exact request the image client must send (contract section 2). */
function assertImageRequest(body, prompt) {
  assert.deepEqual(Object.keys(body).sort(), ['model', 'n', 'prompt', 'response_format', 'size']);
  assert.deepEqual(body, { model: 'sd-test', prompt, n: 1, size: '1024x1024', response_format: 'b64_json' });
}
async function pictureFile(page, w, h) {
  const b64 = await page.evaluate(([w, h]) => {
    const c = document.createElement('canvas'); c.width = w; c.height = h;
    const g = c.getContext('2d'); g.fillStyle = '#c84'; g.fillRect(0, 0, w, h); g.fillStyle = '#37a'; g.fillRect(10, 10, w / 2, h / 3);
    return c.toDataURL('image/jpeg', 0.9).split(',')[1];
  }, [w, h]);
  return { name: 'photo.jpg', mimeType: 'image/jpeg', buffer: Buffer.from(b64, 'base64') };
}
async function choose(page, button, f) {
  const [fc] = await Promise.all([page.waitForEvent('filechooser'), button.click()]);
  await fc.setFiles(f);
}

// ---- the recipe page ----------------------------------------------------------------------------

test('recipe page: create → waiting → dialog → Try again → Use this picture: one commit with the recipe and picture, labelled, kept after a reload, thumbnail on home; `>>` recipes too', { skip, timeout: 300000 }, () => {
  let svc;
  return withRealPage({ timeout: 30000, serverArgs: GEN_ARGS, before: (s) => { svc = startImageService(s); } }, async ({ page, server, writes }) => {
    const G = git(server);
    const gens = recordGenerations(page);
    const seed = await G.log();
    assert.equal(seed.length, 1);
    const me = await (await page.request.get('/api/me')).json();
    assert.equal(me.images.generate, true);

    // ---- YAML front matter: Garlic Pasta ----
    await go(page, '#/r/garlic-pasta', 'Garlic Pasta');
    await page.getByText('No picture yet').waitFor();
    let release = svc.hold();
    await offer(page).click();
    const box = page.locator('.recipe-gen');
    await box.locator('.gen-wait').waitFor();
    await box.getByText('This can take a minute or two.', { exact: false }).waitFor();
    await box.getByRole('button', { name: 'Cancel making the picture' }).waitFor();
    await svc.waitFor(1);
    // the server sent the contract's request with the template prompt (no text model here)
    assertImageRequest(svc.requests[0], template('Garlic Pasta', ['olive oil', 'garlic', 'spaghetti']));
    // the elapsed time moves while it waits
    await page.waitForFunction(() => document.querySelector('.gen-clock')?.textContent === '0:01', null, { timeout: 5000 });
    release();
    const dlg = page.getByRole('dialog', { name: 'A picture for “Garlic Pasta”' });
    await dlg.locator('.gen-pic.is-loaded').waitFor();
    assert.equal(gens.length, 1);
    assert.equal(gens[0].kind, 'done');
    assert.equal(gens.starts[0].status, 202);
    assert.match(gens.starts[0].body.job, /^[0-9a-f]{32}$/);
    assert.deepEqual([gens.starts[0].body.state, gens.starts[0].body.elapsed_secs], ['running', 0]);
    // the page followed that job, each poll waiting on the server
    assert.ok(gens.polls.length >= 1);
    assert.ok(gens.polls.every((x) => x.path === '/api/images/generate/' + gens.starts[0].body.job && x.query === '?wait=10'));
    const g1 = gens[0].body;
    assert.match(g1.path, PATH_RE);
    assert.deepEqual([g1.thumb, g1.generated, g1.pending, g1.model, g1.width, g1.height], [thumbOf(g1.path), true, true, 'sd-test', 768, 512]);
    assert.equal(g1.prompt, svc.requests[0].prompt);
    assert.equal(await dlg.locator('.gen-pic img').getAttribute('src'), '/' + g1.path);
    await dlg.getByText('Made by AI; it shows what the dish might look like, not your cooking.').waitFor();
    // the picture really decodes in the browser at the server's size
    await page.waitForFunction(() => { const i = document.querySelector('.gen-pic img'); return i && i.complete && i.naturalWidth === 768; });
    assert.deepEqual((await G.pending()).sort(), [base(g1.path), base(g1.thumb)].sort(), 'pending, nothing committed');
    assert.equal((await G.log()).length, 1);

    // Try again: a second request, the dialog waits in place, then shows the new picture
    release = svc.hold();
    await dlg.getByRole('button', { name: 'Try again' }).click();
    await dlg.locator('.gen-wait').waitFor();
    await svc.waitFor(2);
    release();
    await page.waitForFunction((p) => { const i = document.querySelector('.gen-dialog .gen-pic.is-loaded img'); return !!i && i.getAttribute('src') !== '/' + p; }, g1.path);
    assert.equal(gens.length, 2);
    const g2 = gens[1].body;
    assert.notEqual(g2.path, g1.path, 'a different picture');
    assert.equal(await dlg.locator('.gen-pic img').getAttribute('src'), '/' + g2.path);

    // Use this picture: a whole-file update through the normal write path
    await dlg.getByRole('button', { name: 'Use this picture' }).click();
    const hero = page.locator('.recipe-hero');
    await hero.locator('.pic.is-loaded').waitFor();
    await dlg.waitFor({ state: 'detached' });
    const puts = writes.filter((w) => w.method === 'PUT');
    assert.equal(puts.length, 1);
    const put = puts[0];
    assert.equal(put.path, '/api/recipes/' + (await detail(page, 'garlic-pasta')).id);
    assert.deepEqual(Object.keys(put.body).sort(), ['cook', 'expected_revision']);
    assert.equal(put.status, 200, JSON.stringify(put.response));
    assert.match(put.headers['idempotency-key'], /^[0-9a-f-]{36}$/);
    assert.ok(put.headers['if-match']);
    assert.equal(put.response.outcome, 'saved_indexed');
    // one commit: the recipe and the kept picture with its thumbnail; the first picture is not in it
    let log = await G.log();
    assert.equal(log.length, 2);
    assert.deepEqual(files(log[0]), [`A ${g2.path}`, `A ${g2.thumb}`, 'M garlic-pasta.cook'].sort());
    const text = await G.show('garlic-pasta.cook');
    assert.match(text, new RegExp(`\\nx-origin: family notebook\\nimage: ${g2.path}\\nimage_generated: true\\n---\\n`));
    // the kept picture left the pending area; the one not used stays there until it expires
    for (let i = 0; i < 50 && (await G.pending()).includes(base(g2.path)); i++) await page.waitForTimeout(100);
    assert.deepEqual((await G.pending()).sort(), [base(g1.path), base(g1.thumb)].sort());
    // the page shows it, labelled, from the server's real answer
    assert.equal(await hero.locator('.recipe-hero-btn img').getAttribute('src'), '/' + g2.path);
    assert.equal(await hero.locator('.recipe-hero-ai').textContent(), 'Picture made by AI');
    assert.equal(await offer(page).count(), 0);
    await page.locator('.toast', { hasText: 'The picture is on the recipe now.' }).waitFor();
    const imgDetail = (await detail(page, 'garlic-pasta')).image;
    assert.match(imgDetail.thumb_url, new RegExp(`^/${g2.thumb.replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
    assert.deepEqual({ ...imgDetail, thumb_url: '/' + g2.thumb }, { path: g2.path, url: '/' + g2.path, thumb_url: '/' + g2.thumb, width: 768, height: 512, generated: true });
    // ... and after a reload
    await page.reload(); await ready(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await page.locator('.recipe-hero .pic.is-loaded').waitFor();
    assert.equal(await page.locator('.recipe-hero-ai').textContent(), 'Picture made by AI');
    assert.equal(await offer(page).count(), 0);
    // the lightbox labels it too
    await page.getByRole('button', { name: 'Garlic Pasta, show larger' }).click();
    const lb = page.getByRole('dialog', { name: 'Garlic Pasta' });
    await lb.getByText('Picture made by AI').waitFor();
    await page.keyboard.press('Escape');
    await lb.waitFor({ state: 'detached' });
    // home: the card shows the thumbnail (no AI label on cards)
    await go(page, '#/');
    const card = page.locator('.recipe-card', { hasText: 'Garlic Pasta' });
    await card.locator('.recipe-card-media img').waitFor();
    assert.match(await card.locator('.recipe-card-media img').getAttribute('src'), new RegExp(`^/${g2.thumb.replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
    await page.waitForFunction(() => [...document.querySelectorAll('.recipe-card-media img')].every((i) => i.complete && i.naturalWidth > 0));

    // ---- `>>` metadata: Bread, kept at once ----
    await go(page, '#/r/bread', 'Bread');
    await offer(page).click();
    const dlg2 = page.getByRole('dialog', { name: 'A picture for “Bread”' });
    await dlg2.locator('.gen-pic.is-loaded').waitFor();
    assertImageRequest(svc.requests[2], template('Bread', ['flour', 'yeast']));
    const g3 = gens[2].body;
    await dlg2.getByRole('button', { name: 'Use this picture' }).click();
    await page.locator('.recipe-hero .pic.is-loaded').waitFor();
    log = await G.log();
    assert.equal(log.length, 3);
    assert.deepEqual(files(log[0]), [`A ${g3.path}`, `A ${g3.thumb}`, 'M bread.cook'].sort());
    assert.equal(await G.show('bread.cook'), `>> title: Bread\n>> servings: 2\n>> tags: baking\n>> image: ${g3.path}\n>> image_generated: true\n\nMix @flour{500%g}, @water{350%ml}, @yeast{7%g} and @salt{10%g}.\n\nDust the counter with @flour{20%g} and knead for ~{10%minutes}.\n`);
    assert.equal((await detail(page, 'bread')).image.generated, true);
    assert.equal(await page.locator('.recipe-hero-ai').textContent(), 'Picture made by AI');
    svc.stop();
  });
});

test('recipe page: a reload while the picture is being made follows the same job; the result opens when it is done; a dropped connection does not lose it', { skip, timeout: 300000 }, () => {
  let svc;
  return withRealPage({ timeout: 30000, serverArgs: GEN_ARGS, allowConsole: [/net::ERR_/], before: (s) => { svc = startImageService(s); } }, async ({ page, server }) => {
    const G = git(server);
    const gens = recordGenerations(page);
    await go(page, '#/r/garlic-pasta', 'Garlic Pasta');
    const release = svc.hold();
    await offer(page).click();
    const box = page.locator('.recipe-gen');
    await box.locator('.gen-wait').waitFor();
    await svc.waitFor(1);
    const job = gens.starts[0].body.job;
    await page.waitForFunction(() => document.querySelector('.gen-clock')?.textContent === '0:02', null, { timeout: 10000 });
    await page.reload(); await ready(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    // waiting again, for the same job, with its real age on the clock
    await box.locator('.gen-wait').waitFor();
    await page.waitForFunction(() => { const t = document.querySelector('.gen-clock')?.textContent || ''; return /^0:0[2-9]$/.test(t); }, null, { timeout: 10000 });
    assert.equal(gens.starts.length, 1, 'no second picture asked for');
    assert.deepEqual(gens.deletes, [], 'the reload did not cancel the job');
    assert.equal(svc.requests.length, 1);
    // the connection drops for a moment: the polls fail, the picture is not lost
    await page.route(/\/api\/images\/generate\/[0-9a-f]{32}/, (route) => route.abort('internetdisconnected'));
    await box.locator('.gen-lost').waitFor({ timeout: 20000 });
    await page.unroute(/\/api\/images\/generate\/[0-9a-f]{32}/);
    await box.locator('.gen-lost').waitFor({ state: 'hidden', timeout: 20000 });
    release();
    const dlg = page.getByRole('dialog', { name: 'A picture for “Garlic Pasta”' });
    await dlg.locator('.gen-pic.is-loaded').waitFor();
    assert.ok(gens.polls.some((x) => x.path === '/api/images/generate/' + job && x.query === ''), 'the first poll after the reload answered at once');
    assert.equal(gens.at(-1).kind, 'done');
    assert.equal(await dlg.locator('.gen-pic img').getAttribute('src'), '/' + gens.at(-1).body.path);
    assert.equal(await page.evaluate(() => sessionStorage.getItem('simmer-picture-job')), null);
    await dlg.getByRole('button', { name: 'Cancel', exact: true }).click();
    assert.equal((await G.log()).length, 1, 'nothing committed');
    svc.stop();
  });
});

// ---- the editor ---------------------------------------------------------------------------------

test('editor: new recipe → Create with AI → save: one commit with image_generated; replacing it by an upload removes the key (and the AI picture)', { skip, timeout: 300000 }, () => {
  let svc;
  return withRealPage({ timeout: 30000, serverArgs: GEN_ARGS, before: (s) => { svc = startImageService(s); } }, async ({ page, server, writes }) => {
    const G = git(server);
    const gens = recordGenerations(page);
    await go(page, '#/new/type');
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    await page.fill('input[name=title]', 'Plum Cake');
    await page.fill('input[name=description]', 'Soft and sticky.');
    await page.fill('textarea[name=body]', 'Halve @plums{6}.\n\nBake with @flour{200%g} and @sugar{100%g} for ~{40%minutes}.');
    const section = pics(page);
    const release = svc.hold();
    await section.getByRole('button', { name: 'Create with AI' }).click();
    await section.locator('.gen-wait').waitFor();
    await svc.waitFor(1);
    // a draft: the server read the editor's fields (template prompt from the parsed body)
    assertImageRequest(svc.requests[0], template('Plum Cake', ['plums', 'flour', 'sugar']));
    release();
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    const g = gens[0].body;
    assert.equal(gens[0].kind, 'done');
    assert.equal(gens.starts[0].status, 202);
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), '/' + g.thumb);
    await section.getByText('Picture made by AI').waitFor();
    await page.getByRole('region', { name: 'Preview' }).locator('.preview-hero img').waitFor();
    await page.getByRole('button', { name: 'Save recipe' }).click();
    await page.getByRole('heading', { name: 'Plum Cake', level: 1 }).waitFor();
    const post = writes.find((w) => w.method === 'POST' && w.path === '/api/recipes');
    assert.equal(post.status, 201);
    assert.equal(post.body.image, g.path);
    assert.deepEqual(post.body.metadata, { image_generated: true });
    let log = await G.log();
    assert.equal(log.length, 2, 'the seed and one commit');
    assert.deepEqual(files(log[0]), [`A ${g.path}`, `A ${g.thumb}`, 'A plum-cake.cook'].sort());
    let text = await G.show('plum-cake.cook');
    // the key is a YAML boolean right after `image:`
    assert.match(text, new RegExp(`\\nimage: ${g.path}\\nimage_generated: true\\n`));
    await page.locator('.recipe-hero .pic.is-loaded').waitFor();
    assert.equal(await page.locator('.recipe-hero-ai').textContent(), 'Picture made by AI');
    const id = post.response.id;
    assert.equal((await detail(page, id)).image.generated, true);

    // edit: the mark is shown; replacing the picture by an upload removes it
    await go(page, `#/r/${id}/edit`);
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    await section.getByText('Picture made by AI').waitFor();
    await choose(page, section.getByRole('button', { name: 'Replace the main picture', exact: true }), await pictureFile(page, 900, 600));
    await page.waitForFunction(() => !document.querySelector('.pics-main .pics-progress') && document.querySelector('[aria-label="Replace the main picture"]'));
    assert.equal(await section.getByText('Picture made by AI').count(), 0);
    await page.getByRole('button', { name: 'Save changes' }).click();
    await page.getByRole('heading', { name: 'Plum Cake', level: 1 }).waitFor();
    await page.locator('.recipe-hero .pic.is-loaded').waitFor();
    const put = writes.find((w) => w.method === 'PUT');
    assert.equal(put.status, 200, JSON.stringify(put.response));
    text = await G.show('plum-cake.cook');
    assert.doesNotMatch(text, /image_generated/);
    const up = text.match(/\nimage: (\S+)\n/)[1];
    assert.notEqual(up, g.path);
    log = await G.log();
    assert.equal(log.length, 3);
    // one commit: the recipe, the upload added, the AI picture (no longer referenced) removed
    assert.deepEqual(files(log[0]), [`A ${up}`, `A ${thumbOf(up)}`, `D ${g.path}`, `D ${g.thumb}`, 'M plum-cake.cook'].sort());
    assert.equal(await page.locator('.recipe-hero-ai').count(), 0);
    assert.equal((await detail(page, id)).image.generated, undefined);
    svc.stop();
  });
});

// ---- capability off -----------------------------------------------------------------------------

// ---- failures and cancel ------------------------------------------------------------------------

test('service failure, not a picture, busy and cancel: plain messages, nothing committed, nothing left pending', { skip, timeout: 300000 }, () => {
  let svc;
  return withRealPage({ timeout: 30000, serverArgs: GEN_ARGS, allowHttp: [502, 429, 404], before: (s) => { svc = startImageService(s); } }, async ({ page, server }) => {
    const G = git(server);
    const gens = recordGenerations(page);
    await go(page, '#/r/garlic-pasta', 'Garlic Pasta');
    const box = page.locator('.recipe-gen');
    const alert = box.locator('.gen-problem[role=alert]');

    // the image service fails (500): the job ends failed with 502 bad_gateway, a plain message with Try again
    svc.mode = 'error';
    await offer(page).click();
    await alert.waitFor();
    assert.deepEqual(gens.map((x) => [x.status, x.body.error.code]), [[502, 'bad_gateway']]);
    assert.equal(await alert.locator('.banner-title').textContent(), 'The picture could not be made');
    await alert.getByText('The picture-making AI did not send back a picture', { exact: false }).waitFor();
    assert.doesNotMatch(await alert.textContent(), /CUDA|500|stand-in/, 'no service detail on the page');
    assert.equal(await box.getByRole('link', { name: 'Add a picture yourself' }).count(), 1);
    // it answers with something that is not a picture: the same, through Try again
    svc.mode = 'not_a_picture';
    await alert.getByRole('button', { name: 'Try again' }).click();
    await svc.waitFor(2);
    for (let i = 0; i < 100 && gens.length < 2; i++) await page.waitForTimeout(50);
    await alert.waitFor();
    assert.deepEqual(gens.map((x) => x.status), [502, 502]);
    assert.equal((await G.log()).length, 1, 'nothing committed');
    assert.deepEqual(await G.pending(), [], 'nothing stored');

    // busy: another generation is running (an API client), the page says so
    svc.mode = 'ok';
    const release = svc.hold();
    const csrf = (await (await page.request.get('/api/me')).json()).csrf;
    const other = await page.request.post('/api/images/generate', { data: { recipe: 'bread' }, headers: { 'x-csrf-token': csrf } });
    assert.equal(other.status(), 202);
    const otherJob = (await other.json()).job;
    await svc.waitFor(3);
    await page.reload(); await ready(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await offer(page).click();
    await alert.waitFor();
    await alert.getByText('The picture-making AI is busy').waitFor();
    assert.equal(gens.at(-1).status, 429);
    assert.equal(gens.at(-1).body.error.code, 'busy');
    release();
    const otherEnd = await page.request.get('/api/images/generate/' + otherJob + '?wait=20', { timeout: 60000 });
    assert.equal(otherEnd.status(), 200);
    assert.equal((await otherEnd.json()).state, 'done');
    const strayPending = await G.pending(); // the API client's picture (not the page's)
    assert.equal(strayPending.length, 2);

    // cancel while waiting: the page sends DELETE for the job, no picture is kept, nothing is committed
    await page.reload(); await ready(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const release2 = svc.hold();
    await offer(page).click();
    await box.locator('.gen-wait').waitFor();
    await svc.waitFor(4);
    await box.getByRole('button', { name: 'Cancel making the picture' }).click();
    await offer(page).waitFor();
    await page.waitForFunction(() => document.activeElement?.textContent?.trim() === 'Create a picture with AI');
    assert.equal(await page.getByRole('dialog').count(), 0);
    const job4 = gens.starts.at(-1).body.job;
    for (let i = 0; i < 50 && !gens.deletes.length; i++) await page.waitForTimeout(100);
    assert.deepEqual(gens.deletes, [{ path: '/api/images/generate/' + job4, status: 204 }]);
    assert.equal((await page.request.get('/api/images/generate/' + job4)).status(), 404, 'the job is gone');
    // the server dropped the job: its request to the image service is gone, so the answer that
    // arrives later is not delivered or stored
    for (let i = 0; i < 50 && (await svc.open()).length; i++) await page.waitForTimeout(100);
    assert.deepEqual(await svc.open(), [], 'the server is no longer waiting for the image service');
    release2();
    for (let i = 0; i < 50 && svc.replies.length < 4; i++) await page.waitForTimeout(100);
    assert.equal(svc.replies.at(-1).delivered, false, 'the late answer had no one to go to');
    await page.waitForTimeout(500);
    assert.deepEqual(await G.pending(), strayPending, 'no pending picture from the cancelled request');
    assert.equal((await G.log()).length, 1, 'nothing committed');
    // and the slot was freed: the next request is served at once
    await offer(page).click();
    await page.getByRole('dialog', { name: 'A picture for “Garlic Pasta”' }).locator('.gen-pic.is-loaded').waitFor();
    await page.getByRole('dialog').getByRole('button', { name: 'Cancel', exact: true }).click();
    await page.getByRole('dialog').waitFor({ state: 'detached' });
    assert.equal((await G.log()).length, 1, 'Cancel in the dialog saves nothing');
    svc.stop();
  });
});
