'use strict';
// Recipe quality: the Author field beside Source
// (create, full update, the header patch), the preview's advisory warnings as "Suggestions"
// (jump to the line or field, never blocking a save, no repaint while they stay the same), a
// draft's suggested tags and categories as one-tap chips (editor and draft queue), a draft's
// `author` and `servings_text`, and the optional "Link to the original" of the text and picture
// ways, sent as `url`.
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { DUMP, DR, detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const PASTA_SRC = DUMP.detail_pasta.cook_source;
const writes = (stub, method) => stub.log.filter((r) => r.method === method && r.path.startsWith('/api/recipes') && r.path !== '/api/recipes/preview' && r.path !== '/api/recipes/draft');
const drafts = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === '/api/recipes/draft');

async function openEditor(page, ref) {
  await page.evaluate((r) => { location.hash = r ? `#/r/${r}/edit` : '#/new/type'; }, ref);
  await page.getByRole('heading', { name: ref ? 'Edit recipe' : 'New recipe' }).waitFor();
  await page.locator('.preview-box p.muted').filter({ hasText: /^(Preview|Add a title)/ }).first().waitFor({ state: 'attached' });
}
async function seedDraft(page, handoff) {
  await page.evaluate((h) => { sessionStorage.setItem('simmer-pending-draft', JSON.stringify(h)); }, handoff);
}
const save = (page) => page.locator('form button[type=submit]').click();
const chips = (page, kind) => page.locator(`form [data-kind=${kind}]`).evaluateAll((xs) => xs.map((x) => x.dataset.name));
const suggestChips = (page, k) => page.locator(`.suggest-chip[data-suggest=${k}]`).evaluateAll((xs) => xs.map((x) => x.dataset.name));

// ---- Author beside Source --------------------------------------------------------------------

test('new recipe: Author sits beside Source, both are sent, and the recipe page shows them', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, null);
    const source = page.getByLabel('Source', { exact: true });
    const author = page.getByLabel('Author', { exact: true });
    assert.equal(await source.getAttribute('placeholder'), 'Link to the original (or a book title)');
    const s = await source.boundingBox(), a = await author.boundingBox();
    assert.ok(Math.abs(s.y - a.y) < 2 && a.x > s.x, 'Author is beside Source on a wide screen');
    await page.fill('input[name=title]', 'Chicken Marsala');
    await source.fill('https://cafedelites.com/chicken-marsala/');
    await author.fill('Karina Carrel (Cafe Delites)');
    await page.fill('textarea[name=body]', 'Brown @chicken{2}.');
    await page.locator('.preview-box [data-meta=author]', { hasText: 'By Karina Carrel (Cafe Delites)' }).waitFor();
    await save(page);
    await page.getByRole('heading', { name: 'Chicken Marsala', level: 1 }).waitFor();
    const [post] = writes(stub, 'POST');
    assert.equal(post.body.source, 'https://cafedelites.com/chicken-marsala/');
    assert.equal(post.body.author, 'Karina Carrel (Cafe Delites)');
    const meta = page.locator('.recipe-meta');
    assert.match(await meta.locator('[data-meta=author]').textContent(), /^By Karina Carrel \(Cafe Delites\)$/);
    assert.equal(await meta.locator('[data-meta=source] a').getAttribute('href'), 'https://cafedelites.com/chicken-marsala/');
  }));

test('edit: Author is patched into the front matter next to the source; everything else stays', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, 'garlic-pasta');
    assert.equal(await page.inputValue('input[name=source]'), 'Grandma');
    assert.equal(await page.inputValue('input[name=author]'), '');
    await page.fill('input[name=source]', 'https://example.com/garlic-pasta');
    await page.fill('input[name=author]', 'Grandma Rose');
    await save(page);
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const [put] = writes(stub, 'PUT');
    assert.equal(put.body.cook, PASTA_SRC.replace('source: Grandma\n', 'source: https://example.com/garlic-pasta\nauthor: Grandma Rose\n'));
    assert.deepEqual(Object.keys(put.body).sort(), ['cook', 'expected_revision']);
    assert.match(await page.locator('.recipe-meta [data-meta=author]').textContent(), /By Grandma Rose/);
  }));

