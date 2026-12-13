'use strict';
// Recipe pictures (docs/IMAGES.md) across the screens: picture-led home cards with a
// placeholder, the recipe page's hero, strip, step pictures and lightbox, cook mode, the editor's
// Pictures section (uploads with progress, cancel and errors; reorder; Make main; step pictures
// from the toolbar; save blocked during uploads; the create request and the front matter an edit
// writes), a web page's picture in a draft, print, Scale with pictures, and the cooktext helpers.
// The stub (`pictures: true`) serves drawn food stand-ins from tests/ui/fixtures/images and one
// picture path that answers 404.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PIC, detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const PHONE = { width: 360, height: 740 };
const P = PIC.pic;
const PICS = { pictures: true };

/** A picture file made on a canvas in the page (`w`×`h`, JPEG or PNG). */
async function pictureFile(page, w, h, name = 'photo.jpg', type = 'image/jpeg') {
  const b64 = await page.evaluate(([w, h, type]) => {
    const c = document.createElement('canvas'); c.width = w; c.height = h;
    const g = c.getContext('2d');
    g.fillStyle = '#d9a066'; g.fillRect(0, 0, w, h);
    let s = 7;
    const r = () => { s = (s * 16807) % 2147483647; return s / 2147483647; };
    for (let i = 0; i < 400; i++) { g.fillStyle = `hsl(${Math.floor(r() * 360)},60%,${30 + r() * 40}%)`; g.beginPath(); g.arc(r() * w, r() * h, 5 + r() * 60, 0, 7); g.fill(); }
    return c.toDataURL(type, 0.98).split(',')[1];
  }, [w, h, type]);
  return { name, mimeType: type, buffer: Buffer.from(b64, 'base64') };
}
/** Click `button` and give the file chooser it opens these files. */
async function choose(page, button, files) {
  const [fc] = await Promise.all([page.waitForEvent('filechooser'), button.click()]);
  await fc.setFiles(files);
}
const uploads = (stub) => stub.requests('POST', '/api/images');
const settled = (page) => page.waitForFunction(() => ![...document.querySelectorAll('.pic img')].some((i) => !i.complete));

// ---- home ---------------------------------------------------------------------------------------

test('home: cards lead with the thumbnail; recipes without one (or whose picture fails) get the placeholder', () =>
  withPage({ stub: PICS, allowHttp: [404] }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await settled(page);
    const card = (t) => page.locator('.recipe-card', { hasText: t });
    const img = card('Garlic Pasta').locator('.recipe-card-media img');
    assert.equal(await img.getAttribute('src'), '/' + PIC.MANIFEST.pasta.thumb);
    // cards stay on the thumbnail: no srcset, so a dense phone screen does not fetch full pictures
    assert.equal(await img.getAttribute('srcset'), null);
    assert.equal(await img.getAttribute('sizes'), null);
    // the first row (four cards) loads at once and first; the rest when scrolled near
    assert.equal(await img.getAttribute('loading'), null);
    assert.equal(await img.getAttribute('fetchpriority'), 'high');
    const later = card('Tomato Soup').locator('.recipe-card-media img');
    assert.equal(await later.getAttribute('loading'), 'lazy');
    assert.equal(await later.getAttribute('fetchpriority'), null);
    assert.equal(await img.getAttribute('decoding'), 'async');
    assert.equal(await img.getAttribute('alt'), '', 'the link already says the title');
    assert.equal(await img.getAttribute('width'), '1200');
    assert.equal(await img.getAttribute('height'), '800');
    // the whole card is still one link, named by its title
    assert.equal(await page.locator('.recipe-card a, .recipe-card button').count(), 0);
    await page.getByRole('link', { name: /^Garlic Pasta/ }).waitFor();
    // no picture, an external one, and one that fails to load: the placeholder with the initial
    for (const [t, letter] of [['Lemon Rice', 'L'], ['Shakshuka', 'S'], ['Winter Stew', 'W']]) {
      await card(t).locator('.pic-placeholder').waitFor();
      assert.equal(await card(t).locator('.pic-initial').textContent(), letter);
      assert.equal(await card(t).locator('img').count(), 0, t + ': no broken image');
    }
    assert.equal(await card('Winter Stew').locator('.pic.is-failed').count(), 1);
    assert.equal(await page.locator('.recipe-card .pic-placeholder[aria-hidden=true]').count(), 4); // + Old Soup
  }));

