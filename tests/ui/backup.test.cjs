'use strict';
// Export backup and Import (docs/BACKUP.md): where the entry points are and who sees them
// (views/backup-actions.js in the Library and in Settings, Backup; a link on the Add page), and
// the import page (views/import.js): choosing files, the upload with its progress, the preview
// with the choices for matching recipes and their defaults, "apply to all", the side-by-side
// view, apply with an idempotency key, the result, and every refusal on the way.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const PHONE = { width: 360, height: 740 };
const PASTA_ID = '4380bdd6-9afa-53d0-b469-947a22366a98';
const BREAD_ID = '0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8';
const APPLY = /^\/api\/backup\/import\/[0-9a-f]+$/;
const APPLY_URL = /\/api\/backup\/import\/[0-9a-f]+$/;
// a new recipe; the pasta that is here, changed elsewhere (the same id: a certain match); another
// recipe titled Bread (the same title: a probable match); a file that cannot be read
const NEW = ['lentil-soup.cook', '---\ntitle: Lentil Soup\n---\n\nSimmer @lentils{200%g} for ~{25%minutes}.\n'];
const CERTAIN = ['pasta-from-phone.cook', `---\ntitle: Garlic Pasta\nid: ${PASTA_ID}\n---\n\nBoil @spaghetti{500%g} in a #pot{}.\n\nA line that is only in the imported version.\n`];
const PROBABLE = ['my-bread.cook', '>> title: Bread\n\nMix @flour{400%g} and @water{300%ml}. Another bread altogether.\n'];
const EMPTY = ['empty.cook', ''];
const identical = (stub) => ['bread-copy.cook', stub.resolve('bread').cook_source];
const five = (stub) => [NEW, CERTAIN, PROBABLE, identical(stub), EMPTY];

const asFiles = (list) => list.map(([name, text]) => ({ name, mimeType: 'text/plain', buffer: Buffer.from(text) }));
/** Choose files with the picker; resolves once the page has left the picker. */
async function pick(page, list) {
  const [fc] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: 'Choose files' }).click()]);
  await fc.setFiles(asFiles(list));
}
async function preview(page, list) {
  await pick(page, list);
  await page.getByRole('heading', { name: 'Preview', level: 2 }).waitFor();
}
const item = (page, title) => page.locator('.import-item', { has: page.locator('.import-item-title', { hasText: new RegExp('^' + title.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '$') }) });
const choice = (page, title) => item(page, title).getByRole('group', { name: `What to do with ${title}` });
const checked = (page, title) => choice(page, title).locator('input:checked').evaluate((r) => r.value);
const summary = (page) => page.locator('.import-summary').textContent();
const outcome = (page) => page.locator('.import-outcome').textContent();
const applyBody = (stub) => stub.log.filter((r) => r.method === 'POST' && APPLY.test(r.path)).map((r) => r.body);

// ---- where the entry points are -----------------------------------------------------------------

test('export: everyone who may read finds "Export backup" in the Library; the option with accounts is for administrators, with what it holds', async () => {
  // a visitor of a shared server: reads, may not add
  await withPage({ hash: '#/library' }, async ({ page, context }) => {
    const sec = page.getByRole('region', { name: 'Backup and import' });
    const exp = sec.getByRole('link', { name: 'Export backup', exact: true });
    await exp.waitFor();
    assert.equal(await exp.getAttribute('href'), '/api/backup/export');
    assert.equal(await exp.getAttribute('download'), '', 'the browser saves it under the server\'s file name');
    assert.equal(await sec.getByRole('link', { name: 'Export with accounts' }).count(), 0);
    assert.equal(await sec.getByRole('link', { name: 'Import recipes or a backup' }).count(), 0, 'importing needs the right to add');
    assert.match(await sec.textContent(), /every recipe, the pictures they use, and the tag and category definitions/);
    assert.doesNotMatch(await sec.textContent(), /shopping lists/, 'a visitor who may not see the lists is not told they are in it');
    // what the link leads to
    const r = await context.request.get('/api/backup/export');
    assert.equal(r.status(), 200);
    assert.equal(r.headers()['content-type'], 'application/zip');
    assert.match(r.headers()['content-disposition'], /^attachment; filename="simmer-backup-\d{8}-\d{6}\.zip"$/);
    assert.equal((await context.request.get('/api/backup/export/full')).status(), 401);
  });
  // a user: also Import
  await withPage({ hash: '#/library', login: 'alice' }, async ({ page, context }) => {
    const sec = page.getByRole('region', { name: 'Backup and import' });
    assert.equal(await sec.getByRole('link', { name: 'Import recipes or a backup' }).getAttribute('href'), '#/import');
    assert.match(await sec.textContent(), /It also holds the shopping lists, with their staples and aisles\./, 'someone who may see the lists');
    assert.equal(await sec.getByRole('link', { name: 'Export with accounts' }).count(), 0);
    assert.equal((await context.request.get('/api/backup/export/full')).status(), 403);
  });
  // an administrator: the second option, one sentence on what it holds and that it is private
  await withPage({ hash: '#/library', login: 'alice', stub: { admins: ['alice'] } }, async ({ page, context }) => {
    const sec = page.getByRole('region', { name: 'Backup and import' });
    const full = sec.getByRole('link', { name: 'Export with accounts' });
    assert.equal(await full.getAttribute('href'), '/api/backup/export/full');
    const note = await full.evaluate((a) => document.getElementById(a.getAttribute('aria-describedby')).textContent);
    assert.equal(note, 'The same backup, and also every account’s name, role and password hash, and people’s colour themes. Keep this file as private as a password file.');
    assert.equal((await context.request.get('/api/backup/export/full')).status(), 200);
  });
  // `admin = "user"` gives every user the administration features, never the password hashes
  await withPage({ hash: '#/library', login: 'alice', stub: { access: { levels: { admin: 'user' } } } }, async ({ page, context }) => {
    const sec = page.getByRole('region', { name: 'Backup and import' });
    await sec.getByRole('link', { name: 'Export backup', exact: true }).waitFor();
    assert.equal(await sec.getByRole('link', { name: 'Export with accounts' }).count(), 0, 'the role, not the admin group');
    const r = await context.request.get('/api/backup/export/full');
    assert.equal(r.status(), 403);
    assert.equal((await r.json()).error.group, 'admin');
  });
  // and the administrator, while the admin group is off: switched off, so not offered
  await withPage({ hash: '#/library', login: 'alice', stub: { admins: ['alice'], access: { levels: { admin: 'off' } } } }, async ({ page, context }) => {
    const sec = page.getByRole('region', { name: 'Backup and import' });
    await sec.getByRole('link', { name: 'Export backup', exact: true }).waitFor();
    assert.equal(await sec.getByRole('link', { name: 'Export with accounts' }).count(), 0);
    const r = await context.request.get('/api/backup/export/full');
    assert.equal(r.status(), 403);
    assert.equal((await r.json()).error.code, 'switched_off');
  });
});

test('export and import in Settings, Backup: the same controls, for the administrator', () =>
  withPage({ hash: '#/settings/backup', login: 'alice', stub: { admins: ['alice'] } }, async ({ page }) => {
    const sec = page.getByRole('region', { name: 'Backup' });
    await sec.getByRole('link', { name: 'Export backup', exact: true }).waitFor();
    assert.equal(await sec.getByRole('link', { name: 'Export backup', exact: true }).getAttribute('href'), '/api/backup/export');
    assert.equal(await sec.getByRole('link', { name: 'Export with accounts' }).getAttribute('href'), '/api/backup/export/full');
    assert.match(await sec.textContent(), /Keep this file as private as a password file\./);
    await sec.getByRole('link', { name: 'Import recipes or a backup' }).click();
    await page.getByRole('heading', { name: 'Import', level: 1 }).waitFor();
    assert.equal(await page.title(), 'Import · Simmer');
  }));

test('the Library follows the session: logging out takes the administrator\'s export and Import away', () =>
  withPage({ hash: '#/library', login: 'alice', stub: { admins: ['alice'] } }, async ({ page }) => {
    const sec = page.getByRole('region', { name: 'Backup and import' });
    await sec.getByRole('link', { name: 'Export with accounts' }).waitFor();
    await page.locator('#account .menu-button').click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await sec.getByRole('link', { name: 'Export with accounts' }).waitFor({ state: 'detached' });
    assert.equal(await sec.getByRole('link', { name: 'Import recipes or a backup' }).count(), 0);
    assert.ok(await sec.getByRole('link', { name: 'Export backup', exact: true }).isVisible());
  }));

test('import is reached from the Add page too; a visitor who may not add is sent to log in and lands on it', async () => {
  await withPage({ hash: '#/new', login: 'alice' }, async ({ page }) => {
    const link = page.locator('.add-import').getByRole('link', { name: 'Import them' });
    assert.equal(await link.getAttribute('href'), '#/import');
    await link.click();
    await page.getByRole('heading', { name: 'Import', level: 1 }).waitFor();
    assert.ok(await page.getByRole('button', { name: 'Choose files' }).isVisible());
    assert.equal(await page.getByRole('link', { name: 'Library' }).first().getAttribute('href'), '#/library');
  });
  await withPage({ hash: '#/import' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/login?next=%23%2Fimport');
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByRole('heading', { name: 'Import', level: 1 }).waitFor();
  });
});

