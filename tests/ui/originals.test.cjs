'use strict';
// Original pictures (front matter `source_images`, docs/IMAGES.md): the card or page a recipe was
// read from. "From a picture" keeps the photos it read (the draft's `source_images`, pending on the
// server); the editor shows them as a group of their own under the pictures of the dish (open large,
// remove, "Use as main picture" moves one to the main picture; "Add original picture" uploads one;
// the main picture and More pictures offer "Move to original pictures"); the recipe page shows them
// as a small row near the end of the method, never as the hero, in the strip or on the Home tile.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { PIC, detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const P = PIC.pic;
const PICS = { pictures: true };
const creates = (stub) => stub.requests('POST', '/api/recipes').filter((r) => r.path === '/api/recipes');
const drafts = (stub) => stub.requests('POST', '/api/recipes/draft');
const fileInput = '#way-panel-image input[type=file]';

/** A PNG drawn in the page (distinct bytes per `color`), as a Playwright file payload. */
async function png(page, color = '#c2571a', w = 320, h = 220) {
  const b64 = await page.evaluate(([color, w, h]) => {
    const c = document.createElement('canvas'); c.width = w; c.height = h;
    const g = c.getContext('2d');
    g.fillStyle = color; g.fillRect(0, 0, w, h);
    g.fillStyle = '#fff'; g.font = '28px sans-serif'; g.fillText('Recipe card', 20, h / 2);
    const u = c.toDataURL('image/png');
    return u.slice(u.indexOf(',') + 1);
  }, [color, w, h]);
  return { name: `card-${color.slice(1)}.png`, mimeType: 'image/png', buffer: Buffer.from(b64, 'base64') };
}
/** Click `button` and give the file chooser it opens these files. */
async function choose(page, button, files) {
  const [fc] = await Promise.all([page.waitForEvent('filechooser'), button.click()]);
  await fc.setFiles(files);
}

/** Read `n` drawn pictures on #/new/picture and wait for the editor that the draft opens. */
async function draftFromPictures(page, n = 1) {
  await page.evaluate(() => { location.hash = '#/new/picture'; });
  await page.getByRole('heading', { level: 1, name: 'From a picture' }).waitFor();
  const files = [];
  for (const c of ['#c2571a', '#2a6f97', '#5b8c32'].slice(0, n)) files.push(await png(page, c));
  await page.setInputFiles(fileInput, files);
  await page.locator('.thumb canvas').nth(n - 1).waitFor();
  await page.getByRole('button', { name: /^Read the (picture$|\d pictures)/ }).click();
  await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
}
const originals = (page) => page.getByRole('region', { name: 'Pictures' }).getByRole('list', { name: 'Original pictures' });

/** A recipe whose file has original pictures (and a main picture), seeded into the stub. */
function cardRecipe(extra = '') {
  const src = `---\ntitle: Grandma's Bread\nimage: ${P('bread')}\nsource_images:\n  - ${P('pot')}\n  - ${P('plated')}\n${extra}---\n\nMix @flour{500%g} and bake.\n`;
  return { src, d: detailFromSource({ id: 'card-1', path: 'grandmas-bread.cook', slug: 'grandmas-bread', commit_sha: 'c0ffee', created_at: '2026-12-06T00:00:00Z' }, src) };
}

// ---- Add from a picture -> the form ---------------------------------------------------------------

test('a picture draft opens the form with its pictures as original pictures; the save sends source_images', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await draftFromPictures(page, 2);
    const answer = drafts(stub)[0];
    assert.equal(answer.status, 200);
    const kept = stub.pendingImages;
    const list = originals(page);
    await list.getByRole('listitem').nth(1).waitFor();
    assert.equal(await list.getByRole('listitem').count(), 2);
    // nothing to tick; the notice says where they are
    await page.locator('.draft-notice').getByText(/The pictures it was read from are kept with the recipe under Original pictures/).waitFor();
    // not the main picture and not More pictures
    const section = page.getByRole('region', { name: 'Pictures' });
    assert.equal(await section.locator('.pics-main .pics-drop').count(), 1, 'no main picture');
    assert.equal(await section.locator('.pics-list .pics-item').count(), 0, 'no gallery');
    // the thumbnails are the pending pictures, named for a screen reader
    const first = list.getByRole('button', { name: /^Original picture 1 of 2 of .+, show larger$/ });
    await first.waitFor();
    // open large
    await first.click();
    const box = page.getByRole('dialog', { name: 'Original pictures' });
    await box.waitFor();
    await box.getByText('1 of 2').waitFor();
    await page.keyboard.press('Escape');
    await box.waitFor({ state: 'detached' });
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/recipes');
    const paths = [...kept.keys()].filter((p) => !PIC.REPO.has(p));
    assert.equal(paths.length, 2);
    assert.deepEqual(req.body.source_images, paths, 'in the order they were sent');
    assert.equal(req.body.image, undefined);
    assert.equal(req.body.images, undefined);
    // the saved recipe shows them in its Original pictures row
    const row = page.getByRole('region', { name: 'Original pictures' });
    await row.waitFor();
    assert.equal(await row.getByRole('button').count(), 2);
  }));

