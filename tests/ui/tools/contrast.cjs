#!/usr/bin/env node
'use strict';
// WCAG contrast check of the colour palettes: Paprika in static/assets/css/base.css, the others in
// static/assets/css/themes.css, each in light and dark.
// Usage: node tests/ui/tools/contrast.cjs   (exits 1 on any problem)
//
// For every palette it checks that
// - there is one light block, one dark block under prefers-color-scheme and one under
//   [data-theme="dark"], each with exactly the selectors that make the root attribute and nested
//   [data-palette] previews work (see THEMES_CONTRACT section 2);
// - each block defines every colour token Paprika's light block defines (no more, no fewer) and
//   the right color-scheme;
// - the two dark blocks are identical;
// - every text/background pair below meets its minimum: body text 4.5:1; large text, icons and UI
//   boundaries (input borders, focus ring) 3:1.
// It also fails on a hard-coded colour in any other stylesheet (print.css and @media print
// excepted: print is black on white whatever the palette), so every palette controls every colour.
// Also usable as a module: require('./contrast.cjs').check() returns { problems, palettes, report }.

const fs = require('node:fs');
const path = require('node:path');

const CSS_DIR = path.resolve(__dirname, '../../../static/assets/css');
/** The palette ids, in the order of THEMES_CONTRACT section 1. */
const PALETTES = ['paprika', 'sage', 'saffron', 'blueberry', 'plum', 'charcoal'];

// [foreground, background, minimum, what]
const T = 4.5, L = 3;
const PAIRS = [
  ['ink', 'paper', T, 'body text'], ['ink', 'surface', T, 'text on cards'], ['ink', 'surface-2', T, 'text on quiet fills'],
  ['ink-2', 'paper', T, 'secondary text'], ['ink-2', 'surface', T, 'secondary text on cards, placeholders'], ['ink-2', 'surface-2', T, 'secondary text on quiet fills'],
  ['accent', 'paper', T, 'links'], ['accent', 'surface', T, 'links on cards'], ['accent', 'surface-2', T, 'links on quiet fills, quiet buttons hovered'],
  ['accent-hover', 'paper', T, 'hovered links'], ['accent-ink', 'accent', T, 'primary button'], ['accent-ink', 'accent-hover', T, 'primary button hovered'],
  ['accent', 'accent-soft', T, 'selected pill text'], ['ink', 'accent-soft', T, 'text on selected states'],
  ['ing-ink', 'ing', T, 'ingredient chip'], ['cw-ink', 'cw', T, 'cookware chip'], ['timer-ink', 'timer', T, 'timer chip'],
  ['timer', 'timer-ink', T, 'running timer chip'],
  ['ok', 'ok-soft', T, 'ok banner'], ['warn', 'warn-soft', T, 'warning banner'], ['bad', 'bad-soft', T, 'error banner'], ['info', 'info-soft', T, 'info banner'],
  ['ink', 'ok-soft', T, 'banner body text'], ['ink', 'warn-soft', T, 'banner body text'], ['ink', 'bad-soft', T, 'banner body text'], ['ink', 'info-soft', T, 'banner body text'],
  ['bad', 'paper', T, 'inline error text'], ['bad', 'surface', T, 'field error text'], ['ok', 'surface', T, 'ok text on cards'], ['ok', 'paper', T, 'ok text'], ['warn', 'paper', T, 'warning text'],
  ['bad-ink', 'bad', T, 'danger button'], ['bad-ink', 'bad-hover', T, 'danger button hovered'], ['bad', 'surface-2', T, 'danger quiet button hovered'],
  ['toast-ink', 'toast-bg', T, 'toast'],
  ['field-line', 'surface', L, 'input border'], ['field-line', 'paper', L, 'input border on paper'],
  ['accent', 'paper', L, 'focus ring'], ['accent', 'surface', L, 'focus ring on cards'], ['ink-2', 'surface', L, 'icons'],
];