test('a private server: nothing of this without a login; a kiosk without adding: the page says it is switched off', async () => {
  await withPage({ hash: '#/import', stub: { access: { preset: 'private' } } }, async ({ page, stub, context }) => {
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.equal((await context.request.get('/api/backup/export')).status(), 401);
    assert.equal(stub.requests('POST', '/api/backup/import').length, 0);
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password').fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByRole('button', { name: 'Choose files' }).waitFor();
  });
  await withPage({ hash: '#/import', stub: { access: { preset: 'kiosk' } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    await page.evaluate(() => { location.hash = '#/library'; });
    const sec = page.getByRole('region', { name: 'Backup and import' });
    await sec.getByRole('link', { name: 'Export backup', exact: true }).waitFor();
    assert.equal(await sec.getByRole('link', { name: 'Import recipes or a backup' }).count(), 0);
  });
});

// ---- choosing and uploading ---------------------------------------------------------------------

test('import: a file that is neither a zip, a .cook file nor another app\'s export is refused before anything is sent', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    await pick(page, [NEW, ['notes.txt', 'hello']]);
    const b = page.locator('.import-msg .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /notes\.txt cannot be imported\. Choose a backup \(\.zip\), a zip of recipe files, \.cook files, or the export of another recipe app \(\.paprikarecipes, \.zip or \.json\)\. Nothing was uploaded\./);
    assert.equal(stub.requests('POST', '/api/backup/import').length, 0);
    assert.equal(await page.locator('input[name=import-files]').getAttribute('accept'), '.zip,.cook,.json,.paprikarecipes,.paprikarecipe,application/zip,application/json');
    assert.equal(await page.locator('input[name=import-files]').getAttribute('multiple'), '');
  }));

test('import: drag and drop uploads the files; the upload is one multipart request with the page\'s own header', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    const drop = page.getByRole('group', { name: 'Drop a backup or recipe files here' });
    await drop.waitFor();
    const dt = await page.evaluateHandle(([name, text]) => { const d = new DataTransfer(); d.items.add(new File([text], name, { type: 'text/plain' })); return d; }, NEW);
    await drop.dispatchEvent('dragenter', { dataTransfer: dt });
    assert.match(await drop.getAttribute('class'), /is-over/);
    await drop.dispatchEvent('drop', { dataTransfer: dt });
    await page.getByRole('heading', { name: 'Preview', level: 2 }).waitFor();
    const up = stub.requests('POST', '/api/backup/import')[0];
    assert.match(up.headers['content-type'], /^multipart\/form-data; boundary=/);
    assert.equal(up.headers['x-requested-with'], 'simmer-ui');
    assert.ok(up.headers['x-csrf-token']);
    assert.match(up.body, /filename="lentil-soup\.cook"/);
    assert.match(await summary(page), /^1 recipe file: 1 new, 0 already here, 0 matches with a recipe that is here and 0 failed\.$/);
  }));

test('import: the upload shows its progress, then that the server is reading; Cancel stops it and nothing is imported', () =>
  withPage({ hash: '#/import', login: 'alice', allowConsole: [/ERR_|Failed to load resource/] }, async ({ page, stub }) => {
    let release = stub.holdImport();
    await pick(page, [NEW, PROBABLE]);
    const box = page.locator('.import-progress');
    await box.waitFor();
    const bar = box.getByRole('progressbar');
    assert.match(await bar.evaluate((p) => document.getElementById(p.getAttribute('aria-labelledby')).textContent), /^Uploading 2 files \(\d+ (B|KB)\)$/);
    await page.waitForFunction(() => document.querySelector('.import-bar').value === 100);
    assert.equal(await box.locator('.import-pct').textContent(), '100%');
    await box.locator('.import-reading', { hasText: 'Uploaded. The server is reading the files…' }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Cancel', 'the focus is on the way out');
    await box.getByRole('button', { name: 'Cancel' }).click();
    await page.locator('.import-msg .banner', { hasText: 'Upload cancelled. Nothing was imported.' }).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Choose files');
    release();
    // again, this time through
    release = stub.holdImport();
    await pick(page, [NEW]);
    await page.locator('.import-reading', { hasText: 'Uploaded.' }).waitFor();
    release();
    await page.getByRole('heading', { name: 'Preview', level: 2 }).waitFor();
  }));

test('import: the size limit (413), a full staging area (503) and files that cannot be read (400) each say what happened and that nothing was imported', async () => {
  await withPage({ hash: '#/import', login: 'alice', stub: { importMaxBytes: 100 }, allowHttp: [413] }, async ({ page }) => {
    await pick(page, [NEW, PROBABLE]);
    const b = page.locator('.import-msg .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /This is larger than the server takes in one import\.The upload is larger than 100 bytes \(IMPORT_UPLOAD_MAX_BYTES\)\. Nothing was imported\. Import it in smaller parts/);
    assert.ok(await page.getByRole('button', { name: 'Choose files' }).isVisible(), 'the picker is back');
  });
  await withPage({ hash: '#/import', login: 'alice', stub: { importStagingFull: true }, allowHttp: [503] }, async ({ page }) => {
    await pick(page, [NEW]);
    await page.locator('.import-msg .banner', { hasText: 'The server is holding too many uploads right now.' }).waitFor();
    assert.match(await page.locator('.import-msg .banner').textContent(), /Nothing was imported\. Try again in a few minutes\./);
  });
  await withPage({ hash: '#/import', login: 'alice', allowHttp: [400] }, async ({ page }) => {
    await pick(page, [['broken.zip', 'not a zip']]);
    const b = page.locator('.import-msg .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /These files could not be read as an import\.broken\.zip is not a zip archive that can be read\. Nothing was imported\./);
  });
});

// ---- the preview ----------------------------------------------------------------------------------

test('preview: the summary line, the list, why each match matched, and the decided defaults (certain keeps mine, probable keeps both)', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    await preview(page, five(stub));
    assert.equal(await summary(page), '5 recipe files: 1 new, 1 already here, 2 matches with a recipe that is here and 1 failed.');
    assert.equal(await outcome(page), 'With these choices: 2 added, 1 kept as they are, 1 skipped and 1 failed.');
    assert.match(await page.locator('.import-overview').textContent(), /Nothing is changed yet\. The upload waits on the server until /);
    // what needs a decision comes first
    assert.deepEqual(await page.locator('.import-item .import-kind').allTextContents(), ['Same recipe, changed', 'Probably the same', 'Failed', 'New', 'Already here']);
    // a certain match: the same id; default keep mine
    const pasta = item(page, 'Garlic Pasta');
    assert.match(await pasta.locator('.import-item-match').textContent(), /^Matches Garlic Pasta \(garlic-pasta\.cook\): the same id\.$/);
    assert.equal(await pasta.locator('.import-item-match a').getAttribute('href'), '#/r/' + PASTA_ID);
    assert.equal(await pasta.locator('.import-item-file').textContent(), 'pasta-from-phone.cook');
    assert.deepEqual(await choice(page, 'Garlic Pasta').getByRole('radio').evaluateAll((rs) => rs.map((r) => r.parentElement.textContent)), ['Keep mine', 'Use the imported one', 'Keep both']);
    assert.equal(await checked(page, 'Garlic Pasta'), 'keep_mine');
    // a probable match: the same title; default keep both
    assert.match(await item(page, 'Bread').first().locator('.import-item-match').textContent(), /^Matches Bread \(bread\.cook\): the same title\.$/);
    assert.equal(await choice(page, 'Bread').locator('input:checked').evaluate((r) => r.value), 'keep_both');
    // the others say why
    assert.match(await page.locator('.import-item.is-failed').textContent(), /empty\.cook.*The file is empty; it was not imported\./);
    assert.match(await page.locator('.import-item.is-present').textContent(), /Already present as bread\.cook\./);
    assert.equal(await page.locator('.import-item.is-new .import-choice').count(), 0, 'a new recipe needs no choice');
    // nothing was changed by looking
    assert.equal(stub.recipes.size, 3);
    assert.deepEqual(applyBody(stub), []);
  }));

test('preview: a same source link is named as the reason; text from an upload is shown as text', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    stub.resolve('bread').source = 'https://www.example.com/bread/?utm_source=x';
    const evil = '<img src=x onerror="window.__xss=1">';
    await preview(page, [
      ['other.cook', '---\ntitle: Country Loaf\nsource: http://example.com/bread\n---\n\nBake @flour{1%kg}.\n'],
      ['evil<b>.cook', `---\ntitle: '${evil}'\n---\n\nStir @water{1%l}.\n`],
    ]);
    assert.match(await item(page, 'Country Loaf').locator('.import-item-match').textContent(), /: the same source link\.$/);
    const row = page.locator('.import-item.is-new');
    assert.equal(await row.locator('.import-item-title').textContent(), evil);
    assert.equal(await row.locator('.import-item-file').textContent(), 'evil<b>.cook');
    assert.equal(await page.locator('.import-list img, .import-list b').count(), 0);
    assert.equal(await page.evaluate(() => window.__xss), undefined);
  }));