test('an original picture removed in the form is not saved', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await draftFromPictures(page, 2);
    const list = originals(page);
    await list.getByRole('listitem').nth(1).waitFor();
    const second = await list.getByRole('listitem').nth(1).getAttribute('data-id');
    await list.getByRole('button', { name: 'Remove original picture 1' }).click();
    assert.equal(await list.getByRole('listitem').count(), 1);
    assert.equal(await list.getByRole('listitem').first().getAttribute('data-id'), second);
    // the focus stays in the group
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Remove original picture 1');
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal(req.body.source_images.length, 1);
    const draftPaths = [...stub.pendingImages.keys()];
    assert.equal(req.body.source_images[0], draftPaths[1], 'the second picture is the one kept');
  }));

test('"Use as main picture" moves an original picture to the main picture', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await draftFromPictures(page, 1);
    const list = originals(page);
    await list.getByRole('listitem').first().waitFor();
    await list.getByRole('button', { name: 'Use original picture 1 as the main picture' }).click();
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.locator('.pics-main .pics-main-item img').waitFor();
    assert.equal(await list.getByRole('listitem').count(), 0, 'it left the original pictures');
    assert.ok(await section.getByText('For example a photo of a recipe card.').isVisible(), 'the empty group says what it is for');
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/recipes');
    const [path] = [...stub.pendingImages.keys()];
    assert.equal(req.body.image, path);
    assert.equal('source_images' in req.body, false, 'no empty list is sent');
  }));

test('a picture draft from a server without original pictures sends no source_images', () =>
  withPage({ login: 'alice', stub: { draftSourceImages: false } }, async ({ page, stub }) => {
    await draftFromPictures(page, 1);
    assert.equal(await originals(page).getByRole('listitem').count(), 0);
    assert.equal(await page.locator('.draft-notice').getByText(/Original pictures/).count(), 0);
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal('source_images' in req.body, false);
  }));

test('a draft queue from pictures keeps each draft\'s original pictures', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    stub.chooseAnswers.image = {
      status: 200, body: { kind: 'choose', method: 'ai', model: 'stub-model', warnings: [],
        choices: [{ title: 'Scones', summary: 'Left page' }, { title: 'Jam', summary: 'Right page' }] },
    };
    await page.evaluate(() => { location.hash = '#/new/picture'; });
    await page.getByRole('heading', { level: 1, name: 'From a picture' }).waitFor();
    await page.setInputFiles(fileInput, await png(page));
    await page.locator('.thumb canvas').waitFor();
    await page.getByRole('button', { name: /^Read the (picture$|\d pictures)/ }).click();
    const chooser = page.locator('.draft-choose-slot');
    await chooser.getByRole('checkbox').first().waitFor();
    for (const cb of await chooser.getByRole('checkbox').all()) if (!(await cb.isChecked())) await cb.check();
    await chooser.getByRole('button', { name: /Draft (these|2)/ }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor({ timeout: 10000 });
    const list = originals(page);
    await list.getByRole('listitem').first().waitFor();
    assert.equal(await list.getByRole('listitem').count(), 1);
    await page.getByRole('button', { name: /Save and next|Save recipe/ }).first().click();
    const [req] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal(req.body.source_images.length, 1);
    assert.ok(PIC.isPicturePath(req.body.source_images[0]));
  }));

// ---- the editor on a saved recipe -------------------------------------------------------------------

test('"Move to original pictures" from More pictures and from the main picture; an edit writes source_images', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA + '/edit', stub: PICS, allowHttp: [404] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.locator('.pics-list .pics-item').first().waitFor();
    await section.getByRole('button', { name: 'Move picture 1 to the original pictures' }).click();
    const list = originals(page);
    await list.getByRole('listitem').first().waitFor();
    assert.equal(await section.locator('.pics-list .pics-item').count(), 1);
    await page.getByRole('button', { name: 'Save changes' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/' + PASTA);
    assert.match(put.body.cook, new RegExp(`\nimages:\n  - ${P('garlic-pan')}\nsource_images:\n  - ${P('plated')}\n`));
    // the recipe page: the moved picture is in the Original pictures row, not in the strip
    const row = page.getByRole('region', { name: 'Original pictures' });
    await row.waitFor();
    assert.equal(await row.locator('img').getAttribute('src'), '/' + PIC.MANIFEST.plated.thumb);
    assert.equal(await page.locator('.recipe-strip img').count(), 1);
    // now the main picture: it leaves the main place, the original pictures grow
    await page.evaluate((id) => { location.hash = '#/r/' + id + '/edit'; }, PASTA);
    await section.locator('.pics-main .pics-main-item').waitFor();
    await section.getByRole('button', { name: 'Move the main picture to the original pictures' }).click();
    await section.locator('.pics-main .pics-drop').waitFor();
    assert.equal(await list.getByRole('listitem').count(), 2);
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put2 = (await waitForRequests(stub, 'PUT', '/api/recipes/' + PASTA, 2))[1];
    assert.doesNotMatch(put2.body.cook, /\nimage:/);
    assert.match(put2.body.cook, new RegExp(`\nsource_images:\n  - ${P('plated')}\n  - ${P('pasta')}\n`));
  }));