// ---- recipe page --------------------------------------------------------------------------------

test('recipe whose picture is only on another site shows no picture; one that fails shows the placeholder', () =>
  withPage({ stub: PICS, hash: '#/r/shakshuka', allowHttp: [404] }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Shakshuka', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-hero, img').count(), 0, 'external pictures are never fetched');
    await page.evaluate(() => { location.hash = '#/r/winter-stew'; });
    await page.getByRole('heading', { name: 'Winter Stew', level: 1 }).waitFor();
    await page.locator('.recipe-hero .pic.is-failed .pic-placeholder').waitFor();
    assert.equal(await page.locator('.recipe-hero img').count(), 0);
    assert.match(await page.locator('.recipe-hero').textContent(), /Winter Stew \(the picture could not be loaded\)/);
  }));

test('lightbox: every picture in order, buttons, arrow keys, swipe, counter, Escape returns focus', () =>
  withPage({ stub: PICS, hash: '#/r/' + PASTA }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const opener = page.getByRole('button', { name: 'Garlic Pasta, show larger' });
    await opener.click();
    const d = page.getByRole('dialog', { name: 'Garlic Pasta' });
    await d.waitFor();
    const shown = async () => [await d.locator('.lightbox-stage img').getAttribute('alt'), await d.locator('.lightbox-count').textContent()];
    assert.deepEqual(await shown(), ['Garlic Pasta', '1 of 6']);
    assert.equal(await d.locator('.lightbox-stage img').getAttribute('src'), '/' + P('pasta'));
    assert.equal(await d.getByRole('button', { name: 'Previous picture' }).isDisabled(), true);
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Next picture');
    await page.keyboard.press('ArrowRight');
    assert.deepEqual(await shown(), ['Garlic Pasta, picture 2', '2 of 6']);
    await d.getByRole('button', { name: 'Next picture' }).click();
    assert.deepEqual(await shown(), ['Garlic Pasta, picture 3', '3 of 6']);
    await page.keyboard.press('ArrowRight');
    assert.deepEqual(await shown(), ['Step 1', '4 of 6']);
    assert.equal(await d.locator('.lightbox-caption').textContent(), 'Step 1');
    // swipe left = next, swipe right = previous
    const box = await d.locator('.lightbox-stage').boundingBox();
    const swipe = async (dx) => { await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2); await page.mouse.down(); await page.mouse.move(box.x + box.width / 2 + dx, box.y + box.height / 2, { steps: 4 }); await page.mouse.up(); };
    await swipe(-120);
    assert.deepEqual(await shown(), ['Step 2, picture 1', '5 of 6']);
    await swipe(120);
    assert.deepEqual(await shown(), ['Step 1', '4 of 6']);
    await page.keyboard.press('End');
    assert.deepEqual(await shown(), ['Step 2, picture 2', '6 of 6']);
    assert.equal(await d.getByRole('button', { name: 'Next picture' }).isDisabled(), true);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Garlic Pasta, show larger');
    // a step picture opens the same lightbox at its place
    await page.getByRole('button', { name: 'Step 2, picture 2, show larger' }).click();
    assert.deepEqual(await shown(), ['Step 2, picture 2', '6 of 6']);
    await d.getByRole('button', { name: 'Close pictures' }).click();
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Step 2, picture 2, show larger');
    // a strip picture too
    await page.getByRole('button', { name: 'Garlic Pasta, picture 3, show larger' }).click();
    assert.deepEqual(await shown(), ['Garlic Pasta, picture 3', '3 of 6']);
  }));

// ---- cook mode ----------------------------------------------------------------------------------

