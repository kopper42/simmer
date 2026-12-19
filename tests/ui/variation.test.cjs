'use strict';
// Make a variation (views/recipe-variation.js, docs/DRAFTS.md `source: "variation"`): the
// Variation button on the recipe page and "Make this a variation" under an Ask answer open a sheet;
// the draft opens in the new-recipe editor like any other draft, and saving it names the original
// (`adapted_from`), which the new recipe's page links to.
//
// Saved variations (docs/DRAFTS.md, "The one fact"): the key alone makes a recipe a variation,
// whatever the AI features. The recipe list marks them ("Variation" badge) and filters on them
// (the "Variations" switch: All, Only `variation=true`, Hide `variation=false`); the original's page lists its Variations
// (`adapted_from=<id>`); the editor shows "Variation of <title>" with Remove (and Put back).
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { detailFromSource, PIC } = require('./lib/stub-server.cjs');
after(closeBrowser);

const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
const HEARTBURN = 'Modify this recipe to minimize heartburn (acid reflux) triggers while keeping it as close as possible to the original flavor and method.';

/** Open the Variation sheet on the recipe page and return it. */
async function openVariation(page, title = 'Bread') {
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
  await page.getByRole('button', { name: 'More actions' }).click(); await page.getByRole('menuitem', { name: 'Make a variation' }).click();
  const d = page.getByRole('dialog', { name: 'Make a variation' });
  await d.waitFor();
  return d;
}

/** The names of the items of the recipe page's "More actions" menu, opened and closed again. */
async function menuNames(page) {
  await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
  await page.getByRole('button', { name: 'More actions' }).click();
  const names = await page.getByRole('menu').locator('[role^=menuitem]').evaluateAll((xs) => xs.map((x) => x.textContent.trim()));
  await page.keyboard.press('Escape');
  return names;
}

test('variation: "Make a variation" is the first item of the More menu, offered only with Ask, AI drafts and the right to add', async () => {
  // logged out (no `ai`, no `add`)
  await withPage({ hash: '#/r/bread' }, async ({ page }) => {
    const names = await menuNames(page);
    assert.ok(names.includes('Print') && !names.includes('Make a variation'), names.join(', '));
  });
  for (const ai of [{ ask: false }, { drafts: false }]) {
    await withPage({ hash: '#/r/bread', login: 'alice', stub: { ai } }, async ({ page }) => {
      const names = await menuNames(page);
      assert.ok(names.includes('Print') && !names.includes('Make a variation'), JSON.stringify(ai) + ': ' + names.join(', '));
    });
  }
  await withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page }) => {
    const names = await menuNames(page);
    assert.equal(names[0], 'Make a variation');
    // a group of its own: a divider before the rest of the menu
    await page.getByRole('button', { name: 'More actions' }).click();
    assert.equal(await page.getByRole('menu').locator(':scope > *').nth(1).getAttribute('role'), 'separator');
    await page.keyboard.press('Escape');
    // in the menu only: no button of that name beside Ask
    assert.equal(await page.getByRole('button', { name: /Variation/i }).count(), 0);
    assert.deepEqual((await page.locator('.recipe-tools .btn, .recipe-actions .btn').evaluateAll((bs) => bs.map((b) => b.getAttribute('aria-label') || b.textContent.trim()))).filter((n) => /variation/i.test(n)), []);
  });
});

test('variation: the sheet sends the request, Cancel aborts it, and the draft opens in the editor and saves with adapted_from', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openVariation(page);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'variation', 'focus starts in the box');
    assert.match(await d.locator('.ask-note').textContent(), /AI answer, check it/);
    assert.match(await d.textContent(), /this recipe is not changed/);
    // two ways out: "Use once" (core/once.js, tests/ui/once.test.cjs) and the editor
    assert.deepEqual((await d.locator('.variation-foot .btn-row .btn').allTextContents()).map((x) => x.trim()), ['Use once', 'Make the variation']);
    // the examples fill the box; one is the heartburn request
    const chips = d.locator('.variation-examples .suggest-chip');
    assert.deepEqual(await chips.allTextContents(), ['Easier on heartburn', 'Vegetarian', 'Less sugar', 'Dairy-free']);
    await chips.filter({ hasText: 'Vegetarian' }).click();
    assert.equal(await d.getByLabel('What should change?').inputValue(), 'Make it vegetarian, keeping the texture and seasoning.');
    // an empty box is refused here, without a request
    await d.getByLabel('What should change?').fill('  ');
    await d.getByRole('button', { name: 'Make the variation' }).click();
    assert.match(await d.locator('.variation-error').textContent(), /Say what should change first/);
    // waiting: a progress line and Cancel, which aborts the request and keeps the text
    let release = stub.holdDrafts();
    await chips.filter({ hasText: 'Easier on heartburn' }).click();
    await d.getByRole('button', { name: 'Make the variation' }).click();
    await d.locator('.draft-status', { hasText: 'An AI model is writing the variation' }).waitFor();
    assert.equal(await d.getByRole('button', { name: 'Make the variation' }).isDisabled(), true);
    const [first] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.deepEqual(first.body, { source: 'variation', recipe: BREAD, instruction: HEARTBURN });
    await d.getByRole('button', { name: 'Cancel' }).click();
    await d.locator('.draft-cancelled', { hasText: 'Cancelled. Your request is still here.' }).waitFor();
    assert.equal(await d.getByLabel('What should change?').inputValue(), HEARTBURN);
    release();
    // again, answered: the editor opens with the draft and the notes about what changed
    await d.getByRole('button', { name: 'Make the variation' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0, 'the sheet is closed');
    assert.equal(await page.inputValue('input[name=title]'), 'Bread (variation)');
    assert.equal(await page.inputValue('input[name=source]'), '');
    assert.equal(await page.inputValue('input[name=author]'), '');
    assert.match(await page.inputValue('textarea[name=body]'), /^Mix @flour\{500%g\}/);
    assert.deepEqual(await page.locator('[data-kind=tag]').evaluateAll((xs) => xs.map((x) => x.dataset.name)), ['baking']);
    const notice = await page.locator('.draft-notice').textContent();
    assert.match(notice, /AI variation of “Bread” \(written by stub-model\)\./);
    assert.match(notice, /the original is not changed/);
    // a warning banner: the notes are open, no click needed
    assert.ok(await page.locator('.draft-notice .draft-warnings-title', { hasText: 'Things to check:' }).isVisible());
    assert.ok(await page.locator('.draft-notice .draft-warnings li').first().isVisible());
    assert.deepEqual(await page.locator('.draft-notice .draft-warnings li').allTextContents(), [
      'Adapted by AI from "Bread"; check the amounts and that the change does what you asked.',
      'Changed: Left out the lemon juice: citrus is a common reflux trigger',
    ]);
    // the live preview asks with the key too
    const previews = await waitForRequests(stub, 'POST', /\/api\/recipes\/preview$/);
    assert.ok(previews.every((r) => r.body.metadata && r.body.metadata.adapted_from === BREAD), JSON.stringify(previews.map((r) => r.body.metadata)));
    // saved: a new recipe whose front matter names the original, and whose page links to it
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
    const post = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.deepEqual(post.body.metadata, { adapted_from: BREAD });
    const line = page.locator('.recipe-adapted');
    assert.equal((await line.textContent()).trim(), 'Adapted from Bread');
    assert.equal(await line.getByRole('link', { name: 'Bread' }).getAttribute('href'), '#/r/' + BREAD);
    // the original's page has no such line
    await line.getByRole('link', { name: 'Bread' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1, exact: true }).waitFor();
    assert.equal(await page.locator('.recipe-adapted').count(), 0);
  }));