test('preview: one control per kind sets every match of that kind, and single recipes can still be chosen', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    const second = ['bread-two.cook', '>> title: Bread\n\nA third bread, with @rye{300%g}.\n'];
    await preview(page, [...five(stub), second]);
    const certain = page.getByLabel('All 1 recipe with the same id (the same recipe, changed here or there)');
    const probable = page.getByLabel('All 2 recipes that are probably the same (the same title or source link)');
    assert.equal(await certain.inputValue(), 'keep_mine');
    assert.equal(await probable.inputValue(), 'keep_both');
    assert.deepEqual(await probable.locator('option').allTextContents(), ['Keep mine', 'Use the imported one', 'Keep both']);
    assert.equal(await outcome(page), 'With these choices: 3 added, 1 kept as they are, 1 skipped and 1 failed.');
    // one recipe by hand
    const breads = page.locator('.import-item.is-probable');
    await breads.nth(0).getByRole('radio', { name: 'Use the imported one' }).check();
    assert.equal(await outcome(page), 'With these choices: 2 added, 1 replaced, 1 kept as they are, 1 skipped and 1 failed.');
    // the control for the kind sets them all, the one chosen by hand too
    await probable.selectOption('keep_mine');
    assert.deepEqual(await breads.locator('input:checked').evaluateAll((rs) => rs.map((r) => r.value)), ['keep_mine', 'keep_mine']);
    assert.equal(await checked(page, 'Garlic Pasta'), 'keep_mine', 'the other kind is untouched');
    assert.equal(await outcome(page), 'With these choices: 1 added, 3 kept as they are, 1 skipped and 1 failed.');
    await page.waitForFunction(() => /2 recipes set to: keep mine\./.test(document.querySelector('[data-announcer=polite]')?.textContent || ''));
    await certain.selectOption('keep_both');
    assert.equal(await checked(page, 'Garlic Pasta'), 'keep_both');
    // and a single one after that
    await breads.nth(1).getByRole('radio', { name: 'Keep both' }).check();
    await page.getByRole('button', { name: 'Import 3 recipes' }).click();
    await page.getByRole('heading', { name: 'Import finished, with problems', level: 2 }).waitFor();
    const body = applyBody(stub)[0];
    assert.equal(body.on_certain, 'keep_both');
    assert.equal(body.on_probable, 'keep_mine');
    const idx = stub.uploads.values().next().value.files.find((f) => f.name === 'bread-two.cook').index;
    assert.deepEqual(body.choices, { [idx]: 'keep_both' }, 'only what was chosen by hand is sent per recipe');
  }));

test('preview: "Use the imported one" is offered only to someone who may change recipes', () =>
  withPage({ hash: '#/import', login: 'alice', stub: { access: { levels: { modify: 'admin' } } } }, async ({ page, stub }) => {
    await preview(page, five(stub));
    assert.deepEqual(await choice(page, 'Garlic Pasta').getByRole('radio').evaluateAll((rs) => rs.map((r) => r.value)), ['keep_mine', 'keep_both']);
    assert.deepEqual(await page.locator('select[name=bulk-certain] option').allTextContents(), ['Keep mine', 'Keep both']);
    assert.match(await page.locator('.import-no-replace').textContent(), /Replacing a recipe with the imported one needs the right to change recipes, which you do not have on this server\./);
    await page.getByRole('button', { name: 'Compare the two versions of Garlic Pasta' }).click();
    const dlg = page.getByRole('dialog', { name: 'Compare: Garlic Pasta' });
    await dlg.locator('.compare-text').first().waitFor();
    assert.deepEqual(await dlg.locator('.dialog-foot button').allTextContents(), ['Keep mine', 'Keep both']);
  }));

test('preview: both versions side by side, the collection\'s and the uploaded text; the choice can be made there', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    await preview(page, five(stub));
    await page.getByRole('button', { name: 'Compare the two versions of Garlic Pasta' }).click();
    const dlg = page.getByRole('dialog', { name: 'Compare: Garlic Pasta' });
    const mine = dlg.getByRole('group', { name: 'x' }).or(dlg.locator('.compare-pane').nth(0));
    const theirs = dlg.locator('.compare-pane').nth(1);
    await dlg.locator('.compare-pane').nth(1).locator('.compare-text').waitFor();
    assert.equal(await mine.locator('h3').textContent(), 'In the collection');
    assert.equal(await mine.locator('.compare-sub').textContent(), 'garlic-pasta.cook');
    assert.equal(await theirs.locator('h3').textContent(), 'Imported');
    assert.equal(await theirs.locator('.compare-sub').textContent(), 'pasta-from-phone.cook');
    assert.equal(await mine.locator('.compare-text').textContent(), stub.resolve('garlic-pasta').cook_source);
    assert.equal(await theirs.locator('.compare-text').textContent(), CERTAIN[1]);
    // the lines only one side has are marked; the shared title line is not
    assert.ok((await theirs.locator('.compare-text .is-only').allTextContents()).includes('A line that is only in the imported version.'));
    assert.ok(!(await theirs.locator('.compare-text .is-only').allTextContents()).includes('title: Garlic Pasta'));
    // each text can be scrolled with the keyboard
    assert.equal(await theirs.locator('.compare-text').getAttribute('tabindex'), '0');
    // the server was asked for exactly these two
    const up = stub.uploads.values().next().value;
    const idx = up.files.find((f) => f.name === CERTAIN[0]).index;
    assert.equal(stub.requests('GET', `/api/backup/import/${up.id}/recipes/${idx}`).length, 1);
    assert.equal(stub.requests('GET', `/api/recipes/${PASTA_ID}/cook`).length, 1);
    // choosing from here
    assert.equal(await dlg.getByRole('button', { name: 'Keep mine' }).getAttribute('aria-pressed'), 'true');
    await dlg.getByRole('button', { name: 'Use the imported one' }).click();
    await dlg.waitFor({ state: 'detached' });
    assert.equal(await checked(page, 'Garlic Pasta'), 'use_imported');
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Compare the two versions of Garlic Pasta');
    assert.match(await outcome(page), /1 replaced/);
  }));

test('preview: a backup with definitions and accounts: an administrator gets an explicit, unticked checkbox; nobody else is offered the accounts', async () => {
  const archive = { kind: 'backup', manifest: { format: 'simmer-backup', version: 1, created_at: '2026-12-07T18:04:11Z', simmer_version: '0.1.0', counts: { recipes: 2, pictures: 4, definitions: 1 }, accounts: true },
    accounts: true, pictures: 4, definitions: { tags: ['spicy', 'quick'], categories: ['Supper'], groups: ['Diet'], conflicts: ['the tag "Baking" is written "baking" in this collection; kept as "baking"'] },
    files: [{ name: 'recipes/lentil-soup.cook', text: NEW[1] }, { name: 'recipes/pasta.cook', text: CERTAIN[1] }, { name: 'recipes/README.md', text: 'x' }] };
  await withPage({ hash: '#/import', login: 'alice', stub: { admins: ['alice'] } }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    assert.equal(await summary(page), '2 recipe files: 1 new, 0 already here, 1 match with a recipe that is here and 0 failed. 1 other file left out.');
    assert.match(await page.locator('.import-manifest').textContent(), /^A backup made on .+ by Simmer 0\.1\.0\.$/);
    const extras = page.getByRole('region', { name: 'What comes along' });
    assert.match(await extras.locator('.import-pictures').textContent(), /4 picture files come with the recipes\./);
    assert.match(await extras.locator('.import-definitions').textContent(), /Added to the definitions here: 1 tag \(spicy\), 1 category \(Supper\) and 1 tag group \(Diet\)\. Nothing that exists is removed, renamed or moved\./);
    assert.match(await extras.locator('.import-definitions').textContent(), /The tag "Baking" is written "baking" in this collection; kept as "baking"\./);
    const box = extras.getByRole('checkbox', { name: 'Also import the accounts in this backup' });
    assert.equal(await box.isChecked(), false, 'never ticked for you');
    assert.match(await box.evaluate((b) => document.getElementById(b.getAttribute('aria-describedby')).textContent), /Every account in the backup replaces the account of the same name here.*Left unticked, accounts are not touched\./);
    assert.match(await page.locator('.import-item.is-other').textContent(), /recipes\/README\.md.*Left out/);
    // left unticked: the accounts are not asked for
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
    assert.equal(applyBody(stub)[0].accounts, false);
    assert.equal(await page.locator('.import-result .banner-ok').count(), 0);
    // again, ticked
    await page.getByRole('button', { name: 'Import more' }).click();
    await preview(page, [['simmer-backup.zip', 'PK']]);
    await page.getByRole('checkbox', { name: 'Also import the accounts in this backup' }).check();
    await page.getByRole('button', { name: /^Import/ }).click();
    await page.locator('.import-result .banner-ok', { hasText: 'The accounts of the backup were imported.' }).waitFor();
    assert.equal(applyBody(stub)[1].accounts, true);
  });
  // a user: told that the accounts are there and left out; the definitions need the right to change
  await withPage({ hash: '#/import', login: 'alice', stub: { access: { levels: { modify: 'admin' } } } }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    const extras = page.getByRole('region', { name: 'What comes along' });
    assert.equal(await extras.getByRole('checkbox').count(), 0);
    assert.match(await extras.locator('.import-accounts').textContent(), /This backup also holds accounts\. Only an administrator can import those; they are left out\./);
    assert.match(await extras.locator('.import-definitions').textContent(), /^Tags and categoriesChanging the tag and category definitions needs the right to change recipes; they were left alone\.$/);
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
    assert.equal(applyBody(stub)[0].accounts, false);
  });
});

