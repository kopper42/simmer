'use strict';
// Replace the original with a variation used once (views/recipe-once-replace.js, docs/DRAFTS.md
// "Variations of a saved recipe"): the sheet loads the original, refuses when it changed after the
// variation was made, shows the change as a diff (History's diffView) with "Keep the original
// title" and "Keep the source and author", and saves the whole file with PUT /api/recipes/{id},
// the revision and `variation_instruction` (the commit subject "Replace recipe with a variation").
// The sheet is opened directly here (a dynamic import), not through the temporary view.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { detailFromSource, PIC, WR } = require('./lib/stub-server.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const BREAD = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
const SOUP = '5d1b0a52-3c4e-4f6a-8b7c-9d0e1f2a3b4c';
const STEP_PIC = PIC.pic('garlic-pan');
const INSTRUCTION = 'Make it dairy-free.';

/** The original: YAML front matter with every kind of key, a `>>` line, a step picture and notes. */
const SOUP_SRC = `---
id: ${SOUP}
title: Tomato Soup
# a comment that stays
description: A bright soup.
servings: 4
prep time: 10 minutes
cook time: 30 minutes
source: https://example.org/soup
author: Ann Example
tags: [soup, quick]
category: Lunch
image: ${PIC.pic('soup')}
images:
  - ${PIC.pic('salad')}
source_images:
  - ${PIC.pic('pancakes')}
image_generated: true
adapted_from: ${BREAD}
rating: 5
---

>> course: starter

Melt @butter{20%g} and fry @onion{1}.
[- image: ${STEP_PIC} -]

Add @tomatoes{800%g} and @cream{100%ml}, simmer for ~{20%minutes}.

== Notes ==
> 2026-12-01, alice: Good with bread.
`;

/** The variation as POST /api/recipes/draft answers it. */
const DRAFT = {
  title: 'Tomato Soup (dairy-free)', description: 'A bright soup without dairy.', servings: 4, servings_text: '4',
  prep_minutes: 10, cook_minutes: 35, tags: ['soup', 'quick'], categories: ['Lunch'], adapted_from: SOUP,
  body: 'Warm @olive oil{2%tbsp} and fry @onion{1}.\n\nAdd @tomatoes{800%g} and @oat milk{100%ml}, simmer for ~{25%minutes}.\n\n== Notes ==\n> Good with bread, and dairy-free now.\n',
};

/** The file saved with both boxes ticked. */
const EXPECTED = SOUP_SRC
  .replace('description: A bright soup.', 'description: A bright soup without dairy.')
  .replace('cook time: 30 minutes', 'cook time: 35 minutes')
  .replace(/>> course: starter\n\n[\s\S]*?\n\n== Notes ==/, '>> course: starter\n\nWarm @olive oil{2%tbsp} and fry @onion{1}.\n\nAdd @tomatoes{800%g} and @oat milk{100%ml}, simmer for ~{25%minutes}.\n\n== Notes ==');

function addSoup(stub, src = SOUP_SRC) {
  const d = detailFromSource({ id: SOUP, path: 'tomato-soup.cook', slug: 'tomato-soup', created_at: '2026-11-01T10:00:00Z' }, src);
  stub.addRecipe(d);
  return d;
}

function entryFor(d, extra = {}) {
  return { key: 'once-1', recipeId: d.id, recipeTitle: d.title, revision: d.blob_sha, instruction: INSTRUCTION, draft: DRAFT,
    warnings: [], method: 'ai', model: 'stub-model', made: Date.now(), owner: 'alice', ...extra };
}

/** Open the sheet directly; `window.__replaced` counts onReplaced calls. */
async function openReplace(page, entry) {
  await page.evaluate(async (e) => {
    const m = await import('/assets/js/views/recipe-once-replace.js');
    window.__replaced = 0;
    m.openReplace({ entry: e, onReplaced: () => { window.__replaced += 1; } });
  }, entry);
  const d = page.getByRole('dialog', { name: `Replace “${entry.recipeTitle}”` });
  await d.waitFor();
  return d;
}

