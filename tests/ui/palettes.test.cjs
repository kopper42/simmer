'use strict';
// Colour palettes (static/assets/css/themes.css, Paprika in base.css; THEMES_CONTRACT sections 1-2):
// the token checker passes and catches gaps; <html data-palette> switches every token; a nested
// element with data-palette is a live preview in the current mode (also Paprika inside another
// palette); a forced <html data-theme> works with each palette; printing stays black on white;
// every rendered text on the main screens meets its contrast minimum in every palette and mode;
// the style guide's palette chooser applies a palette and restores the user's on leaving.
const { test, after } = require('node:test');
const fs = require('node:fs');
const path = require('node:path');
const { withPage, closeBrowser, assert } = require('./lib/harness.cjs');
const { audit } = require('./lib/a11y.cjs');
const { check, PALETTES } = require('./tools/contrast.cjs');
after(closeBrowser);

const PASTA = '4380bdd6-9afa-53d0-b469-947a22366a98';
const { palettes, names } = check();
const tokens = (id, mode) => palettes[id][mode === 'dark' ? 'darkMedia' : 'light'];
const KEYS = ['paper', 'surface', 'ink', 'accent', 'ing', 'ing-ink', 'cw-ink', 'timer-ink', 'pic-edge', 'float'];

/** The computed colour tokens and color-scheme of the first element matching `sel`. */
const read = (page, sel, keys = KEYS) => page.evaluate(([s, ks]) => {
  const cs = getComputedStyle(document.querySelector(s));
  return { scheme: cs.colorScheme, ...Object.fromEntries(ks.map((k) => [k, cs.getPropertyValue('--' + k).trim()])) };
}, [sel, keys]);
const want = (id, mode, keys = KEYS) => ({ scheme: mode, ...Object.fromEntries(keys.map((k) => [k, tokens(id, mode)[k]])) });
async function setRoot(page, attrs) {
  await page.evaluate((a) => {
    const d = document.documentElement.dataset;
    for (const [k, v] of Object.entries(a)) { if (v == null) delete d[k]; else d[k] = v; }
  }, attrs);
}
async function ready(page) {
  await page.locator('h1').first().waitFor();
  await page.locator('[aria-busy=true]').first().waitFor({ state: 'detached', timeout: 3000 }).catch(() => {});
}

test('the token checker passes: six palettes, every token, every pair, identical dark blocks', () => {
  const r = check();
  assert.deepEqual(r.problems, []);
  assert.deepEqual(Object.keys(r.palettes), ['paprika', 'sage', 'saffron', 'blueberry', 'plum', 'charcoal']);
  assert.ok(r.names.length >= 36, `colour tokens: ${r.names.length}`);
  // the checker and core/themes.js (picker agent) agree on the ids, once that module exists
  const themesJs = path.resolve(__dirname, '../../static/assets/js/core/themes.js');
  if (fs.existsSync(themesJs)) {
    const ids = [...fs.readFileSync(themesJs, 'utf8').matchAll(/\bid:\s*['"]([a-z][a-z0-9-]*)['"]/g)].map((m) => m[1]);
    assert.deepEqual(ids.slice(0, PALETTES.length), PALETTES, 'core/themes.js lists the same palettes in the same order');
  }
});

test('<html data-palette> switches every colour token; absent, empty or unknown means Paprika', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await ready(page);
    assert.deepEqual(await read(page, 'html'), want('paprika', 'light'));
    for (const id of PALETTES) {
      await setRoot(page, { palette: id });
      assert.deepEqual(await read(page, 'html', names), want(id, 'light', names), `${id}: every token`);
      const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
      const hex = '#' + bg.match(/\d+/g).slice(0, 3).map((n) => Number(n).toString(16).padStart(2, '0')).join('');
      assert.equal(hex, tokens(id, 'light').paper, `${id}: the page background is its paper`);
    }
    for (const v of ['', 'nope']) {
      await setRoot(page, { palette: v });
      assert.deepEqual(await read(page, 'html'), want('paprika', 'light'), `data-palette="${v}"`);
    }
  }));

test('dark mode follows the device for each palette, with every token', () =>
  withPage({ hash: '#/', colorScheme: 'dark' }, async ({ page }) => {
    await ready(page);
    for (const id of PALETTES) {
      await setRoot(page, { palette: id });
      assert.deepEqual(await read(page, 'html', names), want(id, 'dark', names), id);
    }
  }));

test('a forced data-theme works with each palette (device light)', () =>
  withPage({ hash: '#/', colorScheme: 'light' }, async ({ page }) => {
    await ready(page);
    for (const id of PALETTES) {
      for (const mode of ['light', 'dark']) {
        await setRoot(page, { palette: id, theme: mode });
        assert.deepEqual(await read(page, 'html'), want(id, mode), `${id} forced ${mode}`);
      }
    }
  }));

test('a nested data-palette is a live preview in the current mode, Paprika inside another palette too', () =>
  withPage({ hash: '#/', colorScheme: 'dark' }, async ({ page }) => {
    await ready(page);
    await page.evaluate((ids) => {
      const box = document.createElement('div');
      box.id = 'previews';
      for (const id of ids) { const d = document.createElement('div'); d.dataset.palette = id; d.innerHTML = '<span class="inner">x</span>'; box.append(d); }
      document.getElementById('main').append(box);
    }, PALETTES);
    const check = async (root, mode) => {
      for (const id of PALETTES) {
        const got = await read(page, `#previews [data-palette="${id}"] .inner`);
        assert.deepEqual(got, want(id, mode), `${id} inside ${root}, ${mode}`);
      }
    };
    for (const root of ['sage', 'charcoal', null]) {
      await setRoot(page, { palette: root, theme: null });
      await check(root || 'the default', 'dark'); // device dark
      await setRoot(page, { theme: 'light' });
      await check(root || 'the default', 'light'); // forced light beats the device
      await setRoot(page, { theme: 'dark' });
      await check(root || 'the default', 'dark');
    }
    // the page around the previews keeps the root palette
    await setRoot(page, { palette: 'sage', theme: 'light' });
    assert.deepEqual(await read(page, '#main'), want('sage', 'light'));
  }));

test('printing stays black on white whatever the palette and mode', () =>
  withPage({ hash: '#/r/' + PASTA, colorScheme: 'dark' }, async ({ page }) => {
    await ready(page);
    await page.emulateMedia({ media: 'print' });
    for (const id of PALETTES) {
      for (const theme of [null, 'light', 'dark']) {
        await setRoot(page, { palette: id, theme });
        const t = await read(page, 'html', ['paper', 'ink', 'accent']);
        assert.deepEqual(t, { scheme: 'light', paper: '#fff', ink: '#000', accent: '#000' }, `${id} ${theme || 'auto'}`);
      }
    }
  }));

for (const mode of ['light', 'dark']) {
  test(`every rendered text meets its contrast minimum on home, a recipe and the style guide in every palette (${mode})`, () =>
    withPage({ hash: '#/', colorScheme: mode, timeout: 15000 }, async ({ page }) => {
      const problems = [];
      for (const hash of ['#/', '#/r/' + PASTA, '#/styleguide']) {
        await page.evaluate((h) => { location.hash = h; }, hash);
        await ready(page);
        for (const id of PALETTES) {
          await setRoot(page, { palette: id });
          await page.waitForTimeout(50);
          const found = (await audit(page, { targets: false, h1: false, fullPage: hash !== '#/styleguide' })).filter((p) => p.startsWith('contrast'));
          problems.push(...found.map((p) => `${hash} ${id}: ${p}`));
        }
      }
      assert.deepEqual(problems, []);
    }));
}
