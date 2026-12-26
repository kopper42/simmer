'use strict';
// Add a recipe (views/add.js): the chooser at #/new with four ways (type it in, from a web
// address, from text, from a picture) and the three draft ways at #/new/url, #/new/text and
// #/new/picture. The draft ways call POST /api/recipes/draft (docs/DRAFTS.md) and hand the
// result to the editor with state.setPendingDraft({ draft, method, model, warnings, sourceLabel })
// before navigating to #/new/type; nothing is saved here. What the editor does with the draft
// (filling the form, the notice, the "replace what I typed?" question, saving) is the editor's
// and is tested in editor.test.cjs; the hand-off itself is asserted here.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { DR } = require('./lib/stub-server.cjs');
after(closeBrowser);

const ERR_STATUSES = [400, 401, 413, 422, 429, 502, 503];
const WAY_NAMES = ['Type it in', 'From a web address', 'From text', 'From a picture'];
const PATH = { url: 'url', text: 'text', image: 'picture' };
const LABEL = { url: 'From a web address', text: 'From text', image: 'From a picture' };
const drafts = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/recipes/draft');
const creates = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/recipes');
const panel = (page, id) => page.locator('#way-panel-' + id);
const card = (page, name) => page.getByRole('list', { name: 'Ways to add a recipe' }).getByRole('link', { name });
const hash = (page) => page.evaluate(() => location.hash);
const PICK = 'Take a photo or choose a picture';

/**
 * Open the chooser (way omitted) or a way's page. Also starts recording hand-offs: every
 * state.setPendingDraft() is kept in sessionStorage, so the test spies on that write (the real
 * editor takes the draft at once, so reading the storage afterwards would find nothing).
 */
async function open(page, way) {
  await page.evaluate(() => {
    if (window.__handoffs) return;
    window.__handoffs = [];
    const orig = Storage.prototype.setItem;
    Storage.prototype.setItem = function (k, v) {
      if (k === 'simmer-pending-draft') window.__handoffs.push(JSON.parse(v));
      return orig.call(this, k, v);
    };
  });
  await page.evaluate((h) => { location.hash = h; }, way ? '#/new/' + PATH[way] : '#/new');
  await page.getByRole('heading', { level: 1, name: way ? LABEL[way] : 'Add a recipe' }).waitFor();
}
const handoffs = (page) => page.evaluate(() => window.__handoffs || []);

/** Wait for the hand-off to the editor and return what was handed over. */
async function handedOff(page) {
  await page.waitForFunction(() => location.hash === '#/new/type');
  await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
  const h = await handoffs(page);
  assert.equal(h.length, 1, 'one hand-off');
  return h[0];
}
function assertDraft(h, fixture, sourceLabel) {
  const b = fixture.body;
  assert.deepEqual(h, { draft: b.draft, method: b.method, model: b.model ?? null, warnings: b.warnings || [], sourceLabel });
}

/** A picture drawn in the page, returned as a Playwright file payload. */
async function picture(page, { w, h, type = 'image/png', name, noise = false, color = '#c2571a' }) {
  const b64 = await page.evaluate(({ w, h, type, noise, color }) => {
    const c = document.createElement('canvas');
    c.width = w; c.height = h;
    const g = c.getContext('2d');
    g.fillStyle = color; g.fillRect(0, 0, w, h);
    g.fillStyle = '#fff'; g.font = `${Math.round(h / 8)}px sans-serif`; g.fillText('Recipe', w / 10, h / 2);
    if (noise) {
      const d = g.getImageData(0, 0, w, h);
      let x = 12345;
      for (let i = 0; i < d.data.length; i += 4) { x = (x * 1103515245 + 12345) & 0x7fffffff; d.data[i] = x & 255; d.data[i + 1] = (x >> 8) & 255; }
      g.putImageData(d, 0, 0);
    }
    const u = c.toDataURL(type, 0.95);
    return u.slice(u.indexOf(',') + 1);
  }, { w, h, type, noise, color });
  return { name: name || `pic-${w}x${h}.${type.split('/')[1]}`, mimeType: type, buffer: Buffer.from(b64, 'base64') };
}
/** Decode base64 picture data in the page; returns its size. */
const dims = (page, im) => page.evaluate(async ({ media_type, data }) => {
  const bin = Uint8Array.from(atob(data), (ch) => ch.charCodeAt(0));
  const bmp = await createImageBitmap(new Blob([bin], { type: media_type }));
  return [bmp.width, bmp.height];
}, im);
/** Paste files into the picture panel the way a browser does (a paste event with clipboardData). */
const paste = (page, files) => page.evaluate((list) => {
  const dt = new DataTransfer();
  for (const f of list) dt.items.add(new File([Uint8Array.from(atob(f.b64), (c) => c.charCodeAt(0))], f.name, { type: f.mimeType }));
  document.querySelector('#way-panel-image .drop').dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
}, files.map((f) => ({ name: f.name, mimeType: f.mimeType, b64: f.buffer.toString('base64') })));
const fileInput = '#way-panel-image input[type=file]';

test('the four ways are cards on #/new; each opens its own page with one panel', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await open(page);
    const links = page.getByRole('list', { name: 'Ways to add a recipe' }).getByRole('link');
    assert.equal(await links.count(), 4);
    for (let i = 0; i < 4; i++) assert.match(await links.nth(i).textContent(), new RegExp('^' + WAY_NAMES[i]));
    assert.deepEqual(await links.evaluateAll((ls) => ls.map((l) => l.getAttribute('href'))), ['#/new/type', '#/new/url', '#/new/text', '#/new/picture']);
    // each card has a one-line explanation as its description
    for (const n of WAY_NAMES) assert.ok((await card(page, n).getAttribute('aria-describedby')).length > 0);
    assert.equal(await page.locator('.add-choice.is-off').count(), 0);
    await card(page, 'From text').click();
    await page.getByRole('heading', { level: 1, name: 'From text' }).waitFor();
    assert.equal(await hash(page), '#/new/text');
    assert.equal(await page.title(), 'From text · Simmer');
    assert.equal(await page.locator('.way-panel').count(), 1, 'only the chosen way is shown');
    assert.ok(await panel(page, 'text').isVisible());
    assert.equal(await page.locator('#draft-text').count(), 1);
    // the back link returns to the chooser
    await page.getByRole('link', { name: 'Add a recipe' }).first().click();
    await page.getByRole('heading', { level: 1, name: 'Add a recipe' }).waitFor();
    // "Type it in" opens the editor
    await card(page, 'Type it in').click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
  }));