test('cook mode: the step\'s pictures with the step (no hero); tap opens them large; keys stay in the lightbox', () =>
  withPage({ stub: PICS, hash: '#/r/' + PASTA + '/cook', viewport: PHONE, context: { hasTouch: true } }, async ({ page }) => {
    await page.locator('.cook-step').waitFor();
    assert.equal(await page.locator('.recipe-hero').count(), 0);
    const img = page.locator('.cook-step-pics img');
    assert.equal(await img.getAttribute('src'), '/' + P('garlic-pan'), 'cook mode uses the full picture');
    assert.equal(await img.getAttribute('alt'), 'Step 1');
    // portrait phone: under the text, limited height, the text stays on screen
    const text = await page.locator('.cook-text').boundingBox();
    const pic = await page.locator('.cook-step-pics').boundingBox();
    assert.ok(pic.y >= text.y + text.height);
    assert.ok(pic.height <= PHONE.height * 0.3, 'height ' + pic.height);
    await page.getByRole('button', { name: 'Step 1, show larger' }).click();
    const d = page.getByRole('dialog', { name: 'Garlic Pasta' });
    await d.waitFor();
    await page.keyboard.press('ArrowRight');
    assert.match(await page.locator('.cook-count').textContent(), /Step 1 of 2/);
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    await page.keyboard.press('ArrowRight');
    await page.waitForFunction(() => /Step 2 of 2/.test(document.querySelector('.cook-count').textContent));
    assert.equal(await page.locator('.cook-step-pics img').count(), 2);
  }));

// ---- editor: new recipe -------------------------------------------------------------------------

test('editor: a main picture is prepared in the browser and uploaded at once, within the limits; create sends image and images', () =>
  withPage({ login: 'alice', hash: '#/new/type' }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.waitFor();
    // between About and Ingredients and steps
    assert.deepEqual(await page.locator('.editor-form > section h2').allTextContents(), ['About', 'Pictures', 'Ingredients and steps']);
    await choose(page, section.getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 2400, 1800, 'big.jpg'));
    await section.getByRole('button', { name: 'Replace the main picture' }).waitFor();
    const up = uploads(stub)[0];
    assert.deepEqual(Object.keys(up.body).sort(), ['data', 'media_type', 'thumb']);
    assert.deepEqual(Object.keys(up.body.thumb).sort(), ['data', 'media_type']);
    assert.equal(up.body.media_type, 'image/jpeg');
    assert.equal(up.headers['x-csrf-token'] != null, true);
    const full = Buffer.from(up.body.data, 'base64'), thumb = Buffer.from(up.body.thumb.data, 'base64');
    const fk = PIC.sniff(full), tk = PIC.sniff(thumb);
    assert.deepEqual([fk.width, fk.height], [1600, 1200]);
    assert.deepEqual([tk.width, tk.height], [480, 360]);
    assert.ok(full.length <= PIC.IMAGE_LIMITS.max_bytes && thumb.length <= PIC.IMAGE_LIMITS.max_thumb_bytes);
    // the uploaded (pending) picture is shown from the server
    const path = [...stub.pendingImages.keys()][0];
    await page.waitForFunction((p) => [...document.querySelectorAll('.pics-main img')].some((i) => i.getAttribute('src') === '/' + p.replace(/\.jpg$/, '.thumb.jpg')), path);
    // more pictures, several at once
    await choose(page, section.getByRole('button', { name: 'Add more pictures' }), [await pictureFile(page, 800, 600, 'a.png', 'image/png'), await pictureFile(page, 600, 900, 'b.jpg')]);
    await page.waitForFunction(() => document.querySelectorAll('.pics-list .pics-item-tools').length === 2);
    const pngUp = uploads(stub).find((r) => r.body.media_type === 'image/png');
    assert.ok(pngUp, 'a small PNG is kept as PNG');
    assert.equal(pngUp.body.thumb.media_type, 'image/jpeg');
    const paths = [...stub.pendingImages.keys()];
    await page.fill('input[name=title]', 'Picture Pie');
    await page.fill('textarea[name=body]', 'Bake the @pie{1}.');
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [post] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal(post.body.image, paths[0]);
    assert.deepEqual(post.body.images, paths.slice(1));
    await page.getByRole('heading', { name: 'Picture Pie', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-hero-btn img').getAttribute('src'), '/' + paths[0]);
  }));