test('variation: an error is shown in the sheet and the text is kept', () =>
  withPage({ hash: '#/r/bread', login: 'alice', allowHttp: [429] }, async ({ page, stub }) => {
    stub.variationAnswer = { status: 429, body: { error: { code: 'busy', message: 'the AI is answering another request; try again in a moment' } } };
    const d = await openVariation(page);
    await d.getByLabel('What should change?').fill('Make it dairy-free.');
    await d.getByRole('button', { name: 'Make the variation' }).click();
    await d.locator('.variation-error .banner').waitFor();
    assert.match(await d.locator('.variation-error').textContent(), /another request/);
    assert.equal(await d.getByLabel('What should change?').inputValue(), 'Make it dairy-free.');
    assert.equal(await d.getByRole('button', { name: 'Make the variation' }).isDisabled(), false);
  }));

test('variation from Ask: the question is the request and the answer the plan', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    const ask = page.getByRole('dialog', { name: 'Ask about this recipe' });
    await ask.getByLabel('Your question').fill('How can I make this easier on heartburn?');
    await ask.getByRole('button', { name: 'Ask', exact: true }).click();
    await ask.locator('.bubble.assistant:not(.is-pending)').waitFor();
    await ask.getByRole('button', { name: 'Make this a variation' }).click();
    const d = page.getByRole('dialog', { name: 'Make a variation' });
    await d.waitFor();
    assert.equal(await d.getByLabel('What should change?').inputValue(), 'How can I make this easier on heartburn?');
    assert.match(await d.locator('.variation-plan').textContent(), /The answer from Ask is sent along as the plan/);
    await d.getByRole('button', { name: 'Make the variation' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    const [req] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.deepEqual(req.body, { source: 'variation', recipe: BREAD, instruction: 'How can I make this easier on heartburn?', context: stub.askAnswer });
  }));

// ---- saved variations: the list, the filter, the original's page ---------------------------------

const SEEDED = 'aa000000-0000-4000-8000-000000000001';
const RYE = 'aa000000-0000-4000-8000-000000000002';
const GONE = 'aa000000-0000-4000-8000-0000000000ff';

/** Two saved variations: "Seeded bread" of Bread, and "Rye bread" of a recipe that no longer exists. */
function addVariations(stub) {
  stub.addRecipe(detailFromSource({ id: SEEDED, path: 'seeded-bread.cook', slug: 'seeded-bread' },
    `---\ntitle: Seeded bread\ntags: [baking]\nadapted_from: ${BREAD}\n---\nMix @flour{500%g} with @seeds{50%g}.\n`));
  stub.addRecipe(detailFromSource({ id: RYE, path: 'rye-bread.cook', slug: 'rye-bread' },
    `---\ntitle: Rye bread\nadapted_from: ${GONE}\n---\nMix @rye flour{500%g}.\n`));
}

const cardTitles = (page) => page.locator('.recipe-card h2').allTextContents();
const badgeOf = (page, title) => page.locator('.recipe-card', { hasText: title }).locator('.tag-variation');