test('from a web address: request body, the draft is handed to the editor, nothing is saved', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await open(page, 'url');
    assert.match(await panel(page, 'url').textContent(), /Nothing is saved yet/);
    await page.getByLabel('Web address of the recipe').fill('https://example.com/pancakes');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const h = await handedOff(page);
    const [req] = drafts(stub);
    assert.deepEqual(req.body, { source: 'url', url: 'https://example.com/pancakes', choices: true });
    assert.ok(req.headers['x-csrf-token']);
    assertDraft(h, DR.url_structured, 'the web page');
    assert.equal(h.method, 'structured_data');
    assert.deepEqual(h.warnings, ['The page did not say how many servings.']);
    assert.equal(creates(stub).length, 0, 'nothing was saved');
    // the address is used up: the next recipe starts with an empty field
    await open(page, 'url');
    assert.equal(await page.inputValue('#draft-url'), '');
  }));

test('a web address without a scheme gets https://; nonsense is refused without a request', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await open(page, 'url');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    await panel(page, 'url').locator('.banner[role=alert]', { hasText: 'Paste the web address of the recipe first.' }).waitFor();
    await page.fill('#draft-url', 'ftp://example.com/x');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    await panel(page, 'url').locator('.banner', { hasText: 'does not look like a web address' }).waitFor();
    assert.equal(drafts(stub).length, 0);
    await page.fill('#draft-url', 'example.com/pancakes');
    await page.press('#draft-url', 'Enter');
    await handedOff(page);
    assert.equal(drafts(stub)[0].body.url, 'https://example.com/pancakes');
  }));

test('from text: request body, the AI draft and its model are handed over; the text is cleared', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await open(page, 'text');
    const txt = "Grandma's pancakes\n2 cups flour, 300 ml milk, 2 eggs\nWhisk, fry 3 minutes per side.";
    await page.getByLabel('Recipe text').fill(txt);
    assert.match(await panel(page, 'text').textContent(), new RegExp(`${txt.length} of 60000 characters`));
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    const h = await handedOff(page);
    assert.deepEqual(drafts(stub)[0].body, { source: 'text', text: txt, choices: true });
    assertDraft(h, DR.text_ai, 'the text you pasted');
    assert.equal(h.method, 'ai');
    assert.equal(h.model, 'Qwen3.8-27B-UD-Q5_K_XL');
    assert.deepEqual(h.warnings, [], 'no warnings');
    // the text is used up: the next recipe starts with an empty field
    await open(page, 'text');
    assert.equal(await page.inputValue('#draft-text'), '');
    assert.match(await panel(page, 'text').textContent(), /0 of 60000 characters/);
  }));

test('text over max_text_chars is refused before sending; the count warns near the limit', () =>
  withPage({ login: 'alice', stub: { drafts: { ...DR.me_drafts, max_text_chars: 50 } } }, async ({ page, stub }) => {
    await open(page, 'text');
    const count = panel(page, 'text').locator('.char-count');
    await page.fill('#draft-text', 'x'.repeat(20));
    assert.equal(await count.getAttribute('class'), 'char-count num');
    await page.fill('#draft-text', 'x'.repeat(46));
    assert.match(await count.getAttribute('class'), /is-near/);
    await page.fill('#draft-text', 'x'.repeat(60));
    assert.match(await count.getAttribute('class'), /is-over/);
    assert.equal(await count.textContent(), '60 of 50 characters');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await panel(page, 'text').locator('.banner', { hasText: 'too long (60 characters; at most 50)' }).waitFor();
    assert.equal(drafts(stub).length, 0);
  }));

test('from a picture (file picker): a small PNG is sent as it is, base64 without a data: prefix', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await open(page, 'image');
    const read = page.getByRole('button', { name: 'Read the picture' });
    assert.ok(await read.isDisabled(), 'nothing to read yet');
    assert.ok(await page.getByRole('button', { name: PICK }).isEnabled());
    assert.equal(await page.locator(fileInput).getAttribute('accept'), 'image/*');
    const png = await picture(page, { w: 300, h: 200 });
    await page.setInputFiles(fileInput, png);
    await page.locator('.thumb canvas').waitFor();
    assert.equal(drafts(stub).length, 0, 'nothing is uploaded before the button');
    await read.click();
    const h = await handedOff(page);
    const [req] = drafts(stub);
    assert.deepEqual(Object.keys(req.body).sort(), ['choices', 'images', 'source']);
    assert.equal(req.body.choices, true, 'every request from the UI allows a list of recipes');
    assert.equal(req.body.source, 'image');
    assert.equal(req.body.images.length, 1);
    assert.deepEqual(Object.keys(req.body.images[0]).sort(), ['data', 'media_type']);
    assert.equal(req.body.images[0].media_type, 'image/png');
    assert.doesNotMatch(req.body.images[0].data, /^data:/);
    assert.equal(req.body.images[0].data, png.buffer.toString('base64'), 'unchanged bytes');
    // the server keeps the picture it read as a pending upload: `draft.source_images` (original pictures)
    const kept = h.draft.source_images;
    assert.equal(kept.length, 1);
    assert.match(kept[0], /^images\/[0-9a-f]{2}\/[0-9a-f]{64}\.png$/);
    delete h.draft.source_images;
    assertDraft(h, DR.image_ai, 'the picture');
    assert.equal(h.model, 'Qwen3.8-27B-UD-Q4_K_XL-vision');
    assert.deepEqual(h.warnings, DR.image_ai.body.warnings);
  }));