test('"Add original picture" uploads a picture into the group; the edit saves it', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA + '/edit', stub: PICS, allowHttp: [404] }, async ({ page, stub }) => {
    const section = page.getByRole('region', { name: 'Pictures' });
    await section.locator('.pics-list .pics-item').first().waitFor();
    await choose(page, section.getByRole('button', { name: 'Add original picture' }), await png(page, '#884422', 900, 1200));
    const [up] = await waitForRequests(stub, 'POST', '/api/images');
    const list = originals(page);
    await list.getByRole('button', { name: /^Original picture 1 of 1 of Garlic Pasta, show larger$/ }).waitFor();
    await page.getByRole('button', { name: 'Save changes' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/' + PASTA);
    const path = JSON.parse(up.responseBody || 'null')?.path || [...stub.pendingImages.keys()].pop();
    assert.match(put.body.cook, new RegExp(`\nsource_images:\n  - ${path}\n`));
  }));

test('the picture limit counts the original pictures', () =>
  withPage({ login: 'alice', stub: { ...PICS, images: { ...PIC.IMAGE_LIMITS, max_per_recipe: 3 } }, allowHttp: [404] }, async ({ page, stub }) => {
    const { d } = cardRecipe();
    stub.addRecipe(d);
    await page.evaluate(() => { location.hash = '#/r/card-1/edit'; });
    const section = page.getByRole('region', { name: 'Pictures' });
    await originals(page).getByRole('listitem').nth(1).waitFor();
    await choose(page, section.getByRole('button', { name: 'Add original picture' }), await png(page));
    await section.getByText('A recipe can have at most 3 pictures.').waitFor();
    assert.equal(stub.requests('POST', '/api/images').length, 0);
  }));

