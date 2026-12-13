'use strict';
// The menu and every control follow what the server says the visitor may do (GET /api/me `can`,
// `access`, `ai`, `mcp`; docs/ACCESS.md), never "is someone logged in": the menu for a visitor,
// a user and an administrator under each preset, the controls that come and go with the rules, the
// login wall of a private server, the AI controls, and what a refusal looks like when the page's
// picture of the rules was out of date.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const menuButton = (page) => page.locator('#account .menu-button');
/** Open the menu and return its rows in order: item names, '-' for a divider, '[name role]' for the header. */
async function menuRows(page) {
  await menuButton(page).click();
  const m = page.getByRole('menu', { name: 'Menu' });
  await m.waitFor();
  const rows = await m.evaluate((list) => [...list.children].map((c) => (
    c.matches('.menu-sep') ? '-' : c.matches('.menu-head') ? `[${c.querySelector('.menu-user').textContent} ${c.querySelector('.menu-role').textContent}]` : c.textContent.trim())));
  await page.keyboard.press('Escape');
  await m.waitFor({ state: 'hidden' });
  return rows;
}
const addButton = (page) => page.locator('.topbar .add-recipe');
const count = (loc) => loc.count();
async function moreActions(page) {
  await page.getByRole('button', { name: 'More actions' }).click();
  const names = await page.getByRole('menu', { name: 'More actions' }).getByRole('menuitem').allTextContents();
  await page.keyboard.press('Escape');
  return names.map((s) => s.trim());
}
async function openScale(page) {
  await page.getByRole('button', { name: 'Scale', exact: true }).click();
  const d = page.getByRole('dialog', { name: 'Scale' });
  await d.waitFor();
  return d;
}
const kioskOpenAdd = { preset: 'kiosk', levels: { add: 'anyone', note: 'anyone' } };

// ---- the menu ----------------------------------------------------------------------------------

test('menu, shared: a visitor gets Library, Theme, Open on phone and Log in; the button is the same hamburger with no mark', () =>
  withPage({}, async ({ page }) => {
    const b = menuButton(page);
    assert.equal(await b.getAttribute('aria-label'), 'Menu');
    assert.equal(await b.getAttribute('aria-haspopup'), 'menu');
    assert.equal(await b.getAttribute('aria-expanded'), 'false');
    assert.equal(await b.locator('svg').count(), 1);
    assert.equal(await count(b.locator('.menu-button-mark')), 0);
    assert.deepEqual(await menuRows(page), ['Library', '-', 'Theme', 'Open on phone', '-', 'Log in']);
    assert.equal(await addButton(page).isVisible(), false, 'adding needs a login here');
    assert.equal(await count(page.locator('#footer').getByRole('button', { name: 'Theme' })), 0, 'the footer has no Theme link any more');
  }));

test('menu, shared: a user sees who is logged in, Connect an AI assistant and Log out, and the mark on the icon', () =>
  withPage({ login: 'alice' }, async ({ page }) => {
    const b = menuButton(page);
    assert.equal(await b.getAttribute('aria-label'), 'Menu, logged in as alice');
    assert.equal(await b.locator('.menu-button-mark').isVisible(), true);
    assert.equal(await b.locator('.menu-button-mark').getAttribute('aria-hidden'), 'true');
    assert.deepEqual(await menuRows(page), ['[alice Logged in]', '-', 'Library', '-', 'Theme', 'Open on phone', '-', 'Connect an AI assistant', '-', 'Log out']);
    assert.equal(await addButton(page).isVisible(), true);
  }));