test('the pictures are cleared once read: the next recipe from pictures starts empty', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await open(page, 'image');
    await page.setInputFiles(fileInput, [await picture(page, { w: 300, h: 200, name: 'a.png' }), await picture(page, { w: 200, h: 300, name: 'b.png' })]);
    await page.locator('.thumb canvas').nth(1).waitFor();
    await page.getByRole('button', { name: 'Read the 2 pictures' }).click();
    await handedOff(page);
    await page.getByRole('button', { name: 'Save recipe' }).click();
    await page.waitForFunction(() => /^#\/r\//.test(location.hash));
    // add the next recipe from pictures
    await open(page, 'image');
    assert.equal(await page.locator('.thumb').count(), 0, 'no pictures from the previous recipe');
    assert.ok(await page.locator('#way-panel-image .thumbs').isHidden());
    assert.ok(await page.getByRole('button', { name: 'Read the picture' }).isDisabled());
    assert.match(await panel(page, 'image').textContent(), /Up to \d+ pictures of the same recipe/);
  }));

test('a large photo is downscaled to about 2000 px JPEG before upload', () =>
  withPage({ login: 'alice', timeout: 15000 }, async ({ page, stub }) => {
    await open(page, 'image');
    const big = await picture(page, { w: 4000, h: 3000, type: 'image/jpeg', noise: true, name: 'phone.jpg' });
    assert.ok(big.buffer.length > 3 * 1024 * 1024, 'the generated photo is large: ' + big.buffer.length);
    await page.setInputFiles(fileInput, big);
    await page.locator('.thumb canvas').waitFor();
    await page.getByRole('button', { name: 'Read the picture' }).click();
    await handedOff(page);
    const im = drafts(stub)[0].body.images[0];
    assert.equal(im.media_type, 'image/jpeg');
    assert.deepEqual(await dims(page, im), [2000, 1500]);
    const bytes = Buffer.from(im.data, 'base64').length;
    assert.ok(bytes < big.buffer.length && bytes < DR.me_drafts.max_image_bytes, `sent ${bytes} bytes`);
  }));

test('paste from the clipboard, several pictures, remove one; order is kept and shown', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await open(page, 'image');
    const a = await picture(page, { w: 300, h: 100, name: 'a.png' });
    const b = await picture(page, { w: 200, h: 100, name: 'b.png', color: '#255a1c' });
    const c = await picture(page, { w: 100, h: 100, type: 'image/webp', name: 'c.webp', color: '#1d4670' });
    await paste(page, [a]);
    await page.waitForFunction(() => document.querySelectorAll('.thumb').length === 1);
    await paste(page, [b]);
    await page.waitForFunction(() => document.querySelectorAll('.thumb').length === 2);
    await page.setInputFiles(fileInput, c);
    await page.waitForFunction(() => document.querySelectorAll('.thumb').length === 3);
    const list = page.getByRole('list', { name: 'Pictures to read, in reading order' });
    assert.deepEqual(await list.locator('.thumb-num').allTextContents(), ['1', '2', '3']);
    assert.ok(await page.getByRole('button', { name: 'Read the 3 pictures' }).isEnabled());
    await page.getByRole('button', { name: 'Remove picture 2' }).click();
    assert.equal(await page.locator('.thumb').count(), 2);
    assert.deepEqual(await list.locator('.thumb-num').allTextContents(), ['1', '2']);
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Remove picture 2', 'focus stays in the list');
    await page.getByRole('button', { name: 'Read the 2 pictures' }).click();
    const h = await handedOff(page);
    const ims = drafts(stub)[0].body.images;
    assert.deepEqual(ims.map((x) => x.media_type), ['image/png', 'image/webp']);
    assert.deepEqual(await dims(page, ims[0]), [300, 100]);
    assert.deepEqual(await dims(page, ims[1]), [100, 100]);
    assert.equal(h.sourceLabel, 'the pictures');
  }));

test('pictures beyond max_images and unsupported types are refused with a plain message', () =>
  withPage({ login: 'alice', stub: { drafts: { ...DR.me_drafts, max_images: 2 } } }, async ({ page, stub }) => {
    await open(page, 'image');
    await page.setInputFiles(fileInput, { name: 'anim.gif', mimeType: 'image/gif', buffer: Buffer.from('GIF89a') });
    const msg = panel(page, 'image').locator('.banner[role=alert]');
    await msg.waitFor();
    assert.match(await msg.textContent(), /anim\.gif cannot be used: only JPEG, PNG and WebP pictures can be read \(this file is image\/gif\)/);
    assert.equal(await page.locator('.thumb').count(), 0);
    const files = [];
    for (let i = 0; i < 3; i++) files.push(await picture(page, { w: 50 + i, h: 50, name: `p${i}.png` }));
    await page.setInputFiles(fileInput, files);
    await page.waitForFunction(() => document.querySelectorAll('.thumb').length === 2);
    await msg.filter({ hasText: 'Only 2 pictures of one recipe' }).waitFor();
    assert.ok(await page.getByRole('button', { name: PICK }).isDisabled());
    assert.match(await panel(page, 'image').textContent(), /That is the most pictures one recipe can have \(2\)\./);
    assert.equal(drafts(stub).length, 0);
  }));