test('saved variations: a "Variation" badge on cards and list rows, also on a phone; none without variations', async () => {
  // a collection without variations: no badge and no Variations pill
  await withPage({}, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    assert.equal(await page.locator('.tag-variation').count(), 0);
    assert.equal(await page.getByRole('radiogroup', { name: 'Variations' }).count(), 0);
  });
  for (const viewport of [{ width: 1280, height: 800 }, { width: 360, height: 740 }]) {
    await withPage({ viewport }, async ({ page, stub }) => {
      addVariations(stub);
      await page.reload();
      await page.locator('.recipe-card', { hasText: 'Seeded bread' }).waitFor();
      // logged out and with no AI: the badge is about saved data
      for (const [title, has] of [['Seeded bread', 1], ['Rye bread', 1], ['Bread', 0], ['Garlic Pasta', 0]]) {
        assert.equal(await page.locator('.recipe-card').filter({ has: page.locator('h2', { hasText: new RegExp(`^${title}$`) }) }).locator('.tag-variation').count(), has, title);
      }
      const badge = badgeOf(page, 'Seeded bread');
      assert.equal((await badge.textContent()).trim(), 'Variation');
      assert.equal(await badge.getAttribute('title'), 'Variation');
      assert.equal(await badge.locator('svg[data-icon="fork"]').count(), 1, 'the variation icon');
      // the badge is part of the card's link text
      assert.match(await page.getByRole('link', { name: /Seeded bread/ }).textContent(), /Variation/);
      for (const layout of ['Cards', 'List']) {
        await page.getByRole('button', { name: layout, exact: true }).click();
        await badge.waitFor();
        const card = await page.locator('.recipe-card', { hasText: 'Seeded bread' }).boundingBox();
        const b = await badge.boundingBox();
        assert.ok(b.width > 30 && b.x >= card.x && b.x + b.width <= card.x + card.width + 0.5, `${layout} at ${viewport.width}px: ${JSON.stringify([card, b])}`);
      }
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true, 'no sideways scroll');
    });
  }
});

// ---- the "Variations" switch on Home: All | Only | Hide -----------------------------------------

const vswitch = (page) => page.getByRole('radiogroup', { name: 'Variations' });
const radio = (page, name) => vswitch(page).getByRole('radio', { name, exact: true });
/** The list requests of Home, without the one "has the collection any variation?" question. */
const lists = (stub) => stub.requests('GET', '/api/recipes').filter((r) => r.path === '/api/recipes' && !(r.query.variation === 'true' && r.query.limit === '1'));
const asks = (stub) => stub.requests('GET', '/api/recipes').filter((r) => r.path === '/api/recipes' && r.query.variation === 'true' && r.query.limit === '1');
const count = (page) => page.locator('main .result-count').textContent();
const settled = (page, value) => page.waitForFunction((v) => document.querySelector('.vswitch')?.dataset.value === v
  && !document.querySelector('.home-results.is-updating') && !document.querySelector('.home-results [aria-busy]'), value);
/** Choose a position and wait for its list. */
async function choose(page, name, value) {
  await radio(page, name).check();
  await settled(page, value);
  await page.locator('.home-results:not(.is-updating)').waitFor();
}
/** The checked radio's name and the thumb's look. */
const look = (page) => page.evaluate(() => {
  const sw = document.querySelector('.vswitch');
  const thumb = getComputedStyle(sw.querySelector('.vswitch-thumb'));
  const on = sw.querySelector('input:checked').closest('.vswitch-opt');
  const t = getComputedStyle(on);
  return { value: sw.dataset.value, checked: on.textContent.trim(), bg: thumb.backgroundColor, border: thumb.borderTopColor, color: t.color, weight: t.fontWeight,
    strike: [...sw.querySelectorAll('*')].some((e) => /line-through/.test(getComputedStyle(e).textDecorationLine)) };
});

test('variations switch: offered when the answer on screen holds no variation; the question is asked once, also with Hide on', () =>
  withPage({ hash: '#/?q=garlic' }, async ({ page, stub }) => {
    addVariations(stub);
    await page.reload();
    // the search finds no variation, so one request asks whether the collection has any
    await page.locator('.recipe-card', { hasText: 'Garlic Pasta' }).waitFor();
    assert.equal(await page.locator('.tag-variation').count(), 0);
    await vswitch(page).waitFor();
    const asked = asks(stub).length;
    assert.ok(asked >= 1, 'the collection was asked for variations');
    // once the switch is there, a change of the search asks nothing more
    await page.goto(page.url().replace('q=garlic', 'q=pasta'));
    await page.waitForFunction(() => /q=pasta/.test(location.hash) && document.querySelector('.home-results:not(.is-updating) .recipe-card'));
    assert.equal(asks(stub).length, asked);
    assert.equal(await vswitch(page).count(), 1);
    // a fresh visit with Hide bookmarked: the list can hold no variation, so the question is asked
    // once; back to All the switch stays (no new question)
    await page.goto('/#/?variation=false');
    await page.reload();
    await settled(page, 'false');
    for (let i = 0; i < 50 && asks(stub).length === asked; i++) await page.waitForTimeout(20);
    await page.waitForTimeout(150);
    const before = asks(stub).length;
    assert.equal(before, asked + 1, 'one question in the new visit');
    await choose(page, 'All', '');
    assert.equal(await vswitch(page).count(), 1);
    assert.equal(asks(stub).length, before);
  }));

test('variations switch: a collection without variations has none, except while Only or Hide is in the route', async () => {
  await withPage({}, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await page.waitForTimeout(150);
    assert.equal(await vswitch(page).count(), 0);
  });
  await withPage({ hash: '#/?variation=false' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    await vswitch(page).waitFor();
    assert.equal(await radio(page, 'Hide').isChecked(), true);
    assert.match(await count(page), /, variations hidden$/);
    // All: nothing is a variation, so the switch goes
    await radio(page, 'All').check();
    await page.waitForFunction(() => !/variation/.test(location.hash) && !document.querySelector('.vswitch'));
  });
});