const diffLines = (d, kind) => d.locator(`.history-diff .diff-${kind}`).evaluateAll((xs) => xs.map((x) => x.textContent.replace(/\n$/, '')));

test('replace: the diff, the kept parts, the PUT with revision and instruction, and the history subject', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    const d = await openReplace(page, entryFor(soup));
    await d.locator('.history-diff').waitFor();
    assert.match(await d.textContent(), /“Tomato Soup” is replaced by this variation/);
    assert.match(await d.textContent(), /The current version stays in the recipe’s history and can be restored from there\./);
    // both choices are offered and ticked
    const keepTitle = d.getByRole('checkbox', { name: 'Keep the original title (otherwise: Tomato Soup (dairy-free))' });
    const keepSA = d.getByRole('checkbox', { name: 'Keep the source and author' });
    assert.equal(await keepTitle.isChecked(), true);
    assert.equal(await keepSA.isChecked(), true);
    assert.match(await d.locator('.once-replace-choices .hint').textContent(), /Source: https:\/\/example\.org\/soup · Author: Ann Example/);
    // the diff: steps, description and cook time change; notes, `>>` line and the rest do not
    const added = await diffLines(d, 'add');
    const removed = await diffLines(d, 'del');
    assert.ok(added.includes('+description: A bright soup without dairy.'), added.join('\n'));
    assert.ok(added.includes('+cook time: 35 minutes'));
    assert.ok(added.includes('+Warm @olive oil{2%tbsp} and fry @onion{1}.'));
    assert.ok(removed.includes(`-[- image: ${STEP_PIC} -]`), removed.join('\n'));
    assert.ok(!added.some((l) => /Notes|dairy-free now|title:|source:|author:|course/.test(l)), added.join('\n'));
    assert.ok((await diffLines(d, 'hunk')).every((l) => /^@@ -\d+,\d+ \+\d+,\d+ @@$/.test(l)));
    // the step picture is counted
    assert.match(await d.locator('.once-replace-pictures').textContent(), /1 step picture of the original is removed/);
    // Replace is a danger button; Cancel has the focus
    const go = d.getByRole('button', { name: 'Replace', exact: true });
    assert.match(await go.getAttribute('class'), /btn-danger/);
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Cancel');
    await go.click();
    const [put] = await waitForRequests(stub, 'PUT', `/api/recipes/${SOUP}`);
    assert.deepEqual(Object.keys(put.body).sort(), ['cook', 'expected_revision', 'variation_instruction']);
    assert.equal(put.body.cook, EXPECTED);
    assert.equal(put.body.expected_revision, soup.blob_sha);
    assert.equal(put.body.variation_instruction, INSTRUCTION);
    assert.equal(put.headers['if-match'], `"${soup.blob_sha}"`);
    assert.ok(put.headers['idempotency-key']);
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => window.__replaced), 1);
    await page.locator('.toast', { hasText: 'Replaced “Tomato Soup” with the variation.' }).waitFor();
    // the saved file keeps id, tags, pictures, title, source, author, adapted_from, notes
    const now = stub.recipes.get(SOUP);
    assert.equal(now.cook_source, EXPECTED);
    assert.equal(now.title, 'Tomato Soup');
    assert.deepEqual(now.tags, ['soup', 'quick']);
    assert.equal(stub.histories.get(SOUP)[0].subject, `Replace recipe with a variation: Tomato Soup (${INSTRUCTION})`);
  }));