test('while waiting: button disabled, status says a minute or two, elapsed time; Cancel aborts and keeps the input', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const release = stub.holdDrafts();
    await open(page, 'image');
    await page.setInputFiles(fileInput, await picture(page, { w: 100, h: 80 }));
    await page.locator('.thumb canvas').waitFor();
    await page.getByRole('button', { name: 'Read the picture' }).click();
    const status = panel(page, 'image').locator('.draft-status');
    await status.waitFor();
    assert.match(await status.textContent(), /An AI model is reading the picture\. This can take a minute or two\./);
    assert.equal(await status.getByRole('progressbar').count(), 1);
    assert.equal(await status.locator('xpath=..').getAttribute('aria-live'), 'polite');
    assert.ok(await page.getByRole('button', { name: 'Read the picture' }).isDisabled());
    assert.ok(await page.getByRole('button', { name: PICK }).isDisabled(), 'no new pictures while reading');
    await waitForRequests(stub, 'POST', '/api/recipes/draft');
    await status.locator('.draft-clock', { hasText: '0:01' }).waitFor();
    await status.getByRole('button', { name: 'Cancel' }).click();
    await panel(page, 'image').getByText('Cancelled. Your picture is still here.').waitFor();
    assert.equal(await page.locator('.thumb').count(), 1);
    assert.ok(await page.getByRole('button', { name: 'Read the picture' }).isEnabled());
    // the stub answers after the abort; the page ignores it
    release();
    for (let i = 0; i < 100 && stub.draftsAnswered < 1; i++) await page.waitForTimeout(20);
    assert.equal(stub.draftsAnswered, 1);
    await page.waitForTimeout(200);
    assert.equal(await hash(page), '#/new/picture');
    assert.deepEqual(await handoffs(page), [], 'nothing was handed to the editor');
    assert.equal(await panel(page, 'image').locator('.draft-status').count(), 0);
  }));

test('leaving the page while waiting cancels the request; its answer goes nowhere', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const release = stub.holdDrafts();
    await open(page, 'text');
    await page.fill('#draft-text', 'a recipe');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await waitForRequests(stub, 'POST', '/api/recipes/draft');
    await page.getByRole('link', { name: 'Add a recipe' }).first().click();
    await page.getByRole('heading', { level: 1, name: 'Add a recipe' }).waitFor();
    // now the answer comes
    release();
    for (let i = 0; i < 100 && stub.draftsAnswered < 1; i++) await page.waitForTimeout(20);
    assert.equal(stub.draftsAnswered, 1);
    await page.waitForTimeout(200);
    assert.equal(await hash(page), '#/new');
    assert.deepEqual(await handoffs(page), []);
    // coming back: the text is there and the button works again
    await card(page, 'From text').click();
    await page.getByRole('heading', { level: 1, name: 'From text' }).waitFor();
    assert.equal(await page.inputValue('#draft-text'), 'a recipe');
    assert.ok(await page.getByRole('button', { name: 'Sort into a recipe' }).isEnabled());
  }));

test('a second press (click or Enter) while waiting sends no second request', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const release = stub.holdDrafts();
    await open(page, 'url');
    await page.fill('#draft-url', 'https://example.com/pancakes');
    await page.evaluate(() => { const b = [...document.querySelectorAll('#way-panel-url button')].find((x) => x.textContent === 'Get recipe'); b.click(); b.click(); });
    await page.press('#draft-url', 'Enter');
    // all three presses were handled while the first request is still waiting
    await waitForRequests(stub, 'POST', '/api/recipes/draft');
    release();
    await handedOff(page);
    await page.waitForTimeout(200);
    assert.equal(drafts(stub).length, 1);
  }));

// one mechanism (a banner from the error code): each way, each prefix, both links, and the two codes
// the real server sends
const ERROR_CASES = [
  { way: 'url', fixture: 'fetch_failed', next: /paste it as text instead/, link: 'Paste the recipe text instead', goes: 'text' },
  { way: 'text', fixture: 'too_many_requests', prefix: 'Too many requests: ', next: /Wait a minute/ },
  { way: 'image', fixture: 'no_recipe_found', next: /sharper, well lit picture/ },
  // the real server's codes (src): 503 is `unavailable`, too many pictures is a 413
  { way: 'text', fixture: 'real_unavailable', fx: { status: 503, body: { error: { code: 'unavailable', message: 'the AI model is not reachable' } } }, prefix: 'Temporarily unavailable: ', next: /type the recipe in/, link: 'Type it in', goes: 'type' },
  { way: 'image', fixture: 'real_too_many_pictures', fx: { status: 413, body: { error: { code: 'payload_too_large', message: 'at most 4 pictures' } } }, next: /Remove a picture or use a smaller one/ },
];
for (const c of ERROR_CASES) {
  test(`error ${c.fixture} for ${c.way}: the server's message, a next step, the input is kept`, () =>
    withPage({ login: 'alice', allowHttp: ERR_STATUSES }, async ({ page, stub }) => {
      const fx = c.fx || DR.errors[c.fixture];
      stub.override('POST', '/api/recipes/draft', fx.status, fx.body);
      await open(page, c.way);
      if (c.way === 'url') { await page.fill('#draft-url', 'https://example.com/x'); await page.getByRole('button', { name: 'Get recipe' }).click(); }
      if (c.way === 'text') { await page.fill('#draft-text', 'some recipe'); await page.getByRole('button', { name: 'Sort into a recipe' }).click(); }
      if (c.way === 'image') {
        await page.setInputFiles(fileInput, await picture(page, { w: 60, h: 60 }));
        await page.locator('.thumb canvas').waitFor();
        await page.getByRole('button', { name: 'Read the picture' }).click();
      }
      const banner = panel(page, c.way).locator('.banner[role=alert]');
      await banner.waitFor();
      const t = await banner.textContent();
      assert.ok(t.startsWith((c.prefix || '') + fx.body.error.message), t);
      if (c.next) assert.match(t, c.next);
      if (c.way === 'url') assert.equal(await page.inputValue('#draft-url'), 'https://example.com/x');
      if (c.way === 'text') assert.equal(await page.inputValue('#draft-text'), 'some recipe');
      if (c.way === 'image') assert.equal(await page.locator('.thumb').count(), 1);
      assert.equal(await hash(page), '#/new/' + PATH[c.way], 'still on this way');
      assert.deepEqual(await handoffs(page), [], 'nothing was handed to the editor');
      assert.equal(await panel(page, c.way).locator('.draft-status').count(), 0, 'the status line is gone');
      assert.ok(await panel(page, c.way).locator('.way-go').isEnabled(), 'the button works again');
      if (c.link) {
        await banner.getByRole('link', { name: c.link }).click();
        await page.waitForFunction((h) => location.hash === h, '#/new/' + c.goes);
        await page.getByRole('heading', { level: 1, name: c.goes === 'type' ? 'New recipe' : 'From text' }).waitFor();
      }
    }));
}