test('editor: limits come from /api/me images; a missing object means the defaults', async () => {
  await withPage({ login: 'alice', hash: '#/new/type', stub: { images: { max_bytes: 40000, max_thumb_bytes: 8000, max_per_recipe: 2, types: ['image/jpeg'] } } }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await choose(page, section.getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 2000, 1500));
    await section.getByRole('button', { name: 'Replace the main picture' }).waitFor();
    const up = uploads(stub)[0].body;
    assert.ok(Buffer.from(up.data, 'base64').length <= 40000);
    assert.ok(Buffer.from(up.thumb.data, 'base64').length <= 8000);
    // a PNG is not an accepted type here
    await choose(page, section.getByRole('button', { name: 'Add more pictures' }), await pictureFile(page, 300, 200, 'x.png', 'image/png'));
    await section.getByText(/x\.png cannot be used: only JPEG pictures can be added/).waitFor();
    await section.getByRole('button', { name: 'Remove picture 1' }).click();
    // at most two pictures per recipe
    await choose(page, section.getByRole('button', { name: 'Add more pictures' }), [await pictureFile(page, 300, 200, 'a.jpg'), await pictureFile(page, 300, 200, 'b.jpg')]);
    await section.getByText(/at most 2 pictures; one was not added/).waitFor();
  });
  await withPage({ login: 'alice', hash: '#/new/type', stub: { images: null } }, async ({ page }) => {
    const s = await page.evaluate(async () => (await import('/assets/js/core/state.js')).getSession().images);
    assert.deepEqual(s, PIC.IMAGE_LIMITS);
  });
});

test('editor: progress while uploading, Cancel, Save blocked with a clear message, unsaved changes', () =>
  withPage({ login: 'alice', hash: '#/new/type' }, async ({ page, stub }) => {
    const release = stub.holdImageUploads();
    await page.fill('input[name=title]', 'Slow');
    await page.fill('textarea[name=body]', 'Wait.');
    const section = page.getByRole('region', { name: 'Pictures' });
    await choose(page, section.getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 900, 600));
    await section.getByRole('progressbar', { name: 'Uploading the main picture' }).waitFor();
    await page.getByRole('button', { name: 'Save recipe' }).click();
    await page.getByText('A picture is still uploading. Save again when it has finished, or cancel the upload.').waitFor();
    assert.match(await page.locator('.editor-bar-status').textContent(), /Wait for the picture upload to finish/);
    assert.equal(stub.requests('POST', '/api/recipes').filter((r) => r.path === '/api/recipes').length, 0);
    await section.getByRole('button', { name: 'Cancel uploading the main picture' }).click();
    await section.getByRole('button', { name: 'Add main picture' }).waitFor();
    // a picture alone is an unsaved change
    release();
    await page.fill('input[name=title]', '');
    await page.fill('textarea[name=body]', '');
    await choose(page, section.getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 400, 300));
    await section.getByRole('button', { name: 'Replace the main picture' }).waitFor();
    assert.match(await page.locator('.editor-bar-status').textContent(), /Unsaved changes/);
    await page.locator('.wordmark').click();
    await page.getByRole('dialog', { name: 'Leave without saving?' }).waitFor();
  }));

test('editor: 422 image_not_found says which picture is missing and what to do (the server names it in `image`)', () =>
  withPage({ login: 'alice', hash: '#/new/type', allowHttp: [422, 404] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await choose(page, section.getByRole('button', { name: 'Add main picture' }), await pictureFile(page, 600, 400));
    await section.getByRole('button', { name: 'Replace the main picture' }).waitFor();
    // the upload expires on the server before the recipe is saved
    stub.pendingImages.clear();
    await page.fill('input[name=title]', 'Late Soup');
    await page.fill('textarea[name=body]', 'Stir.');
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const b = page.locator('.editor-status .banner-error');
    await b.waitFor();
    assert.equal((await b.textContent()).replace(/\s+/g, ' ').trim(),
      'Not saved: the main picture is no longer on the server (an uploaded picture is kept for a day until the recipe is saved). Remove it and add it again, then save.');
    // a step token whose picture is gone
    const gone = 'images/0b/' + '0b'.repeat(32) + '.jpg';
    await section.getByRole('button', { name: 'Remove the main picture' }).click();
    await page.fill('textarea[name=body]', `Stir. [- image: ${gone} -]`);
    await page.getByRole('button', { name: 'Save recipe' }).click();
    await page.locator('.editor-status .banner-error', { hasText: `a picture in the steps is no longer on the server` }).waitFor();
    assert.match(await b.textContent(), new RegExp(`In the steps it is the line \\[- image: ${gone} -\\]\\.`));
  }));