test('variations switch: All, Only and Hide set the route, the request, the list and the count; history and resets as the other filters', () =>
  withPage({}, async ({ page, stub }) => {
    addVariations(stub);
    await page.reload();
    await page.locator('.recipe-card', { hasText: 'Seeded bread' }).waitFor();
    const all = await cardTitles(page);
    // in the pill row, last, after the tags
    const nav = page.getByRole('navigation', { name: 'Filter recipes' });
    assert.equal(await nav.locator('.filter-row > .filter-group:last-child .vswitch').count(), 1);
    assert.deepEqual(await vswitch(page).getByRole('radio').evaluateAll((xs) => xs.map((x) => x.labels[0].textContent.trim())), ['All', 'Only', 'Hide']);
    assert.equal(await radio(page, 'All').isChecked(), true);
    // the name is not written out: the variation icon starts the track, "Variations" is the tooltip
    assert.equal(await vswitch(page).getAttribute('title'), 'Variations');
    assert.equal(await vswitch(page).locator('.vswitch-track > .vswitch-icon svg[data-icon="fork"]').count(), 1, 'the variation icon');
    assert.doesNotMatch(await vswitch(page).textContent(), /Variations/);
    const size = await vswitch(page).boundingBox();
    assert.ok(size.width < 210, `the switch is compact: ${size.width}px`);
    // Only
    await choose(page, 'Only', 'true');
    assert.match(page.url(), /[?&]variation=true(&|$)/);
    assert.equal(lists(stub).at(-1).query.variation, 'true');
    assert.deepEqual(await cardTitles(page), ['Rye bread', 'Seeded bread']);
    assert.equal(await count(page), '2 variations');
    assert.equal(await page.getByRole('link', { name: 'All', exact: true }).getAttribute('aria-current'), null);
    // Hide
    await choose(page, 'Hide', 'false');
    assert.match(page.url(), /[?&]variation=false(&|$)/);
    assert.equal(lists(stub).at(-1).query.variation, 'false');
    const rest = all.filter((t) => !['Rye bread', 'Seeded bread'].includes(t));
    assert.deepEqual(await cardTitles(page), rest);
    assert.equal(await count(page), `${rest.length} recipes, variations hidden`);
    assert.equal(await page.getByRole('link', { name: 'All', exact: true }).getAttribute('aria-current'), null);
    // Back goes to the previous position, as with the other filters (each choice is a history entry)
    await page.goBack();
    await settled(page, 'true');
    assert.equal(await radio(page, 'Only').isChecked(), true);
    await page.goForward();
    await settled(page, 'false');
    // with a tag: both apply, and the count reads as a sentence
    await page.getByRole('group', { name: 'Tags' }).getByRole('link', { name: /^baking/ }).click();
    await page.waitForFunction(() => /tag=baking/.test(location.hash) && document.querySelectorAll('.recipe-card').length === 1);
    assert.deepEqual(await cardTitles(page), ['Bread']);
    assert.equal(await count(page), '1 recipe tagged baking, variations hidden');
    assert.match(page.url(), /variation=false/);
    await choose(page, 'Only', 'true');
    assert.equal(await count(page), '1 variation tagged baking');
    // All of the switch: variation status ignored, nothing in the route
    await choose(page, 'All', '');
    assert.doesNotMatch(page.url(), /variation/);
    assert.equal(lists(stub).at(-1).query.variation, undefined);
    assert.equal(await count(page), '2 recipes tagged baking');
    // the "All" pill resets the switch with every other filter
    await choose(page, 'Hide', 'false');
    await page.getByRole('link', { name: 'All', exact: true }).click();
    await settled(page, '');
    assert.doesNotMatch(page.url(), /variation|tag/);
    assert.equal(await radio(page, 'All').isChecked(), true);
    assert.equal(await page.locator('.recipe-card').count(), all.length);
    // bookmarks: variation=false shows Hide; an unknown value is ignored (All, not sent)
    await page.goto('/#/?variation=false');
    await settled(page, 'false');
    assert.equal(await radio(page, 'Hide').isChecked(), true);
    assert.deepEqual(await cardTitles(page), rest);
    await page.goto('/#/?variation=maybe');
    await settled(page, '');
    assert.equal(await radio(page, 'All').isChecked(), true);
    assert.equal(lists(stub).at(-1).query.variation, undefined);
    assert.equal(await page.locator('.recipe-card').count(), all.length);
  }));