test('a way the server cannot offer stays visible, marked unavailable, with the reason (the AI is on, no picture-reading model)', () =>
  withPage({ login: 'alice', stub: { drafts: { ...DR.me_drafts, image: false } } }, async ({ page }) => {
    await open(page);
    // still reachable; the reason is part of the card's accessible description and is shown
    const described = (name) => card(page, name).evaluate((a) => (a.getAttribute('aria-describedby') || '').split(' ').map((id) => document.getElementById(id).textContent).join(' | '));
    assert.match(await described('From a picture'), /No picture-reading AI model is configured on this server\.$/);
    assert.doesNotMatch(await described('From text'), /configured|turned off/);
    assert.doesNotMatch(await described('From a web address'), /configured|turned off/);
    assert.match(await card(page, 'From a picture').textContent(), /Not available/);
    assert.equal(await page.locator('.add-choice.is-off').count(), 1);
    assert.ok(await card(page, 'From a picture').isVisible());
  }));

test('without AI drafts the ways that need the AI are not offered; their pages say why', () =>
  withPage({ login: 'alice', allowHttp: [502], stub: { drafts: { ...DR.me_drafts, text: false, image: false } } }, async ({ page, stub }) => {
    await open(page);
    assert.equal(await card(page, 'From a picture').count(), 0);
    assert.equal(await card(page, 'From text').count(), 0);
    assert.equal(await card(page, 'From a web address').count(), 1, 'a page that carries recipe data needs no AI');
    assert.equal(await page.locator('.add-choice.is-off').count(), 0);
    // reached by its address all the same, the page says that it is not available
    await open(page, 'image');
    await page.getByRole('heading', { level: 1, name: 'From a picture' }).waitFor();
    assert.match(await panel(page, 'image').textContent(), /Not available on this server.*Pictures are read by the AI features, which are switched off or not set up on this server\./);
    assert.ok(await page.getByRole('button', { name: 'Read the picture' }).isDisabled());
    assert.ok(await page.getByRole('button', { name: PICK }).isDisabled());
    assert.ok(await panel(page, 'image').getByRole('link', { name: 'Type it in' }).isVisible(), 'the panel offers another way');
    await paste(page, [await picture(page, { w: 40, h: 40 })]);
    await page.waitForTimeout(200);
    assert.equal(await page.locator('.thumb').count(), 0);
    await open(page, 'text');
    assert.match(await panel(page, 'text').textContent(), /Pasted text is sorted into a recipe by the AI features, which are switched off or not set up on this server\./);
    assert.equal(await panel(page, 'text').getByRole('link', { name: 'Log in' }).count(), 0, 'a login would not help');
    assert.ok(await page.locator('#draft-text').isDisabled());
    assert.ok(await page.getByRole('button', { name: 'Sort into a recipe' }).isDisabled());
    // a failed fetch then points to typing it in, not to the unavailable text way
    stub.override('POST', '/api/recipes/draft', 502, DR.errors.fetch_failed.body);
    await open(page, 'url');
    await page.fill('#draft-url', 'https://example.com/x');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const banner = panel(page, 'url').locator('.banner[role=alert]');
    await banner.getByRole('link', { name: 'Type it in' }).waitFor();
    assert.equal(await banner.getByRole('link', { name: 'Paste the recipe text instead' }).count(), 0);
    assert.equal(drafts(stub).length, 1);
  }));

test('without AI drafts the web address page says before the attempt what it can read, and an address that needs the AI fails with that reason', () =>
  withPage({ login: 'alice', allowHttp: [403, 503], stub: { drafts: { ...DR.me_drafts, text: false, image: false } } }, async ({ page, stub }) => {
    await open(page, 'url');
    await page.getByRole('heading', { level: 1, name: 'From a web address' }).waitFor();
    assert.match(await page.locator('.page-head').textContent(), /filled in from the recipe data the page carries/);
    const note = page.locator('#way-url-no-ai');
    assert.equal(await note.textContent(), 'Most recipe sites carry recipe data, and their pages can be read. Other pages and video links need the AI features, which are switched off or not set up on this server.');
    assert.equal(await note.getByRole('link').count(), 0);
    assert.ok(await page.locator('#draft-url').isEnabled(), 'a page that carries recipe data can still be read');
    // a video link: the server says that no model is configured (503), the page says it plainly
    stub.override('POST', '/api/recipes/draft', 503, { error: { code: 'unavailable', message: 'no AI model is configured (LLM_MODEL), so a video cannot be turned into a recipe' } });
    await page.fill('#draft-url', 'https://www.instagram.com/reel/abc123/');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const banner = panel(page, 'url').locator('.banner[role=alert]');
    await banner.getByRole('link', { name: 'Type it in' }).waitFor();
    assert.match(await banner.textContent(), /^This address can only be read with the AI features, which are switched off or not set up on this server\. Type the recipe in instead\./);
    assert.doesNotMatch(await banner.textContent(), /LLM_MODEL|Try again later|Log in|session/);
    // switched off (403 feature_off) reads the same
    stub.override('POST', '/api/recipes/draft', 403, { error: { code: 'feature_off', message: 'this feature is switched off on this server: AI recipe drafts (setting ai.enabled)', feature: 'drafts' } });
    await page.getByRole('button', { name: 'Get recipe' }).click();
    await page.waitForFunction(() => /switched off or not set up/.test(document.querySelector('#way-panel-url .banner[role=alert]')?.textContent || ''));
    assert.doesNotMatch(await banner.textContent(), /setting ai\.enabled|Try again later/);
  }));

