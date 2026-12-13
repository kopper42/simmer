'use strict';
// Settings, Video import tools (views/settings/video-tools.js, docs/VIDEO_TOOLS.md): the yt-dlp
// version in use and where it comes from, Check for updates with the release and its notes,
// Update now with its steps and outcome, a failed update, Restore previous version, a server
// that leaves yt-dlp to its administrator, and who sees the section at all. The stub's answers
// are tests/ui/lib/stub-ytdlp.cjs (the same shapes as src/ytdlp.rs).
const { test, after } = require('node:test');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { audit } = require('./lib/a11y.cjs');
after(closeBrowser);

const asAdmin = (ytdlp = {}, more = {}) => ({ login: 'alice', hash: '#/settings/video-tools', stub: { admins: ['alice'], ytdlp }, ...more });
const region = (page) => page.getByRole('region', { name: 'Video import tools', exact: true });
const fact = (r, name) => r.locator('.vt-row').filter({ has: r.page().locator('dt', { hasText: name }) }).locator('dd');
async function ready(page) {
  const r = region(page);
  await r.locator('.vt-facts').waitFor();
  return r;
}
const posts = (stub, p) => stub.requests('POST', '/api/settings/yt-dlp' + p);

test('the section shows the version in use, where it comes from, and that nothing was checked yet', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await ready(page);
    assert.equal(await fact(r, 'Installed version').textContent(), '2026.12.06');
    assert.match(await fact(r, 'Where it comes from').textContent(), /Comes with the server: \/usr\/local\/bin\/yt-dlp/);
    assert.equal(await fact(r, 'Updates').textContent(), 'Managed by Simmer, from this page');
    assert.equal(await fact(r, 'Last checked').textContent(), 'Never');
    assert.equal(await fact(r, 'Latest stable release').textContent(), 'Not checked yet');
    assert.equal(await fact(r, 'Deno (JavaScript runtime for YouTube)').textContent(), '2.9.8');
    assert.equal(await r.getByRole('button', { name: 'Restore previous version' }).count(), 0, 'nothing to restore');
    assert.ok(await r.getByRole('button', { name: 'Update now' }).isEnabled());
    assert.equal(posts(stub, '/check').length, 0, 'opening the section asks GitHub nothing');
  }));

test('Check for updates shows the latest release and its notes as plain text', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await ready(page);
    await r.getByRole('button', { name: 'Check for updates' }).click();
    await r.getByText('A newer release is available: 2026.12.20').waitFor();
    assert.equal(posts(stub, '/check').length, 1);
    assert.match(await fact(r, 'Latest stable release').textContent(), /^2026\.12\.20 \(published .+\) · Release page$/);
    assert.equal(await r.getByRole('link', { name: 'Release page' }).getAttribute('href'), 'https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.20');
    assert.notEqual(await fact(r, 'Last checked').textContent(), 'Never');
    await r.getByText('Release notes for 2026.12.20').click();
    const notes = r.locator('.vt-notes');
    assert.match(await notes.textContent(), /<b>not bold<\/b> stays text/);
    assert.equal(await notes.locator('b').count(), 0, 'the notes are never HTML');
  }));

test('Update now shows each step and the download, then the outcome, which takes the focus', () =>
  withPage(asAdmin({ checked: true }), async ({ page, stub }) => {
    const r = await ready(page);
    assert.equal(await r.getByRole('button', { name: 'Update now' }).getAttribute('class').then((c) => c.includes('btn-primary')), true, 'an available update is the main action');
    await r.getByRole('button', { name: 'Update now' }).click();
    await r.locator('.vt-progress', { hasText: 'Updating to 2026.12.20: Asking GitHub for the latest release…' }).waitFor();
    // while it runs nothing else may start
    assert.ok(await r.getByRole('button', { name: 'Update now' }).isDisabled());
    assert.ok(await r.getByRole('button', { name: 'Check for updates' }).isDisabled());
    await r.locator('.vt-progress', { hasText: /Downloading… 1\.5 MB of 3 MB|Downloading… 1\.5 MB of 3\.0 MB/ }).waitFor();
    assert.equal(await r.locator('.vt-progress progress').count(), 1);
    await r.locator('.vt-progress', { hasText: 'Checking the download against the release’s checksum…' }).waitFor();
    await r.locator('.vt-progress', { hasText: 'Trying the new program…' }).waitFor();
    const outcome = r.locator('.vt-outcome');
    await outcome.waitFor();
    assert.match(await outcome.textContent(), /Update finished.*yt-dlp 2026\.12\.20 is installed and used from now on\..*by alice/);
    assert.ok(await outcome.evaluate((n) => n === document.activeElement), 'the outcome has the focus');
    assert.equal(await fact(r, 'Installed version').textContent(), '2026.12.20');
    assert.match(await fact(r, 'Where it comes from').textContent(), /Installed by Simmer, in \/data\/tools\/yt-dlp/);
    assert.equal(await fact(r, 'Previous version').textContent(), '2026.12.06 (comes with the server)');
    await r.getByText('You have the latest stable release.').waitFor();
    assert.equal(posts(stub, '/update').length, 1);
    // polling stopped
    const n = stub.requests('GET', '/api/settings/yt-dlp').length;
    await page.waitForTimeout(1600);
    assert.equal(stub.requests('GET', '/api/settings/yt-dlp').length, n);
  }));