test('replace: unticking the boxes changes the diff at once and the saved title, source and author', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    const d = await openReplace(page, entryFor(soup));
    await d.locator('.history-diff').waitFor();
    await d.getByRole('checkbox', { name: /Keep the original title/ }).uncheck();
    assert.ok((await diffLines(d, 'del')).includes('-title: Tomato Soup'));
    assert.ok((await diffLines(d, 'add')).includes('+title: Tomato Soup (dairy-free)'));
    assert.ok(!(await diffLines(d, 'del')).includes('-author: Ann Example'));
    await d.getByRole('checkbox', { name: 'Keep the source and author' }).uncheck();
    const removed = await diffLines(d, 'del');
    assert.ok(removed.includes('-source: https://example.org/soup') && removed.includes('-author: Ann Example'), removed.join('\n'));
    // ticked again: back as it was
    await d.getByRole('checkbox', { name: /Keep the original title/ }).check();
    assert.ok(!(await diffLines(d, 'add')).includes('+title: Tomato Soup (dairy-free)'));
    await d.getByRole('checkbox', { name: /Keep the original title/ }).uncheck();
    await d.getByRole('button', { name: 'Replace', exact: true }).click();
    const [put] = await waitForRequests(stub, 'PUT', `/api/recipes/${SOUP}`);
    assert.match(put.body.cook, /^title: Tomato Soup \(dairy-free\)$/m);
    assert.doesNotMatch(put.body.cook, /^(source|author):/m);
    assert.match(put.body.cook, new RegExp(`^id: ${SOUP}$`, 'm'));
    await d.waitFor({ state: 'detached' });
    assert.equal(stub.histories.get(SOUP)[0].subject, `Replace recipe with a variation: Tomato Soup (dairy-free) (${INSTRUCTION})`);
  }));

test('replace: the title box only for a really different title, the source box only with a source or author', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    for (const title of ['tomato soup!', 'Tomato Soup (variation)', '']) {
      const d = await openReplace(page, entryFor(soup, { draft: { ...DRAFT, title } }));
      await d.locator('.history-diff').waitFor();
      assert.equal(await d.getByRole('checkbox', { name: /Keep the original title/ }).count(), 0, title);
      assert.equal(await d.getByRole('checkbox', { name: 'Keep the source and author' }).count(), 1);
      await d.getByRole('button', { name: 'Cancel' }).click();
      await d.waitFor({ state: 'detached' });
    }
    // Bread has neither source nor author
    const bread = stub.recipes.get(BREAD);
    const b = await openReplace(page, entryFor(bread, { draft: { ...DRAFT, title: 'Bread (rye)', body: 'Mix @rye flour{500%g} and @water{350%ml}.\n' } }));
    await b.locator('.history-diff').waitFor();
    assert.equal(await b.getByRole('checkbox', { name: 'Keep the source and author' }).count(), 0);
    assert.equal(await b.getByRole('checkbox', { name: 'Keep the original title (otherwise: Bread (rye))' }).count(), 1);
    await b.getByRole('button', { name: 'Cancel' }).click();
    await b.waitFor({ state: 'detached' });
    // an author alone: the detail shows it as `source`, which is not a source
    const only = addSoup(stub, SOUP_SRC.replace('source: https://example.org/soup\n', ''));
    assert.equal(only.source, 'Ann Example');
    const o = await openReplace(page, entryFor(only));
    await o.locator('.history-diff').waitFor();
    assert.equal(await o.locator('.once-replace-choices .hint').textContent(), 'Author: Ann Example');
    await o.getByRole('checkbox', { name: 'Keep the source and author' }).uncheck();
    assert.ok((await diffLines(o, 'del')).includes('-author: Ann Example'));
    assert.equal(await page.evaluate(() => window.__replaced), 0);
  }));