test('variations switch: a radio group for the keyboard and screen readers; Only and Hide share the active-filter thumb, All is plain; no strike-through', () =>
  withPage({}, async ({ page, stub }) => {
    addVariations(stub);
    await page.reload();
    await vswitch(page).waitFor();
    // native radios in a named radio group: arrow keys move the choice, each is announced with its position
    const roles = await page.evaluate(() => [...document.querySelectorAll('.vswitch input')].map((i) => [i.type, i.name, i.labels[0].textContent.trim()]));
    assert.deepEqual(roles, [['radio', 'home-variation', 'All'], ['radio', 'home-variation', 'Only'], ['radio', 'home-variation', 'Hide']]);
    const neutral = await look(page);
    assert.deepEqual([neutral.value, neutral.checked, neutral.strike], ['', 'All', false]);
    await radio(page, 'All').focus();
    await page.keyboard.press('ArrowRight');
    await settled(page, 'true');
    assert.match(page.url(), /variation=true/);
    assert.equal(await page.evaluate(() => document.activeElement.labels?.[0]?.textContent.trim()), 'Only', 'focus stays on the choice after the repaint');
    // the focus ring shows on the segment
    assert.equal(await page.evaluate(() => getComputedStyle(document.activeElement.closest('.vswitch-opt')).outlineStyle), 'solid');
    await page.keyboard.press('ArrowRight');
    await settled(page, 'false');
    assert.match(page.url(), /variation=false/);
    await page.keyboard.press('ArrowLeft');
    await settled(page, 'true');
    await page.keyboard.press('ArrowLeft');
    await settled(page, '');
    assert.doesNotMatch(page.url(), /variation/);
    // colours, once the thumb is still (reduced motion: no slide)
    await page.emulateMedia({ reducedMotion: 'reduce' });
    assert.equal(await page.locator('.vswitch-thumb').evaluate((t) => getComputedStyle(t).transitionDuration.split(',').every((d) => parseFloat(d) <= 0.001)), true, 'no slide with reduced motion');
    const plain = await look(page);
    await choose(page, 'Only', 'true');
    const only = await look(page);
    await choose(page, 'Hide', 'false');
    const hide = await look(page);
    // the active-filter look of a pill (the accent tokens)
    const active = await page.evaluate(() => {
      const p = document.createElement('a'); p.className = 'pill'; p.setAttribute('aria-current', 'true'); p.textContent = 'x';
      document.querySelector('.filter-row').append(p);
      const cs = getComputedStyle(p); const r = { bg: cs.backgroundColor, border: cs.borderTopColor, color: cs.color }; p.remove();
      return r;
    });
    assert.deepEqual([only.bg, only.border, only.color], [hide.bg, hide.border, hide.color], 'Only and Hide look the same');
    assert.deepEqual([only.bg, only.border, only.color], [active.bg, active.border, active.color], 'the active pill look');
    assert.notEqual(plain.bg, only.bg, 'All has another thumb');
    assert.notEqual(plain.border, only.border);
    assert.deepEqual([only.checked, hide.checked], ['Only', 'Hide']);
    for (const l of [plain, only, hide]) {
      assert.equal(l.weight, '600', 'the chosen word is bold');
      assert.equal(l.strike, false, 'no strike-through');
    }
    // the words not chosen are not bold
    assert.deepEqual(await page.evaluate(() => [...document.querySelectorAll('.vswitch-opt')].map((o) => getComputedStyle(o).fontWeight)), ['500', '500', '600']);
    // the thumb sits on the chosen segment
    const pos = await page.evaluate(() => {
      const t = document.querySelector('.vswitch-thumb').getBoundingClientRect();
      const o = document.querySelector('.vswitch input:checked').closest('.vswitch-opt').getBoundingClientRect();
      return Math.abs(t.left - o.left) + Math.abs(t.right - o.right);
    });
    assert.ok(pos <= 2, `thumb on the segment (${pos})`);
  }));

test('variations switch: contrast and targets in light and dark (a11y audit), and at 360px no sideways scroll in either row', async () => {
  const { audit } = require('./lib/a11y.cjs');
  for (const colorScheme of ['light', 'dark']) {
    await withPage({ colorScheme, hash: '#/?variation=false' }, async ({ page, stub }) => {
      addVariations(stub);
      await page.reload();
      await settled(page, 'false');
      for (const [name, value] of [['Hide', 'false'], ['Only', 'true'], ['All', '']]) {
        if (name !== 'Hide') await choose(page, name, value);
        await page.waitForTimeout(250);
        const problems = await audit(page, { targets: true, focus: true });
        assert.deepEqual(problems, [], `${colorScheme} ${name}`);
      }
    });
  }
  // the pill row: the switch scrolls with the row
  await withPage({ viewport: { width: 360, height: 740 }, hash: '#/?variation=false' }, async ({ page, stub }) => {
    addVariations(stub);
    await page.reload();
    await settled(page, 'false');
    const m = await page.evaluate(() => ({
      page: document.documentElement.scrollWidth <= window.innerWidth,
      opts: [...document.querySelectorAll('.vswitch-opt')].map((o) => { const r = o.getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height)]; }),
    }));
    assert.equal(m.page, true, 'no sideways scroll of the page');
    for (const [w, h] of m.opts) assert.ok(w >= 44 && h >= 44, `tap target ${w}x${h}`);
    await choose(page, 'Only', 'true');
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
  });
  // with tag groups a phone has the Filters button: the choice is a chip in the row and a
  // three-way switch in the sheet (tests/ui/filters_phone.test.cjs has the rest)
  await withPage({ viewport: { width: 360, height: 740 }, hash: '#/?variation=false', stub: { tagGroups: [{ name: 'Meal', tags: ['baking'] }] } }, async ({ page, stub }) => {
    addVariations(stub);
    await page.reload();
    const nav = page.getByRole('navigation', { name: 'Filter recipes' });
    await nav.getByRole('link', { name: 'Variations hidden, active filter, remove' }).waitFor();
    assert.equal(await nav.getByRole('radiogroup').count(), 0, 'the switch is in the sheet, not in the row');
    await nav.getByRole('button', { name: 'Filters, 1 chosen' }).click();
    const sheet = page.getByRole('dialog', { name: 'Filters' });
    const sw = sheet.getByRole('radiogroup', { name: 'Variations' });
    await sw.waitFor();
    assert.equal(await sw.getByRole('radio', { name: 'Hide', checked: true }).count(), 1);
    const m = await page.evaluate(() => ({
      page: document.documentElement.scrollWidth <= window.innerWidth,
      opts: [...document.querySelectorAll('.filter-sheet [role="radio"]')].map((o) => { const r = o.getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height), r.left, r.right]; }),
    }));
    assert.equal(m.page, true, 'no sideways scroll of the page');
    for (const [w, h, l, r] of m.opts) assert.ok(w >= 44 && h >= 44 && l >= 0 && r <= 360, `tap target ${w}x${h} at ${l}..${r}`);
    await sw.getByRole('radio', { name: 'Only' }).click();
    await sheet.getByRole('button', { name: 'Show 2 recipes' }).click();
    await page.waitForFunction(() => /variation=true/.test(location.hash));
    await nav.getByRole('link', { name: 'Only variations, active filter, remove' }).waitFor();
    assert.equal(lists(stub).at(-1).query.variation, 'true');
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true);
  });
});