test('a failed update says so and that the version in use was not changed', () =>
  withPage(asAdmin({ checked: true, updateError: 'the downloaded file does not match the release\'s checksum; it was not run' }), async ({ page }) => {
    const r = await ready(page);
    await r.getByRole('button', { name: 'Update now' }).click();
    const outcome = r.locator('.vt-outcome');
    await outcome.waitFor();
    assert.match(await outcome.textContent(), /Update failed.*the yt-dlp in use was not changed: the downloaded file does not match the release's checksum/);
    assert.equal(await outcome.getAttribute('role'), 'alert');
    assert.equal(await fact(r, 'Installed version').textContent(), '2026.12.06');
    assert.ok(await r.getByRole('button', { name: 'Update now' }).isEnabled(), 'it can be tried again');
  }));

test('an update that has ended before its answer arrives shows its outcome and focuses it', () =>
  withPage(asAdmin({ checked: true, active: '2026.12.20', endsAtOnce: true }), async ({ page, stub }) => {
    const r = await ready(page);
    await r.getByRole('button', { name: 'Update now' }).click();
    const outcome = r.locator('.vt-outcome', { hasText: 'yt-dlp 2026.12.20 is already the latest release; nothing was changed.' });
    await outcome.waitFor();
    await page.waitForFunction(() => document.activeElement && document.activeElement.classList.contains('vt-outcome'));
    assert.equal(await outcome.getAttribute('role'), 'status');
    assert.ok(await r.getByRole('button', { name: 'Update now' }).isEnabled());
    assert.equal(posts(stub, '/update').length, 1);
  }));

test('a check GitHub does not answer is shown, and the page keeps working', () =>
  withPage(asAdmin({ checkError: 'GitHub did not answer: it could not be reached' }, { allowHttp: [502] }), async ({ page }) => {
    const r = await ready(page);
    await r.getByRole('button', { name: 'Check for updates' }).click();
    await r.locator('.vt-error .banner', { hasText: 'GitHub did not answer: it could not be reached' }).waitFor();
    await r.getByText('The last check failed').waitFor();
    assert.notEqual(await fact(r, 'Last checked').textContent(), 'Never');
  }));

test('Restore previous version asks first, then switches back and keeps the other one', () =>
  withPage(asAdmin({ active: '2026.12.20', previous: '2026.12.13', checked: true }), async ({ page, stub }) => {
    const r = await ready(page);
    assert.equal(await fact(r, 'Previous version').textContent(), '2026.12.13');
    await r.getByRole('button', { name: 'Restore previous version' }).click();
    const dlg = page.getByRole('dialog', { name: 'Restore the previous version?' });
    assert.match(await dlg.textContent(), /read with version 2026\.12\.13 from now on/);
    await dlg.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(posts(stub, '/restore').length, 0, 'Cancel changes nothing');
    await r.getByRole('button', { name: 'Restore previous version' }).click();
    await page.getByRole('dialog', { name: 'Restore the previous version?' }).getByRole('button', { name: 'Restore' }).click();
    const outcome = r.locator('.vt-outcome', { hasText: 'Restored yt-dlp 2026.12.13; it is used from now on.' });
    await outcome.waitFor();
    assert.ok(await outcome.evaluate((n) => n === document.activeElement));
    assert.equal(await fact(r, 'Installed version').textContent(), '2026.12.13');
    assert.equal(await fact(r, 'Previous version').textContent(), '2026.12.20');
  }));

test('a copy that failed its check at start is reported', () =>
  withPage(asAdmin({ active: '2026.12.20', previous: 'bundled', problem: 'the installed yt-dlp 2026.12.20 was changed on disk; it is not run, and the bundled yt-dlp is used. Update again or restore the previous version.' }), async ({ page }) => {
    const r = await ready(page);
    await r.getByText('The installed copy is not used').waitFor();
    assert.match(await r.locator('.banner-warn').first().textContent(), /was changed on disk/);
    assert.equal(await fact(r, 'Installed version').textContent(), '2026.12.06');
  }));

test('external: the version and the check, guidance instead of Update and Restore', () =>
  withPage(asAdmin({ mode: 'external', previous: 'bundled' }), async ({ page, stub }) => {
    const r = await ready(page);
    assert.equal(await fact(r, 'Updates').textContent(), 'Managed outside Simmer');
    await r.getByText('Update yt-dlp where it was installed').waitFor();
    assert.match(await r.textContent(), /Simmer never changes the program at \/usr\/local\/bin\/yt-dlp/);
    assert.equal(await r.getByRole('button', { name: 'Update now' }).count(), 0);
    assert.equal(await r.getByRole('button', { name: 'Restore previous version' }).count(), 0);
    assert.equal(await fact(r, 'Previous version').count(), 0);
    await r.getByRole('button', { name: 'Check for updates' }).click();
    await r.getByText('A newer release is available: 2026.12.20').waitFor();
    assert.equal(posts(stub, '/check').length, 1);
  }));

test('video links off: said plainly', () =>
  withPage(asAdmin({ enabled: false }), async ({ page }) => {
    const r = await ready(page);
    await r.getByText('Video links are off').waitFor();
    assert.ok(await r.getByRole('button', { name: 'Update now' }).isDisabled());
  }));

test('an update still running when the section opens is followed', () =>
  withPage(asAdmin({ checked: true }), async ({ page, stub }) => {
    // started elsewhere (another tab, another administrator)
    let r = await ready(page);
    await r.getByRole('button', { name: 'Update now' }).click();
    await page.evaluate(() => { location.hash = '#/settings/backup'; });
    await page.getByRole('region', { name: 'Backup', exact: true }).waitFor();
    await page.evaluate(() => { location.hash = '#/settings/video-tools'; });
    r = await ready(page);
    await r.locator('.vt-outcome', { hasText: 'is installed and used from now on' }).waitFor({ timeout: 20000 });
    assert.equal(posts(stub, '/update').length, 1);
  }));

test('only administrators: an ordinary user who may open Settings has no such section', () =>
  withPage({ login: 'bob', hash: '#/settings', stub: { users: { alice: 'pw', bob: 'pw' }, admins: ['alice'], access: { levels: { admin: 'user' } } }, allowHttp: [403] }, async ({ page, stub }) => {
    await page.getByRole('navigation', { name: 'Settings sections' }).waitFor();
    assert.equal(await page.getByRole('link', { name: 'Video import tools' }).count(), 0);
    // the server refuses them too (tests/ytdlp_updates.rs); the page does not even ask
    assert.equal(stub.requests('GET', '/api/settings/yt-dlp').length, 0);
  }));

// ---- the scheduled check (drafts.video_ytdlp_check) -------------------------------------------

const schedule = (r) => r.locator('form.vt-schedule');
const scheduleSelect = (r) => schedule(r).getByLabel('Check for new releases by itself');

test('the automatic check: off by default, said plainly, and saved at once without a restart', () =>
  withPage(asAdmin(), async ({ page, stub }) => {
    const r = await ready(page);
    const s = schedule(r);
    await s.waitFor();
    assert.equal(await scheduleSelect(r).inputValue(), 'off');
    assert.match(await s.textContent(), /asks GitHub by itself, once a day or once a week, whether a newer yt-dlp exists\. It sends nothing but that request, and it installs nothing/);
    assert.ok(await s.locator('.vt-next-check').isHidden(), 'no next check while it is off');
    await scheduleSelect(r).selectOption('weekly');
    await s.getByRole('button', { name: 'Save' }).click();
    await r.locator('.vt-next-check', { hasText: /^Next check: .+ or soon after\.$/ }).waitFor();
    const puts = stub.requests('PUT', '/api/settings');
    assert.equal(puts.length, 1);
    assert.deepEqual(puts[0].body, { set: { 'drafts.video_ytdlp_check': 'weekly' }, unset: [], secrets: {} });
    assert.equal(await scheduleSelect(r).inputValue(), 'weekly');
    assert.equal(posts(stub, '/check').length, 0, 'saving asks GitHub nothing');
    // and back to off: the saved value goes back to the default
    await scheduleSelect(r).selectOption('off');
    await schedule(r).getByRole('button', { name: 'Save' }).click();
    await page.waitForFunction(() => document.querySelector('.vt-next-check') && document.querySelector('.vt-next-check').hidden);
    assert.equal(stub.requests('PUT', '/api/settings').length, 2);
    assert.equal(await scheduleSelect(r).inputValue(), 'off');
  }));

test('the automatic check given by a variable is shown, not offered', () =>
  withPage(asAdmin({}, { stub: { admins: ['alice'], ytdlp: {}, settings: { file: {}, fixed: { 'drafts.video_ytdlp_check': { value: 'daily', variable: 'SIMMER_DRAFT_VIDEO_YTDLP_CHECK' } } } } }), async ({ page }) => {
    const r = await ready(page);
    const s = schedule(r);
    await s.waitFor();
    assert.match(await s.textContent(), /Once a day/);
    assert.match(await s.textContent(), /Set by the environment \(SIMMER_DRAFT_VIDEO_YTDLP_CHECK\)/);
    assert.equal(await s.getByRole('button', { name: 'Save' }).count(), 0);
    await r.locator('.vt-next-check', { hasText: 'Next check:' }).waitFor();
  }));

test('a scheduled check that failed stays quiet: in "Last checked" only, no warning', () =>
  withPage(asAdmin({ checked: true, checkedBy: 'schedule', checkError: 'GitHub did not answer: it could not be reached' }, { allowHttp: [502] }), async ({ page }) => {
    const r = await ready(page);
    assert.match(await fact(r, 'Last checked').textContent(), /\(automatic\)\. It did not succeed: GitHub did not answer: it could not be reached$/);
    assert.equal(await r.getByText('The last check failed').count(), 0);
    assert.equal(await r.locator('.banner-warn').count(), 0);
    // a check the administrator presses and that fails is theirs: the warning
    await r.getByRole('button', { name: 'Check for updates' }).click();
    await r.getByText('The last check failed').waitFor();
    assert.doesNotMatch(await fact(r, 'Last checked').textContent(), /automatic/);
  }));

test('a scheduled check that found a release is marked automatic and shown like any other', () =>
  withPage(asAdmin({ checked: true, checkedBy: 'schedule' }), async ({ page }) => {
    const r = await ready(page);
    assert.match(await fact(r, 'Last checked').textContent(), /\(automatic\)$/);
    await r.getByText('A newer release is available: 2026.12.20').waitFor();
  }));

test('the marker: a newer release is known, on the menu, on Settings and on the section, until it is installed', () =>
  withPage({ ...asAdmin({ checked: true }), hash: '#/' }, async ({ page, stub }) => {
    const btn = page.locator('.menu-button');
    await btn.locator('.menu-button-note').waitFor();
    assert.match(await btn.getAttribute('aria-label'), /a newer yt-dlp is available/);
    await btn.click();
    const settings = page.getByRole('menuitem', { name: /^Settings/ });
    assert.match(await settings.textContent(), /Settings \(a newer yt-dlp is available\)/);
    assert.equal(await settings.locator('.set-mark-dot').count(), 1);
    await settings.click();
    const nav = page.getByRole('navigation', { name: 'Settings sections' });
    const entry = nav.getByRole('link', { name: 'Video import tools (newer version available)' });
    await entry.waitFor();
    assert.equal(stub.requests('GET', '/api/settings/yt-dlp').length, 0, 'the marker costs no request of the section');
    await entry.click();
    const r = await ready(page);
    await r.getByRole('button', { name: 'Update now' }).click();
    await r.locator('.vt-outcome', { hasText: 'is installed and used from now on' }).waitFor({ timeout: 20000 });
    await nav.getByRole('link', { name: 'Video import tools', exact: true }).waitFor();
    await page.waitForFunction(() => !document.querySelector('.menu-button-note'));
  }));

test('the marker: nothing when the version in use is the latest, and nothing for an ordinary user', async () => {
  await withPage({ ...asAdmin({ checked: true, active: '2026.12.20' }), hash: '#/' }, async ({ page }) => {
    await page.locator('.menu-button').waitFor();
    await page.waitForTimeout(200);
    assert.equal(await page.locator('.menu-button-note').count(), 0);
  });
  await withPage({ login: 'bob', hash: '#/', stub: { users: { alice: 'pw', bob: 'pw' }, admins: ['alice'], ytdlp: { checked: true } } }, async ({ page, stub }) => {
    await page.locator('.menu-button.is-logged-in').waitFor();
    assert.equal(await page.locator('.menu-button-note').count(), 0);
    const me = await page.evaluate(() => fetch('/api/me').then((r) => r.json()));
    assert.equal('ytdlp_update' in me, false);
    assert.equal(stub.requests('GET', '/api/settings/yt-dlp').length, 0);
  });
});

for (const colorScheme of ['light', 'dark']) {
  test(`video import tools a11y (${colorScheme}): names, labels and contrast, with notes, progress and an outcome`, () =>
    withPage(asAdmin({ checked: true }, { colorScheme }), async ({ page }) => {
      const r = await ready(page);
      const problems = [];
      const check = async (what) => problems.push(...(await audit(page)).map((x) => `${what}: ${x}`));
      await r.getByText('Release notes for 2026.12.20').click();
      await check('with a release');
      await r.getByRole('button', { name: 'Update now' }).click();
      await r.locator('.vt-progress progress').waitFor();
      await check('downloading');
      await r.locator('.vt-outcome').waitFor({ timeout: 20000 });
      await check('after the update');
      assert.deepEqual(problems, []);
    }));
}