test('editor: more pictures reorder by keyboard, Make main swaps, Remove keeps the focus in the list', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA + '/edit', stub: PICS }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    const list = section.getByRole('list', { name: 'More pictures' });
    const order = () => list.locator('img').evaluateAll((is) => is.map((i) => i.getAttribute('src')));
    await list.locator('img').first().waitFor();
    assert.deepEqual(await order(), ['/' + PIC.MANIFEST.plated.thumb, '/' + PIC.MANIFEST['garlic-pan'].thumb]);
    assert.equal(await section.getByRole('button', { name: 'Move picture 1 earlier' }).isDisabled(), true);
    await section.getByRole('button', { name: 'Move picture 2 earlier' }).focus();
    await page.keyboard.press('Enter');
    assert.deepEqual(await order(), ['/' + PIC.MANIFEST['garlic-pan'].thumb, '/' + PIC.MANIFEST.plated.thumb]);
    // the focus stays with the moved picture (its "earlier" button is now disabled: "later")
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Move picture 1 later');
    await page.waitForFunction(() => /Picture moved to place 1 of 2/.test([...document.querySelectorAll('[data-announcer]')].map((r) => r.textContent).join(' ')));
    assert.match(await page.locator('.editor-bar-status').textContent(), /Unsaved changes/);
    await page.getByRole('button', { name: 'Save changes' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/' + PASTA);
    assert.match(put.body.cook, new RegExp(`\\nimage: ${P('pasta')}\\nimages:\\n  - ${P('garlic-pan')}\\n  - ${P('plated')}\\n---`));
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    // Make main: the old main picture takes its place in the list
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta/edit'; });
    await section.getByRole('button', { name: 'Make picture 2 the main picture' }).click();
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), '/' + PIC.MANIFEST.plated.thumb);
    assert.deepEqual(await order(), ['/' + PIC.MANIFEST['garlic-pan'].thumb, '/' + PIC.MANIFEST.pasta.thumb]);
    await section.getByRole('button', { name: 'Remove picture 1' }).click();
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Remove picture 1');
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put2 = (await waitForRequests(stub, 'PUT', '/api/recipes/' + PASTA, 2))[1];
    assert.match(put2.body.cook, new RegExp(`\\nimage: ${P('plated')}\\nimages:\\n  - ${P('pasta')}\\n---`));
  }));

test('editor: a flow-style list and an external picture are kept; the external one is shown as such', () =>
  withPage({ login: 'alice', hash: '#/library', stub: PICS }, async ({ page, stub }) => {
    const src = `---\ntitle: Flow\nimage: "https://example.com/hero.jpg"  # from the old site\nimages: [${P('soup')}, 'https://example.com/x.jpg', ${P('pot')}]\n---\n\nStir.\n`;
    stub.addRecipe(detailFromSource({ id: 'flow-1', path: 'flow.cook', slug: 'flow' }, src));
    await page.evaluate(() => { location.hash = '#/r/flow/edit'; });
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.locator('.pics-main').getByText('Picture from another site, not shown').waitFor();
    assert.equal(await section.locator('.pics-list').getByText('Picture from another site, not shown').count(), 1);
    assert.equal(await section.locator('img[src^="https:"]').count(), 0, 'never fetched');
    // unchanged form: the identical file goes back
    await page.getByRole('button', { name: 'Save changes' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/flow-1');
    assert.equal(put.body.cook, src);
    await page.getByRole('heading', { name: 'Flow', level: 1 }).waitFor();
    await page.evaluate(() => { location.hash = '#/r/flow/edit'; });
    // move the soup picture after the external one: the list keeps its style and the URL its quotes
    await section.getByRole('button', { name: 'Move picture 1 later' }).click();
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put2 = (await waitForRequests(stub, 'PUT', '/api/recipes/flow-1', 2))[1];
    assert.equal(put2.body.cook, src.replace(`[${P('soup')}, 'https://example.com/x.jpg'`, `['https://example.com/x.jpg', ${P('soup')}`));
  }));

test('editor: pictures survive the trip to the login page after a 401', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA + '/edit', stub: PICS, allowHttp: [401] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.getByRole('button', { name: 'Remove picture 2' }).click();
    stub.override('PUT', '/api/recipes/' + PASTA, 401, { error: { code: 'unauthorized', message: 'missing or invalid credentials' } });
    await page.getByRole('button', { name: 'Save changes' }).click();
    await page.getByText(/Your changes are kept while you log in/).waitFor();
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await section.locator('.pics-list').waitFor();
    assert.equal(await section.locator('.pics-list .pics-item').count(), 1);
  }));

