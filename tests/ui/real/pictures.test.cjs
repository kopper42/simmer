'use strict';
// Recipe pictures (docs/IMAGES.md) in a real browser against the REAL
// server (examples/ui_server.rs): uploads prepared in the page, saved in the same commit as the
// recipe, shown on every screen from the server's real responses, edited, removed from the
// repository when nothing references them, retried saves, the real 413, the picture headers, the
// `>>` and YAML styles read back by the real parser, and a URL draft with a picture. The
// repository is checked through the harness's Git helpers (/__test/git/*), never faked.
const { test, after } = require('node:test');
const { withRealPage, closeBrowser, available, assert } = require('../lib/real-server.cjs');
after(closeBrowser);

const skip = available() ? false : 'dev/cargo.sh not found (set RECIPE_CARGO)';
const PATH_RE = /^images\/([0-9a-f]{2})\/([0-9a-f]{64})\.(jpg|png|webp)$/;

// ---- helpers ------------------------------------------------------------------------------------

/** A picture file drawn on a canvas in the page (`w`×`h`, JPEG or PNG). `seed` varies the content. */
async function pictureFile(page, w, h, { name = 'photo.jpg', type = 'image/jpeg', seed = 7, noise = false } = {}) {
  const b64 = await page.evaluate(([w, h, type, seed, noise]) => {
    const c = document.createElement('canvas'); c.width = w; c.height = h;
    const g = c.getContext('2d');
    let s = seed;
    const r = () => { s = (s * 16807) % 2147483647; return s / 2147483647; };
    if (noise) {
      // random pixels: a PNG that does not compress (for the size limit)
      const d = g.createImageData(w, h);
      for (let i = 0; i < d.data.length; i += 4) { d.data[i] = r() * 255; d.data[i + 1] = r() * 255; d.data[i + 2] = r() * 255; d.data[i + 3] = 255; }
      g.putImageData(d, 0, 0);
    } else {
      g.fillStyle = `hsl(${seed * 47 % 360},55%,62%)`; g.fillRect(0, 0, w, h);
      for (let i = 0; i < 300; i++) { g.fillStyle = `hsl(${Math.floor(r() * 360)},60%,${30 + r() * 40}%)`; g.beginPath(); g.arc(r() * w, r() * h, 5 + r() * 60, 0, 7); g.fill(); }
    }
    return c.toDataURL(type, 0.95).split(',')[1];
  }, [w, h, type, seed, noise]);
  return { name, mimeType: type, buffer: Buffer.from(b64, 'base64') };
}
/** Click `button` and give the file chooser it opens these files. */
async function choose(page, button, files) {
  const [fc] = await Promise.all([page.waitForEvent('filechooser'), button.click()]);
  await fc.setFiles(files);
}
/** Record every POST /api/images answer the page receives. */
function recordUploads(page) {
  const ups = [];
  page.on('response', async (resp) => {
    const u = new URL(resp.url());
    if (resp.request().method() !== 'POST' || u.pathname !== '/api/images') return;
    let body = null; try { body = await resp.json(); } catch {}
    ups.push({ status: resp.status(), body });
  });
  return ups;
}
const git = (server) => ({
  tree: async () => (await fetch(server.url + '/__test/git/tree')).json(),
  log: async () => (await (await fetch(server.url + '/__test/git/log')).json()).commits,
  show: async (p, rev = 'main') => { const r = await fetch(server.url + `/__test/git/show?path=${encodeURIComponent(p)}&rev=${rev}`); return r.ok ? r.text() : null; },
  pending: async () => (await (await fetch(server.url + '/__test/pending')).json()).files,
});
const thumbOf = (p) => p.replace(/\.(jpg|png|webp)$/, '.thumb.jpg');
const csrfOf = async (page) => (await (await page.request.get('/api/me')).json()).csrf;
const detail = async (page, id) => (await page.request.get('/api/recipes/' + encodeURIComponent(id))).json();
async function ready(page) {
  await page.waitForFunction(() => document.documentElement.dataset.ready === 'true' && document.querySelector('#account')?.dataset.user === 'alice');
}
async function reload(page) { await page.reload(); await ready(page); }
async function openEditor(page, ref) {
  await page.evaluate((r) => { location.hash = r ? `#/r/${r}/edit` : '#/new/type'; }, ref);
  await page.getByRole('heading', { name: ref ? 'Edit recipe' : 'New recipe' }).waitFor();
}
const pics = (page) => page.getByRole('region', { name: 'Pictures' });
const noUploadsRunning = (page) => page.waitForFunction(() => !document.querySelector('.pics-progress') && !document.querySelector('.pics-state.is-failed'));
/** Put the cursor at the end of `text` in the steps and add a step picture through the toolbar. */
async function addStepPicture(page, after, file) {
  const ta = page.locator('textarea[name=body]');
  await ta.evaluate((t, a) => { const i = t.value.indexOf(a) + a.length; t.focus(); t.setSelectionRange(i, i); }, after);
  const before = (await ta.inputValue()).match(/\[- image: /g)?.length || 0;
  await choose(page, page.getByRole('toolbar', { name: 'Insert into the steps' }).getByRole('button', { name: 'Picture' }), file);
  await page.waitForFunction((n) => (document.querySelector('textarea[name=body]').value.match(/\[- image: /g) || []).length === n + 1, before);
}
const added = (commit) => commit.files.filter((f) => f.status === 'A').map((f) => f.path).sort();
const deleted = (commit) => commit.files.filter((f) => f.status === 'D').map((f) => f.path).sort();
const modified = (commit) => commit.files.filter((f) => f.status === 'M').map((f) => f.path).sort();

// ---- the journey --------------------------------------------------------------------------------

test('journey: create with a main picture, two more and a step picture (one commit), every screen, edit, delete; shared pictures stay', { skip, timeout: 240000 }, () =>
  withRealPage({ timeout: 30000 }, async ({ page, server, writes }) => {
    const G = git(server);
    const ups = recordUploads(page);
    const seedHead = (await G.tree()).head;

    // ---- create ----
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Picture Soup');
    await page.fill('textarea[name=body]', 'Chop @onion{1}.\n\nSimmer @stock{1%l} for ~{20%minutes}.');
    await choose(page, pics(page).getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 1200, 800, { seed: 11 }));
    await pics(page).getByRole('button', { name: 'Replace the main picture' }).waitFor();
    await choose(page, pics(page).getByRole('button', { name: 'Add more pictures' }), [
      await pictureFile(page, 600, 600, { name: 'a.png', type: 'image/png', seed: 23 }),
      await pictureFile(page, 800, 600, { name: 'b.jpg', seed: 37 }),
    ]);
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 2);
    await addStepPicture(page, 'for ~{20%minutes}.', await pictureFile(page, 900, 700, { seed: 41 }));
    await noUploadsRunning(page);
    assert.deepEqual(ups.map((u) => [u.status, u.body.pending]), [[201, true], [201, true], [201, true], [201, true]]);
    const [M, A, B, S1] = [0, 1, 2, 3].map((i) => ups[i].body.path);
    // the more pictures uploaded in parallel: map them by type (the PNG is kept as PNG)
    const G1 = [A, B].find((p) => p.endsWith('.png')), G2 = [A, B].find((p) => p.endsWith('.jpg'));
    for (const u of ups) { assert.match(u.body.path, PATH_RE); assert.equal(u.body.thumb, thumbOf(u.body.path)); }
    // the editor's live preview shows the step picture from the server's real preview answer
    const pv = page.locator('.preview-box');
    await pv.locator('ol.steps > li').nth(1).locator('.step-pics img[alt="Step 2"]').waitFor();
    assert.equal(await pv.locator('.step-pics img').getAttribute('src'), '/' + thumbOf(S1));
    assert.equal(await pv.locator('ol.steps > li').nth(0).locator('.step-pics').count(), 0);
    assert.equal(await pv.locator('.preview-hero img').getAttribute('src'), '/' + M);
    // the token is not shown as text in the preview
    assert.doesNotMatch(await pv.locator('ol.steps').textContent(), /image:/);
    // pending pictures are served before the save
    assert.equal((await page.request.get('/' + S1)).status(), 200);

    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Picture Soup', level: 1 }).waitFor();
    const post = writes.find((w) => w.method === 'POST');
    assert.equal(post.status, 201);
    assert.equal(post.body.image, M);
    assert.deepEqual(post.body.images, [A, B]);
    const id = post.response.id;

    // one commit with the recipe and its picture files (and thumbnails); nothing else
    let log = await G.log();
    assert.equal(log.length, 2, 'the seed and one commit');
    assert.equal(log[1].sha, seedHead);
    const all = [M, A, B, S1].flatMap((p) => [p, thumbOf(p)]);
    assert.deepEqual(added(log[0]), ['picture-soup.cook', ...all].sort());
    assert.deepEqual(log[0].files.filter((f) => f.status !== 'A'), []);
    const created = await G.show('picture-soup.cook');
    assert.match(created, new RegExp(`\\nimage: ${M}\\n`));
    assert.match(created, new RegExp(`\\nimages: \\[${A}, ${B}\\]\\n`));
    assert.match(created, new RegExp(`for ~\\{20%minutes\\}\\. \\[- image: ${S1} -\\]\\n`));
    // the uploads were consumed: the pending area is empty again
    for (let i = 0; i < 50 && (await G.pending()).length; i++) await page.waitForTimeout(100);
    assert.deepEqual(await G.pending(), []);

    // ---- recipe page: hero, strip, step picture, lightbox (and after a reload) ----
    for (const again of [false, true]) {
      if (again) { await reload(page); await page.getByRole('heading', { name: 'Picture Soup', level: 1 }).waitFor(); }
      assert.equal(await page.locator('.recipe-hero-btn img').getAttribute('src'), '/' + M);
      assert.equal(await page.locator('.recipe-hero-btn img').getAttribute('width'), '1200');
      const strip = page.getByRole('list', { name: 'More pictures' });
      const stripSrcs = await strip.locator('img').evaluateAll((is) => is.map((i) => i.getAttribute('src')));
      assert.equal(stripSrcs.length, 2);
      assert.match(stripSrcs[0], new RegExp(`^/${thumbOf(A).replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
      assert.match(stripSrcs[1], new RegExp(`^/${thumbOf(B).replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
      const steps = page.locator('ol.steps > li');
      assert.equal(await steps.nth(0).locator('.step-pics').count(), 0);
      assert.equal(await steps.nth(1).locator('.step-pics img').getAttribute('alt'), 'Step 2');
      assert.match(await steps.nth(1).locator('.step-pics img').getAttribute('src'), new RegExp(`^/${thumbOf(S1).replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
      assert.doesNotMatch(await page.locator('ol.steps').textContent(), /image:/);
      await page.waitForFunction(() => [...document.querySelectorAll('.pic img')].every((i) => i.complete && i.naturalWidth > 0));
    }
    await page.getByRole('button', { name: 'Picture Soup, show larger' }).click();
    const box = page.getByRole('dialog', { name: 'Picture Soup' });
    await box.waitFor();
    assert.equal(await box.locator('.lightbox-count').textContent(), '1 of 4');
    assert.equal(await box.locator('.lightbox-stage img').getAttribute('src'), '/' + M);
    await page.keyboard.press('End');
    assert.equal(await box.locator('.lightbox-count').textContent(), '4 of 4');
    assert.equal(await box.locator('.lightbox-stage img').getAttribute('alt'), 'Step 2');
    assert.equal(await box.locator('.lightbox-stage img').getAttribute('src'), '/' + S1);
    await page.waitForFunction(() => { const i = document.querySelector('.lightbox-stage img'); return i && i.complete && i.naturalWidth === 900; });
    await page.keyboard.press('Escape');
    await box.waitFor({ state: 'detached' });

    // ---- home card thumbnail (and after a reload) ----
    await page.evaluate(() => { location.hash = '#/'; });
    for (const again of [false, true]) {
      if (again) await reload(page);
      const img = page.locator('.recipe-card', { hasText: 'Picture Soup' }).locator('.recipe-card-media img');
      await img.waitFor();
      assert.match(await img.getAttribute('src'), new RegExp(`^/${thumbOf(M).replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
      await page.waitForFunction(() => [...document.querySelectorAll('.recipe-card-media img')].every((i) => i.complete && i.naturalWidth > 0));
      assert.equal(await page.locator('.recipe-card', { hasText: 'Bread' }).locator('.pic-placeholder').count(), 1);
    }

    // ---- cook mode: step 2 shows its picture (and after a reload) ----
    await page.evaluate((i) => { location.hash = `#/r/${i}/cook`; }, id);
    await page.locator('.cook-step').waitFor();
    assert.equal(await page.locator('.cook-step-pics').count(), 0, 'step 1 has none');
    await page.keyboard.press('ArrowRight');
    await page.waitForFunction(() => /Step 2 of 2/.test(document.querySelector('.cook-count').textContent));
    assert.equal(await page.locator('.cook-step-pics img').getAttribute('src'), '/' + S1);
    await reload(page);
    await page.locator('.cook-step-pics img[alt="Step 2"]').waitFor();

    // ---- edit: make picture 1 (the PNG) main, reorder, remove one, add a step picture ----
    await openEditor(page, id);
    const before = await G.show('picture-soup.cook');
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 2);
    const n1 = A === G1 ? 1 : 2; // the PNG's place under More pictures
    await pics(page).getByRole('button', { name: `Make picture ${n1} the main picture` }).click();
    // now: main = G1, more = [M, G2] when the PNG was first, else [G2, M]
    const moreNow = n1 === 1 ? [M, G2] : [G2, M];
    const mIdx = moreNow.indexOf(M) + 1;
    await pics(page).getByRole('button', { name: mIdx === 1 ? 'Move picture 1 later' : 'Move picture 2 earlier' }).click();
    // M is now second: remove the first (G2)
    await pics(page).getByRole('button', { name: 'Remove picture 1' }).click();
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 1);
    await addStepPicture(page, 'Chop @onion{1}.', await pictureFile(page, 700, 900, { seed: 53 }));
    await noUploadsRunning(page);
    const S2 = ups.at(-1).body.path;
    await page.locator('.preview-box ol.steps > li').nth(0).locator('.step-pics img[alt="Step 1"]').waitFor();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Picture Soup', level: 1 }).waitFor();
    const put = writes.find((w) => w.method === 'PUT');
    assert.equal(put.status, 200);
    // the file text is exactly the old one with the picture lines and the step token changed
    const want = before
      .replace(`\nimage: ${M}\n`, `\nimage: ${G1}\n`)
      .replace(`\nimages: [${A}, ${B}]\n`, `\nimages: [${M}]\n`)
      .replace('Chop @onion{1}.', `Chop @onion{1}. [- image: ${S2} -]`);
    const after1 = await G.show('picture-soup.cook');
    assert.equal(after1, want);
    log = await G.log();
    assert.equal(log.length, 3);
    assert.deepEqual(modified(log[0]), ['picture-soup.cook']);
    assert.deepEqual(added(log[0]), [S2, thumbOf(S2)].sort());
    assert.deepEqual(deleted(log[0]), [G2, thumbOf(G2)].sort(), 'the removed picture leaves the repository in the same commit');
    let tree = (await G.tree()).files;
    for (const p of [M, G1, S1, S2]) { assert.ok(tree.includes(p), p); assert.ok(tree.includes(thumbOf(p)), thumbOf(p)); }
    assert.ok(!tree.includes(G2));
    assert.equal((await page.request.get('/' + G2)).status(), 404, 'no longer served');
    // the recipe page shows the new state (and after a reload)
    for (const again of [false, true]) {
      if (again) { await reload(page); await page.getByRole('heading', { name: 'Picture Soup', level: 1 }).waitFor(); }
      assert.equal(await page.locator('.recipe-hero-btn img').getAttribute('src'), '/' + G1);
      const moreSrcs = await page.getByRole('list', { name: 'More pictures' }).locator('img').evaluateAll((is) => is.map((i) => i.getAttribute('src')));
      assert.equal(moreSrcs.length, 1);
      assert.match(moreSrcs[0], new RegExp(`^/${thumbOf(M).replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
      assert.match(await page.locator('ol.steps > li').nth(0).locator('.step-pics img').getAttribute('src'), new RegExp(`^/${thumbOf(S2).replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
      assert.match(await page.locator('ol.steps > li').nth(1).locator('.step-pics img').getAttribute('src'), new RegExp(`^/${thumbOf(S1).replace(/\./g, '\\.')}(\\?v=[0-9a-f]{12})?$`));
    }
    const d1 = await detail(page, id);
    assert.equal(d1.image.path, G1);
    assert.deepEqual(d1.images.map((x) => x.path), [M]);
    assert.deepEqual(d1.steps.map((s) => s.images.map((x) => x.path)), [[S2], [S1]]);

    // ---- a second recipe shares M; deleting the first keeps M and removes the rest ----
    const r2 = await page.request.post('/api/recipes', { headers: { 'x-csrf-token': await csrfOf(page), 'idempotency-key': 'k-second-soup' }, data: { title: 'Second Soup', body: 'Eat it.\n', image: M } });
    assert.equal(r2.status(), 201);
    log = await G.log();
    assert.deepEqual(added(log[0]), ['second-soup.cook'], 'a picture already in the repository is not added again');
    await page.getByRole('button', { name: 'More actions' }).click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    await page.getByRole('dialog', { name: /^Delete “.*”\?$/ }).getByRole('button', { name: 'Delete', exact: true }).click();
    await page.waitForFunction(() => location.hash === '#/');
    log = await G.log();
    assert.deepEqual(deleted(log[0]), ['picture-soup.cook', ...[G1, S1, S2].flatMap((p) => [p, thumbOf(p)])].sort());
    assert.deepEqual(added(log[0]), []);
    tree = (await G.tree()).files;
    assert.ok(tree.includes(M) && tree.includes(thumbOf(M)), 'the shared picture stays');
    assert.equal((await page.request.get('/' + M)).status(), 200);
    assert.equal((await page.request.get('/' + S1)).status(), 404);
    for (const again of [false, true]) {
      if (again) await reload(page);
      await page.locator('.recipe-card', { hasText: 'Second Soup' }).locator(`.recipe-card-media img[src^="/${thumbOf(M)}"]`).waitFor();
      assert.equal(await page.locator('.recipe-card', { hasText: 'Picture Soup' }).count(), 0);
    }
  }));

// ---- retries, limits, headers ---------------------------------------------------------------------

test('a save whose answer was lost is confirmed, and a retry with the same idempotency key succeeds after the upload was consumed', { skip, timeout: 120000 }, () =>
  withRealPage({ timeout: 30000, allowConsole: [/net::ERR_CONNECTION_RESET/] }, async ({ page, server }) => {
    const G = git(server);
    const ups = recordUploads(page);
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Lost Answer');
    await page.fill('textarea[name=body]', 'Stir.');
    await choose(page, pics(page).getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 800, 600, { seed: 61 }));
    await pics(page).getByRole('button', { name: 'Replace the main picture' }).waitFor();
    const M = ups[0].body.path;
    // the server saves, but the browser never sees the answer (the connection drops)
    let sent = null;
    await page.route('**/api/recipes', async (route) => {
      if (route.request().method() !== 'POST') return route.continue();
      sent = { headers: route.request().headers(), body: route.request().postData() };
      await route.fetch();
      await route.abort('connectionreset');
    }, { times: 1 });
    await page.locator('form button[type=submit]').click();
    // the editor asks GET /api/operations/{key} and finds it saved
    await page.getByRole('heading', { name: 'Lost Answer', level: 1 }).waitFor();
    const log = await G.log();
    assert.equal(log.length, 2, 'saved once');
    assert.ok(added(log[0]).includes(M));
    for (let i = 0; i < 50 && (await G.pending()).length; i++) await page.waitForTimeout(100);
    assert.deepEqual(await G.pending(), [], 'the upload was consumed');
    // the same request again with the same key: answered from the commit, not refused for the
    // pending file that is gone
    const again = await page.request.post('/api/recipes', { headers: { 'content-type': 'application/json', 'x-csrf-token': sent.headers['x-csrf-token'], 'idempotency-key': sent.headers['idempotency-key'] }, data: sent.body });
    assert.ok([200, 201].includes(again.status()), String(again.status()));
    const body = await again.json();
    assert.equal(body.replayed, true);
    assert.equal(body.operation_id, sent.headers['idempotency-key']);
    assert.equal((await G.log()).length, 2, 'nothing new committed');
  }));

test('an upload over the size limit: the real 413, the UI says so and reads the limits again; Try again then fits', { skip, timeout: 120000 }, () =>
  withRealPage({ timeout: 30000, allowHttp: [413] }, async ({ page, server }) => {
    const ups = recordUploads(page);
    // the page loaded while the server still allowed larger pictures (IMAGE_MAX_BYTES lowered
    // since): the browser prepares a picture the real server refuses
    await page.route('**/api/me', async (route) => {
      const r = await route.fetch();
      const me = await r.json();
      me.images.max_bytes = 20 * 1024 * 1024;
      await route.fulfill({ response: r, json: me });
    }, { times: 1 });
    await reload(page);
    await openEditor(page, null);
    // a PNG of random pixels within 1600px is kept as it is: about 5 MB
    const big = await pictureFile(page, 1300, 1000, { name: 'noise.png', type: 'image/png', noise: true });
    assert.ok(big.buffer.length > 3145728, String(big.buffer.length));
    await choose(page, pics(page).getByRole('button', { name: 'Add main picture' }), big);
    await pics(page).getByText('This picture is too large for the server, which takes pictures up to 3 MB. Try again to make it smaller, or choose another picture.').waitFor();
    assert.equal(ups[0].status, 413);
    assert.equal(ups[0].body.error.code, 'payload_too_large');
    await pics(page).getByRole('button', { name: 'Try uploading the main picture again' }).click();
    await pics(page).getByRole('button', { name: 'Replace the main picture' }).waitFor();
    assert.equal(ups[1].status, 201);
    assert.ok(ups[1].body.bytes <= 3145728);
    assert.match(ups[1].body.path, /\.jpg$/, 'made smaller as a JPEG');
    void server;
  }));

// ---- styles: what the UI writes, the real parser reads back ---------------------------------------

test('">>" metadata and YAML block and flow lists: the real parser reads back exactly what the editor writes', { skip, timeout: 240000 }, () =>
  withRealPage({ timeout: 30000 }, async ({ page, server }) => {
    const G = git(server);
    const ups = recordUploads(page);
    // ---- Bread has ">>" lines: main and two more pictures ----
    await openEditor(page, 'bread');
    await choose(page, pics(page).getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 800, 600, { seed: 81 }));
    await pics(page).getByRole('button', { name: 'Replace the main picture' }).waitFor();
    await choose(page, pics(page).getByRole('button', { name: 'Add more pictures' }), await pictureFile(page, 600, 800, { seed: 82 }));
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 1);
    await choose(page, pics(page).getByRole('button', { name: 'Add more pictures' }), await pictureFile(page, 700, 700, { seed: 83 }));
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 2);
    await noUploadsRunning(page);
    const [M, A, B] = ups.map((u) => u.body.path);
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const bread = await G.show('bread.cook');
    assert.equal(bread, `>> title: Bread\n>> servings: 2\n>> tags: baking\n>> image: ${M}\n>> images: ${A}, ${B}\n\nMix @flour{500%g}, @water{350%ml}, @yeast{7%g} and @salt{10%g}.\n\nDust the counter with @flour{20%g} and knead for ~{10%minutes}.\n`);
    let log = await G.log();
    assert.deepEqual(added(log[0]), [M, A, B].flatMap((p) => [p, thumbOf(p)]).sort(), 'every picture in the commit');
    let d = await detail(page, 'bread');
    assert.equal(d.image.path, M);
    assert.deepEqual(d.images.map((x) => x.path), [A, B]);
    assert.deepEqual(d.external_images, []);
    await reload(page);
    await page.getByRole('list', { name: 'More pictures' }).locator('img').nth(1).waitFor();
    // reorder in ">>" style
    await openEditor(page, 'bread');
    await pics(page).getByRole('button', { name: 'Move picture 1 later' }).click();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.match(await G.show('bread.cook'), new RegExp(`\\n>> images: ${B}, ${A}\\n`));
    d = await detail(page, 'bread');
    assert.deepEqual(d.images.map((x) => x.path), [B, A]);

    // ---- Garlic Pasta has YAML front matter without pictures: a new block list ----
    await openEditor(page, 'garlic-pasta');
    await choose(page, pics(page).getByRole('button', { name: 'Add more pictures' }), [await pictureFile(page, 640, 480, { seed: 91 })]);
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 1);
    await choose(page, pics(page).getByRole('button', { name: 'Add more pictures' }), [await pictureFile(page, 480, 640, { seed: 92 })]);
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 2);
    await noUploadsRunning(page);
    const [C, D] = ups.slice(-2).map((u) => u.body.path);
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    let pasta = await G.show('garlic-pasta.cook');
    assert.match(pasta, new RegExp(`\\nx-origin: family notebook\\nimages:\\n  - ${C}\\n  - ${D}\\n---\\n`));
    d = await detail(page, 'garlic-pasta');
    assert.equal(d.image, null);
    assert.deepEqual(d.images.map((x) => x.path), [C, D]);
    // the block list keeps its style when edited; an external value written elsewhere is kept
    await server.post('/__test/external', { path: 'garlic-pasta.cook', content: pasta.replace(`  - ${D}\n`, `  - ${D}\n  - https://example.com/far.jpg   # from another tool\n`), message: 'edit in Forgejo' });
    await page.request.post('/api/sync', { headers: { 'x-csrf-token': await csrfOf(page) }, data: {} });
    await openEditor(page, 'garlic-pasta');
    await page.getByText('Picture from another site, not shown').waitFor();
    await pics(page).getByRole('button', { name: 'Remove picture 1' }).click();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    pasta = await G.show('garlic-pasta.cook');
    assert.match(pasta, new RegExp(`\\nimages:\\n  - ${D}\\n  - https://example.com/far.jpg   # from another tool\\n---\\n`));
    d = await detail(page, 'garlic-pasta');
    assert.deepEqual(d.images.map((x) => x.path), [D]);
    assert.deepEqual(d.external_images, ['https://example.com/far.jpg']);
    log = await G.log();
    assert.deepEqual(deleted(log[0]), [C, thumbOf(C)].sort());

    // ---- a structured create writes a flow list; an edit keeps it ----
    const csrf = await csrfOf(page);
    const c = await page.request.post('/api/recipes', { headers: { 'x-csrf-token': csrf, 'idempotency-key': 'k-flow' }, data: { title: 'Flow Toast', body: 'Toast.\n', images: [A, D] } });
    assert.equal(c.status(), 201);
    assert.match(await G.show('flow-toast.cook'), new RegExp(`\\nimages: \\[${A}, ${D}\\]\\n`));
    await openEditor(page, (await c.json()).id);
    await pics(page).getByRole('button', { name: 'Move picture 2 earlier' }).click();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Flow Toast', level: 1 }).waitFor();
    assert.match(await G.show('flow-toast.cook'), new RegExp(`\\nimages: \\[${D}, ${A}\\]\\n`));
    assert.deepEqual((await detail(page, 'flow-toast')).images.map((x) => x.path), [D, A]);
  }));

// ---- a URL draft with a picture -------------------------------------------------------------------

test('a draft from a web address brings the page\'s picture (fetched by the real server) and the save commits it', { skip, timeout: 120000 }, () =>
  withRealPage({ timeout: 30000 }, async ({ page, server }) => {
    const G = git(server);
    const dish = await pictureFile(page, 1000, 750, { seed: 99 });
    const ld = { '@context': 'https://schema.org', '@type': 'Recipe', name: 'Page Pancakes', image: { '@type': 'ImageObject', url: 'dish.jpg' },
      recipeIngredient: ['200 g flour', '300 ml milk'], recipeInstructions: [{ '@type': 'HowToStep', text: 'Whisk the flour and the milk.' }, { '@type': 'HowToStep', text: 'Fry in a pan.' }] };
    const html = `<!doctype html><html><head><title>Page Pancakes</title><script type="application/ld+json">${JSON.stringify(ld)}</script></head><body><h1>Page Pancakes</h1></body></html>`;
    await server.post('/__test/page', { name: 'dish.jpg', content_type: 'image/jpeg', data: dish.buffer.toString('base64') });
    await server.post('/__test/page', { name: 'pancakes.html', content_type: 'text/html; charset=utf-8', data: Buffer.from(html).toString('base64') });
    await page.evaluate(() => { location.hash = '#/new/url'; });
    await page.getByLabel('Web address of the recipe').fill(server.url + '/__test/page/pancakes.html');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    await page.getByRole('heading', { name: 'New recipe', level: 1 }).waitFor();
    await page.getByText('The main picture came from the page.').waitFor();
    const main = pics(page).locator('.pics-main img');
    await main.waitFor();
    const src = await main.getAttribute('src');
    const path = src.slice(1);
    assert.match(path, PATH_RE);
    // the page's picture came without a thumbnail: the server made one
    const file = path.split('/')[2];
    assert.deepEqual((await G.pending()).sort(), [file, thumbOf(file)].sort(), 'pending on the server, with the thumbnail the server made');
    await page.waitForFunction(() => { const i = document.querySelector('.pics-main img'); return i && i.complete && i.naturalWidth === 1000; });
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Page Pancakes', level: 1 }).waitFor();
    const log = await G.log();
    assert.deepEqual(added(log[0]), ['page-pancakes.cook', path, thumbOf(path)].sort());
    assert.equal(await page.locator('.recipe-hero-btn img').getAttribute('src'), '/' + path);
  }));

test('original pictures: an uploaded one is saved as source_images with the recipe, shown in its own row, and moved to the main picture', { skip, timeout: 120000 }, () =>
  withRealPage({ timeout: 30000 }, async ({ page, server, writes }) => {
    const G = git(server);
    const ups = recordUploads(page);
    await openEditor(page, null);
    await page.fill('input[name=title]', 'Card Scones');
    await page.fill('textarea[name=body]', 'Rub @butter{50%g} into @flour{200%g}.');
    await choose(page, pics(page).getByRole('button', { name: 'Add original picture' }), await pictureFile(page, 900, 1200, { seed: 53 }));
    // the upload's answer first: "no upload running" is also true before the upload has begun
    for (let i = 0; i < 300 && !ups.length; i += 1) await page.waitForTimeout(50);
    await noUploadsRunning(page);
    const O = ups[0].body.path;
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Card Scones', level: 1 }).waitFor();
    const post = writes.find((w) => w.method === 'POST');
    assert.equal(post.status, 201);
    assert.deepEqual(post.body.source_images, [O]);
    const id = post.response.id;
    // in the repository with its thumbnail, in the file's front matter, and in the detail
    const log = await G.log();
    assert.deepEqual(added(log[0]), ['card-scones.cook', O, thumbOf(O)].sort());
    assert.match(await G.show('card-scones.cook'), new RegExp(`\\nsource_images: \\[${O}\\]\\n|\\nsource_images:\\n  - ${O}\\n`));
    const d = await detail(page, id);
    assert.deepEqual(d.source_images.map((x) => x.path), [O]);
    assert.equal(d.image, null);
    // the recipe page: its own row, no hero
    const row = page.getByRole('region', { name: 'Original pictures' });
    await row.waitFor();
    assert.equal(await page.locator('.recipe-hero').count(), 0);
    // "Use as main picture" moves it: the edit writes `image` and drops `source_images`
    await openEditor(page, id);
    await page.getByRole('list', { name: 'Original pictures' }).getByRole('button', { name: 'Use original picture 1 as the main picture' }).click();
    await page.locator('form button[type=submit]').click();
    await page.locator('.recipe-hero-btn').waitFor();
    const text = await G.show('card-scones.cook');
    assert.match(text, new RegExp(`\\nimage: ${O}\\n`));
    assert.doesNotMatch(text, /source_images/);
  }));