test('replace: refused when the original changed after the variation was made, or is gone', () =>
  withPage({ hash: '#/', login: 'alice', allowHttp: [404] }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    for (const revision of ['0123456789abcdef0123456789abcdef01234567', null]) {
      const d = await openReplace(page, entryFor(soup, { revision }));
      await d.locator('.banner', { hasText: 'Cannot replace this recipe' }).waitFor();
      assert.match(await d.textContent(), /“Tomato Soup” was changed after this variation was made, so the variation cannot replace it\. You can still save it as a new recipe\./);
      assert.equal(await d.getByRole('button', { name: 'Replace', exact: true }).count(), 0);
      assert.equal(await d.locator('.history-diff').count(), 0);
      await d.getByRole('button', { name: 'Close', exact: true }).last().click();
      await d.waitFor({ state: 'detached' });
    }
    const g = await openReplace(page, entryFor(soup, { recipeId: 'no-such-recipe' }));
    await g.locator('.banner', { hasText: 'Nothing to replace' }).waitFor();
    assert.equal(await g.getByRole('button', { name: 'Replace', exact: true }).count(), 0);
    assert.equal(stub.log.filter((r) => r.method === 'PUT').length, 0);
  }));

test('replace: a 409 revision mismatch from the server says so and offers no retry', () =>
  withPage({ hash: '#/', login: 'alice', allowHttp: [409] }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    const d = await openReplace(page, entryFor(soup));
    await d.locator('.history-diff').waitFor();
    // someone else saves the recipe while the sheet is open
    addSoup(stub, SOUP_SRC.replace('rating: 5', 'rating: 4'));
    await d.getByRole('button', { name: 'Replace', exact: true }).click();
    await d.locator('.banner', { hasText: 'Not replaced' }).waitFor();
    assert.match(await d.locator('.once-replace-status').textContent(), /was changed after this variation was made/);
    assert.equal(await d.getByRole('button', { name: 'Replace', exact: true }).isVisible(), false);
    assert.equal(await page.evaluate(() => window.__replaced), 0);
    assert.match(stub.recipes.get(SOUP).cook_source, /rating: 4/);
  }));

test('replace: not_saved offers Replace again with the same key; an unknown outcome is resolved through the operation', () =>
  withPage({ hash: '#/', login: 'alice', allowHttp: [502] }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    stub.override('PUT', `/api/recipes/${SOUP}`, 502, (e) => ({ error: { ...WR.update_not_saved.body.error, message: 'not saved: the remote refused the push.', operation_id: e.headers['idempotency-key'] } }));
    let d = await openReplace(page, entryFor(soup));
    await d.locator('.history-diff').waitFor();
    const go = d.getByRole('button', { name: 'Replace', exact: true });
    await go.click();
    await d.locator('.banner', { hasText: 'Not replaced' }).waitFor();
    assert.match(await d.locator('.once-replace-status').textContent(), /Trying again is safe/);
    await go.click();
    await d.waitFor({ state: 'detached' });
    const keys = stub.requests('PUT', `/api/recipes/${SOUP}`).map((r) => r.headers['idempotency-key']);
    assert.equal(keys.length, 2);
    assert.equal(keys[0], keys[1], 'a retry reuses the key');
    assert.equal(await page.evaluate(() => window.__replaced), 1);

    // the push lands but its answer is lost: the operation says it was saved
    const now = stub.recipes.get(SOUP);
    stub.override('PUT', `/api/recipes/${SOUP}`, 502, (e) => {
      const key = e.headers['idempotency-key'];
      const done = stub.update(stub.recipes.get(SOUP), e.body, { ...e, actor: 'alice' }, key).body;
      stub.operations.set(key, { ...WR.operation_saved_indexed.body, operation_id: key, id: done.id, path: done.path, revision: done.revision });
      return { error: { ...WR.update_outcome_unknown.body.error, operation_id: key } };
    });
    d = await openReplace(page, entryFor(now, { draft: { ...DRAFT, body: 'Something else entirely.\n' } }));
    await d.locator('.history-diff').waitFor();
    await d.getByRole('button', { name: 'Replace', exact: true }).click();
    await d.waitFor({ state: 'detached' });
    await waitForRequests(stub, 'GET', /^\/api\/operations\//);
    assert.equal(stub.requests('PUT', `/api/recipes/${SOUP}`).length, 3, 'not sent again');
    assert.equal(await page.evaluate(() => window.__replaced), 1);
    assert.match(stub.recipes.get(SOUP).cook_source, /Something else entirely\./);
  }));

