#!/usr/bin/env node
'use strict';
// The pictures in the README (docs/screenshots/), taken from a real server.
//
// Usage: tests/ui/tools/readme-screenshots.sh [IMAGE]   (starts a throwaway container and runs this)
//    or: node readme-screenshots.cjs --url http://127.0.0.1:8080 --password <admin password> [--out DIR] [--no-seed]
//
// It logs in as the administrator, saves the sample recipes of tests/ui/fixtures/demo/ with
// the pictures of tests/ui/fixtures/demo/pictures/ (a line `picture: <name>` in a sample names
// one), plans a week of them and builds the shopping list from that plan, then writes the
// JPEG files: Home, a recipe and the cooking view as a visitor who is not logged in, the meal
// plan and the shopping list as the administrator. The server must have the shopping lists
// and the meal plan switched on (SIMMER_SHOPPING_ENABLED, SIMMER_MEAL_PLAN_ENABLED); the
// plan starts at the day the script runs.

const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright');

const UI = path.resolve(__dirname, '..');
const arg = (name, fallback = null) => { const i = process.argv.indexOf(name); return i > 0 ? process.argv[i + 1] : fallback; };
const url = (arg('--url') || '').replace(/\/$/, '');
const password = arg('--password');
const out = path.resolve(arg('--out', path.resolve(UI, '../../docs/screenshots')));
if (!url) { console.error('readme-screenshots: --url is needed'); process.exit(2); }

async function seed() {
  let cookie = '';
  const call = async (p, body, headers = {}) => {
    const r = await fetch(url + p, { method: 'POST', headers: { 'content-type': 'application/json', cookie, ...headers }, body: JSON.stringify(body) });
    const set = r.headers.getSetCookie?.() || [];
    if (set.length) cookie = set.map((c) => c.split(';')[0]).join('; ');
    const j = await r.json().catch(() => null);
    if (!r.ok) throw new Error(`${p}: ${r.status} ${JSON.stringify(j)}`);
    return j;
  };
  const { csrf } = await call('/api/login', { uid: 'admin', password });
  const auth = { 'x-csrf-token': csrf };
  const demo = path.join(UI, 'fixtures/demo');
  const b64 = (f) => fs.readFileSync(path.join(demo, 'pictures', f)).toString('base64');
  for (const file of fs.readdirSync(demo).filter((f) => f.endsWith('.cook')).sort()) {
    let cook = fs.readFileSync(path.join(demo, file), 'utf8');
    const m = cook.match(/^picture: (.+)$/m);
    if (m) {
      const up = await call('/api/images', { media_type: 'image/jpeg', data: b64(m[1] + '.jpg'), thumb: { media_type: 'image/jpeg', data: b64(m[1] + '.thumb.jpg') } }, auth);
      cook = cook.replace(m[0], 'image: ' + up.path);
    }
    await call('/api/recipes', { cook }, auth);
    console.log('saved', file);
  }
  // the Home screen's filter menus: one per tag group
  const put = await fetch(url + '/api/tag-groups', {
    method: 'PUT', headers: { 'content-type': 'application/json', cookie, ...auth },
    body: JSON.stringify({ expected_revision: '0'.repeat(40), groups: [
      { name: 'Diet', tags: ['vegetarian', 'vegan', 'gluten-free'] },
      { name: 'Good for', tags: ['quick', 'weeknight', 'weekend', 'make-ahead', 'freezes well', 'one-pot'] },
    ] }),
  });
  if (!put.ok) throw new Error('/api/tag-groups: ' + put.status + ' ' + await put.text());

  // the meal plan: a week from today, two recipes on the shelf, then the shopping list from it
  const day = (n) => { const d = new Date(); d.setDate(d.getDate() + n); return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((v) => String(v).padStart(2, '0')).join('-'); };
  const plan = async (entry) => (await call('/api/meal-plan/entries', entry, auth)).entry;
  const chicken = await plan({ day: day(0), recipe: 'butter-chicken', servings: 6 });
  await plan({ day: day(1), recipe: 'garlic-spaghetti' });
  await plan({ day: day(2), leftover_of: chicken.id });
  await plan({ day: day(2), recipe: 'soft-dinner-rolls' });
  await plan({ day: day(3), recipe: 'red-lentil-curry' });
  await plan({ day: day(4), note: 'Dinner at the neighbours' });
  await plan({ day: day(4), recipe: 'apple-pie' });
  await plan({ day: day(5), recipe: 'weeknight-chili' });
  await plan({ day: day(6), recipe: 'buttermilk-pancakes' });
  await plan({ day: null, recipe: 'crumb-coffee-cake' });
  await plan({ day: null, recipe: 'whole-wheat-bread' });
  const request = { plan: { from: day(0), to: day(6) } };
  const preview = await call('/api/shopping/lists/default/preview', request, auth);
  const { detail } = await call('/api/shopping/lists/default/recipes', { ...request, preview_token: preview.preview_token }, auth);
  await call('/api/shopping/lists/default/items', { lines: ['dish soap', '2 lemons', 'coffee beans'] }, auth);
  // a few lines are in the cart already
  const names = (detail.items || detail.open || []).slice(0, 3).map((i) => i.name);
  if (names.length) await call('/api/shopping/lists/default/check', { names, checked: true }, auth);
}

(async () => {
  if (!process.argv.includes('--no-seed')) await seed();
  fs.mkdirSync(out, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const shot = async (name, route, { width, height, theme = 'dark', prepare = null, login = false }) => {
    const ctx = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2, colorScheme: theme });
    if (login) {
      const r = await ctx.request.post(url + '/api/login', { data: { uid: 'admin', password } });
      if (!r.ok()) throw new Error('/api/login: ' + r.status());
    }
    const page = await ctx.newPage();
    await page.goto(url + '/' + route, { waitUntil: 'networkidle' });
    if (prepare) await prepare(page);
    await page.waitForFunction(() => Array.from(document.images).every((i) => i.complete));
    await page.waitForTimeout(400);
    // photographs compress far better as JPEG; a 3 MB picture is too heavy for a README
    const file = path.join(out, name + '.jpg');
    await page.screenshot({ path: file, type: 'jpeg', quality: 88 });
    await ctx.close();
    console.log(file);
  };
  try {
    const recipe = '#/r/garlic-spaghetti';
    await shot('home', '#/', { width: 1280, height: 800 });
    await shot('recipe', recipe, { width: 1280, height: 860 });
    await shot('cook-phone', recipe + '/cook', { width: 390, height: 800 });
    await shot('plan', '#/plan', { width: 1280, height: 860, login: true });
    await shot('shopping-phone', '#/shopping', { width: 390, height: 800, login: true });
  } finally {
    await browser.close();
  }
})().catch((e) => { console.error(e); process.exit(1); });