test('edit: a file with only `author:` shows it as Author (not also as Source); adding a link keeps the author line', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const src = '---\ntitle: Rolls\nauthor: Sally McKenney (Sally\'s Baking Addiction)\nservings: 15 rolls\n---\n\nBake @flour{500%g}.\n';
    stub.addRecipe(detailFromSource({ id: 'rolls-id', path: 'rolls.cook', slug: 'rolls', commit_sha: 'c0ffee', created_at: '2026-12-06T00:00:00Z' }, src));
    await openEditor(page, 'rolls-id');
    assert.equal(await page.inputValue('input[name=source]'), '', 'the server shows author as source when there is none; that is not a source');
    assert.equal(await page.inputValue('input[name=author]'), 'Sally McKenney (Sally\'s Baking Addiction)');
    assert.equal(await page.inputValue('input[name=servings]'), '15 rolls');
    // unchanged: the file goes back byte for byte
    await save(page);
    await page.getByRole('heading', { name: 'Rolls', level: 1 }).waitFor();
    assert.equal(writes(stub, 'PUT')[0].body.cook, src);
    const meta = await page.locator('.recipe-meta').textContent();
    assert.match(meta, /Makes 15 rolls/);
    // the server reports the author as the source too; the page says it once, as the author
    assert.match(meta, /By Sally McKenney \(Sally's Baking Addiction\)/);
    assert.doesNotMatch(meta, /Source:/);
    await openEditor(page, 'rolls-id');
    await page.fill('input[name=source]', 'https://sallysbakingaddiction.com/rolls/');
    await save(page);
    await page.getByRole('heading', { name: 'Rolls', level: 1 }).waitFor();
    assert.equal(writes(stub, 'PUT')[1].body.cook,
      '---\ntitle: Rolls\nauthor: Sally McKenney (Sally\'s Baking Addiction)\nsource: https://sallysbakingaddiction.com/rolls/\nservings: 15 rolls\n---\n\nBake @flour{500%g}.\n');
  }));

test('cooktext: source and author are separate keys (patch, clear, legacy header, readField)', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async () => {
      const { patchCookSource, splitCook, readField } = await import('/assets/js/core/cooktext.js');
      const p = (src, ch) => patchCookSource(src, splitCook(src), ch).text;
      const yaml = '---\ntitle: A\nauthor: Me\n---\n\nStep.\n';
      const legacy = '>> title: B\n>> author: You\n\nStep.\n';
      return {
        source: p(yaml, { source: 'https://x.example/a' }),
        clearSource: p('---\ntitle: A\nsource: S\nauthor: Me\n---\n\nStep.\n', { source: '' }),
        author: p('---\ntitle: A\nsource: https://x.example/a\n---\n\nStep.\n', { author: 'Ann' }),
        both: p('---\ntitle: A\n---\n\nStep.\n', { source: 'https://x.example/a', author: 'Ann: the best' }),
        clearAuthor: p(yaml, { author: '' }),
        legacy: p(legacy, { author: 'Them', source: 'Book' }),
        read: [readField(yaml, 'author'), readField(yaml, 'source'), readField(legacy, 'author'), readField('Step.\n', 'author')],
      };
    });
    assert.equal(r.source, '---\ntitle: A\nauthor: Me\nsource: https://x.example/a\n---\n\nStep.\n');
    assert.equal(r.clearSource, '---\ntitle: A\nauthor: Me\n---\n\nStep.\n');
    assert.equal(r.author, '---\ntitle: A\nsource: https://x.example/a\nauthor: Ann\n---\n\nStep.\n');
    assert.equal(r.both, '---\ntitle: A\nsource: https://x.example/a\nauthor: "Ann: the best"\n---\n\nStep.\n');
    assert.equal(r.clearAuthor, '---\ntitle: A\n---\n\nStep.\n');
    assert.equal(r.legacy, '>> title: B\n>> author: Them\n>> source: Book\n\nStep.\n');
    assert.deepEqual(r.read, ['Me', null, 'You', null]);
  }));

test('a file starting with a BOM keeps its one header: Author is patched into it, the BOM stays', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const src = '\uFEFF---\ntitle: Bom Soup\nsource: Grandma\n---\n\nSimmer @leeks{3}.\n';
    stub.addRecipe(detailFromSource({ id: 'bom-id', path: 'bom-soup.cook', slug: 'bom-soup', commit_sha: 'c0ffee', created_at: '2026-12-06T00:00:00Z' }, src));
    await openEditor(page, 'bom-id');
    assert.equal(await page.inputValue('textarea[name=body]'), 'Simmer @leeks{3}.\n', 'the header is not in the steps');
    await page.fill('input[name=author]', 'Grandma Rose');
    await save(page);
    await page.getByRole('heading', { name: 'Bom Soup', level: 1 }).waitFor();
    assert.equal(writes(stub, 'PUT')[0].body.cook, '\uFEFF---\ntitle: Bom Soup\nsource: Grandma\nauthor: Grandma Rose\n---\n\nSimmer @leeks{3}.\n');
  }));