test('the shopping part of a backup: said in the preview, taken with the import, its outcome in the result; refused or failed says so', async () => {
  const archive = { kind: 'backup', manifest: { format: 'simmer-backup', version: 1, created_at: '2026-12-07T18:04:11Z', simmer_version: '0.1.0', counts: { recipes: 1 }, shopping: true },
    shopping: true, files: [{ name: 'recipes/lentil-soup.cook', text: NEW[1] }] };
  const extrasOf = (page) => page.getByRole('region', { name: 'What comes along' });
  // someone who may change the lists: not a choice, it comes along
  await withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    const shop = extrasOf(page).locator('.import-shopping');
    assert.match(await shop.textContent(), /^Shopping listsThis backup also holds shopping lists, with their staples and aisles\. They come along with the import: a list, line or staple of the backup replaces the one here with the same id, and nothing here is removed\.$/);
    assert.equal(await extrasOf(page).getByRole('checkbox').count(), 0, 'nothing to tick');
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
    assert.equal(await page.locator('.import-result .banner-ok').textContent(), 'The shopping lists of the backup were imported: 2 lists changed. The default list here stays the default; the backup’s default list came in as an ordinary list. 1 entry of the backup was left out because what it belongs to is in neither place.');
    assert.deepEqual(Object.keys(applyBody(stub)[0]).sort(), ['accounts', 'choices', 'on_certain', 'on_probable', 'preview_token'], 'nothing extra is sent for it');
  });
  // the part fails: the recipes stay imported
  await withPage({ hash: '#/import', login: 'alice', stub: { importShoppingFail: true } }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    const b = page.locator('.import-result .banner-error', { hasText: 'The shopping lists were not imported.' });
    await b.waitFor();
    assert.match(await b.textContent(), /shopping\.lists\[1\]\.name must be a string\. Nothing of the lists changed\. The recipes stay imported\./);
  });
  // without shopping_write: told, and left out
  await withPage({ hash: '#/import', login: 'alice', stub: { access: { levels: { shopping_write: 'admin' } } } }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    assert.match(await extrasOf(page).locator('.import-shopping').textContent(), /This backup also holds shopping lists\. Only someone who may change the shopping lists can import those; they are left out\./);
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.locator('.import-result .banner-info', { hasText: 'The shopping lists of the backup were left out' }).waitFor();
  });
});

test('the meal plan part of a backup: said in the preview, taken with the import, its outcome in the result; refused or failed says so', async () => {
  const archive = { kind: 'backup', manifest: { format: 'simmer-backup', version: 3, created_at: '2026-12-20T18:04:11Z', simmer_version: '0.1.0', counts: { recipes: 1 }, shopping: false, meal_plan: true },
    meal_plan: true, files: [{ name: 'recipes/lentil-soup.cook', text: NEW[1] }] };
  const extrasOf = (page) => page.getByRole('region', { name: 'What comes along' });
  // someone who may change the plan: not a choice, it comes along
  await withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    assert.match(await extrasOf(page).locator('.import-meal-plan').textContent(), /^Meal planThis backup also holds a meal plan\. It comes along with the import: an entry of the backup replaces the one here with the same id, and nothing here is removed\.$/);
    assert.equal(await extrasOf(page).getByRole('checkbox').count(), 0, 'nothing to tick');
    assert.equal(await extrasOf(page).locator('.import-shopping').count(), 0);
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
    assert.equal(await page.locator('.import-result .banner-ok').textContent(), 'The meal plan of the backup was imported: 4 entries. 1 leftovers entry lost the meal it belongs to, which is in neither place.');
    assert.deepEqual(Object.keys(applyBody(stub)[0]).sort(), ['accounts', 'choices', 'on_certain', 'on_probable', 'preview_token'], 'nothing extra is sent for it');
  });
  // the part fails: the recipes stay imported
  await withPage({ hash: '#/import', login: 'alice', stub: { importMealPlanFail: true } }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    const b = page.locator('.import-result .banner-error', { hasText: 'The meal plan was not imported.' });
    await b.waitFor();
    assert.match(await b.textContent(), /meal_plan\.entries\[0\]\.day must be a day \(YYYY-MM-DD\)\. Nothing of the plan changed\. The recipes stay imported\./);
  });
  // without meal_plan_write: told, and left out
  await withPage({ hash: '#/import', login: 'alice', stub: { access: { levels: { meal_plan_write: 'admin' } } } }, async ({ page, stub }) => {
    stub.archives['simmer-backup.zip'] = archive;
    await preview(page, [['simmer-backup.zip', 'PK']]);
    assert.match(await extrasOf(page).locator('.import-meal-plan').textContent(), /This backup also holds a meal plan\. Only someone who may change the meal plan can import it; it is left out\./);
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.locator('.import-result .banner-info', { hasText: 'The meal plan of the backup was left out' }).waitFor();
  });
});

// ---- apply ----------------------------------------------------------------------------------------

test('apply: one request with the token, the choices and an idempotency key; the result counts and links every recipe', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    await preview(page, five(stub));
    await choice(page, 'Garlic Pasta').getByRole('radio', { name: 'Use the imported one' }).check();
    const token = (await (async () => stub.uploads.values().next().value)()).id;
    await page.getByRole('button', { name: 'Import 3 recipes' }).click();
    await page.getByRole('heading', { name: 'Import finished, with problems', level: 2 }).waitFor();
    const sent = stub.log.filter((r) => r.method === 'POST' && APPLY.test(r.path));
    assert.equal(sent.length, 1, 'one request');
    assert.equal(sent[0].path, '/api/backup/import/' + token);
    assert.match(sent[0].headers['idempotency-key'], /^[0-9a-f-]{36}$/);
    const pastaIdx = stub.uploads.get(token).files.find((f) => f.name === CERTAIN[0]).index;
    assert.deepEqual(Object.keys(sent[0].body).sort(), ['accounts', 'choices', 'on_certain', 'on_probable', 'preview_token']);
    assert.match(sent[0].body.preview_token, /^v1\.[0-9a-f]{40}\.[0-9a-f]{40}$/);
    assert.deepEqual(sent[0].body.choices, { [pastaIdx]: 'use_imported' });
    assert.deepEqual([sent[0].body.on_certain, sent[0].body.on_probable, sent[0].body.accounts], ['keep_mine', 'keep_both', false]);
    // the result
    assert.equal(await summary(page), '2 added, 1 replaced, 0 kept as they were, 1 skipped and 1 failed.');
    assert.deepEqual(await page.locator('.import-item .import-kind').allTextContents(), ['Failed', 'Added', 'Added', 'Replaced', 'Skipped']);
    const soup = item(page, 'Lentil Soup');
    assert.match(await soup.locator('a.import-item-title').getAttribute('href'), /^#\/r\/[0-9a-f-]{36}$/);
    assert.equal(await item(page, 'Garlic Pasta').locator('a.import-item-title').getAttribute('href'), '#/r/' + PASTA_ID);
    assert.match(await item(page, 'Garlic Pasta').textContent(), /The text of garlic-pasta\.cook was replaced; the recipe keeps its id\./);
    assert.match(await page.locator('.import-item.is-added', { hasText: 'bread-2.cook' }).textContent(), /added as a separate recipe at bread-2\.cook, titled Bread \(imported\)\./);
    assert.equal(await page.locator('.import-item.is-skipped a.import-item-title').getAttribute('href'), '#/r/' + BREAD_ID);
    assert.equal(await page.locator('.import-item.is-failed a').count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.id), 'import-result-title');
    // the collection has them, and the rest of the page is told (the footer asks again)
    assert.equal(stub.recipes.size, 5);
    assert.equal(stub.resolve(PASTA_ID).cook_source, CERTAIN[1]);
    await waitForRequests(stub, 'GET', '/api/sync/status', 2);
    // an added recipe opens
    await soup.locator('a.import-item-title').click();
    await page.getByRole('heading', { name: 'Lentil Soup', level: 1 }).waitFor();
  }));