test('an unchanged edit keeps source_images as in the file, also when the detail has no source_images (older server)', () =>
  withPage({ login: 'alice', stub: PICS, allowHttp: [404] }, async ({ page, stub }) => {
    const { src, d } = cardRecipe('x-note: keep\n');
    delete d.source_images;
    stub.addRecipe(d);
    await page.evaluate(() => { location.hash = '#/r/card-1/edit'; });
    // the group is filled from the file
    await originals(page).getByRole('listitem').nth(1).waitFor();
    await page.getByRole('button', { name: 'Save changes' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/card-1');
    assert.equal(put.body.cook, src, 'the file goes back byte for byte');
  }));

test('a value in source_images that is not a picture path is not shown and is saved back as it was', () =>
  withPage({ login: 'alice', stub: PICS, allowHttp: [404] }, async ({ page, stub }) => {
    const src = `---\ntitle: Odd Card\nsource_images:\n  - ${P('pot')}\n  - "https://example.org/card.jpg"\n---\n\nMix @flour{500%g} and bake.\n`;
    stub.addRecipe(detailFromSource({ id: 'odd-1', path: 'odd-card.cook', slug: 'odd-card', commit_sha: 'c0ffee', created_at: '2026-12-06T00:00:00Z' }, src));
    await page.evaluate(() => { location.hash = '#/r/odd-1/edit'; });
    const list = originals(page);
    await list.getByRole('listitem').first().waitFor();
    assert.equal(await list.getByRole('listitem').count(), 1);
    await page.getByRole('button', { name: 'Save changes' }).click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/recipes/odd-1');
    assert.equal(put.body.cook, src);
    // removing the picture keeps the other value, with its quotes
    await page.evaluate(() => { location.hash = '#/r/odd-1/edit'; });
    await list.getByRole('listitem').first().waitFor();
    await list.getByRole('button', { name: 'Remove original picture 1' }).click();
    await page.getByRole('button', { name: 'Save changes' }).click();
    const put2 = (await waitForRequests(stub, 'PUT', '/api/recipes/odd-1', 2))[1];
    assert.equal(put2.body.cook, src.replace(`  - ${P('pot')}\n`, ''));
  }));

// ---- the recipe page ------------------------------------------------------------------------------

test('recipe page: the Original pictures row opens its own lightbox; never the hero, the strip or the Home tile', () =>
  withPage({ stub: PICS, allowHttp: [404] }, async ({ page, stub }) => {
    const { d } = cardRecipe();
    stub.addRecipe(d);
    await page.evaluate(() => { location.hash = '#/r/card-1'; });
    const row = page.getByRole('region', { name: 'Original pictures' });
    await row.waitFor();
    const btns = row.getByRole('button');
    assert.equal(await btns.count(), 2);
    assert.equal(await btns.first().getAttribute('aria-label'), "Original picture 1 of 2 of Grandma's Bread, show larger");
    assert.equal(await row.locator('img').first().getAttribute('alt'), "Original picture 1 of 2 of Grandma's Bread");
    // low on the page: in the method column, after the method
    assert.ok(await page.evaluate(() => {
      const r = document.querySelector('.recipe-originals'), m = document.querySelector('.recipe-main');
      return m.contains(r) && !!(m.querySelector('.steps, ol').compareDocumentPosition(r) & Node.DOCUMENT_POSITION_FOLLOWING);
    }));
    // the hero is the main picture; no strip (the recipe has no gallery)
    assert.equal(await page.locator('.recipe-hero-btn img').getAttribute('alt'), "Grandma's Bread");
    assert.equal(await page.locator('.recipe-strip').count(), 0);
    // the lightbox holds the original pictures only
    await btns.nth(1).click();
    const box = page.getByRole('dialog', { name: "Original pictures of Grandma's Bread" });
    await box.waitFor();
    await box.getByText('2 of 2').waitFor();
    assert.equal(await box.locator('img').getAttribute('src'), '/' + P('plated'));
    await page.keyboard.press('Escape');
    await box.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), "Original picture 2 of 2 of Grandma's Bread, show larger", 'focus returns');
    // the hero's own lightbox does not hold them
    await page.locator('.recipe-hero-btn').click();
    const hero = page.getByRole('dialog', { name: "Grandma's Bread" });
    await hero.waitFor();
    assert.equal(await hero.locator('.lightbox-count').count(), 0, 'one picture only');
    await page.keyboard.press('Escape');
    // not printed
    await page.emulateMedia({ media: 'print' });
    assert.equal(await row.isVisible(), false);
    await page.emulateMedia({ media: 'screen' });
    // Home: the tile is the main picture's thumbnail
    await page.evaluate(() => { location.hash = '#/'; });
    const tile = page.locator('.recipe-card', { hasText: "Grandma's Bread" }).locator('.recipe-card-media img');
    await tile.waitFor();
    assert.equal(await tile.getAttribute('src'), '/' + PIC.MANIFEST.bread.thumb);
  }));

test('recipe page: a recipe with only original pictures has no hero; one without them shows no row', () =>
  withPage({ stub: PICS, allowHttp: [404] }, async ({ page, stub }) => {
    const src = `---\ntitle: Card Only\nsource_images:\n  - ${P('pot')}\n---\n\nMix @flour{500%g} and bake.\n`;
    stub.addRecipe(detailFromSource({ id: 'card-2', path: 'card-only.cook', slug: 'card-only', commit_sha: 'c0ffee', created_at: '2026-12-06T00:00:00Z' }, src));
    await page.evaluate(() => { location.hash = '#/r/card-2'; });
    await page.getByRole('region', { name: 'Original pictures' }).waitFor();
    assert.equal(await page.locator('.recipe-hero').count(), 0, 'an original picture never leads the page');
    await page.evaluate((id) => { location.hash = '#/r/' + id; }, PASTA);
    await page.locator('.recipe-hero-btn').waitFor();
    assert.equal(await page.locator('.recipe-originals').count(), 0);
    assert.equal(await page.getByRole('region', { name: 'Original pictures' }).count(), 0);
  }));

test('variation: the new recipe does not take the original pictures of the recipe it was made from', () =>
  withPage({ login: 'alice', stub: PICS, allowHttp: [404] }, async ({ page, stub }) => {
    const { d } = cardRecipe();
    stub.addRecipe(d);
    await page.evaluate(() => { location.hash = '#/r/card-1'; });
    await page.getByRole('region', { name: 'Original pictures' }).waitFor();
    await page.getByRole('button', { name: 'More actions' }).click();
    await page.getByRole('menuitem', { name: 'Make a variation' }).click();
    const sheet = page.getByRole('dialog');
    await sheet.locator('textarea, input[type=text]').first().fill('Make it vegan');
    await sheet.getByRole('button', { name: /Make (the )?variation/ }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor({ timeout: 10000 });
    assert.equal(await originals(page).getByRole('listitem').count(), 0);
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal('source_images' in req.body, false);
  }));