test('cooktext: a leading BOM is kept out of header and body and written back (YAML, ">>", none)', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async () => {
      const { patchCookSource, splitCook, splitHeader } = await import('/assets/js/core/cooktext.js');
      const p = (src, ch) => patchCookSource(src, splitCook(src), ch);
      const yaml = '\uFEFF---\ntitle: A\n---\n\nStep.\n';
      const legacy = '\uFEFF>> title: B\n\nStep.\n';
      const none = '\uFEFFStep.\n';
      return {
        split: [splitHeader(yaml).kind, splitHeader(yaml).body, splitHeader(legacy).kind, splitHeader(none).body, splitHeader(yaml).bom === '\uFEFF'],
        same: [p(yaml, {}).text === yaml, p(legacy, {}).text === legacy, p(none, {}).text === none],
        yaml: p(yaml, { author: 'Me' }), legacy: p(legacy, { author: 'Me' }).text, none: p(none, { author: 'Me' }).text,
      };
    });
    assert.deepEqual(r.split, ['yaml', 'Step.\n', 'legacy', 'Step.\n', true]);
    assert.deepEqual(r.same, [true, true, true]);
    assert.equal(r.yaml.text, '\uFEFF---\ntitle: A\nauthor: Me\n---\n\nStep.\n');
    assert.equal(r.yaml.bodyLine, 5);
    assert.equal(r.legacy, '\uFEFF>> title: B\n>> author: Me\n\nStep.\n');
    assert.equal(r.none, '\uFEFF---\nauthor: Me\n---\n\nStep.\n');
  }));

test('render: author and source in the meta line (the server\'s author-as-source fallback is said once); a worded yield is shown as it is', () =>
  withPage({}, async ({ page }) => {
    const r = await page.evaluate(async () => {
      const { metaItems } = await import('/assets/js/core/render.js');
      const m = (x) => metaItems(x).map((i) => [i.key, i.text, i.href || null]);
      return [
        m({ author: 'Sally', source: 'Sally' }),
        m({ author: 'Sally', source: 'https://sallys.example/rolls' }),
        m({ author: 'https://x.example/', source: 'https://x.example/' }),
        m({ author: null, source: 'The Red Cookbook' }),
        ...['Serves 2-3', 'Makes 15 rolls', 'Yield: 4', 'servings: 6', 'Portions 4', '2-3', '15 rolls', '4 people'].map((x) => m({ servings_text: x })),
      ];
    });
    assert.deepEqual(r, [
      [['author', 'By Sally', null]],
      [['author', 'By Sally', null], ['source', 'Source: sallys.example', 'https://sallys.example/rolls']],
      [['source', 'Source: x.example', 'https://x.example/']],
      [['source', 'Source: The Red Cookbook', null]],
      // a yield that is already worded is shown as it is; otherwise "Serves"/"Makes" is added
      [['servings', 'Serves 2-3', null]], [['servings', 'Makes 15 rolls', null]], [['servings', 'Yield: 4', null]],
      [['servings', 'servings: 6', null]], [['servings', 'Portions 4', null]],
      [['servings', 'Serves 2-3', null]], [['servings', 'Makes 15 rolls', null]], [['servings', 'Serves 4 people', null]],
    ]);
  }));

// ---- warnings as Suggestions ---------------------------------------------------------------------