test('with the AI set up the web address page has no such note', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await open(page, 'url');
    await page.getByRole('heading', { level: 1, name: 'From a web address' }).waitFor();
    assert.equal(await page.locator('#way-url-no-ai').count(), 0);
    assert.match(await page.locator('.page-head').textContent(), /The form is filled in from it/);
  }));

// a server where anybody may add and the AI is for people who are logged in
const OPEN_ADD = { preset: 'kiosk', levels: { add: 'anyone' } };

test('a visitor who may add but must log in for the AI: the pages say "log in", and so does a draft that turns out to need the AI', () =>
  withPage({ allowHttp: [401], stub: { access: OPEN_ADD, users: ['alice'] } }, async ({ page, stub }) => {
    await open(page);
    assert.equal(await card(page, 'From text').count(), 0);
    assert.equal(await card(page, 'From a web address').count(), 1);
    await open(page, 'text');
    await page.getByRole('heading', { level: 1, name: 'From text' }).waitFor();
    assert.match(await panel(page, 'text').textContent(), /Log in to use this.*Pasted text is sorted into a recipe by the AI features, which need a login on this server\./);
    assert.equal(await panel(page, 'text').getByRole('link', { name: 'Log in' }).getAttribute('href'), '#/login?next=' + encodeURIComponent('#/new/text'));
    await open(page, 'url');
    const note = page.locator('#way-url-no-ai');
    assert.match(await note.textContent(), /Other pages and video links need the AI features, which need a login on this server\. Log in$/);
    assert.equal(await note.getByRole('link', { name: 'Log in' }).getAttribute('href'), '#/login?next=' + encodeURIComponent('#/new/url'));
    // the server's refusal for the access group `ai` (401): not "your session has expired"
    stub.override('POST', '/api/recipes/draft', 401, { error: { code: 'unauthorized', message: 'log in to use the AI features (missing or invalid credentials).', group: 'ai' } });
    await page.fill('#draft-url', 'https://www.instagram.com/reel/abc123/');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const banner = panel(page, 'url').locator('.banner[role=alert]');
    await banner.getByRole('link', { name: 'Log in' }).waitFor();
    assert.match(await banner.textContent(), /^This address can only be read with the AI features, which need a login on this server\./);
    assert.doesNotMatch(await banner.textContent(), /session has expired/);
    assert.ok(await banner.getByRole('link', { name: 'Type it in' }).isVisible());
    assert.equal(await page.locator('#draft-url').inputValue(), 'https://www.instagram.com/reel/abc123/', 'what was entered stays');
  }));

test('a visitor who may add, on a server without the AI: no "log in" anywhere on the add pages', () =>
  withPage({ stub: { access: OPEN_ADD, users: ['alice'], drafts: { ...DR.me_drafts, text: false, image: false } } }, async ({ page }) => {
    await open(page, 'url');
    assert.match(await page.locator('#way-url-no-ai').textContent(), /which are switched off or not set up on this server\.$/);
    await open(page, 'image');
    await page.getByRole('heading', { level: 1, name: 'From a picture' }).waitFor();
    assert.match(await panel(page, 'image').textContent(), /Not available on this server/);
    assert.equal(await page.locator('main').getByRole('link', { name: 'Log in' }).count(), 0);
  }));

test('on a phone the read button is still on screen with two pictures (the usual case)', () =>
  withPage({ login: 'alice', viewport: { width: 390, height: 664 } }, async ({ page }) => {
    await open(page, 'image');
    await page.setInputFiles(fileInput, [await picture(page, { w: 300, h: 400, name: 'a.png' }), await picture(page, { w: 300, h: 400, name: 'b.png' })]);
    await page.locator('.thumb canvas').nth(1).waitFor();
    const read = page.getByRole('button', { name: 'Read the 2 pictures' });
    const bottom = await read.evaluate((b) => b.getBoundingClientRect().bottom);
    if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT });
    assert.ok(bottom <= 664, `the read button ends at ${Math.round(bottom)}px, below the 664px screen`);
    assert.equal(await page.locator('.drop-icon').isVisible(), false, 'the big picture icon steps aside once pictures are in');
    if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT });
  }));

test('on a phone the link to the original is folded away until it is asked for or holds a link', () =>
  withPage({ login: 'alice', viewport: { width: 390, height: 664 } }, async ({ page, stub }) => {
    await open(page, 'image');
    const fold = page.locator('#way-panel-image details.draft-link-fold');
    const link = page.getByLabel('Link to the original');
    assert.equal(await fold.evaluate((d) => d.open), false);
    assert.equal(await link.isVisible(), false);
    await fold.locator('summary', { hasText: 'Add a link to the original' }).click();
    await link.fill('example.com/card');
    // left and come back to: a field that holds a link is shown
    await page.evaluate(() => { location.hash = '#/new'; });
    await page.getByRole('heading', { level: 1, name: 'Add a recipe' }).waitFor();
    await open(page, 'image');
    assert.equal(await fold.evaluate((d) => d.open), true);
    assert.equal(await link.inputValue(), 'example.com/card');
    await page.setInputFiles(fileInput, await picture(page, { w: 300, h: 400, name: 'a.png' }));
    await page.locator('.thumb canvas').waitFor();
    await page.getByRole('button', { name: 'Read the picture' }).click();
    await waitForRequests(stub, 'POST', '/api/recipes/draft', 1);
    assert.equal(drafts(stub)[0].body.url, 'https://example.com/card');
    // the text way folds it the same way
    await open(page, 'text');
    assert.equal(await page.locator('#way-panel-text details.draft-link-fold').evaluate((d) => d.open), false);
  }));

test('on a wide screen the link to the original is not folded', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await open(page, 'image');
    assert.equal(await page.locator('.draft-link-fold').count(), 0);
    assert.ok(await page.getByLabel('Link to the original').isVisible());
  }));