// ---- cooktext -----------------------------------------------------------------------------------

test('cooktext: image and images keys: add, replace, remove, reorder, block and flow lists, external values untouched', () =>
  withPage({}, async ({ page }) => {
    const A = P('pasta'), B = P('bread'), C = P('soup');
    const out = await page.evaluate(async ([A, B, C]) => {
      const { patchCookSource, splitCook, readPictureFields } = await import('/assets/js/core/cooktext.js');
      const patch = (src, ch) => patchCookSource(src, splitCook(src), ch).text;
      const none = '---\ntitle: X\n---\n\nStep.\n';
      const block = `---\ntitle: X\nimage: ${A}\nimages:\n    - ${B}   # the slice\n    - "https://example.com/a.jpg"\nx-other: 1\n---\n\nStep.\n`;
      const flow = `---\ntitle: X\nimages: [${B}, 'https://example.com/b.jpg']\n---\n\nStep.\n`;
      return {
        add: patch(none, { image: A, images: [B, C] }),
        replace: patch(block, { image: C }),
        remove: patch(block, { image: '', images: [] }),
        reorder: patch(block, { images: ['https://example.com/a.jpg', B, C] }),
        flowRemove: patch(flow, { images: ['https://example.com/b.jpg'] }),
        unchanged: patch(block, {}),
        readBlock: readPictureFields(block), readFlow: readPictureFields(flow), readNone: readPictureFields(none),
        legacy: patch('>> title: X\n\nStep.\n', { image: A }),
        legacyList: patch('>> title: X\n\nStep.\n', { images: [B, C] }),
        readLegacy: readPictureFields(`>> title: X\n>> image: ${A}\n>> images: ${B}, ${C}\n\nStep.\n`),
      };
    }, [A, B, C]);
    assert.equal(out.add, `---\ntitle: X\nimage: ${A}\nimages:\n  - ${B}\n  - ${C}\n---\n\nStep.\n`);
    assert.equal(out.replace, `---\ntitle: X\nimage: ${C}\nimages:\n    - ${B}   # the slice\n    - "https://example.com/a.jpg"\nx-other: 1\n---\n\nStep.\n`);
    assert.equal(out.remove, '---\ntitle: X\nx-other: 1\n---\n\nStep.\n');
    assert.equal(out.reorder, `---\ntitle: X\nimage: ${A}\nimages:\n    - "https://example.com/a.jpg"\n    - ${B}   # the slice\n    - ${C}\nx-other: 1\n---\n\nStep.\n`);
    assert.equal(out.flowRemove, "---\ntitle: X\nimages: ['https://example.com/b.jpg']\n---\n\nStep.\n");
    assert.equal(out.unchanged.endsWith('x-other: 1\n---\n\nStep.\n'), true);
    assert.deepEqual(out.readBlock, { image: A, images: [B, 'https://example.com/a.jpg'], source_images: [] });
    assert.deepEqual(out.readFlow, { image: '', images: [B, 'https://example.com/b.jpg'], source_images: [] });
    assert.deepEqual(out.readNone, { image: '', images: [], source_images: [] });
    assert.equal(out.legacy, `>> title: X\n>> image: ${A}\n\nStep.\n`);
    // ">>" lines have no list syntax: a comma list, which the server reads as a list of pictures
    assert.equal(out.legacyList, `>> title: X\n>> images: ${B}, ${C}\n\nStep.\n`);
    assert.deepEqual(out.readLegacy, { image: A, images: [B, C], source_images: [] });
  }));

// ---- stub contract checks (so the UI is tested against the contract's shapes) ---------------------