test('warnings: a calm Suggestions list with jump to the line or field; saving is not blocked', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await openEditor(page, null);
    assert.equal(await page.locator('.lint-suggest').evaluate((x) => x.childElementCount), 0, 'nothing shown without warnings');
    await page.fill('input[name=title]', 'PIZZA SAUCE');
    await page.fill('textarea[name=body]', 'Warm @olive oil{2%tbsp}.\n\nAdd @tomato sauce{2 (15oz)} and simmer.');
    const panel = page.locator('.suggestions');
    await panel.waitFor();
    assert.equal(await panel.getByRole('heading', { level: 3 }).textContent(), 'Suggestions (2)');
    assert.equal(await page.locator('.errors').count(), 0, 'not shown as problems');
    assert.equal(await panel.locator('li').evaluateAll((ls) => ls.map((l) => l.dataset.code)).then((x) => x.join()), 'title_all_caps,quantity_has_unit');
    assert.equal(await page.locator('.lint-suggest').getAttribute('role'), null, 'not a live region');
    // a body warning jumps to its line in the text area
    await panel.getByRole('button', { name: 'line 3' }).click();
    const sel = await page.locator('textarea[name=body]').evaluate((t) => [document.activeElement === t, t.value.slice(t.selectionStart, t.selectionEnd)]);
    assert.deepEqual(sel, [true, 'Add @tomato sauce{2 (15oz)} and simmer.']);
    // a front-matter warning goes to its form field
    await panel.getByRole('button', { name: 'Title', exact: true }).click();
    assert.equal(await page.evaluate(() => document.activeElement.name), 'title');
    // no repaint while the warnings stay the same
    await page.evaluate(() => { window.__sug = 0; new MutationObserver(() => { window.__sug += 1; }).observe(document.querySelector('.lint-suggest'), { childList: true, subtree: true, characterData: true }); });
    const n = stub.requests('POST', '/api/recipes/preview').length;
    await page.fill('input[name=description]', 'Quick.');
    await page.locator('.preview-box .preview-lead', { hasText: 'Quick.' }).waitFor();
    await page.waitForTimeout(400);
    assert.ok(stub.requests('POST', '/api/recipes/preview').length > n, 'the preview ran again');
    assert.equal(await page.evaluate(() => window.__sug), 0, 'the list was not repainted');
    // saving goes ahead with warnings
    await save(page);
    await page.getByRole('heading', { name: 'PIZZA SAUCE', level: 1 }).waitFor();
    assert.equal(writes(stub, 'POST').length, 1);
  }));

test('warnings: fixed text clears the list; an edit maps lines past its front matter', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    await openEditor(page, 'garlic-pasta');
    const body = await page.inputValue('textarea[name=body]');
    await page.fill('textarea[name=body]', body + '\nAdd @tomatoes{1 28 oz can}.\n');
    const panel = page.locator('.suggestions');
    await panel.waitFor();
    const line = body.split('\n').length + 1;
    await panel.getByRole('button', { name: `line ${line}` }).click();
    assert.equal(await page.locator('textarea[name=body]').evaluate((t) => t.value.slice(t.selectionStart, t.selectionEnd)), 'Add @tomatoes{1 28 oz can}.');
    await page.fill('textarea[name=body]', body + '\nAdd @tomatoes{1%can}(28 oz).\n');
    await panel.waitFor({ state: 'detached' });
    assert.equal(await page.locator('.lint-suggest').evaluate((x) => x.childElementCount), 0);
  }));

// ---- a draft's author, yield and suggested labels --------------------------------------------------