test('variations switch: in the menu row after a divider; the facet requests carry the choice; Clear filters resets it', () =>
  withPage({ stub: { tagGroups: [{ name: 'Meal', tags: ['baking'] }] } }, async ({ page, stub }) => {
    addVariations(stub);
    await page.reload();
    await page.locator('.recipe-card', { hasText: 'Seeded bread' }).waitFor();
    const nav = page.getByRole('navigation', { name: 'Filter recipes' });
    await nav.getByRole('button', { name: 'Meal', exact: true }).waitFor();
    assert.equal(await nav.locator('.filter-menu-row > .filter-sep + .vswitch').count(), 1);
    await choose(page, 'Only', 'true');
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length === 2);
    assert.equal(stub.requests('GET', '/api/facets').at(-1).query.variation, 'true', 'the menus count within the variations');
    await choose(page, 'Hide', 'false');
    assert.equal(stub.requests('GET', '/api/facets').at(-1).query.variation, 'false');
    assert.equal(await page.locator('.tag-variation').count(), 0);
    // a search with nothing left: the hidden variations are named as a way out, and Clear filters resets the switch
    await page.goto('/#/?q=seeded&variation=false');
    await page.getByRole('heading', { name: 'No recipes match “seeded”' }).waitFor();
    assert.match(await page.locator('.empty-state').textContent(), /Try a shorter or different word, or show the hidden variations\./);
    await page.getByRole('link', { name: 'Clear filters' }).click();
    await page.locator('.recipe-card', { hasText: 'Seeded bread' }).waitFor();
    assert.doesNotMatch(page.url(), /variation/);
    assert.match(page.url(), /q=seeded/);
    await settled(page, '');
    assert.equal(await radio(page, 'All').isChecked(), true);
  }));

test('variations switch: empty states; Only alone says "No variations", Hide names the hidden variations', async () => {
  // a bookmarked Only on a collection without variations: the switch shows (so it can be reset)
  await withPage({ hash: '#/?variation=true' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'No variations' }).waitFor();
    assert.match(await page.locator('.empty-state').textContent(), /No recipe is a variation of another one/);
    assert.equal(await radio(page, 'Only').isChecked(), true);
    await page.getByRole('link', { name: 'Clear filters' }).click();
    await page.locator('.recipe-card').first().waitFor();
    assert.doesNotMatch(page.url(), /variation/);
  });
  // every recipe is a variation: Hide leaves nothing
  await withPage({}, async ({ page, stub }) => {
    for (const id of [...stub.recipes.keys()]) stub.recipes.delete(id);
    addVariations(stub);
    await page.goto('/#/?variation=false');
    await page.reload();
    await page.getByRole('heading', { name: 'No recipes with variations hidden' }).waitFor();
    assert.match(await page.locator('.empty-state').textContent(), /Every recipe is a variation of another one\. Set Variations to All to see them\./);
    assert.equal(await page.locator('main .result-count').textContent(), 'No recipes found.');
    assert.equal(await radio(page, 'Hide').isChecked(), true);
    // with a tag: one sentence that names both
    await page.goto('/#/?variation=false&tag=baking');
    await page.getByRole('heading', { name: 'No recipes with these filters' }).waitFor();
    assert.match(await page.locator('.empty-state').textContent(), /Nothing has the tag “baking” with variations hidden\. Try another filter or show the hidden variations\./);
    // the switch to All is the way out
    await choose(page, 'All', '');
    await page.locator('.recipe-card', { hasText: 'Seeded bread' }).waitFor();
  });
});

