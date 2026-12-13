'use strict';
// Generic accessibility checks (WCAG 2.2 AA) for the web UI tests. There is no axe-core here, so
// these are our own: the computed accessibility tree from Chromium (CDP Accessibility domain) for
// names and roles, and in-page DOM checks for everything else.
//
//   const problems = await audit(page, { label: 'recipe light' });
//   assert.deepEqual(problems, []);
//
// What is checked (each problem is one line "<rule>: <what> <where>"):
// - name:      every focusable or interactive node has an accessible name (buttons, links, form
//              controls, menu items, radios, summaries, ...)
// - ids:       ids are unique; aria-labelledby/-describedby/-controls/-owns/for point at real ids
// - aria:      roles are valid; aria-* attributes exist and are allowed on the element's role;
//              aria-label/-labelledby are not put on elements that cannot be named (generic
//              div/span); aria-hidden content holds nothing focusable; required children/parents
//              (menu > menuitem, radiogroup > radio, tablist > tab, list > listitem)
// - landmark:  exactly one <main>; `lang` on <html>; a non-empty <title>
// - heading:   exactly one visible h1 outside dialogs; no level skipped going down
// - image:     <img> has alt; <svg> is aria-hidden or role=img with a name
// - contrast:  every visible text node (and placeholder) against its rendered background: 4.5:1,
//              3:1 for large text; disabled controls are exempt
// - boundary:  form control borders 3:1 against the background around them
// - target:    (opts.targets) interactive targets at least 24x24 CSS px, or spaced as WCAG 2.5.8
//              allows; inline links in text are exempt; opts.primary (a selector) must be 44x44
// - focus:     (opts.focus) every focusable element shows a focus indicator (outline or box
//              shadow, at least 2px) with 3:1 against the background when focused from the keyboard

const ROLES = new Set(('alert alertdialog application article banner blockquote button caption cell checkbox code columnheader combobox complementary contentinfo definition deletion dialog directory document emphasis feed figure form generic grid gridcell group heading img insertion link list listbox listitem log main marquee math menu menubar menuitem menuitemcheckbox menuitemradio meter navigation none note option paragraph presentation progressbar radio radiogroup region row rowgroup rowheader scrollbar search searchbox separator slider spinbutton status strong subscript superscript switch tab table tablist tabpanel term textbox time timer toolbar tooltip tree treegrid treeitem').split(' '));
const GLOBAL_ARIA = new Set(('aria-atomic aria-braillelabel aria-brailleroledescription aria-busy aria-controls aria-current aria-describedby aria-description aria-details aria-disabled aria-dropeffect aria-errormessage aria-flowto aria-grabbed aria-haspopup aria-hidden aria-invalid aria-keyshortcuts aria-label aria-labelledby aria-live aria-owns aria-relevant aria-roledescription').split(' '));
// role-specific attributes and the roles (explicit or implicit) that support them
const ROLE_ARIA = {
  'aria-pressed': ['button'],
  'aria-checked': ['checkbox', 'radio', 'switch', 'menuitemcheckbox', 'menuitemradio', 'option', 'treeitem'],
  'aria-expanded': ['button', 'link', 'combobox', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'tab', 'treeitem', 'row', 'gridcell', 'columnheader', 'rowheader', 'application', 'checkbox', 'switch', 'listbox'],
  'aria-selected': ['option', 'tab', 'row', 'gridcell', 'cell', 'columnheader', 'rowheader', 'treeitem'],
  'aria-valuenow': ['progressbar', 'slider', 'spinbutton', 'meter', 'scrollbar', 'separator'],
  'aria-valuemin': ['progressbar', 'slider', 'spinbutton', 'meter', 'scrollbar', 'separator'],
  'aria-valuemax': ['progressbar', 'slider', 'spinbutton', 'meter', 'scrollbar', 'separator'],
  'aria-valuetext': ['progressbar', 'slider', 'spinbutton', 'meter', 'scrollbar', 'separator'],
  'aria-level': ['heading', 'listitem', 'row', 'treeitem', 'comment'],
  'aria-modal': ['dialog', 'alertdialog'],
  'aria-multiline': ['textbox', 'searchbox'],
  'aria-multiselectable': ['listbox', 'grid', 'tablist', 'tree', 'treegrid'],
  'aria-orientation': ['scrollbar', 'select', 'separator', 'slider', 'tablist', 'toolbar', 'listbox', 'menu', 'menubar', 'radiogroup', 'tree', 'treegrid'],
  'aria-placeholder': ['textbox', 'searchbox'],
  'aria-readonly': ['checkbox', 'combobox', 'grid', 'gridcell', 'listbox', 'radiogroup', 'slider', 'spinbutton', 'textbox', 'searchbox', 'menuitemcheckbox', 'menuitemradio', 'switch'],
  'aria-required': ['checkbox', 'combobox', 'gridcell', 'listbox', 'radiogroup', 'spinbutton', 'textbox', 'searchbox', 'tree'],
  'aria-autocomplete': ['combobox', 'searchbox', 'textbox'],
  'aria-activedescendant': ['application', 'combobox', 'composite', 'group', 'textbox', 'searchbox', 'grid', 'listbox', 'menu', 'menubar', 'radiogroup', 'row', 'tablist', 'toolbar', 'tree', 'treegrid'],
  'aria-posinset': ['article', 'listitem', 'menuitem', 'option', 'radio', 'row', 'tab', 'treeitem', 'menuitemcheckbox', 'menuitemradio'],
  'aria-setsize': ['article', 'listitem', 'menuitem', 'option', 'radio', 'row', 'tab', 'treeitem', 'menuitemcheckbox', 'menuitemradio'],
  'aria-sort': ['columnheader', 'rowheader'],
  'aria-colcount': ['table', 'grid', 'treegrid'], 'aria-rowcount': ['table', 'grid', 'treegrid'],
  'aria-colindex': ['cell', 'row', 'columnheader', 'gridcell', 'rowheader'], 'aria-rowindex': ['cell', 'row', 'columnheader', 'gridcell', 'rowheader'],
  'aria-colspan': ['cell', 'columnheader', 'gridcell', 'rowheader'], 'aria-rowspan': ['cell', 'columnheader', 'gridcell', 'rowheader'],
};
// roles whose AX node must have a name
const NAMED_ROLES = new Set(['button', 'link', 'checkbox', 'radio', 'switch', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'tab', 'textbox', 'searchbox', 'combobox', 'listbox', 'slider', 'spinbutton', 'option', 'treeitem', 'progressbar', 'meter', 'dialog', 'alertdialog', 'img', 'image', 'radiogroup', 'menu', 'tabpanel', 'toolbar', 'region', 'form', 'search', 'navigation', 'DisclosureTriangle', 'PopUpButton', 'TextField', 'TextFieldWithComboBox', 'ComboBoxMenuButton', 'ComboBoxSelect', 'SearchBox', 'ListBoxOption', 'MenuListOption', 'MenuItem', 'ToggleButton', 'Details']);