test('suggested labels: a draft opens with them in the fields, marked; one or all can be removed and come back as chips; Save sends what is left', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const d = { ...DR.text_ai.body.draft, suggested_tags: ['quick', 'Sweet', 'vegetarian'] };
    await seedDraft(page, { draft: d, method: 'ai', model: 'M', warnings: [], sourceLabel: 'the text you pasted' });
    await openEditor(page, null);
    const marked = () => page.locator('form .chip-token.is-suggested').evaluateAll((xs) => xs.map((x) => x.dataset.name));
    const line = page.locator('.editor-notices .draft-suggested');
    const removeAll = page.getByRole('button', { name: 'Remove all suggested labels' });
    // the suggestions are in the fields; "Sweet" is a tag of the draft itself (case ignored), not a suggestion
    assert.deepEqual(await chips(page, 'tag'), ['breakfast', 'sweet', 'quick', 'vegetarian']);
    assert.deepEqual(await chips(page, 'cat'), ['Breakfast', 'Dinner']);
    assert.deepEqual(await marked(), ['Dinner', 'quick', 'vegetarian']);
    // the mark is also words, for a screen reader only
    assert.equal(await page.locator('form .chip-token[data-name=quick] .chip-suggested.vh').textContent(), ' (suggested)');
    assert.equal(await page.locator('form .chip-token[data-name=sweet] .chip-suggested').count(), 0);
    assert.deepEqual([await suggestChips(page, 'tags'), await suggestChips(page, 'categories')], [[], []]);
    assert.equal(await page.locator('.suggest-row[data-for=tags]').isHidden(), true);
    // the notice names them
    assert.equal((await line.locator('.draft-suggested-text').innerText()).trim(), 'Suggested labels added: Dinner · quick · vegetarian.');
    assert.equal(await removeAll.innerText(), 'Remove all');
    await page.locator('.preview-box .tags', { hasText: 'Dinner' }).waitFor();
    // one at a time: it leaves the field and the notice, and is an "add" chip under the field
    await page.getByRole('button', { name: 'Remove tag quick' }).click();
    assert.deepEqual(await chips(page, 'tag'), ['breakfast', 'sweet', 'vegetarian']);
    assert.deepEqual(await suggestChips(page, 'tags'), ['quick']);
    assert.equal(await page.getByRole('group', { name: 'Suggested tag' }).count(), 1);
    assert.equal((await line.locator('.draft-suggested-text').innerText()).trim(), 'Suggested labels added: Dinner · vegetarian.');
    await page.getByRole('button', { name: 'Add tag quick' }).click();
    assert.deepEqual(await marked(), ['Dinner', 'vegetarian', 'quick']);
    await page.waitForFunction(() => /Added tag quick\./.test([...document.querySelectorAll('[data-announcer]')].map((r) => r.textContent).join(' ')));
    // all at once: the draft's own labels stay
    await removeAll.click();
    assert.deepEqual(await chips(page, 'tag'), ['breakfast', 'sweet']);
    assert.deepEqual(await chips(page, 'cat'), ['Breakfast']);
    assert.deepEqual(await marked(), []);
    assert.equal(await line.isHidden(), true);
    assert.deepEqual(await suggestChips(page, 'tags'), ['quick', 'vegetarian']);
    assert.deepEqual(await suggestChips(page, 'categories'), ['Dinner']);
    assert.equal(await page.getByRole('group', { name: 'Suggested tags' }).count(), 1);
    assert.equal(await page.getByRole('group', { name: 'Suggested category' }).count(), 1);
    assert.equal(await page.evaluate(() => document.activeElement === document.querySelector('.editor-notices .banner')), true, 'the focus stays in the notice');
    await page.waitForFunction(() => /Removed the suggested labels\./.test([...document.querySelectorAll('[data-announcer]')].map((r) => r.textContent).join(' ')));
    await page.locator('.preview-box .tags', { hasText: 'Dinner' }).waitFor({ state: 'detached' });
    // the chips put them back, with the keyboard staying in the row
    await page.getByRole('button', { name: 'Add tag quick' }).click();
    assert.deepEqual(await chips(page, 'tag'), ['breakfast', 'sweet', 'quick']);
    assert.equal(await page.evaluate(() => document.activeElement.dataset.name), 'vegetarian', 'the focus moves to the next chip');
    await page.keyboard.press('Enter');
    assert.deepEqual(await suggestChips(page, 'tags'), []);
    assert.equal(await page.locator('.suggest-row[data-for=tags]').isHidden(), true);
    assert.equal(await page.evaluate(() => document.activeElement === document.querySelector('.suggest-row[data-for=tags]').closest('.field').querySelector('.chip-input input')), true, 'then to the tag input');
    assert.equal((await line.locator('.draft-suggested-text').innerText()).trim(), 'Suggested labels added: quick · vegetarian.');
    await page.getByRole('button', { name: 'Add category Dinner' }).click();
    assert.deepEqual(await chips(page, 'cat'), ['Breakfast', 'Dinner']);
    await page.locator('.preview-box .tags', { hasText: 'Dinner' }).waitFor();
    await save(page);
    await page.getByRole('heading', { name: d.title, level: 1 }).waitFor();
    const [post] = writes(stub, 'POST');
    assert.deepEqual(post.body.tags, ['breakfast', 'sweet', 'quick', 'vegetarian']);
    assert.deepEqual(post.body.categories, ['Breakfast', 'Dinner']);
    assert.equal(post.body.author, 'Grandma');
    assert.deepEqual(post.body.metadata, { servings: '2-3' });
    assert.equal(post.body.servings, undefined);
    assert.ok(!/suggest/.test(JSON.stringify(post.body)), 'suggestions are not sent');
  }));