test('apply: the collection changed since the preview (409 target_set_changed): nothing is imported, and "Preview again" leads on with the choices kept', () =>
  withPage({ hash: '#/import', login: 'alice', allowHttp: [409] }, async ({ page, stub }) => {
    await preview(page, five(stub));
    await choice(page, 'Garlic Pasta').getByRole('radio', { name: 'Keep both' }).check();
    // somebody edits the pasta meanwhile
    stub.resolve(PASTA_ID).blob_sha = 'f'.repeat(40);
    await page.getByRole('button', { name: 'Import 3 recipes' }).click();
    const b = page.locator('.import-error .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /The collection changed since this preview\.Somebody added or changed a recipe this import touches\. Nothing was imported\. Preview again to see what would happen now; your choices are kept where they still apply\./);
    assert.equal(stub.recipes.size, 3);
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Preview again');
    await b.getByRole('button', { name: 'Preview again' }).click();
    await page.locator('.import-note .banner', { hasText: 'This is the preview as the collection is now. Check the matches, then import.' }).waitFor();
    const again = applyBody(stub)[1];
    assert.equal(again.preview, true);
    assert.equal('preview_token' in again, false);
    assert.equal(await checked(page, 'Garlic Pasta'), 'keep_both', 'the choice made before is still there');
    assert.equal(await page.locator('.import-error .banner').count(), 0);
    await page.getByRole('button', { name: 'Import 3 recipes' }).click();
    await page.getByRole('heading', { name: 'Import finished, with problems', level: 2 }).waitFor();
    const keys = stub.log.filter((r) => r.method === 'POST' && APPLY.test(r.path) && !r.body.preview).map((r) => r.headers['idempotency-key']);
    assert.equal(keys.length, 2);
    assert.notEqual(keys[0], keys[1], 'a new preview is a new request, with a new key');
    assert.equal(stub.recipes.size, 6);
  }));

test('apply: an upload that expired (404) says so and leads back to choosing the files', () =>
  withPage({ hash: '#/import', login: 'alice', allowHttp: [404] }, async ({ page, stub }) => {
    await preview(page, five(stub));
    stub.uploads.clear();
    await page.getByRole('button', { name: 'Import 2 recipes' }).click();
    const b = page.locator('.import-error .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /This upload is no longer on the server\.Uploads wait about an hour for their import\. Nothing was imported\. Choose the files again\./);
    await b.getByRole('button', { name: 'Choose the files again' }).click();
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Choose files');
    assert.equal(stub.recipes.size, 3);
  }));

test('apply: a lost connection says that trying again is safe, and the retry carries the same key, so nothing is applied twice', () =>
  withPage({ hash: '#/import', login: 'alice', allowConsole: [/ERR_|Failed to load resource/] }, async ({ page, stub }) => {
    await preview(page, five(stub));
    // the server applies the import; the answer never arrives
    let lost = 0;
    await page.route(APPLY_URL, async (route) => {
      if (lost++) return route.continue();
      await route.fetch();
      await route.abort('connectionreset');
    });
    await page.getByRole('button', { name: 'Import 2 recipes' }).click();
    const b = page.locator('.import-error .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /The connection was lost before the answer arrived\.It may or may not have been applied\. Trying again is safe: the server recognises this import and never applies it twice\./);
    assert.equal(stub.recipes.size, 5, 'it was applied on the server');
    await b.getByRole('button', { name: 'Try again' }).click();
    await page.getByRole('heading', { name: 'Import finished, with problems', level: 2 }).waitFor();
    const sent = stub.log.filter((r) => r.method === 'POST' && APPLY.test(r.path));
    assert.equal(sent.length, 2);
    assert.equal(sent[0].headers['idempotency-key'], sent[1].headers['idempotency-key']);
    assert.deepEqual(sent[0].body, sent[1].body);
    assert.equal(stub.recipes.size, 5, 'and not a second time');
    assert.equal(await summary(page), '2 added, 0 replaced, 1 kept as they were, 1 skipped and 1 failed.');
  }));

test('apply: a right that went away (403 with its group) is explained, and a new preview shows what may be chosen now', () =>
  withPage({ hash: '#/import', login: 'alice', allowHttp: [403] }, async ({ page, stub }) => {
    await preview(page, five(stub));
    await choice(page, 'Garlic Pasta').getByRole('radio', { name: 'Use the imported one' }).check();
    stub.opts.access = { levels: { modify: 'admin' } };
    await page.getByRole('button', { name: 'Import 3 recipes' }).click();
    const b = page.locator('.import-error .banner');
    await b.waitFor();
    assert.match(await b.textContent(), /Only an administrator may change recipes on this server\. Nothing was imported\. Preview again to see what you may choose now\./);
    await b.getByRole('button', { name: 'Preview again' }).click();
    await page.locator('.import-note .banner').waitFor();
    assert.deepEqual(await choice(page, 'Garlic Pasta').getByRole('radio').evaluateAll((rs) => rs.map((r) => r.value)), ['keep_mine', 'keep_both']);
    assert.equal(await checked(page, 'Garlic Pasta'), 'keep_mine', 'back to the default: nothing is replaced');
  }));

// ---- cancel and leaving -------------------------------------------------------------------------

test('cancel discards the upload on the server and nothing is changed', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    await preview(page, five(stub));
    const id = stub.uploads.values().next().value.id;
    await page.getByRole('button', { name: 'Cancel' }).click();
    await page.locator('#toasts .toast', { hasText: 'Import cancelled. The upload is removed; nothing was changed.' }).waitFor();
    assert.equal(stub.requests('DELETE', '/api/backup/import/' + id).length, 1);
    assert.equal(stub.uploads.size, 0);
    assert.equal(stub.recipes.size, 3);
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Choose files');
  }));

test('leaving the page with a preview open removes the upload; when choices were made, it asks first', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    await preview(page, five(stub));
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.getByRole('heading', { name: 'Library', level: 1 }).waitFor();
    await waitForRequests(stub, 'DELETE', /^\/api\/backup\/import\//);
    assert.equal(stub.uploads.size, 0);
    // with a choice made
    await page.evaluate(() => { location.hash = '#/import'; });
    await preview(page, five(stub));
    await choice(page, 'Garlic Pasta').getByRole('radio', { name: 'Keep both' }).check();
    await page.evaluate(() => { location.hash = '#/library'; });
    const dlg = page.getByRole('dialog', { name: 'Leave this import?' });
    await dlg.waitFor();
    assert.match(await dlg.textContent(), /Nothing has been imported yet\. The upload is removed and the choices you made are lost\./);
    await dlg.getByRole('button', { name: 'Stay' }).click();
    await page.waitForFunction(() => location.hash === '#/import');
    assert.equal(stub.uploads.size, 1);
    assert.equal(await checked(page, 'Garlic Pasta'), 'keep_both');
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.getByRole('dialog', { name: 'Leave this import?' }).getByRole('button', { name: 'Leave' }).click();
    await page.getByRole('heading', { name: 'Library', level: 1 }).waitFor();
    await waitForRequests(stub, 'DELETE', /^\/api\/backup\/import\//, 2);
    assert.equal(stub.uploads.size, 0);
  }));

// ---- a kiosk where anyone may add ---------------------------------------------------------------

test('a kiosk with open adding: a visitor without a login imports; replacing is not offered, and the change carries the page\'s own header', () =>
  withPage({ hash: '#/library', stub: { access: { preset: 'kiosk', levels: { add: 'anyone' } } } }, async ({ page, stub }) => {
    const sec = page.getByRole('region', { name: 'Backup and import' });
    await sec.getByRole('link', { name: 'Import recipes or a backup' }).click();
    await preview(page, five(stub));
    assert.deepEqual(await choice(page, 'Garlic Pasta').getByRole('radio').evaluateAll((rs) => rs.map((r) => r.value)), ['keep_mine', 'keep_both']);
    await page.getByRole('button', { name: 'Import 2 recipes' }).click();
    await page.getByRole('heading', { name: 'Import finished, with problems', level: 2 }).waitFor();
    for (const r of stub.log.filter((x) => x.path.startsWith('/api/backup/import') && x.method !== 'GET')) {
      assert.equal(r.headers['x-requested-with'], 'simmer-ui');
      assert.equal(r.headers['x-csrf-token'], undefined, 'there is no session');
      assert.equal(r.visitor, 'anonymous');
    }
    assert.equal(stub.recipes.size, 5);
  }));

// ---- a large import -----------------------------------------------------------------------------

test('a large import (640 files) stays usable: one page of items in the document, filters with counts, pages, "apply to all" at once', () =>
  withPage({ hash: '#/import', login: 'alice', timeout: 15000 }, async ({ page, stub }) => {
    const many = [];
    for (let i = 1; i <= 600; i++) many.push([`r-${String(i).padStart(3, '0')}.cook`, `---\ntitle: Recipe ${i}\n---\n\nCook @thing{${i}%g}.\n`]);
    for (let i = 1; i <= 40; i++) many.push([`pasta-${i}.cook`, `---\ntitle: Garlic Pasta\n---\n\nVariant ${i}: boil @spaghetti{${i}%g}.\n`]);
    await preview(page, many);
    assert.equal(await summary(page), '640 recipe files: 600 new, 0 already here, 40 matches with a recipe that is here and 0 failed.');
    assert.equal(await outcome(page), 'With these choices: 640 added.');
    // never more than a page of items, however many there are
    assert.equal(await page.locator('.import-item').count(), 50);
    assert.ok(await page.evaluate(() => document.querySelectorAll('.import-list *').length) < 2500);
    assert.deepEqual(await page.locator('.import-filter').evaluateAll((bs) => bs.map((b) => `${b.textContent}|${b.getAttribute('aria-pressed')}`)), ['All640|true', 'Matches40|false', 'New600|false']);
    const pager = page.getByRole('navigation', { name: 'Files of this import, pages' });
    assert.equal(await pager.locator('.import-page-status').textContent(), '1 to 50 of 640');
    assert.equal(await pager.getByRole('button', { name: 'Previous' }).isDisabled(), true);
    // the matches come first; the second page has the first new ones
    assert.equal(await page.locator('.import-item.is-probable').count(), 40);
    await pager.getByRole('button', { name: 'Next' }).click();
    assert.equal(await pager.locator('.import-page-status').textContent(), '51 to 100 of 640');
    assert.equal(await page.locator('.import-item').count(), 50);
    assert.equal(await page.locator('.import-item.is-new').count(), 50);
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Next', 'the keyboard stays on the pager');
    // a filter starts at its first page
    await page.locator('.import-filter', { hasText: 'Matches' }).click();
    assert.equal(await page.locator('.import-item').count(), 40);
    assert.equal(await pager.isHidden(), true, 'one page needs no pager');
    // every match at once, and the page answers at once
    const ms = await page.evaluate(() => {
      const sel = document.querySelector('select[name=bulk-probable]');
      const t0 = performance.now();
      sel.value = 'keep_mine';
      sel.dispatchEvent(new Event('change', { bubbles: true }));
      return performance.now() - t0;
    });
    assert.ok(ms < 250, `setting 40 choices took ${ms} ms`);
    assert.equal(await page.locator('.import-item input:checked[value=keep_mine]').count(), 40);
    assert.equal(await outcome(page), 'With these choices: 600 added and 40 kept as they are.');
    // one recipe on another page keeps its own choice across pages and filters
    await page.locator('.import-item').nth(3).getByRole('radio', { name: 'Keep both' }).check();
    await page.locator('.import-filter', { hasText: 'All' }).click();
    await pager.getByRole('button', { name: 'Next' }).click();
    await pager.getByRole('button', { name: 'Previous' }).click();
    assert.equal(await page.locator('.import-item').nth(3).locator('input:checked').evaluate((r) => r.value), 'keep_both');
    assert.equal(await outcome(page), 'With these choices: 601 added and 39 kept as they are.');
    await page.getByRole('button', { name: 'Import 601 recipes' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor({ timeout: 15000 });
    assert.equal(await summary(page), '601 added, 0 replaced, 39 kept as they were, 0 skipped and 0 failed.');
    assert.equal(await page.locator('.import-item').count(), 50, 'the result is shown a page at a time too');
    assert.equal(Object.keys(applyBody(stub)[0].choices).length, 1);
    assert.equal(stub.recipes.size, 3 + 601);
  }));

test('import on a phone: the preview does not scroll sideways and the choices are large enough to touch', () =>
  withPage({ hash: '#/import', login: 'alice', viewport: PHONE, context: { hasTouch: true } }, async ({ page, stub }) => {
    await preview(page, five(stub));
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
    for (const loc of [choice(page, 'Garlic Pasta').locator('label').first(), page.getByRole('button', { name: 'Compare the two versions of Garlic Pasta' }), page.locator('select[name=bulk-certain]'), page.getByRole('button', { name: /^Import/ })]) {
      const b = await loc.boundingBox();
      assert.ok(b.height >= 44, `at least 44px high (${b.height})`);
    }
    await page.getByRole('button', { name: 'Compare the two versions of Garlic Pasta' }).click();
    const dlg = page.getByRole('dialog', { name: 'Compare: Garlic Pasta' });
    await dlg.locator('.compare-text').nth(1).waitFor();
    const [a, b] = await dlg.locator('.compare-pane').evaluateAll((ps) => ps.map((p) => p.getBoundingClientRect().top));
    assert.ok(b > a, 'the two versions are one above the other');
  }));

// ---- from a git repository or a folder on the server ----------------------------------------------

const SOURCE = '/api/backup/import/source';
const sourceBodies = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === SOURCE).map((r) => r.body);

test('from a git repository: the address, a branch, a user name and a token go up once; the preview says where it came from and applies as usual', () =>
  withPage({ hash: '#/import', login: 'alice', allowConsole: [/Failed to load resource/] }, async ({ page, stub }) => {
    const url = 'https://example.org/team/recipes.git';
    stub.repos[url] = { commit: 'abcdef1234567890abcdef1234567890abcdef12', password: 'tok-secret', files: [{ name: NEW[0], text: NEW[1] }, { name: CERTAIN[0], text: CERTAIN[1] }, { name: 'README.md', text: 'x' }] };
    // not an administrator: no folder on the server
    assert.equal(await page.getByText('From a folder on the server').count(), 0);
    await page.getByText('From a git repository').click();
    const form = page.locator('.import-source-form[data-source="git"]');
    // nothing typed: told so, nothing sent
    await form.getByRole('button', { name: 'Read the repository' }).click();
    assert.match(await form.locator('.field-error').first().textContent(), /Give the address of the repository\./);
    assert.equal(sourceBodies(stub).length, 0);
    await form.getByLabel('Address of the repository').fill(url);
    await form.getByLabel(/^Branch or tag/).fill('main');
    await form.getByLabel(/^User name/).fill('alice');
    // a wrong token: the server's reason, and back to the form with what was typed (not the token)
    await form.getByLabel(/^Password or token/).fill('wrong');
    await form.getByRole('button', { name: 'Read the repository' }).click();
    await page.locator('.banner', { hasText: 'The repository could not be read.' }).waitFor();
    assert.match(await page.locator('.import-msg').textContent(), /Authentication failed/);
    const again = page.locator('.import-source-form[data-source="git"]');
    assert.equal(await again.getByLabel('Address of the repository').inputValue(), url);
    assert.equal(await again.getByLabel(/^Branch or tag/).inputValue(), 'main');
    assert.equal(await again.getByLabel(/^Password or token/).inputValue(), '', 'the token is not kept on the page');
    assert.equal(await again.getByLabel(/^Password or token/).getAttribute('type'), 'password');
    await again.getByLabel(/^Password or token/).fill('tok-secret');
    await again.getByRole('button', { name: 'Read the repository' }).click();
    await page.getByRole('heading', { name: 'Preview', level: 2 }).waitFor();
    assert.deepEqual(sourceBodies(stub)[1], { git: { url, ref: 'main', username: 'alice', password: 'tok-secret' } });
    assert.equal(await page.locator('.import-origin').textContent(), `From the repository ${url}, branch or tag main, commit abcdef123456.`);
    assert.equal(await summary(page), '2 recipe files: 1 new, 0 already here, 1 match with a recipe that is here and 0 failed. 1 other file left out.');
    // the rest is the ordinary import
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
    assert.equal(applyBody(stub).length, 1);
    assert.ok(!JSON.stringify(applyBody(stub)).includes('tok-secret'), 'the token is sent once');
  }));

test('from a git repository: a private address and an address with a password in it are refused with the server\'s reason', () =>
  withPage({ hash: '#/import', login: 'alice', allowConsole: [/Failed to load resource/] }, async ({ page }) => {
    await page.getByText('From a git repository').click();
    for (const [url, why] of [['https://192.168.1.20/recipes.git', /private, loopback or link-local/], ['https://me:pw@example.org/r.git', /user name and password \(or token\) in their own fields/]]) {
      const form = page.locator('.import-source-form[data-source="git"]');
      await form.getByLabel('Address of the repository').fill(url);
      await form.getByRole('button', { name: 'Read the repository' }).click();
      await page.locator('.banner', { hasText: 'This address cannot be used.' }).waitFor();
      assert.match(await page.locator('.import-msg').textContent(), why);
      assert.match(await page.locator('.import-msg').textContent(), /Nothing was imported\./);
    }
  }));

test('from a folder on the server: for administrators; a folder outside the import roots is refused, one inside is previewed', () =>
  withPage({ hash: '#/import', login: 'alice', stub: { admins: ['alice'] }, allowConsole: [/Failed to load resource/] }, async ({ page, stub }) => {
    stub.folders['/srv/import/old'] = { commit: '0123456789abcdef0123456789abcdef01234567', files: [{ name: 'soups/lentil-soup.cook', text: NEW[1] }] };
    await page.getByText('From a folder on the server').click();
    const form = () => page.locator('.import-source-form[data-source="path"]');
    await form().getByLabel('Folder on the server').fill('/etc');
    await form().getByRole('button', { name: 'Read the folder' }).click();
    await page.locator('.banner', { hasText: 'This folder cannot be imported.' }).waitFor();
    assert.match(await page.locator('.import-msg').textContent(), /[Tt]he path must name an existing folder inside one of the server's import folders \(IMPORT_ROOTS\)/);
    assert.equal(await form().getByLabel('Folder on the server').inputValue(), '/etc');
    await form().getByLabel('Folder on the server').fill('/srv/import/old');
    await form().getByRole('button', { name: 'Read the folder' }).click();
    await page.getByRole('heading', { name: 'Preview', level: 2 }).waitFor();
    assert.deepEqual(sourceBodies(stub)[1], { path: '/srv/import/old' });
    assert.equal(await page.locator('.import-origin').textContent(), 'From the folder /srv/import/old on the server, commit 0123456789ab.');
    await page.getByRole('button', { name: 'Import 1 recipe' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
  }));

test('ssh addresses and folders on the server are for the administrator role: the hint says so, the server\'s refusal is shown, an administrator gets past it', async () => {
  const ssh = 'git@example.org:team/recipes.git';
  // an ordinary user, and one with `admin = "user"` (the admin group, not the role)
  for (const stubOpts of [{}, { access: { levels: { admin: 'user' } } }]) {
    await withPage({ hash: '#/import', login: 'alice', stub: stubOpts, allowConsole: [/Failed to load resource/] }, async ({ page, stub }) => {
      await page.getByText('From a git repository').click();
      assert.equal(await page.getByText('From a folder on the server').count(), 0, 'no folder form');
      const form = page.locator('.import-source-form[data-source="git"]');
      await form.getByText('Addresses over ssh and folders on the server are for administrators.').waitFor();
      await form.getByLabel('Address of the repository').fill(ssh);
      await form.getByRole('button', { name: 'Read the repository' }).click();
      await page.locator('.banner', { hasText: 'Only an administrator may import this repository.' }).waitFor();
      assert.match(await page.locator('.import-msg').textContent(), /use an https:\/\/ address, or ask an administrator\. Nothing was imported\./);
      assert.equal(await page.locator('.import-source-form[data-source="git"]').getByLabel('Address of the repository').inputValue(), ssh, 'what was typed is kept');
      assert.equal(stub.uploads.size, 0, 'nothing was read');
    });
  }
  // the administrator: the hint names ssh, and the address goes on to the server's clone
  await withPage({ hash: '#/import', login: 'alice', stub: { admins: ['alice'] }, allowConsole: [/Failed to load resource/] }, async ({ page }) => {
    await page.getByText('From a git repository').click();
    const form = page.locator('.import-source-form[data-source="git"]');
    await form.getByText(/ssh:\/\/… and user@host:path with the server's own key/).waitFor();
    assert.equal(await form.getByText(/are for administrators/).count(), 0);
    await form.getByLabel('Address of the repository').fill(ssh);
    await form.getByRole('button', { name: 'Read the repository' }).click();
    await page.locator('.banner', { hasText: 'The repository could not be read.' }).waitFor();
  });
});

// ---- exports of other apps ----------------------------------------------------------------------

const BANANA = ['banana-bread.cook', '---\ntitle: Banana Bread\nservings: 1 loaf\nsource: https://example.org/banana-bread\nauthor: Example Kitchen\n---\nMash the @bananas{3}.\n\nBake for 50 minutes.\n'];
const BANANA_WARNINGS = [
  'The file gives the yield as "1 loaf", which is not a number of servings; it is kept as the servings text.',
  'The ingredient list had 1 heading; ingredients are not grouped in Cooklang, so the headings were left out.',
  'Not mentioned by name in any step, so listed in a first "Gather" step: flour.',
  'Not taken over: rating.',
];
const SCHEMA_JSON = JSON.stringify([{ '@context': 'https://schema.org', '@type': 'Recipe', name: 'Tomato Soup', url: 'https://example.org/tomato-soup',
  recipeYield: '4', recipeIngredient: ['800 g tomatoes'], recipeInstructions: [{ '@type': 'HowToStep', text: 'Simmer the tomatoes.' }] }]);

test('exports of other apps: Paprika and schema.org JSON are accepted, each recipe says what it was converted from and what was guessed; a JSON file that is not a recipe is left out', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    assert.match(await page.locator('.import-what').textContent(), /An export from Paprika \(\.paprikarecipes\), Mealie, Tandoor or Nextcloud Cookbook, or schema\.org Recipe JSON files\. Each recipe is converted to Cooklang; what was guessed is listed\./);
    assert.match(await page.locator('input[type=file][name=import-files]').getAttribute('accept'), /\.paprikarecipes/);
    stub.archives['My Recipes.paprikarecipes'] = { kind: 'files', pictures: 1,
      files: [{ name: BANANA[0], text: BANANA[1], converted: { format: 'paprika', entry: 'Banana Bread.paprikarecipe', warnings: BANANA_WARNINGS } }] };
    await preview(page, [['My Recipes.paprikarecipes', 'PK'], ['recipes.json', SCHEMA_JSON], ['settings.json', '{"theme": "dark"}']]);
    assert.equal(await summary(page), '2 recipe files: 2 new, 0 already here, 0 matches with a recipe that is here and 0 failed. 1 other file left out.');
    const banana = item(page, 'Banana Bread');
    assert.equal(await banana.locator('.import-format').textContent(), 'Converted from Paprika');
    assert.match(await banana.locator('.import-converted-from').textContent(), /from Banana Bread\.paprikarecipe/);
    // the first two notes are shown, the rest folded away
    const shown = banana.locator('.import-converted > .import-warnings > li');
    assert.deepEqual(await shown.allTextContents(), BANANA_WARNINGS.slice(0, 2));
    const more = banana.locator('.import-converted details');
    assert.equal(await more.locator('summary').textContent(), '2 more notes');
    assert.equal(await more.locator('li').first().isVisible(), false);
    await more.locator('summary').click();
    assert.deepEqual(await more.locator('li').allTextContents(), BANANA_WARNINGS.slice(2));
    const soup = item(page, 'Tomato Soup');
    assert.equal(await soup.locator('.import-format').textContent(), 'Converted from schema.org Recipe JSON');
    assert.equal(await soup.locator('.import-converted details').count(), 0, 'one note: nothing to fold');
    assert.match(await page.locator('.import-item.is-other', { hasText: 'settings.json' }).textContent(), /A JSON file that is not a recipe/);
    await page.getByRole('button', { name: 'Import 2 recipes' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
    const done = page.locator('.import-item.is-added', { hasText: 'Banana Bread' });
    assert.equal(await done.locator('.import-format').textContent(), 'Converted from Paprika');
    assert.equal(await done.locator('.import-warnings').count(), 0, 'the result keeps the mark, not the notes');
  }));

test('exports of other apps: a .cook file has no conversion mark', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page }) => {
    await preview(page, [NEW]);
    assert.equal(await item(page, 'Lentil Soup').locator('.import-converted').count(), 0);
  }));

// ---- from web addresses ------------------------------------------------------------------------

const URLS = '/api/backup/import/urls';
const urlsBodies = (stub) => stub.log.filter((r) => r.method === 'POST' && r.path === URLS).map((r) => r.body);
const urlsForm = (page) => page.locator('.import-source-form[data-source="urls"]');
const SLOW = { timeout: 20000 };
/** Anybody may add; the AI is for people who are logged in (a server set up without accounts). */
const OPEN_ADD = { preset: 'kiosk', levels: { add: 'anyone' } };

test('from web addresses: the form says how a page without recipe data is read, by the AI model or not at all', async () => {
  await withPage({ hash: '#/import', login: 'alice' }, async ({ page }) => {
    await page.getByText('From web addresses').click();
    assert.match(await urlsForm(page).locator('.import-urls-how').textContent(), /or, when it has none, by the AI model\./);
  });
  // AI drafts switched off or not set up (GET /api/me `ai.drafts`)
  await withPage({ hash: '#/import', login: 'alice', stub: { ai: { drafts: false } } }, async ({ page }) => {
    await page.getByText('From web addresses').click();
    const how = await urlsForm(page).locator('.import-urls-how').textContent();
    assert.match(how, /from the recipe data the page carries\. A page without recipe data cannot be read, because the AI features are switched off or not set up on this server\./);
    assert.doesNotMatch(how, /by the AI model/);
  });
  // set up, but this visitor must log in for the AI (anybody may add): said, with the way to log in
  await withPage({ hash: '#/import', stub: { access: OPEN_ADD } }, async ({ page }) => {
    await page.getByText('From web addresses').click();
    const how = urlsForm(page).locator('.import-urls-how');
    assert.match(await how.textContent(), /A page without recipe data cannot be read, because the AI features need a login on this server\. Log in to have them read too\. Review what was read/);
    assert.match(await how.getByRole('link', { name: 'Log in' }).getAttribute('href'), /^#\/login/);
  });
  // set up, and logging in would not help: the AI is for administrators, and this is a user
  await withPage({ hash: '#/import', login: 'alice', stub: { access: { preset: 'shared', levels: { ai: 'admin' } } } }, async ({ page }) => {
    await page.getByText('From web addresses').click();
    const how = urlsForm(page).locator('.import-urls-how');
    assert.match(await how.textContent(), /A page without recipe data cannot be read, because you may not use the AI features on this server\. Review what was read/);
    assert.equal(await how.getByRole('link').count(), 0);
  });
});

test('from web addresses: for a visitor who may not use the AI, a page without recipe data is a failed address that says why', () =>
  withPage({ hash: '#/import', allowConsole: [/Failed to load resource/], stub: { access: OPEN_ADD } }, async ({ page, stub }) => {
    const [a, b] = ['https://example.org/pancakes', 'https://example.org/soup'];
    stub.webPages[a] = { title: 'Weekend Pancakes', method: 'structured_data' };
    stub.webPages[b] = { title: 'Granny\'s Soup', method: 'ai' };
    await page.getByText('From web addresses').click();
    await urlsForm(page).getByLabel('Addresses of recipe pages').fill([a, b].join('\n'));
    await urlsForm(page).getByRole('button', { name: 'Read the addresses' }).click();
    const panel = page.locator('.import-urls-progress');
    await panel.waitFor();
    // nothing here waits for the AI model
    assert.equal(await panel.locator('.import-urls-how').textContent(), 'The pages are read one after another. You can leave this open; nothing is changed until you import.');
    await page.getByRole('heading', { name: 'Preview', level: 2 }).waitFor(SLOW);
    assert.equal(await summary(page), '2 recipe files: 1 new, 0 already here, 0 matches with a recipe that is here and 1 failed.');
    const failed = page.locator('.import-item', { hasText: b });
    assert.match(await failed.textContent(), /Failed/);
    assert.match(await failed.textContent(), /can only be read with the AI model, which you may not use on this server/);
    assert.equal(await item(page, 'Weekend Pancakes').locator('.import-format').textContent(), 'Read from a web page');
  }));

test('from web addresses: every address of pasted text and of a bookmarks file is taken, each once, and counted', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    await page.getByText('From web addresses').click();
    const form = urlsForm(page);
    const box = form.getByLabel('Addresses of recipe pages');
    // nothing yet: told so, nothing sent
    assert.equal(await form.locator('.import-urls-count').textContent(), 'No addresses yet.');
    await form.getByRole('button', { name: 'Read the addresses' }).click();
    assert.match(await form.locator('.field-error').first().textContent(), /at least one address/);
    assert.equal(urlsBodies(stub).length, 0);
    await box.fill('Try https://example.org/pancakes, and (see https://example.org/soup). Also http://cook.example/stew?x=1#top\nhttps://example.org/pancakes again');
    // counted once typing pauses (the text can be large)
    await page.waitForFunction(() => document.querySelector('.import-urls-count').textContent === '3 addresses found.');
    // a bookmarks file as browsers export it: its links are added to what is there
    const html = '<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<DL><p>\n<DT><A HREF="https://example.org/bread?a=1&amp;b=2" ADD_DATE="1">Bread</A>\n'
      + '<DT><A HREF="https://example.org/soup">Soup</A>\n<DT><A HREF="javascript:alert(1)">Not a page</A>\n</DL>\n';
    const [fc] = await Promise.all([page.waitForEvent('filechooser'), form.getByRole('button', { name: 'From a bookmarks file' }).click()]);
    await fc.setFiles({ name: 'bookmarks.html', mimeType: 'text/html', buffer: Buffer.from(html) });
    await page.waitForFunction(() => document.querySelector('textarea[name=import-urls]').value.includes('bread'));
    assert.deepEqual((await box.inputValue()).split('\n'), ['https://example.org/pancakes', 'https://example.org/soup', 'http://cook.example/stew?x=1#top', 'https://example.org/bread?a=1&b=2']);
    assert.equal(await form.locator('.import-urls-count').textContent(), '4 addresses found.');
    // a plain text file works too
    const [fc2] = await Promise.all([page.waitForEvent('filechooser'), form.getByRole('button', { name: 'From a bookmarks file' }).click()]);
    await fc2.setFiles({ name: 'links.txt', mimeType: 'text/plain', buffer: Buffer.from('https://example.org/cake\nnot a link\n') });
    await page.waitForFunction(() => document.querySelector('textarea[name=import-urls]').value.includes('example.org/cake'));
    assert.equal(await form.locator('.import-urls-count').textContent(), '5 addresses found.');
  }));

test('from web addresses: the progress shows each address as it is read, then the ordinary preview, with failed addresses in the list', () =>
  withPage({ hash: '#/import', login: 'alice', allowConsole: [/Failed to load resource/] }, async ({ page, stub }) => {
    const [a, b, c] = ['https://example.org/pancakes', 'https://example.org/soup', 'https://example.org/gone'];
    stub.webPages[a] = { title: 'Weekend Pancakes', method: 'structured_data', warnings: ['The page did not say how many servings.'] };
    stub.webPages[b] = { title: 'Granny\'s Soup', method: 'ai' };
    await page.getByText('From web addresses').click();
    await urlsForm(page).getByLabel('Addresses of recipe pages').fill([a, b, c, a].join('\n'));
    await urlsForm(page).getByRole('button', { name: 'Read the addresses' }).click();
    const panel = page.locator('.import-urls-progress');
    await panel.waitFor();
    assert.deepEqual(urlsBodies(stub), [{ urls: [a, b, c] }]);
    assert.equal(await panel.locator('.import-up-label').textContent(), 'Reading 3 web addresses');
    assert.equal(await panel.locator('.import-pct').textContent(), '0 of 3');
    assert.equal(await panel.locator('.import-current').textContent(), `Reading ${a}`);
    // one more address per poll
    await panel.locator('.import-url-item.is-done').first().waitFor(SLOW);
    assert.match(await panel.locator('.import-url-item').first().textContent(), /Read\s*Weekend Pancakes.*from the page's recipe data/);
    await page.getByRole('heading', { name: 'Preview', level: 2 }).waitFor(SLOW);
    assert.ok(stub.log.filter((r) => r.method === 'GET' && /\/progress$/.test(r.path)).length >= 3);
    assert.equal(await page.locator('.import-origin').textContent(), 'From 3 web addresses.');
    assert.equal(await summary(page), '3 recipe files: 2 new, 0 already here, 0 matches with a recipe that is here and 1 failed.');
    const pc = item(page, 'Weekend Pancakes');
    assert.equal(await pc.locator('.import-format').textContent(), 'Read from a web page');
    assert.match(await pc.locator('.import-converted-from').textContent(), /from https:\/\/example\.org\/pancakes/);
    assert.deepEqual(await pc.locator('.import-warnings > li').allTextContents(), ['The page did not say how many servings.', 'Read from the page\'s recipe data without AI.']);
    assert.match(await item(page, 'Granny\'s Soup').locator('.import-warnings').textContent(), /Read with the AI model\./);
    const failed = page.locator('.import-item', { hasText: c });
    assert.match(await failed.textContent(), /Failed/);
    assert.match(await failed.textContent(), /HTTP 404/);
    await page.getByRole('button', { name: 'Import 2 recipes' }).click();
    await page.getByRole('heading', { name: 'Import finished', level: 2 }).waitFor();
  }));

test('from web addresses: Cancel while reading stops it on the server; a refused address says why and nothing starts', () =>
  withPage({ hash: '#/import', login: 'alice', allowConsole: [/Failed to load resource/] }, async ({ page, stub }) => {
    await page.getByText('From web addresses').click();
    await urlsForm(page).getByLabel('Addresses of recipe pages').fill('https://192.168.1.20/soup');
    await urlsForm(page).getByRole('button', { name: 'Read the addresses' }).click();
    await page.locator('.banner', { hasText: 'One of these addresses cannot be used.' }).waitFor();
    assert.match(await page.locator('.import-msg').textContent(), /private, loopback or link-local/);
    assert.equal(await urlsForm(page).getByLabel('Addresses of recipe pages').inputValue(), 'https://192.168.1.20/soup', 'what was typed is kept');
    assert.equal(stub.batches.size, 0);

    await urlsForm(page).getByLabel('Addresses of recipe pages').fill('https://example.org/a\nhttps://example.org/b\nhttps://example.org/c');
    await urlsForm(page).getByRole('button', { name: 'Read the addresses' }).click();
    await page.locator('.import-urls-progress').waitFor();
    assert.equal(stub.batches.size, 1);
    const id = [...stub.batches.keys()][0];
    await page.getByRole('button', { name: 'Cancel' }).click();
    await page.locator('.banner', { hasText: 'Stopped. Nothing was imported.' }).waitFor();
    assert.ok(stub.log.some((r) => r.method === 'DELETE' && r.path === `/api/backup/import/${id}`));
    assert.equal(stub.batches.size, 0);
    const polls = stub.log.filter((r) => /\/progress$/.test(r.path)).length;
    await page.waitForTimeout(2500);
    assert.equal(stub.log.filter((r) => /\/progress$/.test(r.path)).length, polls, 'no more polling');
  }));

test('from web addresses: the Add page\'s web address way points to it', () =>
  withPage({ hash: '#/new/url', login: 'alice' }, async ({ page }) => {
    const a = page.getByRole('link', { name: 'Import them all at once' });
    await a.waitFor();
    assert.equal(await a.getAttribute('href'), '#/import');
    assert.match(await page.locator('.add-import-urls').textContent(), /^Several links\? Import them all at once\.$/);
  }));
// ---- the sample recipes -------------------------------------------------------------------------

test('sample recipes: one button adds them; the result line says how many and links to them; a second press adds nothing', () =>
  withPage({ hash: '#/import', login: 'alice' }, async ({ page, stub }) => {
    const sec = page.getByRole('region', { name: 'Sample recipes' });
    await sec.waitFor();
    assert.match(await sec.textContent(), /Twelve recipes to explore the app with\. They are tagged sample, so you can find them again later\./);
    const go = sec.getByRole('button', { name: 'Add the sample recipes' });
    await go.click();
    const result = sec.locator('.import-samples-result');
    await result.getByText('12 sample recipes added.').waitFor();
    assert.equal(await result.getAttribute('role'), 'status');
    assert.equal(await result.getByRole('link', { name: 'Show the sample recipes' }).getAttribute('href'), '#/?tags=sample');
    const calls = stub.requests('POST', '/api/import/samples');
    assert.equal(calls.length, 1);
    assert.ok(calls[0].headers['x-csrf-token'], 'a change carries the CSRF token');
    await go.click();
    await result.getByText('The sample recipes are here already. Nothing was added.').waitFor();
    assert.equal(stub.requests('POST', '/api/import/samples').length, 2);
  }));

test('sample recipes: an error says that nothing was added; a visitor who may not add never sees the button', async () => {
  await withPage({ hash: '#/import', login: 'alice', allowHttp: [503], stub: { samplesError: { status: 503, code: 'unavailable', message: 'the recipe store is busy; try again in a minute' } } }, async ({ page }) => {
    const sec = page.getByRole('region', { name: 'Sample recipes' });
    await sec.getByRole('button', { name: 'Add the sample recipes' }).click();
    const b = sec.locator('.banner');
    await b.waitFor();
    assert.match(await b.textContent(), /No sample recipes were added\./);
    assert.ok(await sec.getByRole('button', { name: 'Add the sample recipes' }).isEnabled(), 'it can be pressed again');
  });
  await withPage({ hash: '#/import', stub: { access: { preset: 'kiosk' } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add the sample recipes' }).count(), 0);
  });
});