// ---- after the hand-off: the editor's side ----------------------------------------------------
// The whole journey through the real editor: the form filled from the draft, the notice saying
// where the values came from with the server's warnings, the live preview, the "replace what I
// typed?" question, and saving through the ordinary create. The editor's own details are in
// editor.test.cjs.
const formOf = (page) => page.evaluate(() => ({
  title: document.querySelector('input[name=title]').value,
  description: document.querySelector('input[name=description]').value,
  servings: document.querySelector('input[name=servings]').value,
  prep: document.querySelector('input[name=prep]').value,
  cook: document.querySelector('input[name=cook]').value,
  source: document.querySelector('input[name=source]').value,
  author: document.querySelector('input[name=author]').value,
  tags: [...document.querySelectorAll('form [data-kind=tag]')].map((x) => x.dataset.name),
  categories: [...document.querySelectorAll('form [data-kind=cat]')].map((x) => x.dataset.name),
  body: document.querySelector('textarea[name=body]').value,
}));
const asForm = (d) => {
  const s = (x) => (x == null ? '' : String(x));
  // the yield as written (`servings_text`) wins over the plain number; the suggested labels the
  // draft does not hold itself are in the fields too
  const withSuggested = (own, more) => [...own, ...(more || []).filter((x) => !own.some((o) => o.toLowerCase() === x.toLowerCase()))];
  return { title: s(d.title), description: s(d.description), servings: s(d.servings_text || d.servings), prep: s(d.prep_minutes), cook: s(d.cook_minutes), source: s(d.source), author: s(d.author),
    tags: withSuggested(d.tags, d.suggested_tags), categories: withSuggested(d.categories, d.suggested_categories), body: d.body };
};

test('after a hand-off the editor shows the filled form, the notice and the preview', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    // structured data from a web page, with a warning
    await open(page, 'url');
    await page.fill('#draft-url', 'https://example.com/pancakes');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    await handedOff(page);
    const ud = DR.url_structured.body;
    assert.deepEqual(await formOf(page), asForm(ud.draft));
    let notice = page.locator('.draft-notice');
    let t = await notice.textContent();
    assert.match(t, /These values were taken from the recipe data on the web page\./);
    assert.doesNotMatch(t, /AI model/);
    assert.match(t, /Check them against the page before you save\./);
    assert.match(t, /Nothing is saved until you press “Save recipe”/);
    // an informational note starts collapsed: "1 note", opened by a click
    assert.doesNotMatch(t, /Things to check:/);
    const notes = notice.locator('details.draft-warnings');
    assert.equal(await notes.getAttribute('open'), null);
    assert.equal(await notes.locator('summary').innerText(), '1 note');
    assert.equal(await notice.locator('li').first().isVisible(), false);
    await notes.locator('summary').click();
    await notice.locator('li').first().waitFor({ state: 'visible' });
    assert.deepEqual(await notice.locator('li').allTextContents(), ud.warnings);
    await page.locator('.preview-box .chip.chip-ing', { hasText: '2 cups flour' }).waitFor();
    // stays while the user edits, goes when dismissed
    await page.fill('input[name=title]', 'Pancakes!');
    await page.waitForTimeout(350);
    assert.ok(await notice.isVisible());
    await notice.getByRole('button', { name: 'Dismiss' }).click();
    assert.equal(await page.locator('.draft-notice').count(), 0);

    // an AI draft from pasted text (the edited form is replaced only after asking)
    await open(page, 'text');
    await page.fill('#draft-text', 'Grandma’s pancakes: flour, milk, eggs. Whisk, fry.');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.getByRole('dialog', { name: 'Replace what you typed?' }).getByRole('button', { name: 'Replace' }).click();
    const td = DR.text_ai.body;
    await page.waitForFunction((x) => document.querySelector('input[name=title]').value === x, td.draft.title);
    assert.deepEqual(await formOf(page), asForm(td.draft));
    notice = page.locator('.draft-notice');
    t = await notice.textContent();
    assert.match(t, new RegExp(`An AI model \\(${td.model.replace(/\./g, '\\.')}\\) read the text you pasted and filled in this form\\.`));
    assert.match(t, /Check the quantities, times and steps against the original before you save/);
    assert.doesNotMatch(t, /Things to check/);
    await page.locator('.preview-box .chip.chip-ing', { hasText: '300 ml milk' }).waitFor();
  }));

test('a draft over text the user typed in the editor asks first; declining keeps the form', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await page.evaluate(() => { location.hash = '#/new/type'; });
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
    await page.fill('input[name=title]', 'My own soup');
    await page.fill('textarea[name=body]', 'Simmer @leeks{3}.');
    // back to the chooser by the page's own link, then a way: no "leave without saving?" question
    await page.getByRole('link', { name: 'Add a recipe' }).first().click();
    await page.getByRole('heading', { level: 1, name: 'Add a recipe' }).waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0);
    await open(page, 'text');
    await page.fill('#draft-text', 'a recipe');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    const dlg = page.getByRole('dialog', { name: 'Replace what you typed?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /The form already has text you typed\. Replace it/);
    await dlg.getByRole('button', { name: 'Keep my text' }).click();
    assert.equal(await page.inputValue('input[name=title]'), 'My own soup');
    assert.equal(await page.inputValue('textarea[name=body]'), 'Simmer @leeks{3}.');
    assert.equal(await page.locator('.draft-notice').count(), 0);
    // an untouched earlier draft is replaced without asking
    await page.fill('input[name=title]', '');
    await page.fill('textarea[name=body]', '');
    await open(page, 'url');
    await page.fill('#draft-url', 'https://example.com/pancakes');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
    // either the form fills, or (wrongly) the editor asks: report which
    await page.waitForFunction((x) => document.querySelector('input[name=title]')?.value === x || document.querySelector('dialog[open]'), DR.url_structured.body.draft.title);
    assert.equal(await page.getByRole('dialog').count(), 0, 'an emptied form is not "text you typed"');
    assert.equal(await page.inputValue('input[name=title]'), DR.url_structured.body.draft.title);
    await open(page, 'text');
    await page.fill('#draft-text', 'a recipe');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.waitForFunction((x) => document.querySelector('input[name=title]')?.value === x, DR.text_ai.body.draft.title);
    await page.waitForTimeout(100);
    assert.equal(await page.getByRole('dialog').count(), 0, 'no question over an untouched draft');
    assert.equal(creates(stub).length, 0);
  }));