test('saved variations: the original\'s page lists its Variations; a variation links back; none, no section', () =>
  withPage({ hash: '#/r/garlic-pasta' }, async ({ page, stub }) => {
    addVariations(stub);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await waitForRequests(stub, 'GET', '/api/recipes');
    await page.waitForTimeout(100);
    assert.equal(await page.locator('.recipe-variations').isVisible(), false, 'no variations, no section');
    await page.goto('/#/r/' + BREAD);
    const section = page.getByRole('region', { name: 'Variations' });
    await section.waitFor();
    const req = stub.requests('GET', '/api/recipes').filter((r) => r.query.adapted_from === BREAD);
    assert.equal(req.length, 1, 'one list request with adapted_from');
    // the variation whose original is gone belongs to no page
    assert.deepEqual(await section.getByRole('link').allTextContents(), ['Seeded bread']);
    await section.getByRole('link', { name: 'Seeded bread' }).click();
    await page.getByRole('heading', { name: 'Seeded bread', level: 1 }).waitFor();
    assert.match(await page.locator('.recipe-adapted').textContent(), /Adapted from Bread/);
    // "Rye bread": its original is gone, so no "Adapted from" line
    await page.goto('/#/r/' + RYE);
    await page.getByRole('heading', { name: 'Rye bread', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-adapted').count(), 0);
  }));

// ---- saved variations: the editor's "Variation of …" row --------------------------------------

const row = (page) => page.getByRole('group', { name: 'Variation' });
const lastPut = (stub, id) => stub.log.filter((r) => r.method === 'PUT' && r.path === '/api/recipes/' + id).at(-1);

test('editor: a saved variation shows "Variation of <title>"; an ordinary edit keeps the key', () =>
  withPage({ login: 'alice', stub: { ai: { ask: false, drafts: false } } }, async ({ page, stub }) => {
    addVariations(stub);
    await page.goto('/#/r/' + SEEDED + '/edit');
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    // with the AI features off: the row is about saved data
    await row(page).waitFor();
    assert.equal((await row(page).locator('.editor-variation-text').textContent()).trim(), 'Variation of Bread');
    assert.equal(await row(page).getByRole('link', { name: 'Bread' }).getAttribute('href'), '#/r/' + BREAD);
    await row(page).getByRole('button', { name: 'Remove' }).waitFor();
    // the form opens clean
    assert.doesNotMatch(await page.locator('.editor-bar-status').textContent(), /Unsaved/);
    // an ordinary edit: the whole file is sent and the key stays
    const body = page.locator('textarea[name=body]');
    await body.fill((await body.inputValue()).replace('@seeds{50%g}', '@seeds{80%g}'));
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Seeded bread', level: 1 }).waitFor();
    const put = lastPut(stub, SEEDED);
    assert.match(put.body.cook, new RegExp(`\\nadapted_from: ${BREAD}\\n`));
    assert.match(put.body.cook, /@seeds\{80%g\}/);
    assert.match(await page.locator('.recipe-adapted').textContent(), /Adapted from Bread/);
  }));

test('editor: Remove drops the key on save, Put back undoes it; afterwards no badge, no filter match, no "Adapted from"', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    addVariations(stub);
    await page.goto('/#/r/' + SEEDED + '/edit');
    await row(page).getByRole('button', { name: 'Remove' }).click();
    assert.match(await row(page).textContent(), /No longer a variation of Bread: the link is removed when you save\./);
    const back = row(page).getByRole('button', { name: 'Put back' });
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Put back', 'focus moves to Put back');
    await page.locator('.editor-bar-status', { hasText: 'Unsaved changes' }).waitFor();
    // the live preview asks with the file as it would be saved: without the key
    const previews = await waitForRequests(stub, 'POST', /\/api\/recipes\/preview$/, 2);
    assert.doesNotMatch(previews.at(-1).body.cook, /adapted_from/);
    // Put back: the form is as it was
    await back.click();
    assert.equal((await row(page).locator('.editor-variation-text').textContent()).trim(), 'Variation of Bread');
    await page.waitForFunction(() => !/Unsaved/.test(document.querySelector('.editor-bar-status').textContent));
    // Remove and save
    await row(page).getByRole('button', { name: 'Remove' }).click();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Seeded bread', level: 1 }).waitFor();
    const put = lastPut(stub, SEEDED);
    assert.doesNotMatch(put.body.cook, /adapted_from/i);
    assert.match(put.body.cook, /^---\ntitle: Seeded bread\ntags: \[baking\]\n---\n/, 'only that line goes');
    assert.equal(await page.locator('.recipe-adapted').count(), 0);
    // the list: no badge, and the Variations filter leaves it out
    await page.goto('/#/?variation=true');
    await page.waitForFunction(() => document.querySelectorAll('.recipe-card').length === 1);
    assert.deepEqual(await page.locator('.recipe-card h2').allTextContents(), ['Rye bread']);
    await page.goto('/#/');
    await page.locator('.recipe-card', { hasText: 'Seeded bread' }).waitFor();
    assert.equal(await page.locator('.recipe-card', { hasText: 'Seeded bread' }).locator('.tag-variation').count(), 0);
    // the original no longer lists it
    await page.goto('/#/r/' + BREAD);
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.waitForTimeout(150);
    assert.equal(await page.locator('.recipe-variations').isVisible(), false);
  }));

test('editor: a variation whose original is gone says so and can be removed; a recipe without an original has no row', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    addVariations(stub);
    await page.goto('/#/r/' + RYE + '/edit');
    await row(page).waitFor();
    assert.equal((await row(page).locator('.editor-variation-text').textContent()).trim(), 'Variation of a recipe that no longer exists');
    assert.equal(await row(page).getByRole('link').count(), 0);
    await row(page).getByRole('button', { name: 'Remove' }).click();
    assert.match(await row(page).textContent(), /No longer a variation: the link to the original is removed when you save\./);
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Rye bread', level: 1 }).waitFor();
    assert.doesNotMatch(lastPut(stub, RYE).body.cook, /adapted_from/);
    // not a variation: no row
    await page.goto('/#/r/garlic-pasta/edit');
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    await page.locator('input[name=title]').waitFor();
    assert.equal(await page.locator('.editor-variation').isVisible(), false);
  }));

test('editor: a new variation draft shows its original; Remove saves it as an ordinary recipe', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    const d = await openVariation(page);
    await d.getByLabel('What should change?').fill('Make it dairy-free.');
    await d.getByRole('button', { name: 'Make the variation' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    await row(page).getByRole('link', { name: 'Bread' }).waitFor();
    assert.equal((await row(page).locator('.editor-variation-text').textContent()).trim(), 'Variation of Bread');
    await row(page).getByRole('button', { name: 'Remove' }).click();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Bread (variation)', level: 1 }).waitFor();
    const post = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.equal(post.body.metadata, undefined, JSON.stringify(post.body));
    assert.equal(await page.locator('.recipe-adapted').count(), 0);
  }));

// ---- "Mark as a variation of…" ---------------------------------------------------------------