test('menu, shared: an administrator also gets Settings, which opens the settings page', () =>
  withPage({ login: 'alice', stub: { admins: ['alice'] } }, async ({ page }) => {
    assert.deepEqual(await menuRows(page), ['[alice Administrator]', '-', 'Library', '-', 'Theme', 'Open on phone', '-', 'Settings', 'Connect an AI assistant', '-', 'Log out']);
    await menuButton(page).click();
    await page.getByRole('menuitem', { name: 'Settings' }).click();
    await page.getByRole('heading', { name: 'Settings', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/settings');
    // the page itself: tests/ui/settings.test.cjs
    await page.locator('.settings-page .set-section').first().waitFor();
    assert.equal(await page.title(), 'Settings · Simmer');
  }));

test('menu: keyboard and roles (arrows, Home and End, first letter, Escape returns focus, Tab closes)', () =>
  withPage({ login: 'alice', stub: { admins: ['alice'] } }, async ({ page }) => {
    const b = menuButton(page);
    await b.focus();
    await page.keyboard.press('ArrowDown');
    const m = page.getByRole('menu', { name: 'Menu' });
    await m.waitFor();
    assert.equal(await b.getAttribute('aria-expanded'), 'true');
    assert.equal(await b.getAttribute('aria-controls'), await m.getAttribute('id'));
    const focused = () => page.evaluate(() => document.activeElement.textContent.trim());
    assert.equal(await focused(), 'Library', 'focus starts on the first item, not on the header');
    await page.keyboard.press('End');
    assert.equal(await focused(), 'Log out');
    await page.keyboard.press('ArrowDown');
    assert.equal(await focused(), 'Library', 'arrows wrap');
    await page.keyboard.press('s');
    assert.equal(await focused(), 'Settings');
    await page.keyboard.press('Home');
    assert.equal(await focused(), 'Library');
    assert.equal(await m.locator('[role=separator]').count(), 4);
    assert.equal(await m.locator('.menu-head').getAttribute('role'), 'presentation');
    await page.keyboard.press('Escape');
    await m.waitFor({ state: 'hidden' });
    assert.equal(await b.evaluate((e) => e === document.activeElement), true, 'Escape returns focus to the button');
    assert.equal(await b.getAttribute('aria-expanded'), 'false');
    await page.keyboard.press('ArrowUp');
    assert.equal(await focused(), 'Log out', 'ArrowUp opens on the last item');
    await page.keyboard.press('Tab');
    await m.waitFor({ state: 'hidden' });
  }));

test('menu, kiosk where anyone may add: Add recipe shows for a visitor, who can save a recipe without a session', () =>
  withPage({ stub: { access: kioskOpenAdd } }, async ({ page, stub }) => {
    assert.deepEqual(await menuRows(page), ['Library', '-', 'Theme', 'Open on phone', '-', 'Log in']);
    assert.equal(await addButton(page).isVisible(), true, 'adding is open to everyone');
    await addButton(page).click();
    await page.getByRole('heading', { name: 'Add a recipe', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/new', 'no trip to the login page');
    await page.locator('.add-choice[data-way=type]').click();
    await page.getByRole('heading', { name: 'New recipe', level: 1 }).waitFor();
    assert.equal(await count(page.locator('.editor-pictures, .pics-drop')), 0, 'pictures need `modify`, which is off here');
    await page.getByLabel('Title').fill('Kiosk Soup');
    await page.locator('textarea[name=body]').fill('Boil @water{1%l}.\n');
    await page.getByRole('button', { name: 'Save recipe' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/recipes');
    assert.equal(req.visitor, 'anonymous');
    assert.equal(req.headers['x-requested-with'], 'simmer-ui', 'the header the open-editing check asks for');
    assert.equal(req.headers['x-csrf-token'], undefined);
    await page.getByRole('heading', { name: 'Kiosk Soup', level: 1 }).waitFor();
    // on the saved recipe: a note may be added (note = anyone), nothing may be edited or deleted
    await page.getByRole('button', { name: 'Add a note' }).waitFor();
    assert.deepEqual(await moreActions(page), ['Download .cook', 'Share', 'Print', 'History']);
  }));

test('menu, plain kiosk: nothing can be changed, so no Add recipe; an administrator who logs in gets Settings', () =>
  withPage({ stub: { access: { preset: 'kiosk' }, admins: ['alice'] }, hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await addButton(page).isVisible(), false);
    assert.deepEqual(await moreActions(page), ['Download .cook', 'Share', 'Print', 'History']);
    assert.equal(await count(page.getByRole('button', { name: 'Add a note' })), 0);
    await menuButton(page).click();
    await page.getByRole('menuitem', { name: 'Log in' }).click();
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.deepEqual(await menuRows(page), ['[alice Administrator]', '-', 'Library', '-', 'Theme', 'Open on phone', '-', 'Settings', 'Connect an AI assistant', '-', 'Log out']);
    // changes are off for administrators too
    assert.equal(await addButton(page).isVisible(), false);
    assert.deepEqual(await moreActions(page), ['Download .cook', 'Share', 'Print', 'History']);
  }));

test('menu: no Log in where nobody can log in; no Connect an AI assistant while MCP is off', () =>
  withPage({ stub: { access: { preset: 'kiosk', login: false } } }, async ({ page }) => {
    assert.deepEqual(await menuRows(page), ['Library', '-', 'Theme', 'Open on phone']);
  }).then(() => withPage({ login: 'alice', stub: { admins: ['alice'], mcpMode: 'off' } }, async ({ page }) => {
    assert.deepEqual(await menuRows(page), ['[alice Administrator]', '-', 'Library', '-', 'Theme', 'Open on phone', '-', 'Settings', '-', 'Log out']);
  })));

test('Settings is for administrators: a user is told so, a visitor is sent to log in and lands there', () =>
  withPage({ login: 'alice', hash: '#/settings' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.match(await page.locator('.not-allowed').textContent(), /Only an administrator may open this page on this server\./);
    assert.equal(stub.log.filter((r) => r.path.startsWith('/api/mcp')).length, 0);
  }).then(() => withPage({ hash: '#/settings', stub: { admins: ['alice'] } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login?next=%23%2Fsettings');
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByRole('heading', { name: 'Settings', level: 1 }).waitFor();
  })));

// ---- every control follows its rule ---------------------------------------------------------------

/** What the recipe page and the top bar offer. */
async function offered(page) {
  await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
  const d = await openScale(page);
  await d.getByLabel('Servings', { exact: true }).fill('8');
  await d.locator('.scale-result').waitFor();
  const smart = await count(d.getByRole('button', { name: 'Refine with AI' }));
  const saveAs = await count(d.getByRole('button', { name: 'Save as new recipe' }));
  await page.keyboard.press('Escape');
  await d.waitFor({ state: 'detached' });
  return {
    add: await addButton(page).isVisible(),
    more: (await moreActions(page)).filter((n) => n === 'Edit' || n === 'Delete'),
    note: await count(page.getByRole('button', { name: 'Add a note' })),
    ask: await count(page.getByRole('button', { name: 'Ask', exact: true })),
    smart, saveAs,
  };
}

test('each control is tied to its own group: add, modify, remove, note and ai one at a time', async () => {
  const off = { add: 'off', modify: 'off', remove: 'off', note: 'off', ai: 'off' };
  const nothing = { add: false, more: [], note: 0, ask: 0, smart: 0, saveAs: 0 };
  const cases = [
    [{}, nothing],
    [{ add: 'user' }, { ...nothing, add: true, saveAs: 1 }],
    [{ modify: 'user' }, { ...nothing, more: ['Edit'] }],
    [{ remove: 'user' }, { ...nothing, more: ['Delete'] }],
    [{ note: 'user' }, { ...nothing, note: 1 }],
    [{ ai: 'user' }, { ...nothing, ask: 1, smart: 1 }],
    [{ add: 'user', modify: 'user', remove: 'user', note: 'user', ai: 'user' }, { add: true, more: ['Edit', 'Delete'], note: 1, ask: 1, smart: 1, saveAs: 1 }],
  ];
  for (const [levels, want] of cases) {
    await withPage({ login: 'alice', hash: '#/r/' + PASTA, stub: { access: { levels: { ...off, ...levels } } } }, async ({ page }) => {
      assert.deepEqual(await offered(page), want, JSON.stringify(levels));
    });
  }
  // the same controls for a visitor without a login, where the group is open to anyone
  await withPage({ hash: '#/r/' + PASTA, stub: { access: { levels: { ...off, modify: 'anyone', ai: 'anyone' } } } }, async ({ page }) => {
    assert.deepEqual(await offered(page), { ...nothing, more: ['Edit'], ask: 1, smart: 1 });
  });
  // a group for administrators only: a user does not get its controls
  await withPage({ login: 'alice', hash: '#/r/' + PASTA, stub: { access: { levels: { remove: 'admin' } } } }, async ({ page }) => {
    assert.deepEqual((await offered(page)).more, ['Edit']);
  });
});

test('pages that need a group: a visitor goes to the login where that helps, and is told "not available" where it does not', () =>
  withPage({ hash: '#/new', stub: { access: { preset: 'kiosk' } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.match(await page.locator('.not-allowed').textContent(), /switched off on this server: nobody may add recipes here/);
    assert.equal(await page.evaluate(() => location.hash), '#/new', 'no trip to a login that would not help');
    await page.evaluate(() => { location.hash = '#/r/bread/edit'; });
    await page.getByText('nobody may change recipes here').waitFor();
    await page.getByRole('link', { name: 'All recipes', exact: true }).click();
    await page.getByRole('heading', { name: 'Recipes', level: 1 }).waitFor();
  }).then(() => withPage({ hash: '#/r/bread/edit' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login?next=%23%2Fr%2Fbread%2Fedit');
  })));

test('the home page: Ask and the empty collection follow the rules', () =>
  withPage({ stub: { access: { levels: { ai: 'anyone' } } } }, async ({ page }) => {
    await page.locator('.home-ask').waitFor();
    assert.equal(await page.locator('.home-ask').isVisible(), true, 'Ask for a visitor where the AI is open to anyone');
  }).then(() => withPage({}, async ({ page }) => {
    await page.getByRole('heading', { name: 'Recipes', level: 1 }).waitFor();
    assert.equal(await page.locator('.home-ask').isVisible(), false, 'a visitor may not use the AI under shared');
  })).then(() => withPage({ stub: { access: kioskOpenAdd } }, async ({ page, stub }) => {
    stub.recipes.clear();
    await page.reload();
    await page.getByRole('heading', { name: 'No recipes yet' }).waitFor();
    assert.equal(await page.locator('.empty-state').getByRole('link', { name: 'Add recipe' }).getAttribute('href'), '#/new');
  })).then(() => withPage({ stub: { access: { preset: 'kiosk' } } }, async ({ page, stub }) => {
    stub.recipes.clear();
    await page.reload();
    await page.getByRole('heading', { name: 'No recipes yet' }).waitFor();
    assert.equal(await page.locator('.empty-state a, .empty-state button').count(), 0, 'nothing to offer: adding is off');
  })));

test('the library: ending sessions is shown by `can.admin`', () =>
  withPage({ login: 'alice', hash: '#/library', stub: { access: { levels: { admin: 'user' } } } }, async ({ page }) => {
    await page.getByRole('region', { name: 'Sessions' }).waitFor();
  }).then(() => withPage({ login: 'alice', hash: '#/library', stub: { admins: ['alice'], access: { levels: { admin: 'off' } } } }, async ({ page }) => {
    await page.getByRole('region', { name: 'Sync' }).waitFor();
    assert.equal(await count(page.getByRole('region', { name: 'Sessions' })), 0, 'off for administrators too');
    assert.deepEqual(await menuRows(page), ['[alice Administrator]', '-', 'Library', '-', 'Theme', 'Open on phone', '-', 'Connect an AI assistant', '-', 'Log out']);
  })));

// ---- AI controls -----------------------------------------------------------------------------------

/** Is "Refine with AI" offered under a linear result (0 or 1)? */
async function refineOffered(page) {
  const d = await openScale(page);
  await d.getByLabel('Servings', { exact: true }).fill('8');
  await d.locator('.scale-result').waitFor();
  return count(d.getByRole('button', { name: 'Refine with AI' }));
}

test('Ask and Smart scaling are hidden when the feature is off, and linear scaling stays', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA, stub: { ai: { ask: false, smart_scale: false } } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await count(page.getByRole('button', { name: 'Ask', exact: true })), 0);
    const d = await openScale(page);
    await d.getByLabel('Servings', { exact: true }).fill('8');
    await d.locator('.scale-result').waitFor();
    assert.equal(await count(d.getByRole('button', { name: 'Refine with AI' })), 0, 'nothing to refine with: only linear is left');
    assert.doesNotMatch(await d.textContent(), /Smart|AI/);
    const [req] = await waitForRequests(stub, 'POST', /\/scale$/);
    assert.equal(req.body.mode, 'linear');
    await page.keyboard.press('Escape');
    await page.evaluate(() => { location.hash = '#/'; });
    await page.getByRole('heading', { name: 'Recipes', level: 1 }).waitFor();
    assert.equal(await page.locator('.home-ask').isVisible(), false, 'the general Ask too');
  }));

test('Ask and Smart scaling are each shown by their own switch', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA, stub: { ai: { ask: true, smart_scale: false } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await count(page.getByRole('button', { name: 'Ask', exact: true })), 1);
    assert.equal(await refineOffered(page), 0);
  }).then(() => withPage({ login: 'alice', hash: '#/r/' + PASTA, stub: { ai: { ask: false, smart_scale: true } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await count(page.getByRole('button', { name: 'Ask', exact: true })), 0);
    assert.equal(await refineOffered(page), 1);
  })));

test('the AI draft sources and "Create with AI" show only with their feature and `can.ai`', async () => {
  const ways = (page) => page.locator('.add-choice').evaluateAll((cs) => cs.map((c) => c.dataset.way));
  // drafts switched off: typing and a web page are left (a page with recipe data needs no AI)
  await withPage({ login: 'alice', hash: '#/new', stub: { ai: { drafts: false } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Add a recipe', level: 1 }).waitFor();
    assert.deepEqual(await ways(page), ['type', 'url']);
    // the page of a hidden way, reached by its address, says that it is not available
    await page.evaluate(() => { location.hash = '#/new/text'; });
    await page.getByText('Not available on this server').waitFor();
  });
  // the feature is on, but this user may not use the AI
  await withPage({ login: 'alice', hash: '#/new', stub: { access: { levels: { ai: 'admin' } } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Add a recipe', level: 1 }).waitFor();
    assert.deepEqual(await ways(page), ['type', 'url']);
  });
  await withPage({ login: 'alice', hash: '#/new' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Add a recipe', level: 1 }).waitFor();
    assert.deepEqual(await ways(page), ['type', 'url', 'text', 'picture']);
  });
  // "Create with AI" in the editor, and the offer on a recipe without a picture
  const gen = (page) => page.getByRole('button', { name: 'Create with AI' });
  await withPage({ login: 'alice', hash: '#/new/type', stub: { imageGen: true } }, async ({ page }) => {
    await page.getByRole('button', { name: 'Add main picture' }).waitFor();
    assert.equal(await count(gen(page)), 1);
  });
  for (const stub of [{ imageGen: true, ai: { picture_gen: false } }, { imageGen: true, access: { levels: { ai: 'admin' } } }, {}]) {
    await withPage({ login: 'alice', hash: '#/new/type', stub }, async ({ page }) => {
      await page.getByRole('button', { name: 'Add main picture' }).waitFor();
      assert.equal(await count(gen(page)), 0, JSON.stringify(stub));
    });
  }
});

// ---- the login wall ----------------------------------------------------------------------------------

test('private server: only a login page; the menu has Theme and Log in; nothing is asked that needs `read`', () =>
  withPage({ stub: { access: { preset: 'private' } } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login');
    assert.match(await page.locator('.login-wall-note').textContent(), /This server is private: log in to see the recipes\./);
    assert.equal(await count(page.getByRole('link', { name: 'Browse recipes' })), 0);
    assert.deepEqual(await menuRows(page), ['Theme', '-', 'Log in']);
    for (const sel of ['.topbar-search', '.search-toggle', '.topbar .add-recipe']) assert.equal(await page.locator(sel).isVisible(), false, sel);
    assert.equal(await page.locator('#footer').isVisible(), false);
    assert.equal(await page.locator('.topbar .wordmark').isVisible(), true);
    // Theme works without a login
    await menuButton(page).click();
    await page.getByRole('menuitem', { name: 'Theme' }).click();
    await page.getByRole('dialog', { name: 'Theme' }).getByRole('button', { name: 'Done' }).click();
    await page.waitForTimeout(100);
    const asked = stub.log.filter((r) => r.path.startsWith('/api/') && !['/api/me', '/api/version'].includes(r.path)).map((r) => r.path);
    assert.deepEqual(asked, [], 'no request that would be answered with 401');
  }));

test('private server: a shared link leads to the login first, then to the recipe; logging out brings the wall back', () =>
  withPage({ stub: { access: { preset: 'private' } }, hash: '#/r/bread' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login?next=%23%2Fr%2Fbread');
    assert.equal(await count(page.getByRole('heading', { name: 'Bread' })), 0);
    assert.equal(stub.log.filter((r) => r.path.startsWith('/api/recipes')).length, 0);
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/r/bread');
    // the whole app is there now: search, Add recipe, the footer line, the full menu
    assert.equal(await page.locator('.topbar-search').isVisible(), true);
    assert.equal(await addButton(page).isVisible(), true);
    await page.locator('#footer a.sync-link').waitFor();
    assert.deepEqual(await menuRows(page), ['[alice Logged in]', '-', 'Library', '-', 'Theme', 'Open on phone', '-', 'Connect an AI assistant', '-', 'Log out']);
    await waitForRequests(stub, 'GET', '/api/tags');
    // Back does not show the recipe to someone who logged out
    await menuButton(page).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await count(page.getByRole('heading', { name: 'Bread' })), 0);
    assert.equal(await page.locator('#footer').isVisible(), false);
    assert.deepEqual(await menuRows(page), ['Theme', '-', 'Log in']);
  }));

test('private server: every address is behind the wall, and a session that ends shows the login with the way back', () =>
  withPage({ stub: { access: { preset: 'private' } }, hash: '#/library' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    for (const [hash, next] of [['#/', ''], ['#/new', '?next=%23%2Fnew'], ['#/r/bread/cook', '?next=%23%2Fr%2Fbread%2Fcook'], ['#/nowhere', '?next=%23%2Fnowhere'], ['#/?q=bread', '?next=%23%2F%3Fq%3Dbread']]) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.waitForFunction((want) => location.hash === want, '#/login' + next);
      await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    }
  }).then(() => withPage({ stub: { access: { preset: 'private' } }, login: 'alice', hash: '#/r/bread', allowHttp: [401] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    stub.sessions.clear(); // the session ended on the server
    await page.getByRole('link', { name: 'All recipes', exact: true }).first().click();
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login');
    assert.deepEqual(await menuRows(page), ['Theme', '-', 'Log in']);
  })));

test('private server where nobody can log in: the page says that the recipes cannot be read here', () =>
  withPage({ stub: { access: { preset: 'private', login: false } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.match(await page.locator('.not-allowed').textContent(), /You may not read the recipes on this server, and logging in is not set up\./);
    assert.deepEqual(await menuRows(page), ['Theme']);
  }));

// ---- refusals: the page's picture of the rules can be out of date -------------------------------------

test('a refusal is explained and the controls catch up: 403 forbidden, switched_off and feature_off', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA, allowHttp: [403] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    // the administrator switched Ask off after the page was loaded
    stub.opts.ai = { ask: false };
    await page.getByRole('button', { name: 'Ask', exact: true }).click();
    const d = page.getByRole('dialog', { name: 'Ask about this recipe' });
    await d.getByLabel('Your question').fill('Can I use spelt?');
    await d.getByRole('button', { name: 'Ask', exact: true }).click();
    const alert = d.getByRole('alert');
    await alert.waitFor();
    assert.equal(await alert.textContent(), 'Ask is switched off on this server.');
    // /api/me was asked again, and the Ask button on the page is gone
    await page.keyboard.press('Escape');
    await page.locator('.recipe-page').getByRole('button', { name: 'Ask', exact: true }).waitFor({ state: 'detached' });

    // notes were switched off for everyone
    stub.opts.access = { levels: { note: 'off' } };
    await page.getByRole('button', { name: 'Add a note' }).click();
    await page.locator('.recipe-note-add textarea').fill('Less salt.');
    await page.locator('.recipe-note-add').getByRole('button', { name: 'Add note' }).click();
    await page.getByText('This is switched off on this server: nobody may add notes here.').waitFor();

    // deleting became an administrator's business
    stub.opts.access = { levels: { remove: 'admin' } };
    await page.reload();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.deepEqual((await moreActions(page)).slice(3), ['History', 'Edit']);
    stub.opts.access = {};
    await page.reload();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    stub.opts.access = { levels: { remove: 'admin' } };
    await page.getByRole('button', { name: 'More actions' }).click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    await page.getByRole('dialog').getByRole('button', { name: /Delete/ }).click();
    await page.getByText('Only an administrator may delete recipes on this server.').waitFor();
    await waitForRequests(stub, 'GET', '/api/me', 4);
  }));