/* eslint-disable no-undef */
// Runs in the page. Returns { problems: string[] }.
function pageChecks(opts) {
  const out = [];
  const where = (e) => {
    if (!e || !e.tagName) return '?';
    let s = e.tagName.toLowerCase();
    if (e.id) s += '#' + e.id;
    const cls = typeof e.className === 'string' ? e.className.trim().split(/\s+/).filter(Boolean).slice(0, 3) : [];
    if (cls.length) s += '.' + cls.join('.');
    const t = (e.getAttribute('aria-label') || e.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 40);
    if (t) s += ` "${t}"`;
    return s;
  };
  const visible = (e) => {
    if (!e.isConnected || e.closest('[hidden]')) return false;
    // the content of a closed <details> keeps its boxes in Chromium but is not shown
    const d = e.closest('details:not([open])');
    if (d && !e.closest('summary')) return false;
    const r = e.getClientRects();
    if (!r.length) return false;
    const cs = getComputedStyle(e);
    return cs.visibility !== 'hidden' && cs.display !== 'none';
  };
  const ROLES = new Set(opts.ROLES), GLOBAL = new Set(opts.GLOBAL_ARIA), RA = opts.ROLE_ARIA;

  // implicit roles (enough for the attribute checks)
  const implicitRole = (e) => {
    const t = e.tagName.toLowerCase();
    if (t === 'button' || t === 'summary') return 'button';
    if (t === 'a') return e.hasAttribute('href') ? 'link' : 'generic';
    if (t === 'input') {
      const ty = (e.getAttribute('type') || 'text').toLowerCase();
      if (ty === 'checkbox') return 'checkbox';
      if (ty === 'radio') return 'radio';
      if (ty === 'range') return 'slider';
      if (ty === 'number') return 'spinbutton';
      if (['button', 'submit', 'reset', 'image'].includes(ty)) return 'button';
      if (ty === 'search') return e.hasAttribute('list') ? 'combobox' : 'searchbox';
      return e.hasAttribute('list') ? 'combobox' : 'textbox';
    }
    if (t === 'textarea') return 'textbox';
    if (t === 'select') return e.multiple || e.size > 1 ? 'listbox' : 'combobox';
    if (t === 'option') return 'option';
    if (/^h[1-6]$/.test(t)) return 'heading';
    if (t === 'ul' || t === 'ol' || t === 'menu') return 'list';
    if (t === 'li') return 'listitem';
    if (t === 'dialog') return 'dialog';
    if (t === 'progress') return 'progressbar';
    if (t === 'meter') return 'meter';
    if (t === 'nav') return 'navigation';
    if (t === 'main') return 'main';
    if (t === 'form') return 'form';
    if (t === 'img') return e.getAttribute('alt') === '' ? 'presentation' : 'img';
    if (t === 'table') return 'table';
    if (t === 'tr') return 'row';
    if (t === 'td') return 'cell';
    if (t === 'th') return 'columnheader';
    if (t === 'details') return 'group';
    if (t === 'fieldset') return 'group';
    if (t === 'section') return 'region';
    if (t === 'header' || t === 'footer' || t === 'aside' || t === 'article' || t === 'hr' || t === 'label' || t === 'p' || t === 'output' || t === 'dl' || t === 'dt' || t === 'dd' || t === 'blockquote' || t === 'code' || t === 'strong' || t === 'em' || t === 'time' || t === 'svg' || t === 'datalist' || t === 'kbd' || t === 'pre' || t === 'figure' || t === 'html' || t === 'body') return t;
    return 'generic';
  };
  const roleOf = (e) => {
    const r = (e.getAttribute('role') || '').trim().split(/\s+/)[0];
    return r || implicitRole(e);
  };

  // ---- ids ----
  const ids = new Map();
  for (const e of document.querySelectorAll('[id]')) {
    if (!e.id) continue;
    ids.set(e.id, (ids.get(e.id) || 0) + 1);
  }
  for (const [id, n] of ids) if (n > 1) out.push(`ids: duplicate id "${id}" (${n}x)`);
  for (const attr of ['aria-labelledby', 'aria-describedby', 'aria-controls', 'aria-owns', 'aria-errormessage', 'aria-details', 'aria-activedescendant']) {
    for (const e of document.querySelectorAll(`[${attr}]`)) {
      for (const id of e.getAttribute(attr).trim().split(/\s+/).filter(Boolean)) {
        if (!document.getElementById(id)) out.push(`ids: ${attr}="${id}" points nowhere on ${where(e)}`);
      }
    }
  }
  for (const l of document.querySelectorAll('label[for]')) {
    const t = document.getElementById(l.htmlFor);
    if (!t) out.push(`ids: label for="${l.htmlFor}" points nowhere: ${where(l)}`);
  }

  // ---- aria ----
  const NAME_PROHIBITED = new Set(['caption', 'code', 'deletion', 'emphasis', 'generic', 'insertion', 'paragraph', 'presentation', 'none', 'strong', 'subscript', 'superscript', 'p', 'label', 'code', 'strong', 'em']);
  for (const e of document.querySelectorAll('*')) {
    const roleAttr = e.getAttribute('role');
    if (roleAttr != null) {
      const first = roleAttr.trim().split(/\s+/)[0];
      if (!first || !ROLES.has(first)) out.push(`aria: invalid role="${roleAttr}" on ${where(e)}`);
    }
    const role = roleOf(e);
    for (const a of e.getAttributeNames()) {
      if (!a.startsWith('aria-')) continue;
      if (GLOBAL.has(a)) continue;
      if (!RA[a]) { out.push(`aria: unknown attribute ${a} on ${where(e)}`); continue; }
      if (!RA[a].includes(role)) out.push(`aria: ${a} is not allowed on role ${role}: ${where(e)}`);
    }
    for (const a of ['aria-pressed', 'aria-checked', 'aria-expanded', 'aria-selected', 'aria-hidden', 'aria-busy', 'aria-disabled', 'aria-modal']) {
      const v = e.getAttribute(a);
      if (v != null && !['true', 'false', 'mixed', 'undefined'].includes(v)) out.push(`aria: ${a}="${v}" is not a valid value on ${where(e)}`);
    }
    const live = e.getAttribute('aria-live');
    if (live != null && !['polite', 'assertive', 'off'].includes(live)) out.push(`aria: aria-live="${live}" on ${where(e)}`);
    if ((e.hasAttribute('aria-label') || e.hasAttribute('aria-labelledby')) && NAME_PROHIBITED.has(role) && e.tagName.toLowerCase() !== 'svg') {
      out.push(`aria: aria-label on an element that cannot be named (role ${role}): ${where(e)}`);
    }
    if (role === 'menu' || role === 'menubar') {
      if (!e.querySelector('[role=menuitem],[role=menuitemcheckbox],[role=menuitemradio]')) out.push(`aria: ${role} without menu items: ${where(e)}`);
    }
    if (role === 'menuitem' && !e.closest('[role=menu],[role=menubar],[role=group]')) out.push(`aria: menuitem outside a menu: ${where(e)}`);
    if (role === 'radio' && !e.closest('[role=radiogroup]') && e.tagName.toLowerCase() !== 'input') out.push(`aria: role=radio outside a radiogroup: ${where(e)}`);
    if (role === 'tab' && !e.closest('[role=tablist]')) out.push(`aria: tab outside a tablist: ${where(e)}`);
    if (role === 'listitem' && e.tagName.toLowerCase() === 'li' && !e.hasAttribute('role')) {
      const p = e.parentElement;
      if (p && !['ul', 'ol', 'menu'].includes(p.tagName.toLowerCase()) && roleOf(p) !== 'list') out.push(`aria: li outside a list: ${where(e)}`);
    }
    if (role === 'list' && e.hasAttribute('role')) {
      for (const k of e.children) if (roleOf(k) !== 'listitem' && !['script', 'template'].includes(k.tagName.toLowerCase())) out.push(`aria: role=list child is not a listitem: ${where(k)}`);
    }
    if (['ul', 'ol'].includes(e.tagName.toLowerCase()) && !e.hasAttribute('role')) {
      for (const k of e.children) if (!['li', 'script', 'template'].includes(k.tagName.toLowerCase()) && k.getAttribute('role') !== 'listitem') out.push(`aria: ${e.tagName.toLowerCase()} child is not an li: ${where(k)}`);
    }
    if (role === 'progressbar' && e.hasAttribute('aria-valuenow')) {
      const v = Number(e.getAttribute('aria-valuenow')), lo = Number(e.getAttribute('aria-valuemin') || 0), hi = Number(e.getAttribute('aria-valuemax') || 100);
      if (!(v >= lo && v <= hi)) out.push(`aria: progressbar value ${v} outside ${lo}..${hi}: ${where(e)}`);
    }
  }
  // aria-hidden must not hide focusable things
  const FOC = 'a[href], button:not([disabled]), input:not([disabled]):not([type=hidden]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';
  for (const h of document.querySelectorAll('[aria-hidden=true]')) {
    for (const f of [h, ...h.querySelectorAll(FOC)]) {
      if (f.matches(FOC) && visible(f) && !f.closest('[inert]')) out.push(`aria: focusable element inside aria-hidden: ${where(f)}`);
    }
  }
  // interactive inside interactive (nested controls)
  for (const c of document.querySelectorAll('a[href] button, button button, button a[href], a[href] a[href], button input, a[href] input, label button')) {
    if (visible(c)) out.push(`aria: interactive element nested in another: ${where(c)}`);
  }

  // ---- landmarks, lang, title ----
  const mains = [...document.querySelectorAll('main, [role=main]')];
  if (mains.length !== 1) out.push(`landmark: ${mains.length} main landmarks`);
  if (!document.documentElement.lang) out.push('landmark: <html> has no lang');
  if (!document.title.trim()) out.push('landmark: empty <title>');
  for (const tag of ['header', 'footer']) {
    const top = [...document.querySelectorAll(`body > ${tag}`)];
    if (top.length > 1) out.push(`landmark: ${top.length} top-level <${tag}> elements`);
  }

  // ---- headings ----
  const openDialog = [...document.querySelectorAll('dialog[open]')].pop();
  const hs = [...document.querySelectorAll('h1,h2,h3,h4,h5,h6,[role=heading]')].filter((h) => visible(h) || h.closest('details'));
  const h1s = hs.filter((h) => (h.tagName === 'H1' || h.getAttribute('aria-level') === '1') && !h.closest('dialog'));
  if (opts.h1 !== false && h1s.length !== 1) out.push(`heading: ${h1s.length} h1 elements on the page (${h1s.map(where).join(', ')})`);
  const levelOf = (h) => Number(h.getAttribute('aria-level') || h.tagName.slice(1) || 2);
  const checkOrder = (list, ctx) => {
    let prev = 0;
    for (const h of list) {
      const l = levelOf(h);
      if (prev && l > prev + 1) out.push(`heading: h${l} follows h${prev} (${ctx}): ${where(h)}`);
      prev = l;
    }
  };
  checkOrder(hs.filter((h) => !h.closest('dialog')), 'page');
  for (const d of document.querySelectorAll('dialog[open]')) {
    const list = hs.filter((h) => h.closest('dialog') === d);
    if (list.length && levelOf(list[0]) !== 2) out.push(`heading: dialog starts at h${levelOf(list[0])}: ${where(list[0])}`);
    checkOrder(list, 'dialog');
  }
  for (const h of hs) if (!h.textContent.trim() && !h.getAttribute('aria-label')) out.push(`heading: empty heading ${where(h)}`);

  // ---- images ----
  for (const i of document.querySelectorAll('img')) if (!i.hasAttribute('alt') && !i.closest('[aria-hidden=true]')) out.push(`image: img without alt: ${where(i)}`);
  for (const s of document.querySelectorAll('svg')) {
    if (s.parentElement && s.parentElement.closest('svg')) continue;
    if (s.closest('[aria-hidden=true]')) continue;
    const role = s.getAttribute('role');
    const named = s.getAttribute('aria-label') || s.getAttribute('aria-labelledby') || s.querySelector(':scope > title');
    if (!(role === 'img' && named) && role !== 'presentation' && role !== 'none') out.push(`image: svg neither hidden nor a named image: ${where(s.parentElement)}`);
  }

  // ---- colour helpers ----
  const parse = (c) => {
    const m = c && c.match(/rgba?\(([^)]+)\)/);
    if (!m) {
      const m2 = c && c.match(/color\(srgb ([\d.]+) ([\d.]+) ([\d.]+)(?: \/ ([\d.]+))?\)/);
      if (m2) return [m2[1] * 255, m2[2] * 255, m2[3] * 255, m2[4] != null ? Number(m2[4]) : 1];
      return null;
    }
    const p = m[1].split(/[\s,/]+/).filter(Boolean).map(Number);
    return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1];
  };
  const over = (top, bottom) => {
    const a = top[3] + bottom[3] * (1 - top[3]);
    if (a === 0) return [0, 0, 0, 0];
    return [0, 1, 2].map((i) => (top[i] * top[3] + bottom[i] * bottom[3] * (1 - top[3])) / a).concat(a);
  };
  const lum = (c) => {
    const f = (v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
    return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]);
  };
  const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  const pageBg = () => {
    const b = parse(getComputedStyle(document.body).backgroundColor);
    const h = parse(getComputedStyle(document.documentElement).backgroundColor);
    return b && b[3] > 0 ? over(b, [255, 255, 255, 1]) : h && h[3] > 0 ? over(h, [255, 255, 255, 1]) : [255, 255, 255, 1];
  };
  const opacityOf = (e) => { let o = 1; for (let n = e; n && n.nodeType === 1; n = n.parentElement) o *= Number(getComputedStyle(n).opacity); return o; };
  // the colour behind point (x, y) starting below/at element `from`: composite backgrounds of the
  // elements stacked there, top to bottom. Returns null when an image/gradient is in the way.
  const bgAt = (from, x, y) => {
    const stack = document.elementsFromPoint(x, y);
    let i = stack.indexOf(from);
    if (i < 0) {
      // the element is not hit (e.g. covered); walk its ancestors instead
      const chain = [];
      for (let n = from; n; n = n.parentElement) chain.push(n);
      stack.splice(0, stack.length, ...chain);
      i = 0;
    }
    const layers = [];
    for (let k = i; k < stack.length; k++) {
      const cs = getComputedStyle(stack[k]);
      if (cs.backgroundImage && cs.backgroundImage !== 'none' && !/^url\(/.test(cs.backgroundImage) && stack[k].tagName !== 'HTML') return null;
      const c = parse(cs.backgroundColor);
      if (c && c[3] > 0) {
        const o = opacityOf(stack[k]);
        layers.push([c[0], c[1], c[2], c[3] * o]);
        if (c[3] * o >= 0.999) break;
      }
    }
    let acc = pageBg();
    for (let k = layers.length - 1; k >= 0; k--) acc = over(layers[k], acc);
    return acc;
  };

  // ---- text contrast ----
  if (opts.contrast !== false) {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const seen = new Set();
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      if (!n.textContent.trim()) continue;
      const e = n.parentElement;
      if (!e || seen.has(e)) continue;
      if (['SCRIPT', 'STYLE', 'NOSCRIPT', 'OPTION', 'TITLE'].includes(e.tagName)) continue;
      if (!visible(e)) continue;
      if (e.closest(':disabled, [aria-disabled=true], .skeleton, .vh, [inert]')) continue;
      if (e.closest('dialog:not([open])')) continue;
      // a separator dot hidden from assistive technology is decoration (1.4.3 exempts it)
      if (e.closest('[aria-hidden=true]') && !/[\p{L}\p{N}]/u.test(n.textContent)) continue;
      const range = document.createRange();
      range.selectNodeContents(n);
      const rects = [...range.getClientRects()].filter((r) => r.width > 1 && r.height > 1);
      if (!rects.length) continue;
      const r = rects[0];
      if (r.bottom < 0 || r.top > innerHeight || r.right < 0 || r.left > innerWidth) {
        if (!opts.fullPage) continue;
      }
      const cs = getComputedStyle(e);
      if (cs.clip === 'rect(0px, 0px, 0px, 0px)' || cs.clipPath === 'inset(50%)') continue;
      seen.add(e);
      const fg = parse(cs.color);
      if (!fg) continue;
      const x = Math.min(Math.max(r.left + Math.min(r.width / 2, 4), 0), innerWidth - 1);
      const y = Math.min(Math.max(r.top + r.height / 2, 0), innerHeight - 1);
      let bg;
      if (r.bottom < 0 || r.top > innerHeight) {
        // off-screen: walk the ancestors (no overlap information)
        const chain = []; for (let k = e; k; k = k.parentElement) chain.push(k);
        let acc = pageBg();
        const layers = [];
        let img = false;
        for (const k of chain) {
          const kcs = getComputedStyle(k);
          if (kcs.backgroundImage && kcs.backgroundImage !== 'none' && !/^url\(/.test(kcs.backgroundImage)) { img = true; break; }
          const c = parse(kcs.backgroundColor);
          if (c && c[3] > 0) { layers.push(c); if (c[3] >= 0.999) break; }
        }
        if (img) continue;
        for (let k = layers.length - 1; k >= 0; k--) acc = over(layers[k], acc);
        bg = acc;
      } else {
        bg = bgAt(e, x, y);
      }
      if (!bg) continue;
      const o = opacityOf(e);
      const fgc = over([fg[0], fg[1], fg[2], fg[3] * o], bg);
      const size = parseFloat(cs.fontSize);
      const bold = Number(cs.fontWeight) >= 700;
      const large = size >= 24 || (bold && size >= 18.66);
      const need = large ? 3 : 4.5;
      const got = ratio(fgc, bg);
      if (got + 0.005 < need) out.push(`contrast: ${got.toFixed(2)}:1 < ${need} for ${where(e)} (${cs.color} on rgb(${bg.slice(0, 3).map(Math.round).join(',')}))`);
    }
    // placeholders
    for (const f of document.querySelectorAll('input[placeholder], textarea[placeholder]')) {
      if (!visible(f) || f.disabled || f.value) continue;
      const pc = parse(getComputedStyle(f, '::placeholder').color);
      if (!pc) continue;
      const r = f.getBoundingClientRect();
      const bg = r.bottom < 0 || r.top > innerHeight ? null : bgAt(f, r.left + 4, r.top + r.height / 2);
      if (!bg) continue;
      const got = ratio(over(pc, bg), bg);
      if (got + 0.005 < 4.5) out.push(`contrast: placeholder ${got.toFixed(2)}:1 < 4.5 on ${where(f)}`);
    }
    // control boundaries: a text field's border is what shows where it is (1.4.11)
    for (const f of document.querySelectorAll('input:not([type=checkbox]):not([type=radio]):not([type=hidden]):not([type=file]), textarea, select, .chip-input, input[type=checkbox], input[type=radio]')) {
      if (!visible(f) || f.disabled) continue;
      if (f.closest('.chip-input') && f.tagName === 'INPUT' && !f.matches('[type=checkbox],[type=radio]')) continue; // the box draws the border
      const cs = getComputedStyle(f);
      const r = f.getBoundingClientRect();
      if (r.bottom < 0 || r.top > innerHeight || r.width < 2) continue;
      const outside = f.parentElement ? bgAt(f.parentElement, Math.max(r.left - 1, 0), r.top + r.height / 2) : pageBg();
      if (!outside) continue;
      const inside = bgAt(f, r.left + r.width / 2, r.top + r.height / 2) || outside;
      if (f.matches('[type=checkbox],[type=radio]')) {
        if (cs.appearance === 'none') {
          const bc = parse(cs.borderTopColor);
          if (bc && parseFloat(cs.borderTopWidth) > 0 && ratio(over(bc, outside), outside) < 3 && ratio(inside, outside) < 3) out.push(`boundary: ${ratio(over(bc, outside), outside).toFixed(2)}:1 checkbox border on ${where(f.closest('label') || f)}`);
        }
        continue;
      }
      if (ratio(inside, outside) >= 3) continue; // the fill itself shows the control
      const bw = parseFloat(cs.borderBottomWidth) || parseFloat(cs.borderTopWidth);
      const bc = parse(cs.borderBottomWidth !== '0px' ? cs.borderBottomColor : cs.borderTopColor);
      if (!bw || !bc) { out.push(`boundary: no visible border on ${where(f)}`); continue; }
      const got = Math.max(ratio(over(bc, outside), outside), ratio(over(bc, inside), inside) >= 3 && ratio(over(bc, outside), outside) >= 3 ? 3 : 0);
      if (got < 3) out.push(`boundary: ${got.toFixed(2)}:1 border on ${where(f)}`);
    }
  }

  // ---- target size ----
  if (opts.targets) {
    const sel = 'a[href], button, input:not([type=hidden]), select, textarea, summary, [role=button], [role=menuitem], [role=radio], [role=checkbox], [role=tab], [role=switch], [tabindex="0"]';
    const all = [...document.querySelectorAll(sel)].filter((t) => visible(t) && !t.disabled && !t.closest('[inert]') && !(openDialog && !openDialog.contains(t)));
    const rects = all.map((t) => {
      // a checkbox inside a label: the label is the target
      const lab = t.matches('input[type=checkbox],input[type=radio]') ? t.closest('label') : null;
      const r = (lab || t).getBoundingClientRect();
      // an absolutely positioned ::after that reaches past the box enlarges the tap area
      const a = getComputedStyle(t, '::after');
      if (a.content !== 'none' && a.position === 'absolute') {
        const px = (v) => (v.endsWith('px') ? parseFloat(v) : 0);
        return { left: r.left + Math.min(0, px(a.left)), right: r.right - Math.min(0, px(a.right)), top: r.top + Math.min(0, px(a.top)), bottom: r.bottom - Math.min(0, px(a.bottom)), get width() { return this.right - this.left; }, get height() { return this.bottom - this.top; } };
      }
      return r;
    });
    // a target under an overlay (a menu's backdrop, a sheet) cannot be hit; skip it
    const hittable = (t, r) => {
      const x = Math.min(Math.max(r.left + r.width / 2, 0), innerWidth - 1), y = r.top + r.height / 2;
      if (y < 0 || y >= innerHeight) return true;
      const h = document.elementFromPoint(x, y);
      return !h || t.contains(h) || h.contains(t) || !!(h.closest('label') && h.closest('label').contains(t));
    };
    all.forEach((t, i) => {
      const r = rects[i];
      if (r.width === 0 || r.height === 0) return;
      if (!hittable(t, r)) return;
      // inline links inside a sentence are exempt
      if (t.tagName === 'A' && getComputedStyle(t).display === 'inline') {
        const p = t.parentElement;
        const txt = p ? [...p.childNodes].filter((c) => c.nodeType === 3).map((c) => c.textContent).join('').trim() : '';
        if (txt.length > 0) return;
      }
      if (t.matches('input[type=checkbox],input[type=radio]') && t.closest('label')) { /* label checked below */ }
      if (r.width >= 24 && r.height >= 24) {
        if (opts.primary && t.matches(opts.primary) && (r.width < 43.5 || r.height < 43.5)) out.push(`target: ${Math.round(r.width)}x${Math.round(r.height)} < 44x44 for primary control ${where(t)}`);
        return;
      }
      // spacing exception: a 24px circle centred on the target overlaps no other target
      const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
      const clash = rects.some((o, j) => {
        if (j === i || all[j].contains(t) || t.contains(all[j])) return false;
        const dx = Math.max(o.left - cx, 0, cx - o.right), dy = Math.max(o.top - cy, 0, cy - o.bottom);
        return Math.hypot(dx, dy) < 12;
      });
      if (clash) out.push(`target: ${Math.round(r.width)}x${Math.round(r.height)} < 24x24 and too close to another target: ${where(t)}`);
      else if (opts.primary && t.matches(opts.primary)) out.push(`target: ${Math.round(r.width)}x${Math.round(r.height)} < 44x44 for primary control ${where(t)}`);
    });
  }
  return { problems: out };
}