test('replace: a variation that changes nothing offers no Replace', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    const same = {
      title: 'Tomato Soup (variation)', description: 'A bright soup.', servings: 4, servings_text: '4 ', prep_minutes: 10, cook_minutes: 30,
      body: `Melt @butter{20%g} and fry @onion{1}.\n[- image: ${STEP_PIC} -]\n\nAdd @tomatoes{800%g} and @cream{100%ml}, simmer for ~{20%minutes}.\n\n== notes ==\n> something else\n`,
    };
    const d = await openReplace(page, entryFor(soup, { draft: same }));
    await d.locator('.banner', { hasText: 'The variation has nothing to change in this recipe.' }).waitFor();
    assert.match(await d.textContent(), /Nothing changes in the recipe text\./);
    assert.equal(await d.getByRole('button', { name: 'Replace', exact: true }).isVisible(), false);
    // unticking "Keep the source and author" is a change
    await d.getByRole('checkbox', { name: 'Keep the source and author' }).uncheck();
    assert.equal(await d.getByRole('button', { name: 'Replace', exact: true }).isVisible(), true);
    assert.equal(await d.locator('.once-replace-nothing .banner').count(), 0);
  }));

test('replace: the open sheet passes the accessibility checks', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page, stub }) => {
    const soup = addSoup(stub);
    const d = await openReplace(page, entryFor(soup));
    await d.locator('.history-diff').waitFor();
    await page.waitForTimeout(300); // the sheet's opening transition
    assert.deepEqual(await audit(page), []);
  }));