// ---- a small CSS reader: rules with their enclosing at-rule ----
function parseRules(css, file) {
  css = css.replace(/\/\*[\s\S]*?\*\//g, '');
  const rules = [];
  let i = 0;
  (function block(media) {
    while (i < css.length) {
      const open = css.indexOf('{', i);
      const close = css.indexOf('}', i);
      if (close !== -1 && (open === -1 || close < open)) { i = close + 1; return; }
      if (open === -1) { i = css.length; return; }
      const prelude = css.slice(i, open).trim().replace(/\s+/g, ' ');
      i = open + 1;
      if (prelude.startsWith('@')) { block(prelude); continue; }
      const end = css.indexOf('}', i);
      const body = css.slice(i, end);
      i = end + 1;
      const decls = [];
      for (const d of body.split(';')) {
        const m = d.match(/^\s*([-a-zA-Z0-9]+)\s*:\s*([\s\S]+?)\s*$/);
        if (m) decls.push([m[1], m[2].replace(/\s+/g, ' ')]);
      }
      rules.push({ file, media, selectors: prelude.split(',').map((s) => s.trim()), decls });
    }
  })(null);
  return rules;
}

function rgb(hex) {
  const h = String(hex).replace('#', '');
  if (!/^[0-9a-f]{6}$/i.test(h)) return null;
  return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16) / 255);
}
const lin = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
const lum = (hex) => { const [r, g, b] = rgb(hex).map(lin); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

function expectedSelectors(id, kind) {
  const attr = `[data-palette="${id}"]`;
  const own = id === 'paprika' ? '' : attr; // Paprika is also what the bare root gets
  if (kind === 'light') return [':root' + own, attr];
  if (kind === 'darkMedia') return [':root:not([data-theme="light"])' + own, ':root:not([data-theme="light"]) ' + attr];
  return [':root[data-theme="dark"]' + own, ':root[data-theme="dark"] ' + attr];
}

/**
 * Check the palettes.
 * @param {{ files?: Record<string, string> }} [opts] stylesheet texts by file name (default: read
 *   every file in static/assets/css); tests pass doctored copies to prove a gap is caught.
 */
function check(opts = {}) {
  const files = opts.files || Object.fromEntries(fs.readdirSync(CSS_DIR).filter((f) => f.endsWith('.css')).map((f) => [f, fs.readFileSync(path.join(CSS_DIR, f), 'utf8')]));
  const problems = [];
  const report = [];
  const tokenFiles = ['base.css', 'themes.css'];
  const rules = tokenFiles.flatMap((f) => (files[f] == null ? (problems.push(`${f} is missing`), []) : parseRules(files[f], f)));
  const paletteRules = new Set();
  const palettes = {};

  const find = (id, kind) => {
    const attr = `[data-palette="${id}"]`;
    const hits = rules.filter((r) => r.selectors.some((s) => s.includes(attr)) && r.decls.some(([k]) => k.startsWith('--')) && (
      kind === 'light' ? !r.media && !r.selectors.some((s) => s.includes('data-theme'))
        : kind === 'darkMedia' ? /prefers-color-scheme:\s*dark/.test(r.media || '')
          : !r.media && r.selectors.some((s) => s.includes('[data-theme="dark"]'))));
    if (hits.length !== 1) { problems.push(`${id}: expected one ${kind} block, found ${hits.length}`); return null; }
    const r = hits[0];
    paletteRules.add(r);
    const want = expectedSelectors(id, kind);
    if (want.join(', ') !== r.selectors.join(', ')) problems.push(`${id}: ${kind} block selectors are "${r.selectors.join(', ')}", expected "${want.join(', ')}"`);
    const tokens = {}; let scheme = null;
    for (const [k, v] of r.decls) {
      if (k === 'color-scheme') scheme = v;
      else if (k.startsWith('--')) {
        if (k.slice(2) in tokens) problems.push(`${id}: ${kind} block defines ${k} twice`);
        tokens[k.slice(2)] = v;
      } else problems.push(`${id}: ${kind} block sets ${k}; palette blocks hold colour tokens and color-scheme only`);
    }
    const wantScheme = kind === 'light' ? 'light' : 'dark';
    if (scheme !== wantScheme) problems.push(`${id}: ${kind} block has color-scheme ${scheme}, expected ${wantScheme}`);
    return tokens;
  };

  for (const id of PALETTES) palettes[id] = { light: find(id, 'light'), darkMedia: find(id, 'darkMedia'), darkAttr: find(id, 'darkAttr') };
  const names = palettes.paprika.light ? Object.keys(palettes.paprika.light) : [];
  if (!names.length) problems.push('paprika: no colour tokens found');

  for (const id of PALETTES) {
    const p = palettes[id];
    for (const kind of ['light', 'darkMedia', 'darkAttr']) {
      const t = p[kind];
      if (!t) continue;
      for (const n of names) if (!(n in t)) problems.push(`${id}: ${kind} block misses --${n}`);
      for (const n of Object.keys(t)) if (!names.includes(n)) problems.push(`${id}: ${kind} block defines --${n}, which Paprika does not`);
    }
    if (p.darkMedia && p.darkAttr) {
      for (const k of new Set([...Object.keys(p.darkMedia), ...Object.keys(p.darkAttr)])) {
        if (p.darkMedia[k] !== p.darkAttr[k]) problems.push(`${id}: dark blocks differ for --${k}: ${p.darkMedia[k]} vs ${p.darkAttr[k]}`);
      }
    }
    for (const [mode, t] of [['light', p.light], ['dark', p.darkMedia]]) {
      if (!t) continue;
      report.push(`\n${id} ${mode}`);
      for (const [fg, bg, min, what] of PAIRS) {
        if (!rgb(t[fg]) || !rgb(t[bg])) { problems.push(`${id} ${mode}: --${fg} (${t[fg]}) or --${bg} (${t[bg]}) is not a #rrggbb colour`); continue; }
        const r = ratio(t[fg], t[bg]);
        const ok = r >= min;
        if (!ok) problems.push(`${id} ${mode}: ${r.toFixed(2)}:1 < ${min} for --${fg} ${t[fg]} on --${bg} ${t[bg]} (${what})`);
        report.push(`  ${ok ? 'ok  ' : 'FAIL'} ${r.toFixed(2).padStart(5)}:1 (min ${min})  --${fg} ${t[fg]} on --${bg} ${t[bg]}  ${what}`);
      }
    }
  }

  // colour tokens are defined only in the palette blocks
  for (const r of rules) {
    if (paletteRules.has(r)) continue;
    for (const [k] of r.decls) if (k.startsWith('--') && names.includes(k.slice(2))) problems.push(`${r.file}: "${r.selectors.join(', ')}" sets ${k} outside a palette block`);
    if (r.selectors.some((s) => s.includes('data-palette')) && r.decls.some(([k]) => k.startsWith('--'))) problems.push(`${r.file}: unexpected palette rule "${r.selectors.join(', ')}"`);
  }
  // no hard-coded colours anywhere else
  const literal = /#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(|\b(?:white|black)\b/i;
  for (const [f, text] of Object.entries(files)) {
    if (f === 'print.css') continue;
    for (const r of tokenFiles.includes(f) ? rules.filter((x) => x.file === f) : parseRules(text, f)) {
      if (paletteRules.has(r) || /\bprint\b/.test(r.media || '')) continue;
      for (const [k, v] of r.decls) {
        if (/^(-webkit-)?mask/.test(k)) continue; // mask images use alpha only
        if (literal.test(v)) problems.push(`${f}: hard-coded colour in "${r.selectors.join(', ')}" { ${k}: ${v} }: use a token`);
      }
    }
  }
  return { problems, palettes, names, report };
}

module.exports = { PALETTES, PAIRS, check, ratio, parseRules };

if (require.main === module) {
  const { problems, report } = check();
  console.log(report.join('\n'));
  for (const p of problems) console.log('FAIL ' + p);
  if (problems.length) { console.log(`\n${problems.length} problem(s)`); process.exit(1); }
  console.log(`\nall pairs pass in ${PALETTES.length} palettes, light and dark`);
}