// Runs in the page for one focused element: is a focus indicator visible with 3:1?
function focusIndicator() {
  const e = document.activeElement;
  if (!e || e === document.body) return null;
  const parse = (c) => { const m = c && c.match(/rgba?\(([^)]+)\)/); if (!m) return null; const p = m[1].split(/[\s,/]+/).filter(Boolean).map(Number); return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1]; };
  const lum = (c) => { const f = (v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }; return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]); };
  const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  const over = (top, bottom) => { const a = top[3] + bottom[3] * (1 - top[3]); return a ? [0, 1, 2].map((i) => (top[i] * top[3] + bottom[i] * bottom[3] * (1 - top[3])) / a).concat(a) : [0, 0, 0, 0]; };
  const bgOf = (n) => {
    const layers = [];
    for (let k = n; k; k = k.parentElement) { const c = parse(getComputedStyle(k).backgroundColor); if (c && c[3] > 0) { layers.push(c); if (c[3] >= 0.999) break; } }
    let acc = [255, 255, 255, 1];
    for (let k = layers.length - 1; k >= 0; k--) acc = over(layers[k], acc);
    return acc;
  };
  // the indicator may be drawn by the element or by a wrapper (:focus-within)
  const cands = [e, e.parentElement, e.parentElement && e.parentElement.parentElement].filter(Boolean);
  const where = `${e.tagName.toLowerCase()}${e.id ? '#' + e.id : ''}${typeof e.className === 'string' && e.className ? '.' + e.className.trim().split(/\s+/).slice(0, 2).join('.') : ''} "${(e.getAttribute('aria-label') || e.textContent || e.getAttribute('placeholder') || '').trim().replace(/\s+/g, ' ').slice(0, 30)}"`;
  let best = 0, how = 'none';
  for (const n of cands) {
    const cs = getComputedStyle(n);
    const behind = bgOf(n.parentElement || n);
    // the outline of the element, or one drawn by its ::before or ::after (a ring around a part
    // of a control that is taller than what it shows)
    const drawn = n === e ? [cs, getComputedStyle(n, '::before'), getComputedStyle(n, '::after')].filter((x) => x === cs || (x.content !== 'none' && x.display !== 'none')) : [cs];
    for (const os of drawn) {
      if (os.outlineStyle === 'none' || parseFloat(os.outlineWidth) < 1.5) continue;
      const oc = parse(os.outlineColor);
      if (!oc) continue;
      // outline-offset 0 or negative is drawn over the element's own background
      const against = parseFloat(os.outlineOffset) <= 0 ? bgOf(n) : behind;
      const r = ratio(over(oc, against), against);
      if (r > best) { best = r; how = `outline ${os.outlineColor}`; }
    }
    const sh = cs.boxShadow;
    if (sh && sh !== 'none') {
      for (const part of sh.split(/,(?![^(]*\))/)) {
        const c = parse(part); if (!c) continue;
        const nums = part.replace(/rgba?\([^)]*\)/, '').trim().split(/\s+/).map(parseFloat).filter((x) => !Number.isNaN(x));
        const spread = nums[3] || 0;
        if (spread < 1.5) continue;
        const against = /inset/.test(part) ? bgOf(n) : behind;
        const r = ratio(over(c, against), against);
        if (r > best) { best = r; how = `box-shadow ${part.trim()}`; }
      }
    }
    if (n !== e && n.matches(':focus-within') === false) break;
  }
  return { where, ratio: best, how };
}