test('a 401 leads to the login: the message carries the link back to this page', () =>
  withPage({ login: 'alice', hash: '#/r/' + PASTA, allowHttp: [401] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    stub.sessions.clear();
    await page.getByRole('button', { name: 'Add a note' }).click();
    await page.locator('.recipe-note-add textarea').fill('Less salt.');
    await page.locator('.recipe-note-add').getByRole('button', { name: 'Add note' }).click();
    const alert = page.getByRole('alert').filter({ hasText: 'your session has expired' });
    await alert.waitFor();
    assert.equal(await alert.getByRole('link', { name: 'Log in' }).getAttribute('href'), '#/login?next=' + encodeURIComponent('#/r/' + PASTA));
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
  }));

test('an older server (no `can` in /api/me) keeps working as before: login decides', () =>
  withPage({ stub: { legacyMe: true } }, async ({ page }) => {
    assert.deepEqual(await menuRows(page), ['Library', '-', 'Theme', 'Open on phone', '-', 'Log in']);
    assert.equal(await addButton(page).isVisible(), false);
  }).then(() => withPage({ login: 'alice', hash: '#/r/' + PASTA, stub: { legacyMe: true } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.deepEqual((await moreActions(page)).slice(3), ['History', 'Edit', 'Delete']);
    assert.equal(await addButton(page).isVisible(), true);
    assert.equal(await count(page.getByRole('button', { name: 'Ask', exact: true })), 1);
  })));

test('a change made without a session is refused by the server when it lacks the header (the stub checks like the server)', () =>
  withPage({ stub: { access: kioskOpenAdd }, allowHttp: [403, 400, 422] }, async ({ page }) => {
    const st = await page.evaluate(async () => {
      const plain = await fetch('/api/recipes', { method: 'POST', headers: { 'content-type': 'text/plain' }, body: 'title=x' });
      const withHeader = await fetch('/api/recipes', { method: 'POST', headers: { 'content-type': 'text/plain', 'x-requested-with': 'simmer-ui' }, body: '{}' });
      return [plain.status, withHeader.status];
    });
    assert.equal(st[0], 403);
    assert.notEqual(st[1], 403);
  }));