// ---- several recipes and video links (docs/DRAFTS.md; the queue itself is
// in draft_queue.test.cjs) ---------------------------------------------------------------------

test('with video links on, the web address way says so; a YouTube address gets the longer wait message', () =>
  withPage({ login: 'alice', stub: { drafts: { ...DR.me_drafts, video: true } } }, async ({ page, stub }) => {
    await open(page);
    assert.match(await card(page, 'From a web address').textContent(), /a recipe page or a video\./);
    await open(page, 'url');
    const box = page.getByLabel('Web address of a recipe page or a video link');
    assert.match(await panel(page, 'url').textContent(), /or the link to a video \(YouTube, Facebook, Instagram, TikTok, Dailymotion\)/);
    const release = stub.holdDrafts();
    await box.fill('https://youtu.be/dQw4w9WgXcQ');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const doing = panel(page, 'url').locator('.draft-doing');
    await doing.waitFor();
    assert.match(await doing.textContent(), /Reading the video.*takes longer than a page/);
    release();
    const h = await handedOff(page);
    assert.equal(h.sourceLabel, 'the video');
    assert.deepEqual(drafts(stub)[0].body, { source: 'url', url: 'https://youtu.be/dQw4w9WgXcQ', choices: true });
  }));

test('a Facebook video address gets the longer wait message too', () =>
  withPage({ login: 'alice', stub: { drafts: { ...DR.me_drafts, video: true } } }, async ({ page, stub }) => {
    await open(page, 'url');
    const release = stub.holdDrafts();
    const url = 'https://www.facebook.com/reel/1834574887663460/?mibextid=rS40aB7S9Ucbxw6v';
    await page.getByLabel('Web address of a recipe page or a video link').fill(url);
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const doing = panel(page, 'url').locator('.draft-doing');
    await doing.waitFor();
    assert.match(await doing.textContent(), /Reading the video.*takes longer than a page/);
    release();
    const h = await handedOff(page);
    assert.equal(h.sourceLabel, 'the video');
    assert.deepEqual(drafts(stub)[0].body, { source: 'url', url, choices: true });
  }));

for (const url of [
  'https://www.tiktok.com/@some.cook/video/7716282466570407190?lang=en',
  'https://vm.tiktok.com/ZMabc12Xy/',
  'https://www.instagram.com/reel/DaSCSoWCdAx/?igsh=abc',
  'https://vimeo.com/76979871',
  'https://dai.ly/xa50n0q',
]) test(`a video address of another site gets the longer wait message too: ${url}`, () =>
  withPage({ login: 'alice', stub: { drafts: { ...DR.me_drafts, video: true } } }, async ({ page, stub }) => {
    await open(page, 'url');
    const release = stub.holdDrafts();
    await page.getByLabel('Web address of a recipe page or a video link').fill(url);
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const doing = panel(page, 'url').locator('.draft-doing');
    await doing.waitFor();
    assert.match(await doing.textContent(), /Reading the video.*takes longer than a page/);
    release();
    const h = await handedOff(page);
    assert.equal(h.sourceLabel, 'the video');
    assert.deepEqual(drafts(stub)[0].body, { source: 'url', url, choices: true });
  }));

test('a page or text with several recipes shows the chooser in its panel; the form stays', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    stub.chooseAnswers.url = DR.choose_page;
    stub.chooseAnswers.text = DR.choose_text;
    await open(page, 'url');
    await page.fill('#draft-url', 'https://blog.example/roundup');
    await page.getByRole('button', { name: 'Get recipe' }).click();
    const h = panel(page, 'url').getByRole('heading', { level: 2, name: 'This page has 2 recipes' });
    await h.waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'This page has 2 recipes', 'the focus moves to the list');
    assert.equal(await page.inputValue('#draft-url'), 'https://blog.example/roundup');
    assert.deepEqual(await handoffs(page), []);
    // a linked recipe page is echoed back with its url
    await page.getByRole('button', { name: 'Select none' }).click();
    await page.getByRole('checkbox', { name: /^Shortcrust pastry/ }).check();
    await page.getByRole('button', { name: 'Draft 1 recipe' }).click();
    await handedOff(page);
    const pick = drafts(stub).at(-1).body;
    assert.deepEqual(pick, { source: 'url', url: 'https://blog.example/roundup', choices: true, pick: DR.choose_page.body.choices[1] });

    await open(page, 'text');
    await page.fill('#draft-text', 'two recipes');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await panel(page, 'text').getByRole('heading', { level: 2, name: 'This text has 2 recipes' }).waitFor();
    // asking again from the form replaces the list
    stub.chooseAnswers.text = null;
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
  }));

test('a failed pick keeps the chooser and shows the error in the panel', () =>
  withPage({ login: 'alice', allowHttp: [502] }, async ({ page, stub }) => {
    stub.chooseAnswers.text = DR.choose_text;
    stub.pickAnswers.Pancakes = [DR.errors.fetch_failed];
    await open(page, 'text');
    await page.fill('#draft-text', 'two recipes');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.getByRole('button', { name: 'Select none' }).click();
    await page.getByRole('checkbox', { name: /^Pancakes/ }).check();
    await page.getByRole('button', { name: 'Draft 1 recipe' }).click();
    await panel(page, 'text').locator('.banner[role=alert]').waitFor();
    assert.ok(await page.getByRole('button', { name: 'Draft 1 recipe' }).isEnabled());
    assert.deepEqual(await handoffs(page), []);
  }));