test('draft queue: each item opens with its suggested labels, and the link to the original goes with every pick', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    stub.chooseAnswers.text = DR.choose_text;
    await page.evaluate(() => { location.hash = '#/new/text'; });
    await page.getByRole('heading', { level: 1, name: 'From text' }).waitFor();
    await page.fill('#draft-text', 'two recipes');
    await page.getByLabel('Link to the original').fill('example.com/brunch');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.getByRole('button', { name: 'Draft 2 recipes' }).click();
    await page.locator('.queue-pos', { hasText: 'Recipe 1 of 2: Pancakes' }).waitFor();
    await page.waitForFunction(() => document.querySelector('input[name=title]')?.value === 'Pancakes');
    assert.equal(await page.inputValue('input[name=source]'), 'https://example.com/brunch');
    assert.deepEqual([await chips(page, 'tag'), await suggestChips(page, 'tags')], [['quick'], []], 'the suggestion is in the field');
    await page.getByRole('button', { name: 'Save and next' }).click();
    await page.locator('.queue-pos', { hasText: 'Recipe 2 of 2: Blueberry syrup' }).waitFor();
    await page.waitForFunction(() => document.querySelector('input[name=title]')?.value === 'Blueberry syrup');
    assert.deepEqual(await chips(page, 'tag'), ['quick'], 'the next item has its own suggestions');
    const sent = drafts(stub);
    assert.equal(sent[0].body.url, 'https://example.com/brunch');
    assert.ok(sent.filter((r) => r.body.pick).every((r) => r.body.url === 'https://example.com/brunch'), 'every pick carries the link');
    const [post] = writes(stub, 'POST');
    assert.deepEqual(post.body.tags, ['quick']);
    assert.equal(post.body.source, 'https://example.com/brunch');
  }));

// ---- the link to the original on the Add screens ----------------------------------------------

test('add from text: the optional link is sent as `url` (https:// added) and left out when empty', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await page.evaluate(() => { location.hash = '#/new/text'; });
    await page.getByRole('heading', { level: 1, name: 'From text' }).waitFor();
    const link = page.getByLabel('Link to the original');
    assert.equal(await link.getAttribute('type'), 'url');
    assert.match(await page.locator('.draft-link-field label').textContent(), /\(optional\)/);
    await page.fill('#draft-text', 'Pancakes: flour, milk, eggs.');
    await link.fill('not a link at all');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.locator('#way-panel-text .banner', { hasText: 'does not look like a web address' }).waitFor();
    assert.equal(drafts(stub).length, 0);
    assert.equal(await page.evaluate(() => document.activeElement.id), 'draft-link');
    await link.fill('www.cafedelites.com/pancakes');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
    const [req] = drafts(stub);
    assert.deepEqual(Object.keys(req.body).sort(), ['choices', 'source', 'text', 'url']);
    assert.equal(req.body.url, 'https://www.cafedelites.com/pancakes');
    await page.waitForFunction(() => document.querySelector('input[name=title]')?.value);
    assert.equal(await page.inputValue('input[name=source]'), 'https://www.cafedelites.com/pancakes', 'the server makes it the source');
    // used up with the text: the next recipe starts with both empty, and nothing extra is sent
    await page.evaluate(() => { location.hash = '#/new/text'; });
    await page.getByRole('heading', { level: 1, name: 'From text' }).waitFor();
    assert.equal(await page.inputValue('#draft-link'), '');
    await page.fill('#draft-text', 'Toast.');
    await page.getByRole('button', { name: 'Sort into a recipe' }).click();
    await page.waitForFunction(() => location.hash === '#/new/type');
    assert.deepEqual(Object.keys(drafts(stub)[1].body).sort(), ['choices', 'source', 'text']);
  }));

test('add from a picture: the link is sent with the pictures; pasting into it is not a picture paste', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    await page.evaluate(() => { location.hash = '#/new/picture'; });
    await page.getByRole('heading', { level: 1, name: 'From a picture' }).waitFor();
    assert.equal(await page.locator('#way-panel-url #draft-link').count(), 0);
    const b64 = await page.evaluate(() => { const c = document.createElement('canvas'); c.width = 60; c.height = 40; c.getContext('2d').fillRect(0, 0, 9, 9); return c.toDataURL('image/png').split(',')[1]; });
    await page.setInputFiles('#way-panel-image input[type=file]', { name: 'card.png', mimeType: 'image/png', buffer: Buffer.from(b64, 'base64') });
    await page.locator('.thumb canvas').waitFor();
    const link = page.getByLabel('Link to the original');
    await link.focus();
    await page.evaluate(() => {
      const dt = new DataTransfer(); dt.setData('text/plain', 'https://example.com/card');
      document.activeElement.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    assert.equal(await page.locator('.pic-msg .banner').count(), 0, 'no "that was text" error');
    await link.fill('https://example.com/card');
    await page.getByRole('button', { name: 'Read the picture' }).click();
    await page.getByRole('heading', { level: 1, name: 'New recipe' }).waitFor();
    const [req] = drafts(stub);
    assert.deepEqual(Object.keys(req.body).sort(), ['choices', 'images', 'source', 'url']);
    assert.equal(req.body.url, 'https://example.com/card');
  }));