/**
 * Run the generic checks on the page as it is now.
 * @param {import('playwright').Page} page
 * @param {{ targets?: boolean, primary?: string, focus?: boolean, contrast?: boolean, h1?: boolean, fullPage?: boolean, ignore?: RegExp[] }} [opts]
 * @returns {Promise<string[]>} problems
 */
async function audit(page, opts = {}) {
  const problems = [];
  // names and roles from the computed accessibility tree
  const cdp = await page.context().newCDPSession(page);
  try {
    await cdp.send('Accessibility.enable');
    const { nodes } = await cdp.send('Accessibility.getFullAXTree');
    for (const n of nodes) {
      if (n.ignored) continue;
      const role = n.role && n.role.value;
      const name = n.name && typeof n.name.value === 'string' ? n.name.value.trim() : '';
      const props = Object.fromEntries((n.properties || []).map((p) => [p.name, p.value && p.value.value]));
      const focusable = props.focusable === true;
      const needs = NAMED_ROLES.has(role) || (focusable && !['RootWebArea', 'main', 'generic', 'heading', 'dialog', 'WebArea', 'Iframe', 'paragraph', 'banner', 'contentinfo'].includes(role));
      if (!needs || name) continue;
      // a generic region/form/section without a name is not a landmark; fine
      if (['region', 'form', 'navigation', 'search', 'Details', 'group', 'tabpanel', 'menu', 'toolbar', 'listbox'].includes(role) && !focusable) continue;
      let desc = role;
      if (n.backendDOMNodeId) {
        try {
          const { node } = await cdp.send('DOM.describeNode', { backendNodeId: n.backendDOMNodeId });
          const attrs = {}; for (let i = 0; i < (node.attributes || []).length; i += 2) attrs[node.attributes[i]] = node.attributes[i + 1];
          desc = `${role} <${node.localName}${attrs.id ? ' id=' + attrs.id : ''}${attrs.class ? ' class="' + attrs.class + '"' : ''}${attrs.type ? ' type=' + attrs.type : ''}>`;
        } catch { /* ignore */ }
      }
      problems.push(`name: no accessible name: ${desc}`);
    }
  } finally {
    await cdp.detach().catch(() => {});
  }
  const r = await page.evaluate(pageChecks, { ...opts, ignore: undefined, ROLES: [...ROLES], GLOBAL_ARIA: [...GLOBAL_ARIA], ROLE_ARIA });
  problems.push(...r.problems);
  if (opts.focus) problems.push(...await focusAudit(page));
  const ignore = opts.ignore || [];
  return [...new Set(problems)].filter((p) => !ignore.some((re) => re.test(p)));
}