test('editor: "Mark as a variation of…" searches the recipes (never this one) and saves the pick as the key', () =>
  withPage({ hash: '#/r/garlic-pasta/edit', login: 'alice' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Edit recipe' }).waitFor();
    assert.equal(await page.locator('.editor-variation').isVisible(), false);
    await page.locator('.editor-advanced summary').click();
    await page.getByRole('button', { name: 'Mark as a variation of…' }).click();
    const q = page.getByRole('searchbox', { name: 'Variation of' });
    assert.equal(await page.evaluate(() => document.activeElement.name), 'variation-of');
    // the recipe itself is never offered
    await q.fill('garlic');
    await page.locator('.editor-mark-note', { hasText: 'No recipe found.' }).waitFor();
    assert.ok(stub.requests('GET', '/api/recipes').some((r) => r.query.q === 'garlic' && r.query.limit === '8'));
    // typing in the search is not an edit of the recipe
    assert.doesNotMatch(await page.locator('.editor-bar-status').textContent(), /Unsaved/);
    await q.fill('bread');
    await q.press('Enter');
    const results = page.getByRole('list', { name: 'Matching recipes' });
    await results.getByRole('button', { name: 'Bread' }).click();
    assert.equal((await row(page).locator('.editor-variation-text').textContent()).trim(), 'Variation of Bread');
    assert.equal(await page.getByRole('button', { name: 'Mark as a variation of…' }).count(), 0);
    await page.locator('.editor-bar-status', { hasText: 'Unsaved changes' }).waitFor();
    // Remove lets the pick go: the button is back and the form is clean again
    await row(page).getByRole('button', { name: 'Remove' }).click();
    await page.getByRole('button', { name: 'Mark as a variation of…' }).waitFor();
    await page.waitForFunction(() => !/Unsaved/.test(document.querySelector('.editor-bar-status').textContent));
    // pick again and save: the key is written into the file
    await page.getByRole('button', { name: 'Mark as a variation of…' }).click();
    await page.getByRole('searchbox', { name: 'Variation of' }).fill('bread');
    await page.getByRole('list', { name: 'Matching recipes' }).getByRole('button', { name: 'Bread' }).click();
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const put = lastPut(stub, '4380bdd6-9afa-53d0-b469-947a22366a98');
    assert.match(put.body.cook, new RegExp(`\\nadapted_from: ${BREAD}\\n`));
    assert.match(await page.locator('.recipe-adapted').textContent(), /Adapted from Bread/);
  }));

const PICS = { pictures: true };

test('variation: copy the original picture only when the recipe has one, and only when asked', () =>
  withPage({ hash: '#/r/lemon-rice', login: 'alice', stub: PICS }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Lemon Rice', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'More actions' }).click(); await page.getByRole('menuitem', { name: 'Make a variation' }).click();
    const plain = page.getByRole('dialog', { name: 'Make a variation' });
    await plain.waitFor();
    assert.equal(await plain.getByRole('checkbox', { name: 'Copy the original main picture' }).count(), 0);
    await plain.getByRole('button', { name: 'Close' }).click();
  }).then(() => withPage({ hash: '#/r/shakshuka', login: 'alice', stub: PICS }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Shakshuka', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'More actions' }).click(); await page.getByRole('menuitem', { name: 'Make a variation' }).click();
    const external = page.getByRole('dialog', { name: 'Make a variation' });
    await external.waitFor();
    assert.equal(await external.getByRole('checkbox', { name: 'Copy the original main picture' }).count(), 0, 'a picture on another site is not copied');
  })).then(() => withPage({ hash: '#/r/pancakes', login: 'alice', stub: PICS }, async ({ page, stub }) => {
    const d = await openVariation(page, 'Pancakes');
    const box = d.getByRole('checkbox', { name: 'Copy the original main picture' });
    assert.equal(await box.isChecked(), false, 'left off until the cook asks');
    assert.match(await d.locator('.variation-copy .hint').textContent(), /Leave this off when the dish will look different/);
    assert.equal(await d.locator('.variation-copy-pic img').getAttribute('src'), '/' + PIC.REPO.get(PIC.pic('pancakes')).thumb);
    // unticked: the draft has no picture
    await d.getByLabel('What should change?').fill('Halve the sugar.');
    await d.getByRole('button', { name: 'Make the variation' }).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    const [off] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.equal(off.body.copy_image, undefined);
    assert.equal(await page.getByRole('button', { name: 'Add main picture' }).count(), 1);
    assert.equal(await page.getByText('The main picture was copied from the original.').count(), 0);
  })).then(() => withPage({ hash: '#/r/pancakes', login: 'alice', stub: PICS }, async ({ page, stub }) => {
    const d = await openVariation(page, 'Pancakes');
    const box = d.getByRole('checkbox', { name: 'Copy the original main picture' });
    await box.check();
    let release = stub.holdDrafts();
    await d.getByLabel('What should change?').fill('Halve the sugar.');
    await d.getByRole('button', { name: 'Make the variation' }).click();
    await d.locator('.draft-status').waitFor();
    assert.equal(await box.isDisabled(), true);
    const [held] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.equal(held.body.copy_image, true);
    assert.equal(held.body.recipe, 'pancakes-1');
    release();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    const section = page.locator('section.editor-pictures');
    await section.locator('.pics-main .pic.is-loaded').waitFor();
    assert.equal(await section.locator('.pics-main img').getAttribute('src'), '/' + PIC.pic('pancakes'));
    assert.equal(await section.locator('.pics-list li').count(), 0, 'gallery and step pictures are not copied as the main picture');
    assert.equal(await page.getByText('The main picture was copied from the original.').count(), 1);
    await page.locator('form button[type=submit]').click();
    await page.getByRole('heading', { name: 'Pancakes (variation)', level: 1 }).waitFor();
    const post = stub.log.find((r) => r.method === 'POST' && r.path === '/api/recipes');
    assert.equal(post.body.image, PIC.pic('pancakes'));
    assert.equal(post.body.metadata.adapted_from, 'pancakes-1');
    assert.equal(post.body.metadata.image_generated, undefined);
    assert.equal(await page.locator('.recipe-hero img').getAttribute('src'), '/' + PIC.pic('pancakes'));
  })));