test('replacementText, lineDiff and titleDiffers (pure functions)', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    const r = await page.evaluate(async ({ SOUP_SRC, DRAFT, STEP_PIC }) => {
      const m = await import('/assets/js/views/recipe-once-replace.js');
      const out = {};
      out.full = m.replacementText(SOUP_SRC, DRAFT);
      out.both = m.replacementText(SOUP_SRC, DRAFT, { keepTitle: false, keepSourceAuthor: false });
      // a legacy header, words in the yield, no times in the draft, CRLF
      const legacy = '>> title: Bread\r\n>> servings: 2\r\n>> tags: baking\r\n\r\nMix @flour{500%g}.\r\n';
      out.legacy = m.replacementText(legacy, { title: 'Rye bread', servings: 2, servings_text: '2 loaves', prep_minutes: null, cook_minutes: 0, description: '', body: 'Mix @rye flour{500%g}.' }, { keepTitle: false });
      // notes: any case and spacing; only a LAST section counts; a heading inside a block comment does not
      out.notesSpaced = m.splitBody('Step one.\n\n=  NOTES  =\n> a\n> b\n');
      out.notesNotLast = m.splitBody('Step one.\n\n== Notes ==\n> a\n\n== Serving ==\nServe hot.\n');
      out.notesInComment = m.splitBody('Step one.\n[- old:\n== Notes ==\n-]\nStep two.\n');
      out.meta = m.splitBody('>> a: 1\nStep one.\n>> b: 2\n');
      // a text without notes takes the original's; the variation's `>>` lines are left out
      out.noNotes = m.replacementText('---\ntitle: X\n---\n\nOld step.\n\n== Notes ==\n> keep me\n', { body: '>> invented: 1\nNew step.\n' });
      // the same step picture twice, one kept
      out.pics = m.replacementText(`Step [- image: ${STEP_PIC} -] one.\nTwo [- image: ${STEP_PIC} -].\n`, { body: `Step [- image: ${STEP_PIC} -] one, changed.\n` });
      out.diff = m.lineDiff('a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n', 'a\nB\nc\nd\ne\nf\ng\nh\ni\nJ\n', 1);
      out.diffSame = m.lineDiff('x\n', 'x\n');
      out.diffAdd = m.lineDiff('', 'one\n');
      out.titles = [['Soup', 'soup.'], ['Soup', 'Soup (variation)'], ['Soup', 'Soup (vegan)'], ['Soup', ''], ['Soup', '  Soup (variation) ']].map(([a, b]) => m.titleDiffers(a, b));
      out.sa = [
        m.sourceAndAuthor({ source: 'Ann', author: 'Ann', cook_source: '---\nauthor: Ann\n---\n' }),
        m.sourceAndAuthor({ source: 'Ann', author: null, cook_source: '---\nauthor: Ann\n---\n' }),
        m.sourceAndAuthor({ source: 'https://x.example', author: 'Ann', cook_source: '---\nsource: https://x.example\nauthor: Ann\n---\n' }),
      ];
      return out;
    }, { SOUP_SRC, DRAFT, STEP_PIC });
    assert.equal(r.full.text, EXPECTED);
    assert.equal(r.full.changed, true);
    assert.equal(r.full.stepPicturesLost, 1);
    assert.equal(r.full.metaLines, 1);
    assert.equal(r.full.notesKept, true);
    assert.match(r.both.text, /^title: Tomato Soup \(dairy-free\)$/m);
    assert.doesNotMatch(r.both.text, /^(source|author):/m);
    assert.match(r.both.text, new RegExp(`^adapted_from: ${BREAD}$`, 'm'), 'the original\'s own adapted_from stays');
    assert.equal(r.legacy.text, '>> title: Rye bread\n>> servings: 2 loaves\n>> tags: baking\n\nMix @rye flour{500%g}.\n');
    assert.deepEqual(r.notesSpaced, { meta: [], steps: 'Step one.\n', notes: '=  NOTES  =\n> a\n> b\n' });
    assert.equal(r.notesNotLast.notes, '');
    assert.equal(r.notesInComment.notes, '');
    assert.deepEqual(r.meta, { meta: ['>> a: 1', '>> b: 2'], steps: 'Step one.\n', notes: '' });
    assert.equal(r.noNotes.text, '---\ntitle: X\n---\n\nNew step.\n\n== Notes ==\n> keep me\n');
    assert.equal(r.pics.stepPicturesLost, 1);
    assert.equal(r.diff, '@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -9,2 +9,2 @@\n i\n-j\n+J\n');
    assert.equal(r.diffSame, '');
    assert.equal(r.diffAdd, '@@ -0,0 +1,1 @@\n+one\n');
    assert.deepEqual(r.titles, [false, false, true, false, false]);
    assert.deepEqual(r.sa, [{ source: '', author: 'Ann' }, { source: '', author: 'Ann' }, { source: 'https://x.example', author: 'Ann' }]);
  }));

test('stub: the subject of a replace is cleaned and cut at 150 characters; without the field it is an ordinary update', () => {
  const { Stub } = require('./lib/stub-server.cjs');
  const stub = new Stub({});
  const soup = addSoup(stub);
  const put = (body, key) => stub.update(stub.recipes.get(SOUP), body, { method: 'PUT', path: `/api/recipes/${SOUP}`, headers: {}, query: {}, body, actor: 'alice' }, key);
  const long = 'Make it\nvegan   and ' + 'x'.repeat(200);
  assert.equal(put({ cook: soup.cook_source.replace('rating: 5', 'rating: 3'), expected_revision: soup.blob_sha, variation_instruction: long }, 'k1').status, 200);
  const subject = stub.histories.get(SOUP)[0].subject;
  assert.equal([...subject].length, 151);
  assert.ok(subject.startsWith('Replace recipe with a variation: Tomato Soup (Make it vegan and xxx'));
  assert.ok(subject.endsWith('…'));
  const d = stub.recipes.get(SOUP);
  assert.equal(put({ cook: d.cook_source.replace('rating: 3', 'rating: 2'), expected_revision: d.blob_sha, variation_instruction: '  ' }, 'k2').status, 200);
  assert.equal(stub.histories.get(SOUP)[0].subject, 'Update recipe: Tomato Soup');
});