/**
 * Tab through the page from the top and check every stop shows a focus indicator with 3:1, the
 * focused element is not hidden (2.4.11: not entirely covered by sticky content), and Tab never
 * gets stuck. Restores nothing; call it last.
 * @param {import('playwright').Page} page
 * @param {{ max?: number }} [opts]
 * @returns {Promise<string[]>}
 */
async function focusAudit(page, opts = {}) {
  const out = [];
  await page.evaluate(() => { document.activeElement && document.activeElement.blur && document.activeElement.blur(); window.scrollTo(0, 0); });
  const inDialog = await page.evaluate(() => !!document.querySelector('dialog[open]'));
  if (!inDialog) await page.evaluate(() => { const s = document.querySelector('.skip-link'); if (s) { s.setAttribute('tabindex', '-1'); s.focus(); s.removeAttribute('tabindex'); s.blur(); } });
  const seen = [];
  let repeats = 0;
  for (let i = 0; i < (opts.max || 120); i++) {
    await page.keyboard.press('Tab');
    const info = await page.evaluate(focusIndicator);
    if (!info) continue;
    const key = info.where;
    if (seen.includes(key)) { repeats += 1; if (repeats > 3) break; continue; }
    seen.push(key);
    if (info.ratio < 3) out.push(`focus: no visible focus indicator with 3:1 on ${info.where} (${info.how}${info.ratio ? ', ' + info.ratio.toFixed(2) + ':1' : ''})`);
    const hidden = await page.evaluate(() => {
      const e = document.activeElement; const r = e.getBoundingClientRect();
      if (!r.width && !r.height) return 'has no size';
      const pts = [[r.left + 2, r.top + 2], [r.right - 2, r.bottom - 2], [r.left + r.width / 2, r.top + r.height / 2]];
      const cover = pts.every(([x, y]) => { if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return true; const t = document.elementFromPoint(x, y); return t && !e.contains(t) && !t.contains(e) && !(t.closest('label') && t.closest('label').contains(e)); });
      return cover ? 'is entirely hidden (covered or off-screen)' : null;
    });
    if (hidden) out.push(`focus: focused element ${hidden}: ${info.where}`);
  }
  return out;
}

module.exports = { audit, focusAudit };
