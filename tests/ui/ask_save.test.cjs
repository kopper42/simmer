'use strict';
// "Save as a recipe" under an answer of Home's Ask (views/recipe-ask.js saveFor, recipeText,
// looksLikeRecipe): shown under an answer that reads like a recipe, where the visitor may add
// recipes and use AI drafts. It closes the panel and hands the answer to "From text"
// (views/add.js draftFromText), which sorts it at once and opens the draft in the editor.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const RECIPE = '## Lentil soup\n\nServes 4.\n\n**Ingredients**\n- 250 g red lentils\n- 1 onion, chopped\n- 2 carrots\n- 1 l stock\n\n**Method**\n1. Soften the onion and carrots.\n2. Add the lentils and stock; simmer for 20 minutes.';
const PLAIN = 'Rinse it first, then let it steam with the lid on.\n- do not stir';
const CHANGES = 'To make it spicier:\n- add 1 tsp chilli flakes with the onion\n- finish with lemon';

const sheet = (page) => page.getByRole('dialog', { name: 'Ask a question' });
const save = (d) => d.getByRole('button', { name: 'Save as a recipe' });

/** Open Home's Ask, ask `question` and wait for the stub's answer. */
async function ask(page, stub, answer, question = 'A lentil soup for four?') {
  stub.askAnswer = answer;
  let d = sheet(page);
  if (!(await d.count())) { await page.locator('.home-ask').click(); await d.waitFor(); }
  const n = await d.locator('.bubble.assistant:not(.is-pending)').count();
  await d.getByLabel('Your question').fill(question);
  await d.getByRole('button', { name: 'Ask', exact: true }).click();
  await d.locator('.bubble.assistant:not(.is-pending)').nth(n).waitFor();
  return d;
}

test('an answer that is a recipe is sorted into a draft and opened in the editor', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    const d = await ask(page, stub, RECIPE);
    assert.equal(await save(d).count(), 1);
    await save(d).click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    assert.equal(await sheet(page).count(), 0, 'the panel is closed');
    const [req] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.deepEqual(req.body, { source: 'text', text: RECIPE, choices: true });
    // the text is used up: "From text" is empty again and does not start by itself
    await page.goto(page.url().replace(/#.*/, '#/new/text'));
    await page.getByLabel('Recipe text').waitFor();
    assert.equal(await page.getByLabel('Recipe text').inputValue(), '');
    assert.equal((await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/)).length, 1);
  }));

test('no button under an answer that is no recipe; changes after a recipe carry the recipe along', () =>
  withPage({ login: 'alice' }, async ({ page, stub }) => {
    let d = await ask(page, stub, PLAIN, 'How do I keep rice from sticking?');
    assert.equal(await save(d).count(), 0);
    d = await ask(page, stub, RECIPE);
    d = await ask(page, stub, CHANGES, 'Make it spicier.');
    assert.equal(await save(d).count(), 2, 'under the recipe and under the changes to it');
    // closed and opened again, the buttons are still there
    await d.getByRole('button', { name: 'Close' }).click();
    await page.locator('.home-ask').click();
    await save(sheet(page)).first().waitFor();
    assert.equal(await save(sheet(page)).count(), 2);
    await save(sheet(page)).last().click();
    await page.getByRole('heading', { name: 'New recipe' }).waitFor();
    const [req] = await waitForRequests(stub, 'POST', /\/api\/recipes\/draft$/);
    assert.equal(req.body.text, [RECIPE, 'Changes to this recipe, asked for afterwards; apply them to the recipe:', 'Asked: Make it spicier.', 'Answer: ' + CHANGES].join('\n\n'));
  }));

test('a failed draft stays on "From text" with the answer in the box', () =>
  withPage({ login: 'alice', allowHttp: [502] }, async ({ page, stub }) => {
    stub.draftAnswers = { text: { status: 502, body: { error: { code: 'ai_bad_response', message: 'the AI model answered with something that is no recipe' } } } };
    const d = await ask(page, stub, RECIPE);
    await save(d).click();
    await page.getByRole('heading', { level: 1, name: 'From text' }).waitFor();
    await page.locator('.draft-err-slot .banner').waitFor();
    assert.equal(await page.getByLabel('Recipe text').inputValue(), RECIPE);
  }));

test('not offered without AI drafts, without the text way, or to someone who may not add recipes', async () => {
  const cases = [
    { stub: { ai: { drafts: false } } },
    { stub: { drafts: { text: false } } },
    { stub: { access: { levels: { add: 'off' } } } },
  ];
  for (const c of cases) {
    await withPage({ login: 'alice', ...c }, async ({ page, stub }) => {
      const d = await ask(page, stub, RECIPE);
      assert.equal(await save(d).count(), 0, JSON.stringify(c));
    });
  }
});

test('a recipe\'s own Ask keeps "Make this a variation" and has no "Save as a recipe"', () =>
  withPage({ hash: '#/r/bread', login: 'alice' }, async ({ page, stub }) => {
    stub.askAnswer = RECIPE;
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    const d = page.getByRole('dialog', { name: 'Ask about this recipe' });
    await d.getByLabel('Your question').fill('And as a soup?');
    await d.getByRole('button', { name: 'Ask', exact: true }).click();
    await d.locator('.bubble.assistant:not(.is-pending)').waitFor();
    assert.equal(await d.getByRole('button', { name: 'Make this a variation' }).count(), 1);
    assert.equal(await save(d).count(), 0);
  }));
