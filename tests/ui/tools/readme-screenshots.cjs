#!/usr/bin/env node
'use strict';
// The pictures in the README (docs/screenshots/), taken from a real server.
//
// Usage: tests/ui/tools/readme-screenshots.sh [IMAGE]   (starts a throwaway container and runs this)
//    or: node readme-screenshots.cjs --url http://127.0.0.1:8080 --password <admin password> [--out DIR] [--no-seed]
//
// It logs in as the administrator, saves the sample recipes of tests/ui/fixtures/demo/ with
// the pictures of tests/ui/fixtures/demo/pictures/ (a line `picture: <name>` in a sample names
// one), then opens the pages as a visitor who is not logged in and writes the PNG files.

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
}

(async () => {
  if (!process.argv.includes('--no-seed')) await seed();
  fs.mkdirSync(out, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const shot = async (name, route, { width, height, theme = 'dark', prepare = null }) => {
    const ctx = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2, colorScheme: theme });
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
  } finally {
    await browser.close();
  }
})().catch((e) => { console.error(e); process.exit(1); });
